//! Logcat output for the embedded engine. Android sends a native library's
//! stderr nowhere, so without this every warning, error and panic message from
//! the engine is lost. Warnings and errors go to logcat under the app's tag,
//! and a panic hook writes the panic's message and location there.

use std::fmt::Write as _;

use tracing::{
    Event, Level, Metadata, Subscriber,
    field::Field,
    level_filters::LevelFilter,
    span::{Attributes, Id, Record},
};

/// `android_LogPriority` values from `<android/log.h>`.
const WARN: i32 = 5;
const ERROR: i32 = 6;

/// Route `tracing` warnings and errors, and panics, to logcat. Idempotent:
/// the service can start the engine several times in one process.
#[cfg(target_os = "android")]
pub(crate) fn install() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let _ = tracing::subscriber::set_global_default(Logcat(write));
        hook_panics(write);
    });
}

/// One line to logcat under the tag the TV app's Java code uses, so
/// `adb logcat -s Seedpipe` shows both sides.
#[cfg(target_os = "android")]
#[allow(unsafe_code)]
fn write(priority: i32, text: &str) {
    use std::ffi::{CString, c_char, c_int};

    #[link(name = "log")]
    unsafe extern "C" {
        fn __android_log_write(priority: c_int, tag: *const c_char, text: *const c_char) -> c_int;
    }
    // Settings > About lists the same lines, on the TV and in the web console.
    seedpipe_httpd::recent::note_log(priority >= ERROR, text);
    let text = CString::new(text.replace('\0', "\\0")).unwrap_or_default();
    // SAFETY: both pointers are NUL-terminated strings that outlive the call;
    // liblog copies them.
    unsafe {
        __android_log_write(priority, c"Seedpipe".as_ptr(), text.as_ptr());
    }
}

/// A `tracing` subscriber that hands each warning and error to `sink` as a
/// logcat priority and a line: the target, the message, then the other
/// fields. It keeps no span state, which spares the .so tracing-subscriber's
/// registry.
struct Logcat<F>(F);

impl<F> Subscriber for Logcat<F>
where
    F: Fn(i32, &str) + Send + Sync + 'static,
{
    fn enabled(&self, meta: &Metadata<'_>) -> bool {
        *meta.level() <= Level::WARN
    }

    fn max_level_hint(&self) -> Option<LevelFilter> {
        Some(LevelFilter::WARN)
    }

    fn new_span(&self, _: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }

    fn record(&self, _: &Id, _: &Record<'_>) {}

    fn record_follows_from(&self, _: &Id, _: &Id) {}

    fn event(&self, event: &Event<'_>) {
        let meta = event.metadata();
        let priority = if *meta.level() == Level::ERROR {
            ERROR
        } else {
            WARN
        };
        let mut text = Text(format!("{}: ", meta.target()), String::new());
        event.record(&mut text);
        text.0.push_str(&text.1);
        (self.0)(priority, &text.0);
    }

    fn enter(&self, _: &Id) {}

    fn exit(&self, _: &Id) {}
}

/// The message, then ` name=value` for each other field.
struct Text(String, String);

impl tracing::field::Visit for Text {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            let _ = write!(self.0, "{value:?}");
        } else {
            let _ = write!(self.1, " {}={value:?}", field.name());
        }
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.0.push_str(value);
        } else {
            let _ = write!(self.1, " {}={value}", field.name());
        }
    }
}

/// Write each panic to `sink` (as an error), then run the hook it replaces.
fn hook_panics(sink: impl Fn(i32, &str) + Send + Sync + 'static) {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        sink(ERROR, &panic_text(info));
        previous(info);
    }));
}

/// The panic as Rust's default hook prints it: thread, location, message.
fn panic_text(info: &std::panic::PanicHookInfo<'_>) -> String {
    let payload = info.payload();
    let message = payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("Box<dyn Any>");
    let thread = std::thread::current();
    let name = thread.name().unwrap_or("<unnamed>");
    match info.location() {
        Some(at) => format!(
            "thread '{name}' panicked at {}:{}:{}:\n{message}",
            at.file(),
            at.line(),
            at.column()
        ),
        None => format!("thread '{name}' panicked:\n{message}"),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::sync::{Arc, Mutex};

    use super::*;

    type Lines = Arc<Mutex<Vec<(i32, String)>>>;

    fn capture() -> (Lines, impl Fn(i32, &str) + Send + Sync + 'static) {
        let lines = Lines::default();
        let sink = lines.clone();
        (lines, move |priority, text: &str| {
            sink.lock().unwrap().push((priority, text.to_owned()));
        })
    }

    #[test]
    fn warnings_and_errors_reach_logcat_with_their_fields() {
        let (lines, sink) = capture();
        tracing::subscriber::with_default(Logcat(sink), || {
            tracing::info!("not logged");
            tracing::info_span!("stream", file = 3).in_scope(|| {
                tracing::warn!(port = 7373, error = %"in use", "cannot listen");
            });
            tracing::error!("engine restart: giving up");
        });
        let target = module_path!();
        assert_eq!(
            *lines.lock().unwrap(),
            [
                (
                    WARN,
                    format!("{target}: cannot listen port=7373 error=in use")
                ),
                (ERROR, format!("{target}: engine restart: giving up")),
            ]
        );
    }

    #[test]
    fn panic_hook_logs_the_message_and_location() {
        let (lines, sink) = capture();
        hook_panics(sink);
        let line = line!() + 1;
        let caught = std::panic::catch_unwind(|| panic!("store {} is corrupt", 7));
        drop(std::panic::take_hook());
        assert!(caught.is_err());
        let expected = format!("panicked at {}:{line}:", file!());
        let lines = lines.lock().unwrap();
        assert!(
            lines.iter().any(|(priority, text)| *priority == ERROR
                && text.contains(&expected)
                && text.ends_with("\nstore 7 is corrupt")),
            "{lines:?}"
        );
    }
}
