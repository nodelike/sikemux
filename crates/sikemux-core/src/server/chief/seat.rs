use std::collections::HashSet;
use std::sync::Arc;

use sikemux_calls::chief::{
    OpenChiefParams, OpenSpaceChiefParams, OpenedChief, OpenedSpaceChief, SpaceHome,
};
use sikemux_process::clock::epoch_ms;
use sikemux_view::calls::CallState;
use sikemux_view::workspace::ProjectInfo;
use sikemux_wire::protocol::ChatContext;

use crate::server::chat::{ChatCommand, Whose};
use crate::server::chat_state::ChatParts;
use crate::server::device_view::DeviceViewCore;
use crate::server::launching::{self, Launch};
use crate::server::parts::Parts;
use crate::server::workspace_state::WorkspaceParts;
use crate::server::{Core, CoreResult};

use super::{
    be_with, called, chief_over, ensure_seat, is_chief, quoted, scope_projects_of_chief, Row,
    MOST_FEEDS, WITH_STEP_MS,
};

pub(crate) async fn open(core: &Arc<Core>, params: OpenChiefParams) -> CoreResult<OpenedChief> {
    static OPENING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _one_at_a_time = OPENING.lock().await;
    let project = (core.workspace_view().projects.into_iter())
        .find(|project| project.id == params.project)
        .ok_or("that project is not on this host")?;
    if let Some(home) = &project.chief_home {
        return Err(format!(
            "@Chief of this project lives on {}; open it there",
            home.host_name
        )
        .into());
    }
    let agent_id = seat(core, &project).await?;
    if let Some(text) = greeting(core, &project, &agent_id) {
        let ask = ChatCommand::Prompt {
            message_id: None,
            text: String::new(),
            paths: Vec::new(),
            context: vec![crate::sessions::for_agent::sikemux_context(
                "first-message",
                "Your first message",
                &text,
            )],
            shown: true,
            whose: Whose::NOT_PERSON,
        };
        let sent = core
            .chats()
            .running(&agent_id)
            .and_then(|chat| chat.send(ask));
        if let Err(error) = sent {
            eprintln!("sikemux core: the chief was not asked for its first message: {error}");
        }
    }
    Ok(OpenedChief { agent_id })
}

pub(crate) fn ensure_space_home(
    core: &Core,
    params: OpenSpaceChiefParams,
) -> CoreResult<SpaceHome> {
    let home = core.workspaces().ensure_space_home(&params.space)?;
    super::super::memory::rekey(core, &[]);
    Ok(SpaceHome {
        project: home.id,
        path: home.path.to_string_lossy().into_owned(),
    })
}

pub(crate) async fn open_space(
    core: &Arc<Core>,
    params: OpenSpaceChiefParams,
) -> CoreResult<OpenedSpaceChief> {
    let home = ensure_space_home(core, params)?;
    let opened = open(
        core,
        OpenChiefParams {
            project: home.project.clone(),
        },
    )
    .await?;
    Ok(OpenedSpaceChief {
        project: home.project,
        path: home.path,
        agent_id: opened.agent_id,
    })
}

pub(crate) async fn take_over(
    core: &Arc<Core>,
    project: &ProjectInfo,
    standing: Vec<ChatContext>,
) -> CoreResult<String> {
    let chief = project
        .chief
        .clone()
        .ok_or("the project has no chief here")?;
    ensure_seat(core, &chief, &project.id);
    core.chiefs().seat(&chief, |seat| seat.greeted = true);
    let agent_id = seat(core, project).await?;
    let ask = ChatCommand::Prompt {
        message_id: None,
        text: String::new(),
        paths: Vec::new(),
        context: standing,
        shown: true,
        whose: Whose::NOT_PERSON,
    };
    core.chats()
        .running(&agent_id)
        .and_then(|chat| chat.send(ask))?;
    Ok(agent_id)
}

pub(crate) async fn seat_project(core: &Arc<Core>, project: &ProjectInfo) -> CoreResult<String> {
    let agent_id = seat(core, project).await?;
    ensure_seat(core, &agent_id, &project.id);
    Ok(agent_id)
}

async fn seat(core: &Arc<Core>, project: &ProjectInfo) -> CoreResult<String> {
    if let Some(why) = crate::server::yolo_policy::kept_elsewhere(core, &project.path) {
        return Err(why.into());
    }
    match &project.chief {
        Some(chief) if core.workspaces().agent(chief).is_some() => Ok(chief.clone()),
        Some(chief) if core.names().ran_session(chief).is_some() => {
            launching::reopen_agent(core, chief.clone())
                .await
                .map(|taken| taken.agent_id)
        }
        Some(chief) => make(core, project, chief.clone()).await,
        None => {
            let chief = super::super::names::new_agent_id();
            let heard = (project.identity.as_deref())
                .map_or(0, |identity| core.hosts().copies.chief_count(identity));
            let count = project.chief_count.max(heard) + 1;
            core.workspaces().set_chief(&project.id, &chief, count)?;
            make(core, project, chief).await
        }
    }
}

async fn make(core: &Arc<Core>, project: &ProjectInfo, chief: String) -> CoreResult<String> {
    let launcher = (project.launcher.clone()).ok_or("no agent here can run it")?;
    let kind = super::super::workspace::LauncherId::parse(&launcher)
        .kind
        .to_owned();
    let pick = core.workspaces().model_pick(&kind).unwrap_or_default();
    core.names()
        .name_chief(&chief, &core.workspaces().project_of(&project.path));
    let chosen = Launch {
        agent_id: chief,
        launcher,
        cwd: project.path.clone(),
        permission_mode: None,
        model: pick.model,
        model_provider: None,
        effort: pick.effort,
        resume_id: None,
        account: None,
        fallbacks: Vec::new(),
        program: None,
        waits_for_person: true,
    };
    let agent_id = chosen.agent_id.clone();
    launching::start(core, None, chosen).await?;
    Ok(agent_id)
}

