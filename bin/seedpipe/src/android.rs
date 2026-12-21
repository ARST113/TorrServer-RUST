//! JNI exports for io.seedpipe.tv.SeedpipeService.

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use jni::{
    EnvUnowned,
    errors::ThrowRuntimeExAndDefault,
    objects::{JClass, JString},
};

use seedpipe_httpd::AccessRequests;

use crate::embedded::{Server, Surfaces, store_in_use};

/// The console's usual port, then fallbacks for when another app holds it.
const TV_HTTP_PORTS: std::ops::RangeInclusive<u16> = 7373..=7380;

static SERVER: Mutex<Option<Server>> = Mutex::new(None);
/// The access requests of the last fresh start, for `openedNative`.
static ACCESS: Mutex<Option<Arc<AccessRequests>>> = Mutex::new(None);
/// Restarts the running server; set by the first successful start.
static RESTART: Mutex<Option<Arc<dyn Fn() + Send + Sync>>> = Mutex::new(None);
/// Bumped by every stop, so a restart still retrying gives up once the service stops.
static STOPS: AtomicU64 = AtomicU64::new(0);
/// What the app last allowed the cache burst above the configured cache
/// (`burstAllowanceNative`), applied again to each engine an in-place restart
/// starts; a fresh `startNative` begins at 0 until the app grants more.
static BURST_ALLOWANCE: AtomicU64 = AtomicU64::new(0);
/// How the last start or in-place restart went, for `restartStateNative`.
static STATE: Mutex<State> = Mutex::new(State::Idle);
/// Restart attempts with the saved settings before trying without them.
const SAVED_ATTEMPTS: u32 = 5;
/// All restart attempts (about 20 s with backoff) before the restart gives up.
const RESTART_ATTEMPTS: u32 = 10;
/// How long a fresh start retries while the store is still held: `Server::stop`
/// usually waits for it to close, so this covers a `stop` that timed out and a
/// holder outside that server.
const STORE_WAIT: Duration = Duration::from_secs(5);

/// The outcome the TV app reads after a start or a "Save and restart".
#[derive(Clone)]
enum State {
    Idle,
    Restarting,
    /// The saved settings kept the engine from starting (this error); it runs on defaults.
    Defaults(String),
    /// The restart gave up with this error; the engine is not running.
    Failed(String),
}

impl State {
    fn json(&self) -> String {
        let (state, error) = match self {
            State::Idle => ("idle", None),
            State::Restarting => ("restarting", None),
            State::Defaults(error) => ("defaults", Some(error)),
            State::Failed(error) => ("failed", Some(error)),
        };
        serde_json::json!({ "state": state, "error": error }).to_string()
    }
}

fn server() -> std::sync::MutexGuard<'static, Option<Server>> {
    SERVER.lock().unwrap_or_else(|error| error.into_inner())
}

fn set_state(state: State) {
    *STATE.lock().unwrap_or_else(|error| error.into_inner()) = state;
}

/// The ports a fresh start tries: `preferred` (the port the app used last, so a
/// phone's saved console address keeps working) when it is in [`TV_HTTP_PORTS`],
/// then the rest of that range in order.
fn start_ports(preferred: i32) -> Vec<u16> {
    let mut ports: Vec<u16> = TV_HTTP_PORTS.collect();
    if let Ok(preferred) = u16::try_from(preferred)
        && let Some(at) = ports.iter().position(|&port| port == preferred)
    {
        ports[..=at].rotate_right(1);
    }
    ports
}

/// Start the server on the first free port of `ports`, with the settings saved
/// from the console when `saved`. A taken port or a store still held by a
/// stopping server is temporary: callers retry. `name` is what DLNA lists the
/// TV as.
fn start_server(
    directory: &Path,
    token: &str,
    saved: bool,
    surfaces: Surfaces,
    access: &Arc<AccessRequests>,
    name: &str,
    ports: &[u16],
) -> Result<Server, String> {
    let restart = restart_hook(
        directory.to_owned(),
        token.to_owned(),
        surfaces,
        access.clone(),
        name.to_owned(),
    );
    *RESTART.lock().unwrap_or_else(|error| error.into_inner()) = Some(restart.clone());
    let server = Server::start_on(
        directory,
        token,
        ports,
        saved,
        surfaces,
        access,
        name,
        Some(restart),
    )?;
    server.set_burst_allowance(BURST_ALLOWANCE.load(Ordering::SeqCst));
    Ok(server)
}

