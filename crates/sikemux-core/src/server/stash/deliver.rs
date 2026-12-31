//! Delivering a stashed item into a chat's draft, as the account says one arrived.

use super::*;
use crate::server::changed::ChangedCore;
use crate::server::device_view::DeviceViewCore;
use crate::server::remote_state::RemoteParts;
use crate::server::workspace_state::WorkspaceParts;

/// The items being put in a chat's draft right now, so an event and a catch-up that both
/// hear of one deliver it once.
pub(super) struct Delivering(String);

impl Delivering {
    pub(super) fn held() -> &'static Mutex<HashSet<String>> {
        static HELD: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
        HELD.get_or_init(Default::default)
    }

    pub(super) fn start(server_id: &str, id: &str) -> Option<Self> {
        let key = format!("{server_id}:{id}");
        Self::held()
            .locked()
            .insert(key.clone())
            .then_some(Self(key))
    }
}

impl Drop for Delivering {
    fn drop(&mut self) {
        Self::held().locked().remove(&self.0);
    }
}

/// What the live connection heard about the stash: every app reads it again, and an item
/// shared to one of this host's chats is delivered there.
pub(crate) fn heard(core: &Arc<Core>, events: &[AccountEvent]) {
    let ids: Vec<String> = events
        .iter()
        .filter(|event| {
            matches!(
                event.r#type,
                AccountEventType::StashAdded | AccountEventType::StashChanged
            )
        })
        .filter_map(|event| event.stash_id.clone())
        .collect();
    let removed_ids: Vec<String> = events
        .iter()
        .filter(|event| event.r#type == AccountEventType::StashRemoved)
        .filter_map(|event| event.stash_id.clone())
        .collect();
    let changed_ids: Vec<String> = events
        .iter()
        .filter(|event| event.r#type == AccountEventType::StashChanged)
        .filter_map(|event| event.stash_id.clone())
        .collect();
    let server = core.servers().personal_default();
    let server_id = server.server_id.as_str().to_owned();
    if !removed_ids.is_empty() || !changed_ids.is_empty() {
        let mut disk_evict = Vec::new();
        {
            let state_arc = StashState::for_server(&server_id);
            let mut state = state_arc.locked();
            for id in &removed_ids {
                state.clear_taken(id);
                disk_evict.extend(state.forget_item(id));
            }
            for id in &changed_ids {
                state.forget_item(id);
            }
        }
        if !disk_evict.is_empty() {
            if let Some(dir) = core.config().attachment_dir.clone() {
                let sid = server_id.clone();
                sikemux_base::runtime::spawn_blocking(move || {
                    remove_cached_files_on(&dir, &sid, &disk_evict)
                });
            }
        }
    }
    let stash_moved = events.iter().any(|event| {
        matches!(
            event.r#type,
            AccountEventType::StashAdded
                | AccountEventType::StashChanged
                | AccountEventType::StashRemoved
                | AccountEventType::StashSeen
        )
    });
    if stash_moved {
        core.changed(What::Read(Topic::Stash));
    }
    if ids.is_empty() {
        return;
    }
    let core = core.clone();
    sikemux_base::runtime::spawn_task(async move {
        for id in ids {
            match item_on(&core, &server, &id).await {
                Ok(item) => deliver_on(&core, &server, item).await,
                Err(error) => eprintln!("sikemux core: could not read stash item {id}: {error}"),
            }
        }
    });
}

/// Delivers every item shared to this host's chats while it was away, once its live
/// connection is up again.
pub(crate) fn catch_up(core: &Arc<Core>) {
    let core = core.clone();
    let server = core.servers().personal_default();
    sikemux_base::runtime::spawn_task(async move {
        let mut cursor = None;
        loop {
            let list = match page_on(&core, &server, StashTaken::False, cursor.as_deref()).await {
                Ok(list) => list,
                Err(error) => {
                    eprintln!("sikemux core: could not read the stash: {error}");
                    return;
                }
            };
            for item in list.items {
                deliver_on(&core, &server, item).await;
            }
            match list.cursor {
                Some(next) => cursor = Some(next),
                None => return,
            }
        }
    });
}

/// Puts `item` in the chat it was shared to, when that chat is on this host, and marks it
/// used. One shared to a chat since closed, or a project no longer open here, stays in the
/// stash for the person to attach.
pub(super) async fn deliver_on(core: &Arc<Core>, server: &Arc<ServerContext>, item: StashItem) {
    if item.taken_at.is_some() {
        return;
    }
    let Some(target) = item.target.as_ref() else {
        return;
    };
    if server.remote.core_id().as_deref() != Some(target.host_key.as_str()) {
        return;
    }
    let Some(_delivering) = Delivering::start(server.server_id.as_str(), &item.id) else {
        return;
    };
    if let Err(error) = deliver_to_on(core, server, &item, target).await {
        eprintln!(
            "sikemux core: could not put stash item {} in its chat: {error}",
            item.id
        );
    }
}

pub(super) async fn deliver_to_on(
    core: &Arc<Core>,
    server: &Arc<ServerContext>,
    item: &StashItem,
    target: &StashTarget,
) -> CoreResult<()> {
    let agent_id = match (&target.chat_id, &target.project_path) {
        (Some(chat), _) => {
            if let Some(agent) = core.workspaces().agent(chat) {
                if agent.asleep && core.workspaces().is_chief(chat) {
                    super::super::launching::wake_chat(core, chat.clone()).await?;
                }
                chat.clone()
            } else if let Some(project) = (core.workspaces().projects().into_iter())
                .find(|project| project.chief.as_deref() == Some(chat.as_str()))
            {
                super::super::chief::open(
                    core,
                    super::super::chief::OpenChiefParams {
                        project: project.id,
                    },
                )
                .await?
                .agent_id
            } else {
                return Ok(());
            }
        }
        // phone-compat: 0.2.0 — older phone share sheets still send newChat targets.
        (None, Some(project)) if target.new_chat == Some(true) => {
            match new_chat(core, project).await? {
                Some(agent_id) => agent_id,
                None => return Ok(()),
            }
        }
        _ => return Ok(()),
    };
    into_draft_on(core, server, item, &agent_id).await?;
    take_on(core, server, &item.id).await?;
    core.changed(What::Read(Topic::Stash));
    Ok(())
}

/// Opens a new chat in the project at `folder`, as a new chat there opens: it waits for the
/// person, so its agent starts only once they write or send. None when that project is not
/// open on this host or no agent here can chat.
pub(super) async fn new_chat(core: &Arc<Core>, folder: &str) -> CoreResult<Option<String>> {
    let view = core.workspace_view();
    let Some(project) = view
        .projects
        .iter()
        .find(|project| project.path.to_string_lossy() == folder)
    else {
        return Ok(None);
    };
    let Some(launcher) = project.launcher.clone() else {
        return Ok(None);
    };
    let agent_id = crate::server::names::new_agent_id();
    let chosen = super::super::launching::Launch {
        agent_id: agent_id.clone(),
        project: Some(project.id.clone()),
        launcher,
        cwd: project.path.clone(),
        permission_mode: None,
        model: None,
        model_provider: None,
        effort: None,
        resume_id: None,
        account: None,
        fallbacks: Vec::new(),
        program: None,
        waits_for_person: true,
    };
    super::super::launching::start(core, None, chosen).await?;
    let tab = json!({ "project": project.id, "kind": "agent", "target": agent_id });
    if let Ok(tab) = serde_json::from_value(tab) {
        let _ = super::super::layout::open_tab(core, tab);
    }
    Ok(Some(agent_id))
}

#[cfg(test)]
mod contract {
    use super::super::{MAX_ITEM_BYTES, MAX_PROMPT_CHARS};

    /// What every sender of a stash upload agrees on, read by each language's tests.
    const VECTOR: &str = include_str!("../../../../../server/protocol/vectors/stash.json");

    #[test]
    fn the_limits_are_the_servers() {
        let vector: serde_json::Value = serde_json::from_str(VECTOR).expect("the vector parses");
        assert_eq!(vector["maxFileBytes"], MAX_ITEM_BYTES);
        assert_eq!(vector["maxText"], MAX_PROMPT_CHARS);
        assert_eq!(vector["headers"]["name"], "x-stash-name");
        assert_eq!(vector["headers"]["prompt"], "x-stash-prompt");
    }
}
