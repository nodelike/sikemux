use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
pub struct PullRequestUrlParams {
    pub repo: String,
}

/// Each `git.*` method with what it answers and its parameters by the names clients send them
/// under, the first of them the repository it works in.
macro_rules! methods {
    ($($name:literal $marker:ident -> $answer:ty { $($arg:ident: $ty:ty),* $(,)? }),* $(,)?) => {
        /// The methods as a client in Rust calls them: each struct is what the method takes.
        pub mod call {
            use serde::{Deserialize, Serialize};
            use sikemux_git::{blame, revisions, status, worktree};

            $(
                #[derive(Clone, Serialize, Deserialize)]
                #[serde(rename_all = "camelCase")]
                pub struct $marker { $(pub $arg: $ty),* }

                impl crate::Call for $marker {
                    const METHOD: &'static str = $name;
                    type Params = $marker;
                    type Answer = $answer;
                }
            )*
        }
    };
}

methods!(
    "git.status" Status -> status::GitStatus { repo: String },
    "git.discoverRepos" DiscoverRepos -> Vec<status::DiscoveredRepo> { root: String },
    "git.projectRepo" ProjectRepo -> status::ProjectRepo { project: String },
    "git.diff" Diff -> String { repo: String, path: String, staged: bool },
    "git.worktrees" Worktrees -> Vec<worktree::GitWorktree> { repo: String },
    "git.worktreeRemove" WorktreeRemove -> worktree::GitWorktree { repo: String, path: String, force: bool },
    "git.fileAt" FileAt -> String { repo: String, rev: String, path: String },
    "git.fileDiff" FileDiff -> Vec<sikemux_git::diff::DiffRow> { repo: String, path: String, base_rev: String, head_rev: Option<String>, full: bool },
    "git.commitFiles" CommitFiles -> Vec<String> { repo: String, rev: String },
    "git.compare" Compare -> revisions::GitCompare { repo: String, base: String, head: String },
    "git.blame" Blame -> blame::GitBlame { repo: String, path: String, contents: Option<String> },
    "git.push" Push -> String { repo: String },
    "git.pull" Pull -> String { repo: String },
    "git.fetch" Fetch -> String { repo: String, remote: Option<String> },
);