/// Start with the saved settings, or without them if they keep the engine from
/// starting (say, a BitTorrent port another app holds), so a bad setting never
/// locks the user out of the Settings screen that would fix it. A store still
/// held is not the settings' fault: that error returns as is, for a retry.
fn start_with_fallback(
    directory: &Path,
    token: &str,
    surfaces: Surfaces,
    access: &Arc<AccessRequests>,
    name: &str,
    ports: &[u16],
) -> Result<Server, String> {
    match start_server(directory, token, true, surfaces, access, name, ports) {
        Ok(server) => {
            set_state(State::Idle);
            Ok(server)
        }
        Err(error) if store_in_use(&error) => Err(error),
        Err(error) => {
            tracing::warn!(%error, "engine start: retrying without saved settings");
            let server = start_server(directory, token, false, surfaces, access, name, ports)?;
            set_state(State::Defaults(error));
            Ok(server)
        }
    }
}

/// Restart the server from a plain thread: the console calls this from inside
/// the server's own runtime, which `stop` shuts down. The short delay lets the
/// response reach the client first. Until the new server starts it retries with
/// backoff (the old listener and store can linger briefly), without holding the
/// server lock: first with the saved settings, then without them, on the port
/// the old server had (the app's API client keeps that address), with the same
/// token, surfaces and name (those change only through a fresh `startNative`). It gives up
/// after `RESTART_ATTEMPTS`, reported as `failed` so the app can stop and start
/// the service instead of polling a dead port, or once the service stops.
fn restart_hook(
    directory: PathBuf,
    token: String,
    surfaces: Surfaces,
    access: Arc<AccessRequests>,
    name: String,
) -> Arc<dyn Fn() + Send + Sync> {
    Arc::new(move || {
        let (directory, token, name) = (directory.clone(), token.clone(), name.clone());
        let access = access.clone();
        set_state(State::Restarting);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(500));
            let stops = STOPS.load(Ordering::SeqCst);
            let Some(old) = server().take() else {
                set_state(State::Idle);
                return;
            };
            let port = old.port();
            old.stop();
            let mut delay = Duration::from_millis(250);
            let mut saved_error = String::new();
            let mut saved_failures = 0;
            let mut last = String::new();
            for attempt in 0..RESTART_ATTEMPTS {
                if attempt > 0 {
                    std::thread::sleep(delay);
                    delay = (delay * 2).min(Duration::from_secs(3));
                }
                let mut current = server();
                if STOPS.load(Ordering::SeqCst) != stops || current.is_some() {
                    return;
                }
                // A store still held says nothing about the saved settings.
                let saved = saved_failures < SAVED_ATTEMPTS;
                match start_server(&directory, &token, saved, surfaces, &access, &name, &[port]) {
                    Ok(started) => {
                        *current = Some(started);
                        set_state(if saved {
                            State::Idle
                        } else {
                            State::Defaults(std::mem::take(&mut saved_error))
                        });
                        return;
                    }
                    Err(error) => {
                        tracing::warn!(%error, attempt, saved, "engine restart: retrying");
                        if saved && !store_in_use(&error) {
                            saved_failures += 1;
                            saved_error.clone_from(&error);
                        }
                        last = error;
                    }
                }
            }
            tracing::error!(error = %last, "engine restart: giving up");
            let current = server();
            if STOPS.load(Ordering::SeqCst) == stops && current.is_none() {
                set_state(State::Failed(last));
            }
        });
    })
}

