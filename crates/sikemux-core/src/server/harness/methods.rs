//! What the core must know of a tool method before running it, one row per method or family.
//! Running it is `dispatch`.

use crate::cli::protocol::{
    ADVISOR_OFFERED_METHOD, COMMIT_FOOTER_METHOD, COMMIT_MADE_METHOD, DESKTOP_CANCEL_METHOD,
    GIT_GUARD_METHOD, ORG_OFFERED_METHOD, OUTSIDE_CALL_METHOD, OUTSIDE_SIGN_IN_METHOD,
    OUTSIDE_SIGN_IN_WAIT_METHOD, PLUGINS_CHANGED_METHOD, PROJECT_OFFERED_METHOD, SIM_CANCEL_METHOD,
    SIM_OFFERED_METHOD, TOOLS_MANIFEST_METHOD,
};

pub(super) struct Method {
    /// One method, or with a final `.` every method under that name not matched earlier.
    name: &'static str,
    /// Acts as the agent calling it, or with a sign-in or a view the caller does not hold
    /// itself, so a call from outside every agent's processes is refused, not answered for no one.
    pub(super) as_agent: bool,
    /// The window answers it from the desk of the agent calling.
    pub(super) pinned: bool,
    /// How often it was called and worked is kept. Not for plumbing agents never ask for.
    pub(super) counted: bool,
    /// What the window is needed for, in the words that end "to ...".
    pub(super) purpose: &'static str,
}

const OTHER: Method = Method {
    name: "",
    as_agent: false,
    pinned: false,
    counted: true,
    purpose: "use this tool",
};

const fn acting(name: &'static str) -> Method {
    Method {
        name,
        as_agent: true,
        ..OTHER
    }
}

const fn on_desk(name: &'static str, purpose: &'static str) -> Method {
    Method {
        pinned: true,
        purpose,
        ..acting(name)
    }
}

const fn plumbing(method: Method) -> Method {
    Method {
        counted: false,
        ..method
    }
}

const fn plumbing_for_anyone(name: &'static str) -> Method {
    plumbing(Method { name, ..OTHER })
}

const SIMULATOR: &str = "drive the iOS Simulator";

const METHODS: &[Method] = &[
    plumbing(acting(ADVISOR_OFFERED_METHOD)),
    acting("advisor."),
    plumbing(acting(PROJECT_OFFERED_METHOD)),
    acting("project."),
    plumbing(acting(ORG_OFFERED_METHOD)),
    acting("org."),
    acting("stakeholder."),
    acting("agent."),
    acting("blob."),
    acting("board."),
    acting("doc."),
    acting("mail."),
    acting("request."),
    acting("memory."),
    acting("mod."),
    acting("page.share"),
    acting("sikemux."),
    on_desk("vault.fill", "fill from Vault"),
    acting("vault."),
    acting("bug."),
    plumbing(acting(COMMIT_FOOTER_METHOD)),
    plumbing(acting(COMMIT_MADE_METHOD)),
    plumbing(acting(GIT_GUARD_METHOD)),
    acting("git."),
    acting("review."),
    on_desk("browser.", "use the browser"),
    plumbing(on_desk(SIM_OFFERED_METHOD, SIMULATOR)),
    plumbing(on_desk(SIM_CANCEL_METHOD, SIMULATOR)),
    on_desk("sim.", SIMULATOR),
    plumbing(on_desk(DESKTOP_CANCEL_METHOD, "drive desktop apps")),
    on_desk("desktop.", "drive desktop apps"),
    acting("plugins.call"),
    acting("plugins.signin"),
    plumbing_for_anyone("plugins.tools"),
    plumbing_for_anyone("plugins.search"),
    plumbing_for_anyone(PLUGINS_CHANGED_METHOD),
    plumbing_for_anyone(TOOLS_MANIFEST_METHOD),
    plumbing_for_anyone(OUTSIDE_SIGN_IN_METHOD),
    plumbing_for_anyone(OUTSIDE_SIGN_IN_WAIT_METHOD),
    plumbing_for_anyone(OUTSIDE_CALL_METHOD),
    Method {
        purpose: "read its console",
        ..acting("app.console")
    },
    Method {
        purpose: "say what changed",
        ..acting("theme.set")
    },
    Method {
        name: "workspace.inspect",
        purpose: "inspect the workspace",
        ..OTHER
    },
    Method {
        name: "ui.open",
        purpose: "open things in it",
        ..OTHER
    },
];

pub(super) fn of(method: &str) -> &'static Method {
    METHODS
        .iter()
        .find(|row| match row.name.strip_suffix('.') {
            Some(_) => method.starts_with(row.name),
            None => method == row.name,
        })
        .unwrap_or(&OTHER)
}

/// The tool an agent knows `method` by.
pub(super) fn tool_word(method: &str) -> String {
    method.replace('.', "_")
}
