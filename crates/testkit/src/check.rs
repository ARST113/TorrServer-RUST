//! Assertion helpers for scenario tests that keep two kinds of failure apart:
//!
//! - **correctness** (`require`, `clean`): contract or invariant breaks, wrong bytes,
//!   memory over the cap. Always fatal.
//! - **target** (`target`, `golden`): the speed and waste goals of DESIGN §12/§13.3.
//!   Fatal by default; with `SEEDPIPE_SIM_TARGETS=warn` they are printed and the test
//!   passes, which is useful while the scheduler is being tuned.

use std::path::Path;

use crate::golden;
use crate::report::SimReport;

pub struct Checks {
    name: String,
    hard: Vec<String>,
    targets: Vec<String>,
    notes: Vec<String>,
}

pub fn targets_warn_only() -> bool {
    std::env::var("SEEDPIPE_SIM_TARGETS").is_ok_and(|v| v == "warn")
}

impl Checks {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_string(),
            hard: Vec::new(),
            targets: Vec::new(),
            notes: Vec::new(),
        }
    }

    /// All correctness failures of a report.
    pub fn clean(&mut self, rep: &SimReport) {
        for f in rep.correctness_failures() {
            self.hard.push(format!("[seed {}] {f}", rep.seed));
        }
    }

    pub fn require(&mut self, ok: bool, msg: impl Into<String>) {
        if !ok {
            self.hard.push(msg.into());
        }
    }

    /// A DESIGN target. `msg` should state the measured value and the goal.
    pub fn target(&mut self, ok: bool, msg: impl Into<String>) {
        if !ok {
            self.targets.push(msg.into());
        }
    }

    pub fn note(&mut self, msg: impl Into<String>) {
        self.notes.push(msg.into());
    }

    /// Regression check against a golden file (10% by default in DESIGN §13.3).
    pub fn golden(&mut self, path: &Path, metrics: &[(String, f64)], tolerance: f64) {
        match golden::check(path, metrics, tolerance) {
            Ok(o) => {
                for r in o.regressions {
                    self.targets
                        .push(format!("golden regression {r} ({})", path.display()));
                }
                if !o.missing.is_empty() {
                    self.note(format!(
                        "no golden value for {} in {} (run with SEEDPIPE_SIM_BLESS=1 to record)",
                        o.missing.join(", "),
                        path.display()
                    ));
                }
                for i in o.improvements {
                    self.note(format!("improved {i}; consider SEEDPIPE_SIM_BLESS=1"));
                }
            }
            Err(e) => self.hard.push(format!("golden file: {e}")),
        }
    }

    /// Print everything and panic if a check failed.
    pub fn finish(self) {
        for n in &self.notes {
            eprintln!("[{}] note: {n}", self.name);
        }
        for t in &self.targets {
            eprintln!("[{}] TARGET MISS: {t}", self.name);
        }
        for h in &self.hard {
            eprintln!("[{}] CORRECTNESS FAILURE: {h}", self.name);
        }
        let warn = targets_warn_only();
        if !self.hard.is_empty() || (!warn && !self.targets.is_empty()) {
            panic!(
                "{}: {} correctness failure(s), {} target miss(es){}",
                self.name,
                self.hard.len(),
                self.targets.len(),
                if warn {
                    ""
                } else {
                    " (SEEDPIPE_SIM_TARGETS=warn to report targets without failing)"
                }
            );
        }
    }
}

/// With `SEEDPIPE_SIM_JSON_DIR` set, write the report there as `<scenario>-<seed>.json`
/// (CI artifacts, bench history).
pub fn dump_json(rep: &SimReport) {
    let Ok(dir) = std::env::var("SEEDPIPE_SIM_JSON_DIR") else {
        return;
    };
    let dir = std::path::PathBuf::from(dir);
    let path = dir.join(format!("{}-{}.json", rep.scenario, rep.seed));
    if let Err(e) = std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(&path, rep.to_json()))
    {
        eprintln!("cannot write {}: {e}", path.display());
    }
}

/// Seed for preset scenario tests: `SEEDPIPE_SIM_SEED`, default 1. Golden values
/// only apply to the default seed.
pub fn scenario_seed() -> (u64, bool) {
    match std::env::var("SEEDPIPE_SIM_SEED")
        .ok()
        .and_then(|v| v.parse().ok())
    {
        Some(s) => (s, s == 1),
        None => (1, true),
    }
}

/// `SEEDPIPE_SIM_NO_SEEK_FIXES=1` is set: `apply_env` turns the seek switches off.
pub fn seek_fixes_off_by_env() -> bool {
    std::env::var("SEEDPIPE_SIM_NO_SEEK_FIXES").is_ok_and(|v| !v.is_empty() && v != "0")
}

/// Environment overrides for scenario tests. `SEEDPIPE_SIM_LENIENT=1` keeps running
/// after a violation (all violations are still reported and still fail the test),
/// so the rest of the metrics can be inspected. `SEEDPIPE_SIM_NO_SEEK_FIXES=1`
/// runs with the seek switches off (`scenarios::without_seek_fixes`), to
/// compare against the scheduler before the seek fixes.
pub fn apply_env(mut scn: crate::Scenario) -> crate::Scenario {
    if seek_fixes_off_by_env() {
        scn = crate::scenarios::without_seek_fixes(scn);
    }
    if std::env::var("SEEDPIPE_SIM_LENIENT").is_ok_and(|v| !v.is_empty() && v != "0") {
        scn.limits.strict = false;
    }
    scn
}
