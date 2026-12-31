//! Progress and cancellation for long jobs: building, converting, merging, packing resources.
//!
//! The code doing the work calls a [`Job`] given by the caller: it reports how far it is and
//! asks whether to stop. A cancelled job fails with [`Cancelled`], which the caller tells from
//! other errors with `err.is::<Cancelled>()`, and leaves the files it was going to replace alone.

use std::fmt;

/// What a job is doing. Phases come in this order; a job skips those it doesn't need.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Phase {
    /// Reading and preparing the source, in records.
    Read,
    /// Resolving redirects, sorting entries and building the key index.
    Keys,
    /// Checking entries in JSON and their views, in entries.
    Check,
    /// Indexing text, in entries.
    FullText,
    /// Training the zstd dictionary. This step can't be interrupted.
    Train,
    /// Compressing entries, in blocks.
    Compress,
    /// Writing the `.odix` file, in sections, or a project's database, in entries.
    Write,
    /// Packing the resource ZIP, in files; how many there are isn't known.
    Resources,
    /// Checking the result against the source, in records.
    Verify,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress {
    pub phase: Phase,
    /// Units done in this phase, from 0.
    pub done: u64,
    /// Units in this phase, when known.
    pub total: Option<u64>,
}

/// The caller's side of a job. Both methods may be called from any thread and should return
/// quickly: `is_cancelled` is called for every record, block and file.
pub trait Job: Sync {
    fn is_cancelled(&self) -> bool {
        false
    }
    /// Called when a phase starts and at most a few hundred times while its total is known.
    fn progress(&self, _p: Progress) {}
}

/// A job nobody watches or cancels.
pub struct NoJob;

impl Job for NoJob {}

/// The error of a cancelled job.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cancelled;

impl fmt::Display for Cancelled {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("cancelled")
    }
}

impl std::error::Error for Cancelled {}

/// Fails with [`Cancelled`] once the job is cancelled.
pub fn check(job: &dyn Job) -> Result<(), Cancelled> {
    if job.is_cancelled() {
        Err(Cancelled)
    } else {
        Ok(())
    }
}

/// Starts a phase that isn't counted.
pub fn begin(job: &dyn Job, phase: Phase) -> Result<(), Cancelled> {
    Meter::new(job, phase, None).map(|_| ())
}

/// Counts a phase's units, reporting now and then and checking for cancellation every time.
pub struct Meter<'a> {
    job: &'a dyn Job,
    phase: Phase,
    total: Option<u64>,
    done: u64,
    reported: u64,
    step: u64,
}

impl<'a> Meter<'a> {
    pub fn new(job: &'a dyn Job, phase: Phase, total: Option<u64>) -> Result<Meter<'a>, Cancelled> {
        check(job)?;
        job.progress(Progress { phase, done: 0, total });
        Ok(Meter { job, phase, total, done: 0, reported: 0, step: total.map_or(256, |t| (t / 200).max(1)) })
    }

    pub fn add(&mut self, n: u64) -> Result<(), Cancelled> {
        check(self.job)?;
        self.done += n;
        if self.done - self.reported >= self.step {
            self.report();
        }
        Ok(())
    }

    /// Reports the last units, if [`Meter::add`] hasn't.
    pub fn finish(mut self) {
        if self.done > self.reported {
            self.report();
        }
    }

    fn report(&mut self) {
        self.reported = self.done;
        self.job.progress(Progress { phase: self.phase, done: self.done, total: self.total });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Mutex;

    #[derive(Default)]
    struct Log {
        seen: Mutex<Vec<Progress>>,
        checks: AtomicU64,
        cancel_after: Option<u64>,
    }

    impl Job for Log {
        fn is_cancelled(&self) -> bool {
            let n = self.checks.fetch_add(1, Ordering::Relaxed);
            self.cancel_after.is_some_and(|c| n >= c)
        }
        fn progress(&self, p: Progress) {
            self.seen.lock().unwrap().push(p);
        }
    }

    #[test]
    fn meter_reports_sparsely_and_ends_at_the_total() {
        let log = Log::default();
        let mut m = Meter::new(&log, Phase::Read, Some(100_001)).unwrap();
        for _ in 0..100_001 {
            m.add(1).unwrap();
        }
        m.finish();
        let seen = log.seen.into_inner().unwrap();
        assert!(seen.len() <= 203, "{} reports", seen.len());
        assert_eq!((seen[0].done, seen.last().unwrap().done), (0, 100_001));
        assert!(seen.windows(2).all(|w| w[0].done < w[1].done));
    }

    #[test]
    fn meter_stops_when_cancelled() {
        let log = Log { cancel_after: Some(3), ..Default::default() };
        let mut m = Meter::new(&log, Phase::Read, Some(10)).unwrap();
        assert_eq!((m.add(1), m.add(1), m.add(1)), (Ok(()), Ok(()), Err(Cancelled)));
        // Still recognized once context has been added to it.
        let e = anyhow::Error::from(Cancelled).context("building the ODIX file").context("merging");
        assert!(e.is::<Cancelled>());
    }
}
