//! A slice of a goal as the core judges it: one promise, the gates it passes
//! on its way to done, and the evidence the core collected itself on the way.
//! A slice is a board card under its goal's card; what kind of work it is is
//! never kept, only what is attached to it.

use serde::{Deserialize, Serialize};

use crate::memory::Learned;

/// A step a slice passes on its way to done. A slice's ladder lists them in
/// the order it passes them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Gate {
    /// Its owner says it is done, and the project's check passed on its latest commit.
    Built,
    /// The person looked at what a goal's work shows, once for the whole goal, and it looks right.
    /// No slice's ladder has it; a goal's card waits at it.
    LooksRight,
    /// Its commits are on the project's branch.
    Landed,
}

/// Whether evidence held up when the core checked it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Verdict {
    Passed,
    Failed,
}

/// Something the core collected itself to show a slice's work, toward the
/// gate the slice was at then. With a verdict it is a check.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Evidence {
    /// The same for as long as the slice keeps it.
    pub id: u64,
    pub gate: Gate,
    pub at: u64,
    /// The agent whose work it shows, which notes pinned to it go to.
    pub agent: Option<String>,
    pub verdict: Option<Verdict>,
    pub proof: Proof,
    /// The commit the slice's work was at when it was collected.
    #[serde(default)]
    pub commit: Option<String>,
    /// The goal's assertions it was collected for.
    #[serde(default)]
    pub assertions: Vec<u64>,
    /// The project's environment it was collected toward, by name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<String>,
}

/// The five kinds of evidence, each drawn one way.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Proof {
    /// A screenshot, or a recording when it has a length.
    Picture {
        path: String,
        seconds: Option<f64>,
        /// The chat run and turn it was made in.
        feed: Option<String>,
        turn: Option<u64>,
        /// The width the page was laid out at, in CSS pixels, for a screenshot
        /// the core took beside the agent's at a phone's or a tablet's width.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        width: Option<u32>,
        /// The page the core opened itself to take it, once the check passed
        /// on a change to the project's pages; none for the agent's own.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        opened: Option<String>,
    },
    /// The change from `base` to `head`, which are the ends of a run of the
    /// slice's own commits with nobody else's between them.
    Diff {
        base: String,
        head: String,
        /// The files it changes, the first few.
        files: Vec<String>,
        added: u64,
        removed: u64,
    },
    /// Measures before and after, such as seconds or cost.
    Numbers { measures: Vec<Measure> },
    /// A command and what it printed, such as the project's check.
    Run {
        command: String,
        /// The commit it ran on.
        sha: Option<String>,
        /// The end of what it printed.
        output: String,
    },
    /// Logs and events in order.
    Timeline { moments: Vec<Moment> },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Measure {
    pub label: String,
    pub before: Option<String>,
    pub after: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Moment {
    pub at: u64,
    pub text: String,
}

/// Why a goal runs later than the core promised.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Slip {
    /// The check on a slice's latest commit failed; `rerunning` once the next
    /// commit's check is on its way.
    CheckFailed { ci: bool, rerunning: bool },
    /// The goal got another slice.
    NewSlice,
    /// A slice whose work was checked got a new commit, which the check has to
    /// pass again.
    NewCommit,
    /// A slice waits on another card, which has no end in sight.
    OnCard { card: u64 },
    /// A slice waits on one the person has to pass first.
    OnPerson,
    /// A slice has nobody working on it.
    NoOwner,
    /// Something under way is taking longer than the same work did before.
    TakingLonger,
}

impl Slip {
    /// Why, as the end of "ETA slipped: …".
    pub fn words(self) -> String {
        match self {
            Self::CheckFailed { ci, rerunning } => {
                let check = if ci { "CI" } else { "the check" };
                let then = if rerunning { ", re-running" } else { "" };
                format!("{check} failed{then}")
            }
            Self::NewSlice => "a slice was added".to_owned(),
            Self::NewCommit => "a new commit needs checking again".to_owned(),
            Self::OnCard { card } => format!("waiting on #{card}"),
            Self::OnPerson => "waiting on you".to_owned(),
            Self::NoOwner => "a slice has no owner".to_owned(),
            Self::TakingLonger => "taking longer than it has before".to_owned(),
        }
    }
}

/// Where a slice stands as a whole, so clients mark it without working it out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SliceState {
    /// Every gate of its ladder passed.
    Done,
    /// The latest check toward the gate it waits at failed.
    Failed,
    /// The gate it waits at is the person's, and nothing it needs is missing.
    NeedsYou,
    /// It waits on another card, or nobody holds it.
    #[default]
    Waiting,
    Moving,
}

