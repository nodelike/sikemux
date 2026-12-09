//! Finding text on a tab's page, as a browser's find bar does: every place is marked, the one
//! the person is on stands out and is scrolled into view.

use serde::Deserialize;

const FIND: &str = include_str!("find.js");

/// What to look for on the page.
pub struct Query<'a> {
    pub text: &'a str,
    pub match_case: bool,
    pub whole_word: bool,
}

/// Where to go among the places found.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Step {
    /// Look again, from the first place in view.
    Again,
    Next,
    Previous,
}

/// How many places the page holds and which one, from zero, the person is on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Deserialize)]
pub struct Found {
    pub at: usize,
    pub count: usize,
}

/// The expression that finds `query` on the page and answers its [`Found`].
pub fn script(query: &Query, step: Step) -> String {
    let step = match step {
        Step::Again => 0,
        Step::Next => 1,
        Step::Previous => -1,
    };
    format!(
        "({FIND})({}, {}, {}, {step})",
        serde_json::Value::from(query.text),
        query.match_case,
        query.whole_word,
    )
}

/// The expression that takes the marks off the page.
pub const END: &str = "(() => { CSS.highlights?.delete('sikemux-find'); \
     CSS.highlights?.delete('sikemux-find-current'); delete window.__sikemuxFind; })()";