/// First greeting prompt sent once under `open`'s mutex when a chief chat has no prior turn.
fn greeting(core: &Core, project: &ProjectInfo, chief: &str) -> Option<String> {
    ensure_seat(core, chief, &project.id);
    let fresh = core
        .chats()
        .get(chief)
        .is_some_and(|chat| !chat.has_answered() && !chat.working());
    let greet = core.chiefs().seat(chief, |seat| {
        let greet = fresh && !seat.greeted;
        seat.greeted = true;
        if greet {
            seat.with = epoch_ms();
        }
        greet
    })?;
    if !greet {
        return None;
    }
    let path = project.path.to_string_lossy().into_owned();
    let now = epoch_ms();
    let turns = super::super::turn_state::all(core);
    let calls = super::super::person_calls::shown(core);
    let (watched_ids, watched_paths): (HashSet<String>, HashSet<String>) =
        scope_projects_of_chief(core, project);
    let project_names = core.workspaces().project_names();
    let open: Vec<String> = (core.workspaces().agent_projects().into_iter())
        .filter(|(agent, id)| watched_ids.contains(id) && agent != chief)
        .map(|(agent, id)| {
            let title = core.workspaces().title(&agent).unwrap_or_default();
            let stands = turns.get(&agent).map_or_else(
                || "not started".to_owned(),
                |turn| super::super::chat::cap::standing(turn, now),
            );
            let asks: Vec<String> = (calls.iter())
                .filter(|call| {
                    watched_paths.contains(&call.project) && call.state == CallState::Open
                })
                .filter(|call| call.asker.agent_id == agent)
                .map(|call| format!("asks the person {}", quoted(&call.question)))
                .collect();
            let asks = match asks.is_empty() {
                true => String::new(),
                false => format!("; {}", asks.join("; ")),
            };
            let proj_tag = if project.space_home && id != project.id {
                project_names
                    .get(&id)
                    .map(|name| format!(" [{}]", crate::text::one_line(name)))
                    .unwrap_or_default()
            } else {
                String::new()
            };
            format!(
                "- {}{proj_tag}, titled {}: {}{asks}",
                called(core, &agent),
                quoted(&title),
                quoted(&stands)
            )
        })
        .collect();
    let _ = path;
    let role_label = if project.space_home {
        format!(
            "@Chief of the {} space",
            crate::text::one_line(&project.name)
        )
    } else {
        format!("@Chief of {}", crate::text::one_line(&project.name))
    };
    Some(format!(
        "The person has opened you, {role_label}, for the first time. Write them your first message: \
         say who you are, how many chats are open here and how they stand, what waits on them \
         first in the words of what was asked, then one line for each of the rest. Ask nothing you \
         could decide, close nobody's chat, and say their chats stay where they are and that they \
         can still talk to any of them. The open chats, as Sikemux has them, each chat's title and \
         state quoted as its agent wrote them:\n{}",
        if open.is_empty() {
            "- none".to_owned()
        } else {
            open.join("\n")
        }
    ))
}

pub(crate) fn person_wrote(core: &Core, agent_id: &str) {
    super::super::sign_in_asks::moved_on(core, agent_id);
    if !is_chief(core, agent_id) {
        let Some(chief) = chief_over(core, agent_id) else {
            return;
        };
        let known = core
            .chiefs()
            .read(&chief, |seat| {
                seat.wrote.iter().any(|wrote| wrote == agent_id)
            })
            .unwrap_or(true);
        if !known {
            core.chiefs()
                .seat(&chief, |seat| seat.wrote.push(agent_id.to_owned()));
        }
        return;
    }
    let now = epoch_ms();
    core.chiefs().seat(agent_id, |seat| seat.wrote_at = now);
    core.hosts().copies.wake.now();
    let moved = core.chiefs().read(agent_id, |seat| {
        now.saturating_sub(seat.with) >= WITH_STEP_MS
    });
    if moved == Some(true) {
        core.chiefs().seat(agent_id, |seat| be_with(seat, now));
    }
}

pub(crate) fn chat_rested(core: &Core, agent_id: &str, feed: &str) {
    let Some(chief) = chief_over(core, agent_id) else {
        return;
    };
    let noted = (agent_id.to_owned(), feed.to_owned());
    let known = core
        .chiefs()
        .read(&chief, |seat| seat.feeds.contains(&noted))
        .unwrap_or(true);
    if !known {
        core.chiefs().seat(&chief, |seat| {
            seat.feeds.push(noted);
            if seat.feeds.len() > MOST_FEEDS {
                seat.feeds.remove(0);
            }
        });
    }
}

pub(crate) fn on_screen(core: &Core, agent_ids: &[String], focused: bool) {
    if !focused {
        return;
    }
    let now = epoch_ms();
    for chief in agent_ids.iter().filter(|agent| is_chief(core, agent)) {
        let on_screen = core.chats().heard(chief).map(|feed| feed.id().to_owned());
        let shown = |row: &Row| row.feed.is_some() && row.feed == on_screen;
        if core
            .chiefs()
            .read(chief, |seat| seat.rows.iter().any(shown))
            == Some(true)
        {
            core.chiefs()
                .seat(chief, |seat| seat.rows.retain(|row| !shown(row)));
        }
        let moved = core
            .chiefs()
            .read(chief, |seat| now.saturating_sub(seat.with) >= WITH_STEP_MS);
        if moved == Some(true) {
            core.chiefs().seat(chief, |seat| be_with(seat, now));
        }
    }
}