// Java calls this on the service worker. The JNI export names are fixed by the
// corresponding native declarations in SeedpipeService.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
extern "system" fn Java_io_seedpipe_tv_SeedpipeService_startNative<'local>(
    mut unowned: EnvUnowned<'local>,
    _class: JClass<'local>,
    directory: JString<'local>,
    token: JString<'local>,
    preferred_port: jni::sys::jint,
    web_console: jni::sys::jboolean,
    lan_control: jni::sys::jboolean,
    web_apps: jni::sys::jboolean,
    dlna: jni::sys::jboolean,
    dlna_name: JString<'local>,
) -> JString<'local> {
    // The first native call in this process: as near its start as Rust sees.
    crate::host::mark_start();
    crate::logcat::install();
    seedpipe_engine::install_crypto_provider();
    unowned
        .with_env(|env| -> jni::errors::Result<_> {
            let path = directory.try_to_string(env)?;
            let token = token.try_to_string(env)?;
            let name = dlna_name.try_to_string(env)?;
            seedpipe_httpd::recent::keep_in(Path::new(&path));
            seedpipe_httpd::recent::note_event(&format!(
                "engine starting, seedpipe {}",
                seedpipe_types::build::VERSION
            ));
            let mut current = SERVER.lock().unwrap_or_else(|error| error.into_inner());
            let surfaces = Surfaces {
                web_console,
                lan_control,
                web_apps,
                dlna,
            };
            let access = surfaces.access(&token);
            let ports = start_ports(preferred_port);
            BURST_ALLOWANCE.store(0, Ordering::SeqCst);
            let result = match current.as_ref() {
                Some(_) => Err("Seedpipe is already running".to_owned()),
                None => {
                    // The service restarts (new sign-in code, Web console, Control
                    // from network) stop the old server just before this start.
                    let deadline = std::time::Instant::now() + STORE_WAIT;
                    loop {
                        match start_with_fallback(
                            Path::new(&path),
                            &token,
                            surfaces,
                            &access,
                            &name,
                            &ports,
                        ) {
                            Err(error)
                                if store_in_use(&error) && std::time::Instant::now() < deadline =>
                            {
                                tracing::warn!(%error, "engine start: store still open, retrying");
                                std::thread::sleep(Duration::from_millis(200));
                            }
                            result => break result,
                        }
                    }
                }
                .map(|server| {
                    let port = server.port();
                    *current = Some(server);
                    *ACCESS.lock().unwrap_or_else(|error| error.into_inner()) = Some(access);
                    port.to_string()
                }),
            };
            match result {
                Ok(port) => JString::from_str(env, port),
                Err(error) => {
                    env.throw_new(
                        jni::jni_str!("java/lang/IllegalStateException"),
                        jni::strings::JNIString::from(error),
                    )?;
                    Ok(JString::null())
                }
            }
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[allow(unsafe_code)]
#[unsafe(no_mangle)]
extern "system" fn Java_io_seedpipe_tv_SeedpipeService_stopNative<'local>(
    mut unowned: EnvUnowned<'local>,
    _class: JClass<'local>,
) {
    unowned
        .with_env(|_| -> jni::errors::Result<()> {
            STOPS.fetch_add(1, Ordering::SeqCst);
            if let Some(server) = server().take() {
                server.stop();
                seedpipe_httpd::recent::note_stopped();
            }
            set_state(State::Idle);
            Ok(())
        })
        .resolve::<ThrowRuntimeExAndDefault>();
}

/// The surfaces on now, some since the start by an allowed access request: 1 for
/// Web apps, 2 for Control from network, added up; 0 before the first start. The
/// service saves them, so a fresh start keeps them.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
extern "system" fn Java_io_seedpipe_tv_SeedpipeService_openedNative<'local>(
    mut unowned: EnvUnowned<'local>,
    _class: JClass<'local>,
) -> jni::sys::jint {
    unowned
        .with_env(|_| -> jni::errors::Result<jni::sys::jint> {
            let access = ACCESS.lock().unwrap_or_else(|error| error.into_inner());
            Ok(access.as_ref().map_or(0, |access| {
                jni::sys::jint::from(access.web_apps())
                    + 2 * jni::sys::jint::from(access.lan_control())
            }))
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

/// Encode `text` as a QR code: the side length, a colon, then one `1` (dark) or
/// `0` per module in row-major order.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
extern "system" fn Java_io_seedpipe_tv_SeedpipeService_qrNative<'local>(
    mut unowned: EnvUnowned<'local>,
    _class: JClass<'local>,
    text: JString<'local>,
) -> JString<'local> {
    unowned
        .with_env(|env| -> jni::errors::Result<_> {
            let text = text.try_to_string(env)?;
            match qrcodegen::QrCode::encode_text(&text, qrcodegen::QrCodeEcc::Medium) {
                Ok(qr) => {
                    let size = qr.size();
                    let mut modules = format!("{size}:");
                    for y in 0..size {
                        for x in 0..size {
                            modules.push(if qr.get_module(x, y) { '1' } else { '0' });
                        }
                    }
                    JString::from_str(env, modules)
                }
                Err(error) => {
                    env.throw_new(
                        jni::jni_str!("java/lang/IllegalArgumentException"),
                        jni::strings::JNIString::from(error.to_string()),
                    )?;
                    Ok(JString::null())
                }
            }
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

/// The engine settings as JSON (`saved`, `defaults`, `running`), or null when stopped.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
extern "system" fn Java_io_seedpipe_tv_SeedpipeService_settingsNative<'local>(
    mut unowned: EnvUnowned<'local>,
    _class: JClass<'local>,
) -> JString<'local> {
    unowned
        .with_env(|env| -> jni::errors::Result<_> {
            let json = server().as_ref().map(Server::settings_json);
            match json {
                Some(json) => JString::from_str(env, json),
                None => Ok(JString::null()),
            }
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

/// Save engine settings (JSON in the shape of `saved`); throws IllegalArgumentException
/// for values out of range and IllegalStateException when stopped.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
extern "system" fn Java_io_seedpipe_tv_SeedpipeService_saveSettingsNative<'local>(
    mut unowned: EnvUnowned<'local>,
    _class: JClass<'local>,
    json: JString<'local>,
) {
    unowned
        .with_env(|env| -> jni::errors::Result<()> {
            let json = json.try_to_string(env)?;
            let result = match server().as_ref() {
                Some(server) => server.save_settings(&json).map_err(|e| (true, e)),
                None => Err((false, "Seedpipe is stopped".to_owned())),
            };
            if let Err((invalid, error)) = result {
                let class = if invalid {
                    jni::jni_str!("java/lang/IllegalArgumentException")
                } else {
                    jni::jni_str!("java/lang/IllegalStateException")
                };
                env.throw_new(class, jni::strings::JNIString::from(error))?;
            }
            Ok(())
        })
        .resolve::<ThrowRuntimeExAndDefault>();
}

/// Give cache memory back to Android: evict `percent` (0 to 100) of the
/// engine's cache, coldest pieces first, sparing what streams are about to
/// read. Returns the bytes released (0 while stopped). The service calls this
/// from `onTrimMemory`.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
extern "system" fn Java_io_seedpipe_tv_SeedpipeService_trimNative<'local>(
    mut unowned: EnvUnowned<'local>,
    _class: JClass<'local>,
    percent: jni::sys::jint,
) -> jni::sys::jlong {
    unowned
        .with_env(|_| -> jni::errors::Result<jni::sys::jlong> {
            let percent = u32::try_from(percent).unwrap_or(0);
            let freed = server().as_ref().map_or(0, |server| server.trim(percent));
            Ok(i64::try_from(freed).unwrap_or(i64::MAX))
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

/// Let the cache burst grow `bytes` above the configured cache (0: not at all,
/// which shrinks it back at once), as the app decides from the device's memory
/// (`CacheBurst.java`). Kept across in-place restarts; a no-op while stopped
/// apart from that. The burst itself is the setting `cache_burst_mib`.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
extern "system" fn Java_io_seedpipe_tv_SeedpipeService_burstAllowanceNative<'local>(
    mut unowned: EnvUnowned<'local>,
    _class: JClass<'local>,
    bytes: jni::sys::jlong,
) {
    unowned
        .with_env(|_| -> jni::errors::Result<()> {
            let bytes = u64::try_from(bytes).unwrap_or(0);
            BURST_ALLOWANCE.store(bytes, Ordering::SeqCst);
            if let Some(server) = server().as_ref() {
                server.set_burst_allowance(bytes);
            }
            Ok(())
        })
        .resolve::<ThrowRuntimeExAndDefault>();
}

/// Something the app did or was told that a problem report should show (the
/// service started, Android asked for memory): kept with the engine's
/// warnings, for this run and, in the app's files, the next.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
extern "system" fn Java_io_seedpipe_tv_SeedpipeService_noteNative<'local>(
    mut unowned: EnvUnowned<'local>,
    _class: JClass<'local>,
    text: JString<'local>,
) {
    unowned
        .with_env(|env| -> jni::errors::Result<()> {
            seedpipe_httpd::recent::note_event(&text.try_to_string(env)?);
            Ok(())
        })
        .resolve::<ThrowRuntimeExAndDefault>();
}

/// This run's and the previous run's warnings and notes as text, for
/// Settings > About > Recent stops; empty parts are left out.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
extern "system" fn Java_io_seedpipe_tv_SeedpipeService_recentNative<'local>(
    mut unowned: EnvUnowned<'local>,
    _class: JClass<'local>,
) -> JString<'local> {
    unowned
        .with_env(|env| -> jni::errors::Result<_> {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |since| since.as_secs());
            let mut text = String::new();
            for (title, lines) in [
                ("This run", seedpipe_httpd::recent::this_run(now)),
                ("Previous run", seedpipe_httpd::recent::previous_run(now)),
            ] {
                if !lines.is_empty() {
                    text.push_str(&format!("{title}:\n{lines}\n\n"));
                }
            }
            JString::from_str(env, text.trim_end())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

/// What the app knows about its own earlier stops (`Stops.java`: since when
/// it runs, why Android ended it before), for the web console's About.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
extern "system" fn Java_io_seedpipe_tv_SeedpipeService_stopsNative<'local>(
    mut unowned: EnvUnowned<'local>,
    _class: JClass<'local>,
    text: JString<'local>,
) {
    unowned
        .with_env(|env| -> jni::errors::Result<()> {
            seedpipe_httpd::recent::set_host_stops(&text.try_to_string(env)?);
            Ok(())
        })
        .resolve::<ThrowRuntimeExAndDefault>();
}

/// Restart the engine so saved settings apply. Returns at once; the engine is
/// back within a few seconds on the same port.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
extern "system" fn Java_io_seedpipe_tv_SeedpipeService_restartNative<'local>(
    mut unowned: EnvUnowned<'local>,
    _class: JClass<'local>,
) {
    unowned
        .with_env(|_| -> jni::errors::Result<()> {
            if let Some(restart) = RESTART
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .clone()
            {
                restart();
            }
            Ok(())
        })
        .resolve::<ThrowRuntimeExAndDefault>();
}

/// How the last start or restart went, as JSON: `state` is `idle`, `restarting`,
/// `defaults` (running without the saved settings, which failed with `error`) or
/// `failed` (the restart gave up with `error`; the engine is not running).
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
extern "system" fn Java_io_seedpipe_tv_SeedpipeService_restartStateNative<'local>(
    mut unowned: EnvUnowned<'local>,
    _class: JClass<'local>,
) -> JString<'local> {
    unowned
        .with_env(|env| -> jni::errors::Result<_> {
            let json = STATE
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .json();
            JString::from_str(env, json)
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

/// This build: the version with the commit and date when the build recorded
/// them, such as "0.1.0 (3f2a9c1d0b7e 2027-01-15)". Works while stopped.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
extern "system" fn Java_io_seedpipe_tv_SeedpipeService_versionNative<'local>(
    mut unowned: EnvUnowned<'local>,
    _class: JClass<'local>,
) -> JString<'local> {
    unowned
        .with_env(|env| -> jni::errors::Result<_> {
            JString::from_str(env, seedpipe_types::build::describe())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}
