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
    /// it is built alone. `profile` replaces the one the Solution names. `seen` is called with
    /// `None` when a project's turn comes, and with the outcome after each one, also for those
    /// that were skipped and had no turn.
    ///
    /// A project that can't be used counts as failed. `job` hears of all the builds, so its phases
    /// start again with every project.
    pub fn build_all(&self, profile: Option<&str>, job: &dyn Job, seen: &mut dyn FnMut(&Item, Option<&Outcome>)) -> Vec<(Item, Outcome)> {
        let settings = &self.solution().build_all;
        let profile = profile.unwrap_or(&settings.profile);
        let mut stopped = false;
        let mut out = Vec::new();
        for item in self.solution().to_build() {
            let outcome = if stopped {
                Outcome::Skipped
            } else {
                seen(item, None);
                match self.build_one(item, profile, job) {
                    Ok(b) => Outcome::Built(Box::new(b)),
                    Err(e) => {
                        stopped = settings.on_error == OnError::Stop || matches!(e, Error::Cancelled(_));
                        Outcome::Failed(e)
                    }
                }
            };
            seen(item, Some(&outcome));
            out.push((item.clone(), outcome));
        }
        out
    }

    fn build_one(&self, item: &Item, profile: &str, job: &dyn Job) -> Result<Built> {
        job::check(job)?;
        let path = self.manifest_path(item);
        match self.state(item) {
            State::Available(_) => build(&path, &BuildOptions { profile: Some(profile.into()), out: None, check: false, ..Default::default() }, job),
            State::Missing => Err(Error::NotAProject(path, "there is no such file".into())),
            State::Other(id) => Err(Error::NotAProject(path, format!("it is project {id}, not {}", item.id))),
            State::Library(_) | State::UnknownKind => Err(Error::Invalid(format!("this version can't build a project of the kind {:?}", item.kind))),
            State::Unusable(e) => Err(e),
        }
    }
}
