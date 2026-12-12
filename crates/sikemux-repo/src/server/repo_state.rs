//! What the core keeps of repositories: edits, checks, the person's calls and the code host, and how the rest reads it.

use super::{
    attention, checkpoints, checks, codehost, collisions, desktop_holds, edits, landing,
    person_calls, Core,
};

pub struct RepoFields {
    pub repo_above: super::repo_above::RepoAbove,
    /// The plugins the binary that runs the core provides, none in tests.
    pub plugins: Option<super::plugged::Provided>,
    pub desktop_holds: desktop_holds::DesktopHolds,
    /// The decisions put to the person.
    pub person_calls: person_calls::PersonCalls,
    pub attention: attention::AttentionKernel,
    pub landing: landing::Histories,
    pub land_queue: edits::queue::LandQueue,
    /// The code-host lists clients look at, kept and read again while they do.
    pub code_host_lists: codehost::Lists,
    pub ci: codehost::ci::Ci,
    pub edits: edits::Edits,
    pub checkpoints: checkpoints::Checkpoints,
    pub collisions: collisions::Collisions,
    pub checks: checks::ProjectChecks,
    pub ports: super::ports::Ports,
    pub build_outputs: super::worktree::build_output::BuildOutputs,
}

pub trait RepoParts {
    fn repo_above(&self) -> &super::repo_above::RepoAbove;
    fn plugins(&self) -> Option<super::plugged::Provided>;
    fn desktop_holds(&self) -> &desktop_holds::DesktopHolds;
    fn person_calls(&self) -> &person_calls::PersonCalls;
    fn attention(&self) -> &attention::AttentionKernel;
    fn landing(&self) -> &landing::Histories;
    fn land_queue(&self) -> &edits::queue::LandQueue;
    fn code_host_lists(&self) -> &codehost::Lists;
    fn ci(&self) -> &codehost::ci::Ci;
    fn edits(&self) -> &edits::Edits;
    fn checkpoints(&self) -> &checkpoints::Checkpoints;
    fn collisions(&self) -> &collisions::Collisions;
    fn checks(&self) -> &checks::ProjectChecks;
    fn ports(&self) -> &super::ports::Ports;
    fn build_outputs(&self) -> &super::worktree::build_output::BuildOutputs;
}

impl RepoParts for Core {
    fn plugins(&self) -> Option<super::plugged::Provided> {
        self.kept::<RepoFields>().plugins
    }

    fn repo_above(&self) -> &super::repo_above::RepoAbove {
        &self.kept::<RepoFields>().repo_above
    }

    fn desktop_holds(&self) -> &desktop_holds::DesktopHolds {
        &self.kept::<RepoFields>().desktop_holds
    }

    fn person_calls(&self) -> &person_calls::PersonCalls {
        &self.kept::<RepoFields>().person_calls
    }

    fn attention(&self) -> &attention::AttentionKernel {
        &self.kept::<RepoFields>().attention
    }

    fn landing(&self) -> &landing::Histories {
        &self.kept::<RepoFields>().landing
    }

    fn land_queue(&self) -> &edits::queue::LandQueue {
        &self.kept::<RepoFields>().land_queue
    }

    fn code_host_lists(&self) -> &codehost::Lists {
        &self.kept::<RepoFields>().code_host_lists
    }

    fn ci(&self) -> &codehost::ci::Ci {
        &self.kept::<RepoFields>().ci
    }

    fn edits(&self) -> &edits::Edits {
        &self.kept::<RepoFields>().edits
    }

    fn checkpoints(&self) -> &checkpoints::Checkpoints {
        &self.kept::<RepoFields>().checkpoints
    }

    fn collisions(&self) -> &collisions::Collisions {
        &self.kept::<RepoFields>().collisions
    }

    fn checks(&self) -> &checks::ProjectChecks {
        &self.kept::<RepoFields>().checks
    }

    fn ports(&self) -> &super::ports::Ports {
        &self.kept::<RepoFields>().ports
    }

    fn build_outputs(&self) -> &super::worktree::build_output::BuildOutputs {
        &self.kept::<RepoFields>().build_outputs
    }
}
