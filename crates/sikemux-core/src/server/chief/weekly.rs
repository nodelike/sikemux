use std::collections::HashSet;
use std::sync::Arc;

use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_view::chat::ChiefWeek;

use crate::server::chat::reset::{calendar, WallClock, Zone};
use crate::server::chat_state::ChatParts;
use crate::server::parts::Parts;
use crate::server::workspace_state::WorkspaceParts;
use crate::server::Core;

use super::note;
use super::notices::put_row;

/// Monday 09:00 on the host clock for the week containing `at`.
pub(super) fn week_began(at: u64) -> Option<u64> {
    let day = calendar(at, Zone::Host)?;
    let back = (day.tm_wday + 6) % 7;
    let nine = WallClock {
        zone: Zone::Host,
        date: None,
        hour: 9,
        minute: 0,
    };
    let began = nine.on_day(at, -back)?;
    match began > at {
        true => nine.on_day(at, -back - 7),
        false => Some(began),
    }
}

/// Start of the week preceding `began`, accounting for DST shifts.
pub(super) fn week_before(began: u64) -> Option<u64> {
    week_began(began.checked_sub(1)?)
}

pub(super) async fn count_weeks(core: Arc<Core>) {
    const TICK: std::time::Duration = std::time::Duration::from_secs(60);
    let mut ticker = tokio::time::interval(TICK);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        ticker.tick().await;
        let pruning = core.clone();
        let _ = sikemux_base::runtime::spawn_blocking_detached(move || prune(&pruning)).await;
        let Some((before, began)) =
            week_began(epoch_ms()).and_then(|began| Some((week_before(began)?, began)))
        else {
            continue;
        };
        let due: Vec<(String, String, bool)> = (core.chiefs().state.locked().seats.iter())
            .filter(|(_, seat)| seat.counted < began)
            .map(|(chief, seat)| {
                let was_with = seat.with_weeks.contains(&before);
                (chief.clone(), seat.project.clone(), was_with)
            })
            .collect();
        for (chief, project, was_with) in due {
            core.chiefs().seat(&chief, |seat| seat.counted = began);
            if was_with {
                count_week(&core, &chief, &project, before, began);
            }
        }
    }
}

fn count_week(core: &Core, chief: &str, project: &str, from: u64, began: u64) {
    let Some(project) = (core.workspaces().projects().into_iter()).find(|info| info.id == project)
    else {
        return;
    };
    let path = project.path.to_string_lossy().into_owned();
    let (decided, overruled) = super::super::board::goal::counted_since(core, &path, from, began);
    let answered = super::super::person_calls::answered_since(core, &path, from, began);
    let as_picked = answered.iter().filter(|as_picked| **as_picked).count();
    if decided == 0 && answered.is_empty() {
        return;
    }
    let week = ChiefWeek {
        from,
        to: began,
        decided: decided as u32,
        overruled: overruled as u32,
        answered: answered.len() as u32,
        as_picked: as_picked as u32,
    };
    put_row(
        core,
        chief,
        "week".to_owned(),
        sikemux_fold::update::week_notice("The week's count", week),
    );
    let ready_graduations = super::super::person_calls::graduation_candidates(core, &path).len();
    let graduation_note = if ready_graduations > 0 {
        format!(
            " {ready_graduations} repeated first-pick {} ready to graduate into Playbook rules in 1 tap.",
            if ready_graduations == 1 {
                "pattern is"
            } else {
                "patterns are"
            }
        )
    } else {
        String::new()
    };
    note(
        core,
        chief,
        format!(
            "The person was shown your count of last week: you decided {decided} things and they overruled {overruled}; they answered {} calls, {as_picked} as the asking agent picked.{graduation_note}",
            answered.len()
        ),
    );
}

fn prune(core: &Core) {
    const LAST_ACTIVITY_TTL_MS: u64 = 24 * 60 * 60 * 1000;
    const MAX_LAST_ENTRIES: usize = 256;

    let now = epoch_ms();
    let chiefs = core.workspaces().chiefs();
    let agents = core.workspaces().agent_ids();
    core.chats().forget_gone(|agent| agents.contains(agent));
    let reopened = |agent: &String| agents.contains(agent) || core.chats().shelf.holds(agent);
    let paths: HashSet<String> = (core.workspaces().projects().into_iter())
        .map(|project| project.path.to_string_lossy().into_owned())
        .collect();
    let in_project = |key: &String| {
        key.split('|')
            .next()
            .is_some_and(|path| paths.contains(path))
    };
    let fresh = |at: u64| now.saturating_sub(at) < LAST_ACTIVITY_TTL_MS;
    {
        let mut lines = core.chiefs().lines_in_chats.locked();
        lines.retain(|key, (agent, _)| in_project(key) && reopened(agent));
    }
    let stale = {
        let saved = core.chiefs().state.locked();
        saved.seats.keys().any(|chief| !chiefs.contains(chief))
            || saved.overrules.keys().any(|key| !in_project(key))
            || saved.lines.keys().any(|agent| !reopened(agent))
            || saved.last_pages.len() > MAX_LAST_ENTRIES
            || saved
                .last_pages
                .iter()
                .any(|(agent, (_, at))| !reopened(agent) || !fresh(*at))
            || saved.last_opened.len() > MAX_LAST_ENTRIES
            || saved
                .last_opened
                .iter()
                .any(|(agent, opened)| !reopened(agent) || opened.iter().any(|(_, at)| !fresh(*at)))
    };
    if stale {
        core.chiefs().change(|saved| {
            saved.seats.retain(|chief, _| chiefs.contains(chief));
            saved.overrules.retain(|key, _| in_project(key));
            saved.lines.retain(|agent, _| reopened(agent));
            saved
                .last_pages
                .retain(|agent, (_, at)| reopened(agent) && fresh(*at));
            if saved.last_pages.len() > MAX_LAST_ENTRIES {
                let mut by_age: Vec<(String, u64)> = saved
                    .last_pages
                    .iter()
                    .map(|(agent, (_, at))| (agent.clone(), *at))
                    .collect();
                sikemux_base::sort::by_key(&mut by_age, |(_, at)| *at);
                let drop_n = saved.last_pages.len() - MAX_LAST_ENTRIES;
                for (agent, _) in by_age.into_iter().take(drop_n) {
                    saved.last_pages.remove(&agent);
                }
            }
            saved.last_opened.retain(|agent, opened| {
                if !reopened(agent) {
                    return false;
                }
                opened.retain(|(_, at)| fresh(*at));
                !opened.is_empty()
            });
            if saved.last_opened.len() > MAX_LAST_ENTRIES {
                let mut by_age: Vec<(String, u64)> = saved
                    .last_opened
                    .iter()
                    .map(|(agent, opened)| {
                        let newest = opened.iter().map(|(_, at)| *at).max().unwrap_or(0);
                        (agent.clone(), newest)
                    })
                    .collect();
                sikemux_base::sort::by_key(&mut by_age, |(_, at)| *at);
                let drop_n = saved.last_opened.len() - MAX_LAST_ENTRIES;
                for (agent, _) in by_age.into_iter().take(drop_n) {
                    saved.last_opened.remove(&agent);
                }
            }
        });
    }
    super::super::questions::prune_agents(core, &agents);
}
