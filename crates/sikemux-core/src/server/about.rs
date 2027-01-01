//! What Settings' About page and the first screen ask of the host: a
//! release's notes and who made it, and which of the tools Sikemux works with
//! the host has.

use crate::server::parts::Parts;
use crate::server::workspace_state::WorkspaceParts;
pub use sikemux_calls::about::{AvatarsParams, NotesParams, Tools, WhatsNew};
use sikemux_view::prefs::PreferenceChange;
use std::collections::HashMap;

use sikemux_process::user_environment::find_executable;

use super::connection::blocking;
use super::{Core, CoreError, CoreResult};
use crate::releases;

pub(crate) async fn release_notes(
    core: &Core,
    params: NotesParams,
) -> CoreResult<releases::ReleaseNotes> {
    let dir = core.config().data_dir.as_deref();
    match params.fetch {
        true => releases::release_notes(params.version, params.since, dir).await,
        false => releases::held_notes(params.version, params.since, dir),
    }
    .map_err(CoreError::from)
}

/// Contributors' pictures as `data:` addresses, by the address GitHub gave.
pub(crate) async fn release_avatars(params: AvatarsParams) -> HashMap<String, String> {
    releases::release_avatars(params.urls).await
}

/// An app that asks before updating showed the notes before the update went in, so only
/// one that updates by itself has notes left to show once it runs the new release. A nightly
/// installs itself after every idle break, so its notes wait to be asked for.
pub(crate) fn whats_new(core: &Core) -> WhatsNew {
    let preferences = core.preferences().get();
    whats_new_state(
        core.config().build.version.clone(),
        &preferences.last_seen_version,
        preferences.onboarding_complete,
        super::updates::updates_by_itself(core),
    )
}

pub(crate) fn whats_new_state(
    version: String,
    last_seen: &str,
    onboarding_complete: bool,
    updates_by_itself: bool,
) -> WhatsNew {
    let seen_current_or_newer = releases::is_same_or_newer_version(last_seen, &version);
    let unread = updates_by_itself && onboarding_complete && !seen_current_or_newer;
    let nightly = version.contains("-nightly.");
    let from = releases::is_older_version(last_seen, &version).then(|| last_seen.to_owned());
    WhatsNew {
        unseen: unread && !nightly,
        since: from.clone().filter(|_| unread && nightly),
        from,
        version,
    }
}

/// A first run has nothing new to show, so finishing the introduction counts
/// the release running as seen.
pub(crate) fn introduced(core: &Core) -> CoreResult<()> {
    let preferences = core.preferences().get();
    if preferences.onboarding_complete && preferences.last_seen_version.is_empty() {
        core.preferences().change(PreferenceChange::LastSeenVersion(
            core.config().build.version.clone(),
        ));
    }
    Ok(())
}

/// Whether a git that runs is here. On Windows a miss reads the person's PATH again, so a Git
/// for Windows installed since is found. A Mac without the developer tools has a stand-in at
/// /usr/bin/git that only offers to install them.
fn git_works() -> bool {
    let found = find_executable("git").or_else(|| {
        sikemux_process::user_environment::reread();
        find_executable("git")
    });
    let Some(git) = found else {
        return false;
    };
    if !cfg!(target_os = "macos") || git != std::path::Path::new("/usr/bin/git") {
        return true;
    }
    sikemux_process::user_environment::command("/usr/bin/xcode-select")
        .arg("-p")
        .stdout(sikemux_process::command::Stdio::null())
        .stderr(sikemux_process::command::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

pub(crate) async fn tools() -> CoreResult<Tools> {
    let tools = blocking(|| {
        Ok(Tools {
            shell: sikemux_process::user_shell::configured_shell(),
            git: git_works(),
            brew: find_executable("brew").is_some(),
            aws: find_executable("aws").is_some(),
            rnd: find_executable("rnd").is_some(),
            wsl_agents: Vec::new(),
        })
    })
    .await?;
    #[cfg(windows)]
    let tools = {
        let mut tools = tools;
        let has_native_agent = crate::agent_catalog::all()
            .into_iter()
            .any(|def| !crate::launch::discovery::candidates(def, None).is_empty());
        if !has_native_agent {
            tools.wsl_agents = crate::launch::wsl::installed_agents().await;
        }
        tools
    };
    Ok(tools)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whats_new_preserves_from_across_channels_and_never_flags_older_host_unread() {
        // Unread nightly auto-update: quiet rail chip (`since`) + full range (`from`), no modal popup (`unseen = false`).
        let nightly = whats_new_state("0.6.11-nightly.7".into(), "0.6.5-nightly.128", true, true);
        assert!(!nightly.unseen);
        assert_eq!(nightly.since.as_deref(), Some("0.6.5-nightly.128"));
        assert_eq!(nightly.from.as_deref(), Some("0.6.5-nightly.128"));

        // Unread stable auto-update: modal popup (`unseen = true`) + full range (`from`), no nightly rail chip.
        let stable = whats_new_state("0.6.10".into(), "0.6.8", true, true);
        assert!(stable.unseen);
        assert_eq!(stable.since, None);
        assert_eq!(stable.from.as_deref(), Some("0.6.8"));

        // Manual install (`updates_by_itself = false`): no auto-popup, but `from` still preserves the range.
        let manual = whats_new_state("0.6.10".into(), "0.6.8", true, false);
        assert!(!manual.unseen);
        assert_eq!(manual.since, None);
        assert_eq!(manual.from.as_deref(), Some("0.6.8"));

        // Cross-host sync: Host B running 0.6.10 received lastSeenVersion = 0.6.11-nightly.7 from Host A.
        let behind = whats_new_state("0.6.10".into(), "0.6.11-nightly.7", true, true);
        assert!(!behind.unseen);
        assert_eq!(behind.since, None);
        assert_eq!(behind.from, None);

        // Already seen current build: neither unread nor ranged.
        let seen = whats_new_state("0.6.11-nightly.7".into(), "0.6.11-nightly.7", true, true);
        assert!(!seen.unseen);
        assert_eq!(seen.since, None);
        assert_eq!(seen.from, None);
    }
}
