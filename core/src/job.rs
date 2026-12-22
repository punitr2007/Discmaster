use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::time::Instant;

use serde::Serialize;

use crate::{Error, Result};

/// Progress stream shared by the CLI (`--json` prints one per line) and the GUI.
/// `Percent` is relative to the current `Stage`; `idx` is 1-based.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum ProgressEvent {
    Stage { name: String, idx: usize, total: usize },
    Percent { pct: f32, eta_secs: Option<u64> },
    Log { line: String },
    Done { outputs: Vec<PathBuf> },
    Failed { error: String },
}

/// Handle passed to every long operation: progress sink plus cancel flag.
#[derive(Clone)]
pub struct Job {
    tx: Sender<ProgressEvent>,
    cancel: Arc<AtomicBool>,
}

impl Job {
    pub fn new(tx: Sender<ProgressEvent>, cancel: Arc<AtomicBool>) -> Self {
        Self { tx, cancel }
    }

    fn send(&self, ev: ProgressEvent) {
        // A closed receiver means the front end is gone; there is no one left to tell.
        let _ = self.tx.send(ev);
    }

    pub fn log(&self, line: impl Into<String>) {
        self.send(ProgressEvent::Log { line: line.into() });
    }

    pub fn stage(&self, name: impl Into<String>, idx: usize, total: usize) {
        self.send(ProgressEvent::Stage { name: name.into(), idx, total });
    }

    pub fn percent(&self, pct: f32, eta_secs: Option<u64>) {
        if pct.is_finite() {
            self.send(ProgressEvent::Percent { pct: pct.clamp(0.0, 100.0), eta_secs });
        }
    }

    /// [`Job::percent`] with a time estimate from the pace since `t0`.
    pub(crate) fn percent_since(&self, pct: f64, t0: Instant) {
        let elapsed = t0.elapsed().as_secs_f64();
        // The first seconds (disc spin-up, encoder start) say little about the pace.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let eta = (elapsed >= 2.0 && pct > 0.0).then(|| (elapsed * (100.0 - pct.min(100.0)) / pct) as u64);
        #[allow(clippy::cast_possible_truncation)]
        self.percent(pct as f32, eta);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    /// `Err(Cancelled)` once the user asked to stop.
    pub fn check(&self) -> Result<()> {
        if self.is_cancelled() { Err(Error::Cancelled) } else { Ok(()) }
    }

    /// Process every item even if some fail (one bad track must not lose the rest of a disc).
    /// Failures are logged as `[WARNING]`; it is an error only if nothing succeeded.
    pub(crate) fn each<T>(&self, items: &[T], mut f: impl FnMut(usize, &T) -> Result<PathBuf>) -> Result<Vec<PathBuf>> {
        let mut outputs = Vec::new();
        let mut last_err = None;
        for (i, item) in items.iter().enumerate() {
            self.check()?;
            match f(i, item) {
                Ok(p) => outputs.push(p),
                Err(Error::Cancelled) => return Err(Error::Cancelled),
                Err(e) => {
                    self.log(format!("[WARNING] Item {} of {} failed: {e}", i + 1, items.len()));
                    last_err = Some(e);
                }
            }
        }
        match last_err {
            Some(e) if outputs.is_empty() => Err(e),
            _ => Ok(outputs),
        }
    }

    /// Report the final outcome of an operation.
    pub fn finish(&self, result: &Result<Vec<PathBuf>>) {
        self.send(match result {
            Ok(outputs) => ProgressEvent::Done { outputs: outputs.clone() },
            Err(e) => ProgressEvent::Failed { error: e.to_string() },
        });
    }
}

/// Refuse to write over a source file: ffmpeg would fail, and [`Cleanup`] would then delete the source.
pub(crate) fn refuse_overwrite<P: AsRef<Path>>(output: &Path, inputs: &[P]) -> Result<()> {
    let Ok(out) = output.canonicalize() else { return Ok(()) }; // does not exist yet
    if inputs.iter().any(|i| i.as_ref().canonicalize().is_ok_and(|i| i == out)) {
        return Err(Error::Parse(format!("Output {} is also an input. Choose another name or folder.", output.display())));
    }
    Ok(())
}

/// Deletes the listed files when dropped, unless [`Cleanup::keep`] was called.
/// Partial outputs and temp files never survive a cancel, an error or a panic.
#[derive(Default)]
pub struct Cleanup(Vec<PathBuf>);

impl Cleanup {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&mut self, path: impl Into<PathBuf>) {
        self.0.push(path.into());
    }

    /// Keep the files: the operation finished.
    pub fn keep(mut self) {
        self.0.clear();
    }
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        for p in &self.0 {
            let _ = std::fs::remove_file(p);
        }
    }
}

#[cfg(test)]
pub(crate) fn test_job() -> (Job, std::sync::mpsc::Receiver<ProgressEvent>) {
    let (tx, rx) = std::sync::mpsc::channel();
    (Job::new(tx, Arc::default()), rx)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_is_clamped_and_never_nan() {
        panic!("gate test: this pull request must not be mergeable");
        let (job, rx) = test_job();
        job.percent(f32::NAN, None);
        job.percent(150.0, None);
        job.percent(-3.0, Some(1));
        let got: Vec<_> = rx.try_iter().collect();
        assert_eq!(
            got,
            vec![
                ProgressEvent::Percent { pct: 100.0, eta_secs: None },
                ProgressEvent::Percent { pct: 0.0, eta_secs: Some(1) },
            ]
        );
    }

    #[test]
    fn each_skips_failures_but_reports_total_failure() {
        let (job, _rx) = test_job();
        let bad = || Error::Parse("bad".into());
        let r = job.each(&[1, 2, 3], |_, n| if *n == 2 { Err(bad()) } else { Ok(n.to_string().into()) });
        assert_eq!(r.unwrap().len(), 2);
        assert!(job.each(&[1], |_, _| Err(bad())).is_err());
        assert!(matches!(job.each(&[1, 2], |_, _| Err(Error::Cancelled)), Err(Error::Cancelled)));
    }

    #[test]
    fn cleanup_removes_unless_kept() {
        let dir = std::env::temp_dir().join(format!("dm-cleanup-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b) = (dir.join("a"), dir.join("b"));
        std::fs::write(&a, b"x").unwrap();
        std::fs::write(&b, b"x").unwrap();
        {
            let mut c = Cleanup::new();
            c.add(&a);
        }
        let mut c = Cleanup::new();
        c.add(&b);
        c.keep();
        assert!(!a.exists() && b.exists());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
