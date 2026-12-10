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

/// The expression that finds `query` on the page and answers its [`Found`], or `null` when
/// `token` is older than a newer search or clear.
pub fn script(query: &Query, step: Step, token: u64) -> String {
    let step = match step {
        Step::Again => 0,
        Step::Next => 1,
        Step::Previous => -1,
    };
    let find = FIND.trim().trim_end_matches(';');
    format!(
        "({find})({}, {}, {}, {step}, {token})",
        serde_json::Value::from(query.text),
        query.match_case,
        query.whole_word,
    )
}

/// The expression that takes the marks and stylesheet off the page unless a newer `token` ran.
pub fn end_script(token: u64) -> String {
    format!(
        "(() => {{\
            const token = {token};\
            if (token && token < (window.__sikemuxFindToken ?? 0)) return;\
            if (token) window.__sikemuxFindToken = token;\
            const state = window.__sikemuxFind;\
            if (state?.sheet && document.adoptedStyleSheets) {{\
                document.adoptedStyleSheets = document.adoptedStyleSheets.filter((sheet) => sheet !== state.sheet);\
            }}\
            if (window.CSS?.highlights) {{\
                window.CSS.highlights.delete('sikemux-find');\
                window.CSS.highlights.delete('sikemux-find-current');\
            }} else if (state?.usedSelection) {{\
                window.getSelection()?.removeAllRanges();\
            }}\
            delete window.__sikemuxFind;\
        }})()"
    )
}

/// Async helper-world body for [`script`], returning the JSON answer as a string.
pub(crate) fn helper_script(query: &Query, step: Step, token: u64) -> String {
    format!("return JSON.stringify({});", script(query, step, token))
}

/// Async helper-world body for [`end_script`].
pub(crate) fn helper_end_script(token: u64) -> String {
    format!("{}; return \"\";", end_script(token))
}
