//! What may run at the same time. Scanning, analysing and correcting a track only add to the library,
//! and copying tracks out only reads it; these run side by side. Everything that moves files or writes
//! a stick runs alone. The master folder stays locked for as long as anything writes into the library.

use std::{
    collections::VecDeque,
    sync::atomic::Ordering,
    thread,
    time::{Duration, Instant},
};

use anyhow::bail;
use dj_organizer_core::Library;
use dj_organizer_dedupe::Session;
use serde_json::Value;

use crate::{App, library::Request, locked};

/// How a job may be interrupted.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Stop {
    /// The user can cancel it.
    Cancel,
    /// Runs to the end; closing the window is settled at the next start.
    No,
    /// Runs to the end and the window stays open.
    KeepWindow,
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Kind {
    Alone,
    Scan,
    Analysis,
    /// A correction by hand.
    Edit,
    /// Tracks copied into a folder for another program.
    Copy,
}

struct Running {
    id: u64,
    kind: Kind,
    name: &'static str,
    stop: Stop,
}

#[derive(Default)]
pub(crate) struct Jobs {
    running: Vec<Running>,
    /// The lock on the master folder, shared by the jobs that run side by side.
    lock: Option<Session>,
    /// Analyses asked for while one was running.
    waiting: VecDeque<Request>,
    serial: u64,
}

impl Jobs {
    fn add(&mut self, kind: Kind, name: &'static str, stop: Stop) -> u64 {
        self.serial += 1;
        self.running.push(Running {
            id: self.serial,
            kind,
            name,
            stop,
        });
        self.serial
    }

    fn end(&mut self, id: u64) {
        let analysis = self
            .running
            .iter()
            .any(|r| r.id == id && r.kind == Kind::Analysis);
        if analysis {
            self.waiting.clear();
        }
        self.running.retain(|r| r.id != id);
        if self.running.is_empty() {
            self.lock = None;
        }
    }

    fn has(&self, kind: Kind) -> Option<&'static str> {
        self.running.iter().find(|r| r.kind == kind).map(|r| r.name)
    }
}

fn busy(name: &str) -> anyhow::Result<()> {
    bail!("{name} is still running. Wait for it to end.")
}

/// Held while a job runs.
pub(crate) struct Job<'a> {
    app: &'a App,
    id: u64,
}

impl Drop for Job<'_> {
    fn drop(&mut self) {
        locked(&self.app.jobs).end(self.id);
    }
}

impl App {
    /// A job that runs alone.
    pub(crate) fn job(&self, name: &'static str, stop: Stop) -> anyhow::Result<Job<'_>> {
        let mut jobs = locked(&self.jobs);
        if let Some(running) = jobs.running.first() {
            busy(running.name)?;
        }
        self.cancel.store(false, Ordering::SeqCst);
        let id = jobs.add(Kind::Alone, name, stop);
        Ok(Job { app: self, id })
    }

    fn join(
        &self,
        jobs: &mut Jobs,
        kind: Kind,
        name: &'static str,
        stop: Stop,
    ) -> anyhow::Result<Job<'_>> {
        if let Some(running) = jobs.has(Kind::Alone) {
            busy(running)?;
        }
        if jobs.lock.is_none() {
            jobs.lock = Some(self.session()?);
        }
        let id = jobs.add(kind, name, stop);
        Ok(Job { app: self, id })
    }

    /// One scan at a time, beside an analysis.
    pub(crate) fn scan_job(&self) -> anyhow::Result<Job<'_>> {
        let mut jobs = locked(&self.jobs);
        if let Some(running) = jobs.has(Kind::Scan) {
            busy(running)?;
        }
        self.cancel.store(false, Ordering::SeqCst);
        self.join(&mut jobs, Kind::Scan, "Scanning", Stop::Cancel)
    }

    /// One copy at a time, beside a scan and an analysis. The window stays open: half a folder
    /// would be left behind otherwise.
    pub(crate) fn copy_job(&self) -> anyhow::Result<Job<'_>> {
        let mut jobs = locked(&self.jobs);
        if let Some(running) = jobs.has(Kind::Copy) {
            busy(running)?;
        }
        self.stop_copy.store(false, Ordering::SeqCst);
        self.join(&mut jobs, Kind::Copy, "Copying files", Stop::KeepWindow)
    }

    pub(crate) fn edit_job(&self) -> anyhow::Result<Job<'_>> {
        self.join(&mut locked(&self.jobs), Kind::Edit, "Saving", Stop::No)
    }

    /// The analysis writes all the time: what the user saves goes first, or it could wait in vain.
    pub(crate) fn let_edits_first(&self) {
        let start = Instant::now();
        while locked(&self.jobs).has(Kind::Edit).is_some()
            && start.elapsed() < Duration::from_secs(10)
        {
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// Starts an analysis, or puts the request in the queue of the running one and gives how many
    /// wait there.
    pub(crate) fn analysis_job(
        &self,
        request: Request,
    ) -> anyhow::Result<Result<(Job<'_>, Request), usize>> {
        let mut jobs = locked(&self.jobs);
        if jobs.has(Kind::Analysis).is_some() {
            jobs.waiting.push_back(request);
            return Ok(Err(jobs.waiting.len()));
        }
        self.stop_analysis.store(false, Ordering::SeqCst);
        let job = self.join(&mut jobs, Kind::Analysis, "Analysing", Stop::Cancel)?;
        Ok(Ok((job, request)))
    }

    /// The next request of the queue. `None` also ends the analysis, in the same step, so that no
    /// request can be left behind.
    pub(crate) fn next_request(&self, job: &Job) -> Option<Request> {
        let mut jobs = locked(&self.jobs);
        let next = jobs.waiting.pop_front();
        match next {
            // Cancel emptied the queue, so this one was asked for afterwards.
            Some(_) => self.stop_analysis.store(false, Ordering::SeqCst),
            None => jobs.end(job.id),
        }
        next
    }

    pub(crate) fn waiting(&self) -> usize {
        locked(&self.jobs).waiting.len()
    }

    /// The library for a job that runs beside others; the lock is already held.
    pub(crate) fn job_library(&self) -> anyhow::Result<Library> {
        let lib = Library::open(&self.layout().database())?;
        // Another job of this program may be writing.
        lib.conn().busy_timeout(Duration::from_secs(30))?;
        Ok(lib)
    }

    /// `what`: "scan", "analyze", "files", or nothing for all.
    pub(crate) fn cancel_job(&self, what: Option<&str>) -> Value {
        let mut jobs = locked(&self.jobs);
        if matches!(what, None | Some("scan"))
            && jobs
                .running
                .iter()
                .any(|r| r.kind != Kind::Analysis && r.stop == Stop::Cancel)
        {
            self.cancel.store(true, Ordering::SeqCst);
        }
        if matches!(what, None | Some("files")) {
            self.stop_copy.store(true, Ordering::SeqCst);
        }
        if matches!(what, None | Some("analyze")) {
            self.stop_analysis.store(true, Ordering::SeqCst);
            jobs.waiting.clear();
        }
        Value::Null
    }

    pub fn keeps_window_open(&self) -> bool {
        locked(&self.jobs)
            .running
            .iter()
            .any(|r| r.stop == Stop::KeepWindow)
    }

    pub(crate) fn job_name(&self) -> Option<&'static str> {
        locked(&self.jobs).running.first().map(|r| r.name)
    }
}
