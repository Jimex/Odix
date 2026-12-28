//! Building all projects of a Solution.

use odix_project::build::{build, BuildOptions, Built};
use odix_project::{Error, Result};
use odix_tools::job::{self, Job};

use crate::solution::{Item, OnError};
use crate::workspace::{State, Workspace};

/// What became of a project in [`Workspace::build_all`].
pub enum Outcome {
    Built(Box<Built>),
    Failed(Error),
    /// Not tried, because an earlier one failed or the job was cancelled.
    Skipped,
}

impl Workspace {
    /// Builds the projects marked for it one after another, in the list's order, each exactly as
    /// it is built alone. `done` is called after each one, also for those that were skipped.
    ///
    /// A project that can't be used counts as failed. `job` hears of all the builds, so its phases
    /// start again with every project.
    pub fn build_all(&self, job: &dyn Job, done: &mut dyn FnMut(&Item, &Outcome)) -> Vec<(Item, Outcome)> {
        let settings = &self.solution().build_all;
        let mut stopped = false;
        let mut out = Vec::new();
        for item in self.solution().projects.iter().filter(|p| p.build_all) {
            let outcome = if stopped {
                Outcome::Skipped
            } else {
                match self.build_one(item, &settings.profile, job) {
                    Ok(b) => Outcome::Built(Box::new(b)),
                    Err(e) => {
                        stopped = settings.on_error == OnError::Stop || matches!(e, Error::Cancelled(_));
                        Outcome::Failed(e)
                    }
                }
            };
            done(item, &outcome);
            out.push((item.clone(), outcome));
        }
        out
    }

    fn build_one(&self, item: &Item, profile: &str, job: &dyn Job) -> Result<Built> {
        job::check(job)?;
        let path = self.manifest_path(item);
        match self.state(item) {
            State::Available(_) => build(&path, &BuildOptions { profile: Some(profile.into()), out: None }, job),
            State::Missing => Err(Error::NotAProject(path, "there is no such file".into())),
            State::Other(id) => Err(Error::NotAProject(path, format!("it is project {id}, not {}", item.id))),
            State::UnknownKind => Err(Error::Invalid(format!("this version can't build a project of the kind {:?}", item.kind))),
            State::Unusable(e) => Err(e),
        }
    }
}