/// What a project decided.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Decision {
    /// Never given to another of the project's decisions.
    pub id: u64,
    /// The goal card it was made on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal: Option<u64>,
    pub text: String,
    pub why: Option<String>,
    pub learned: Learned,
    /// What it said before it was last corrected.
    pub was: Option<String>,
    /// Who retired it and when. A full list drops its oldest retired
    /// decisions first.
    pub retired: Option<Learned>,
    /// When the person's overrule of it was undone, last.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restored: Option<u64>,
    /// What was being decided, when it settled a question an agent asked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asked: Option<String>,
    /// The agent that goes by it, which hears when the person overrules it; none for the
    /// person's own decisions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub holder: Option<String>,
    /// Always carried in Tier 1 briefs and handoffs regardless of recency.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pinned: bool,
    /// Earlier decision id this decision replaces.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supersedes: Option<u64>,
    /// Newer decision id that replaced this decision; superseded decisions stay out of active briefs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub superseded_by: Option<u64>,
    /// Repository-relative paths anchored to this decision.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub anchored_paths: Vec<String>,
    /// Git HEAD SHA when `anchored_paths` were last verified.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchored_sha: Option<String>,
    /// Why this decision may be stale against the repository.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stale: Option<crate::memory::Stale>,
}

impl Decision {
    /// What was decided in a line: the question it settled, when there was one, and the outcome.
    pub fn says(&self) -> String {
        match &self.asked {
            Some(asked) => format!("{asked} → {}", self.text),
            None => self.text.clone(),
        }
    }
}

/// A rule only a goal's own agents follow, kept on its card.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GoalRule {
    /// The same for as long as the goal keeps it, never given to a decision
    /// or rule of the goal again.
    pub id: u64,
    pub text: String,
    pub learned: Learned,
    /// What it said before it was last corrected.
    pub was: Option<String>,
    /// Who retired it and when. A full goal drops its oldest retired rules
    /// first.
    pub retired: Option<Learned>,
}

/// Which goal's summary a client reads. `refresh` looks at the goal again and writes a new one
/// if it changed, as when its page opens; `again` also tries once more after a failed attempt.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GoalSummaryParams {
    pub project: String,
    pub card: u64,
    #[serde(default)]
    pub refresh: bool,
    #[serde(default)]
    pub again: bool,
}

/// A goal's summary as the core last wrote it, and how writing the next one goes.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GoalSummaryView {
    pub summary: Option<GoalSummary>,
    /// A model is writing a newer one now.
    pub writing: bool,
    /// Why the latest attempt wrote nothing; a summary from before it may still stand.
    pub failed: Option<String>,
}

/// What happened on a goal and what was decided, from what its agents really did. Every line
/// comes with the moments behind it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GoalSummary {
    pub at: u64,
    /// When the latest moment it was written from happened.
    pub through: u64,
    pub happened: Vec<SummaryLine>,
    /// Decisions a model found in what was said, which nobody recorded.
    pub extracted: Vec<SummaryLine>,
    /// Sikemux ran no check of its own among these moments, so they rest on what agents said.
    pub unchecked: bool,
    /// Agents whose transcripts were not read, each with why.
    #[serde(default)]
    pub left_out: Vec<LeftOut>,
}

/// One sentence of a summary and the moments it rests on.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SummaryLine {
    pub text: String,
    pub sources: Vec<SummarySource>,
}

/// A moment a sentence rests on.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SummarySource {
    pub kind: SourceKind,
    pub at: u64,
    /// The agent it comes from; none for the person and for the core.
    pub who: Option<String>,
    pub text: String,
    pub open: Option<SourceLink>,
}

/// The kinds of moment a summary is written from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SourceKind {
    /// What the person typed or answered.
    Person,
    /// What an agent said when its turn ended.
    Answer,
    /// A check an agent ran with its own tools, which only it reported on.
    Ran,
    Commit,
    /// Evidence the core collected itself.
    Evidence,
    Gate,
    /// An action that leaves this machine, held for the person.
    Held,
    Decision,
    Assertion,
    /// What the person wrote about a slice.
    Note,
    /// Where a pull request stands, as its code host says.
    PullRequest,
    /// An agent's turn that ended in an error.
    TurnFailed,
}

/// Where a moment can be opened.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum SourceLink {
    /// The agent's chat; `feed` and `index` place it when the core could.
    Chat {
        agent: String,
        feed: Option<String>,
        index: Option<u64>,
    },
    Commit {
        sha: String,
    },
    Evidence {
        card: u64,
        evidence: u64,
    },
    Card {
        card: u64,
    },
    Url {
        url: String,
    },
}

/// An agent of a goal whose transcript no model was given.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LeftOut {
    pub name: String,
    pub why: LeftOutWhy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LeftOutWhy {
    /// It runs on another vendor's agent than the one asked, and its words stay with its own.
    OtherVendor,
    /// No session file of it could be read.
    NoSession,
}
