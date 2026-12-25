use std::sync::Arc;

use serde_json::{json, Value};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_view::calls::CallOpened;
use sikemux_view::chat::{ClosedCard, DecidedLine, OverruledDecision, RuleChange};
use sikemux_view::slice::Decision;

use crate::server::board::goal::Overrule;
use crate::server::chat::feed::Feed;
use crate::server::chat::Chat;
use crate::server::chat_state::ChatParts;
use crate::server::parts::Parts;
use crate::server::project_move::ProjectMove;
use crate::server::workspace_state::WorkspaceParts;
use crate::server::Core;
use crate::sessions::asked::may_hold_secret;

use super::{chief_at, note, quoted, LastPage, Row, LONGEST_QUOTE, MOST_OPENED, MOST_ROWS};

pub(super) fn put_row(core: &Core, chief: &str, key: String, update: Value) {
    let feed = core.chats().heard(chief);
    let at = epoch_ms();
    let row = Row {
        key,
        update: update.clone(),
        at,
        feed: feed.as_ref().map(|feed| feed.id().to_owned()),
    };
    core.chiefs().change(|saved| {
        let Some(seat) = saved.seats.get_mut(chief) else {
            return;
        };
        seat.rows.retain(|kept| kept.key != row.key);
        seat.rows.push(row);
        while seat.rows.len() > MOST_ROWS {
            let first = |going: &dyn Fn(&Row) -> bool| seat.rows.iter().position(going);
            let gone = first(&|row| row.key == "week").unwrap_or(0);
            seat.rows.remove(gone);
        }
    });
    if let Some(feed) = feed {
        emit_row(&feed, chief, update, at);
    }
}

pub(crate) fn chat_ready(core: &Core, chat: &Chat) {
    if *chat.saved_reading.borrow() {
        return;
    }
    rows_missing(core, chat.agent_id(), &chat.feed);
}

pub(crate) fn rows_missing(core: &Core, agent: &str, feed: &Arc<Feed>) {
    let id = feed.id().to_owned();
    let missing: Vec<(Value, u64)> = {
        let mut saved = core.chiefs().state.locked();
        let saved = &mut *saved;
        let seat_rows = (saved.seats.get_mut(agent)).map(|seat| &mut seat.rows);
        let mut lines = saved.lines.get_mut(agent);
        if let Some(lines) = lines.as_deref_mut() {
            lines.retain(|row| !row.key.starts_with("page|"));
        }
        let missing: Vec<(Value, u64)> = (seat_rows.into_iter().chain(lines))
            .flat_map(|rows| rows.iter_mut())
            .filter(|row| row.feed.as_deref() != Some(id.as_str()))
            .map(|row| {
                row.feed = Some(id.clone());
                (row.update.clone(), row.at)
            })
            .collect();
        if !missing.is_empty() {
            core.chiefs().kept.save_soon(&*saved);
        }
        missing
    };
    for (update, at) in missing {
        emit_row(feed, agent, update, at);
    }
}

pub(crate) fn feed_moved(core: &Core, agent: &str, from: &str, to: &str) {
    core.chiefs().change(|saved| {
        let seat_rows = (saved.seats.get_mut(agent)).map(|seat| &mut seat.rows);
        let lines = saved.lines.get_mut(agent);
        for row in (seat_rows.into_iter().chain(lines)).flat_map(|rows| rows.iter_mut()) {
            if row.feed.as_deref() == Some(from) {
                row.feed = Some(to.to_owned());
            }
        }
    });
}

fn emit_row(feed: &Arc<Feed>, agent: &str, mut update: Value, at: u64) {
    sikemux_fold::update::stamp_replayed(&mut update, Some(at), false);
    let session = (feed.start()).map_or_else(|| agent.to_owned(), |start| start.session_id);
    feed.emit(
        sikemux_fold::ChatEventKind::SessionUpdate,
        json!({ "sessionId": session, "update": update }),
    );
}

fn first_sentence(text: &str) -> String {
    quoted(&sentence(text))
}

fn sentence(text: &str) -> String {
    let line = crate::text::one_line(text);
    let end = line
        .char_indices()
        .find(|(at, c)| {
            matches!(c, '.' | '?' | '!')
                && line.get(at + 1..).is_some_and(|rest| rest.starts_with(' '))
        })
        .map_or(line.len(), |(at, _)| at + 1);
    crate::text::clipped(line.get(..end).unwrap_or(&line), LONGEST_QUOTE)
}

pub(crate) fn overruled(
    core: &Core,
    project: &str,
    goal: Option<u64>,
    decision: (u64, &str),
    told: Vec<String>,
) {
    let (id, text) = decision;
    let named = match goal {
        Some(goal) => format!("decision {id} of goal #{goal}"),
        None => format!("decision {id} of the project"),
    };
    let said = first_sentence(text);
    let kept = format!(
        "Decisions like the person's overruled {named} are theirs to make: raise them as a call. It read, as an agent wrote it: {said}"
    );
    let words = crate::text::one_line(&kept);
    let rule = super::super::memory::keep_persons_rule(core, project, kept)
        .inspect_err(|error| eprintln!("sikemux core: an Overrule kept no rule: {error}"))
        .ok();
    core.chiefs().change(|saved| {
        let overrule = Overrule { rule, words, told };
        saved
            .overrules
            .insert(overrule_key(project, goal, id), overrule);
    });
    let title = match rule {
        Some(_) => "Overruled. Decisions like this come to you from now on",
        None => "Overruled",
    };
    let (org, waiting) = (rule.map(|rule| super::super::memory::kept_for_org(core, project, rule)))
        .unwrap_or_default();
    let shown = OverruledDecision {
        project: project.to_owned(),
        goal,
        decision: id,
        text: sentence(text),
        rule,
        org,
        waiting,
        undone: false,
        still_kept: false,
        stopped_auto: false,
    };
    let update = sikemux_fold::update::overruled_notice(title, shown);
    decided_line_moved(core, project, goal, id, &update);
    let Some(chief) = chief_at(core, project) else {
        return;
    };
    put_row(
        core,
        &chief,
        format!("overrule|{}", overrule_key(project, goal, id)),
        update,
    );
    let from_now_on = match rule {
        Some(_) => " Decisions like it are theirs from now on: raise them as a call.",
        None => "",
    };
    note(
        core,
        &chief,
        format!("The person overruled {named}, which an agent wrote as {said}.{from_now_on}"),
    );
}

pub(crate) fn card_closed(core: &Core, project: &str, card: u64, title: &str, commit: &str) {
    core.activity_log().record_work_completed("all");
    let Some(chief) = chief_at(core, project) else {
        return;
    };
    let line = ClosedCard {
        project: project.to_owned(),
        card,
        title: title.to_owned(),
        commit: commit.to_owned(),
        reopened: false,
    };
    let update = sikemux_fold::update::closed_card_notice("Closed by itself", line);
    put_row(core, &chief, closed_key(project, card), update);
}

pub(crate) fn card_reopened(core: &Core, project: &str, card: u64) {
    core.activity_log().record_work_reopened("all");
    let Some(chief) = chief_at(core, project) else {
        return;
    };
    let key = closed_key(project, card);
    let line = core.chiefs().read(&chief, |seat| {
        let row = seat.rows.iter().find(|row| row.key == key)?;
        serde_json::from_value::<ClosedCard>(row.update.get("closedCard")?.clone()).ok()
    });
    let Some(mut line) = line.flatten() else {
        return;
    };
    line.reopened = true;
    let update = sikemux_fold::update::closed_card_notice("Closed by itself, then reopened", line);
    put_row(core, &chief, key, update);
}

fn closed_key(project: &str, card: u64) -> String {
    format!("closed|{project}|{card}")
}

pub(crate) fn decided(core: &Core, project: &str, goal: Option<u64>, decision: &Decision) {
    let Some(agent) = decision.learned.agent.as_deref() else {
        return;
    };
    let said = std::iter::once(&decision.text).chain(&decision.why);
    if decision.holder.is_none() || said.into_iter().any(|words| may_hold_secret(words)) {
        return;
    }
    let line = DecidedLine {
        project: project.to_owned(),
        goal,
        decision: decision.id,
        text: sentence(&decision.text),
        why: decision.why.as_deref().map(sentence),
    };
    let feed = core.chats().heard(agent);
    let row = Row {
        key: decided_key(project, goal, decision.id),
        update: sikemux_fold::update::decided_notice(line),
        at: epoch_ms(),
        feed: feed.as_ref().map(|feed| feed.id().to_owned()),
    };
    core.chiefs().change(|saved| {
        let lines = saved.lines.entry(agent.to_owned()).or_default();
        lines.push(row.clone());
        if lines.len() > MOST_ROWS {
            lines.remove(0);
        }
    });
    if let Some(feed) = feed {
        emit_row(&feed, agent, row.update, row.at);
    }
}

fn decided_line_moved(core: &Core, project: &str, goal: Option<u64>, id: u64, update: &Value) {
    let exact = decided_key(project, goal, id);
    let prefix = format!("decided|{project}|");
    let suffix = format!("|{id}");
    let moved: Vec<(String, u64, Option<Arc<Feed>>)> = core.chiefs().change(|saved| {
        (saved.lines.iter_mut())
            .filter_map(|(agent, lines)| {
                let at = lines
                    .iter()
                    .position(|line| line.key == exact)
                    .or_else(|| {
                        lines.iter().position(|line| {
                            line.key.starts_with(&prefix) && line.key.ends_with(&suffix)
                        })
                    })?;
                let line = lines.get_mut(at)?;
                let feed = core.chats().heard(agent);
                line.update = update.clone();
                line.feed = feed.as_ref().map(|feed| feed.id().to_owned());
                Some((agent.clone(), line.at, feed))
            })
            .collect()
    });
    for (agent, at, feed) in moved {
        if let Some(feed) = feed {
            emit_row(&feed, &agent, update.clone(), at);
        }
    }
}

pub(crate) fn page_shown(core: &Core, page: LastPage) {
    let at = epoch_ms();
    core.chiefs().change(|saved| {
        saved.last_pages.insert(page.agent_id.clone(), (page, at));
    });
}

pub(crate) fn put_line(core: &Core, agent: &str, key: &str, update: Value) {
    let feed = core.chats().heard(agent);
    let at = core.chiefs().change(|saved| {
        let lines = saved.lines.entry(agent.to_owned()).or_default();
        let feed = feed.as_ref().map(|feed| feed.id().to_owned());
        if let Some(line) = lines.iter_mut().find(|line| line.key == key) {
            line.update = update.clone();
            line.feed = feed;
            return line.at;
        }
        let at = epoch_ms();
        lines.push(Row {
            key: key.to_owned(),
            update: update.clone(),
            at,
            feed,
        });
        if lines.len() > MOST_ROWS {
            lines.remove(0);
        }
        at
    });
    if let Some(feed) = feed {
        emit_row(&feed, agent, update, at);
    }
}

pub(crate) fn lines_under(core: &Core, prefix: &str) -> Vec<(String, Value)> {
    let saved = core.chiefs().state.locked();
    (saved.lines.iter())
        .flat_map(|(agent, lines)| {
            (lines.iter())
                .filter(|line| line.key.starts_with(prefix))
                .map(|line| (agent.clone(), line.update.clone()))
        })
        .collect()
}

pub(crate) fn own_lines(core: &Core, agent: &str, prefix: &str) -> Vec<(Value, u64)> {
    let saved = core.chiefs().state.locked();
    (saved.lines.get(agent).into_iter().flatten())
        .filter(|line| line.key.starts_with(prefix))
        .map(|line| (line.update.clone(), line.at))
        .collect()
}

pub(crate) fn drop_lines(core: &Core, key: &str) {
    core.chiefs().change(|saved| {
        for lines in saved.lines.values_mut() {
            lines.retain(|line| line.key != key);
        }
    });
}

pub(crate) fn change_lines(core: &Core, prefix: &str, mut change: impl FnMut(&mut Value) -> bool) {
    let moved: Vec<(String, Value, u64, Option<Arc<Feed>>)> = core.chiefs().change(|saved| {
        let mut moved = Vec::new();
        for (agent, lines) in saved.lines.iter_mut() {
            for line in lines.iter_mut().filter(|line| line.key.starts_with(prefix)) {
                if !change(&mut line.update) {
                    continue;
                }
                let feed = core.chats().heard(agent);
                line.feed = feed.as_ref().map(|feed| feed.id().to_owned());
                moved.push((agent.clone(), line.update.clone(), line.at, feed));
            }
        }
        moved
    });
    for (agent, update, at, feed) in moved {
        if let Some(feed) = feed {
            emit_row(&feed, &agent, update, at);
        }
    }
}

pub(crate) fn last_page(core: &Core, agent: &str, within: u64) -> Option<LastPage> {
    let now = epoch_ms();
    let state = core.chiefs().state.locked();
    let (page, at) = state.last_pages.get(agent)?;
    (now.saturating_sub(*at) <= within).then(|| page.clone())
}

pub(crate) fn opened(core: &Core, agent: &str, opened: CallOpened) {
    let at = epoch_ms();
    core.chiefs().change(|saved| {
        let kept = saved.last_opened.entry(agent.to_owned()).or_default();
        kept.retain(|(was, _)| !same_place(was, &opened));
        kept.push((opened, at));
        if kept.len() > MOST_OPENED {
            kept.remove(0);
        }
    });
}

fn same_place(a: &CallOpened, b: &CallOpened) -> bool {
    match (a, b) {
        (CallOpened::File { path: a, .. }, CallOpened::File { path: b, .. }) => a == b,
        (CallOpened::Diff { checkout: a, .. }, CallOpened::Diff { checkout: b, .. }) => a == b,
        _ => false,
    }
}

pub(crate) fn opened_lately(core: &Core, agent: &str, within: u64) -> Vec<CallOpened> {
    let now = epoch_ms();
    let state = core.chiefs().state.locked();
    (state.last_opened.get(agent).into_iter().flatten().rev())
        .filter(|(_, at)| now.saturating_sub(*at) <= within)
        .map(|(opened, _)| opened.clone())
        .collect()
}

fn decided_key(project: &str, goal: Option<u64>, decision: u64) -> String {
    format!("decided|{}", overrule_key(project, goal, decision))
}

fn overrule_key(project: &str, goal: Option<u64>, decision: u64) -> String {
    format!(
        "{project}|{}|{decision}",
        goal.map_or_else(String::new, |goal| goal.to_string())
    )
}

/// The key a line or ruling has once its project moved, if it is one of that project's.
pub(super) fn moved_key(moving: &ProjectMove, key: &str) -> Option<String> {
    let (kind, rest) = ["closed|", "decided|", "overrule|", ""]
        .iter()
        .find_map(|kind| Some((*kind, key.strip_prefix(kind)?)))?;
    let rest = rest.strip_prefix(moving.from.folder.as_str())?;
    let mut numbers = rest.strip_prefix('|')?.split('|');
    let (first, second) = (numbers.next()?, numbers.next());
    let project = &moving.into.folder;
    if kind == "closed|" {
        return Some(closed_key(project, moving.moved_card(first.parse().ok()?)?));
    }
    let id: u64 = second?.parse().ok()?;
    let key = match first {
        "" => overrule_key(project, None, moving.moved_decision(id)?),
        goal => overrule_key(project, Some(moving.moved_card(goal.parse().ok()?)?), id),
    };
    Some(format!("{kind}{key}"))
}

/// Gives a moved line's own words the project and numbers its key now has.
pub(super) fn follow_line(moving: &ProjectMove, line: &mut Value) {
    match line {
        Value::Object(fields) => {
            if fields.get("project").and_then(Value::as_str) == Some(&moving.from.folder) {
                fields.insert("project".into(), json!(moving.into.folder));
                let goal = fields.get("goal").and_then(Value::as_u64);
                for name in ["card", "goal"] {
                    if let Some(card) = fields.get(name).and_then(Value::as_u64) {
                        fields.insert(name.into(), json!(moving.card(card)));
                    }
                }
                if let (None, Some(id)) = (goal, fields.get("decision").and_then(Value::as_u64)) {
                    fields.insert("decision".into(), json!(moving.decision(id)));
                }
            }
            fields
                .values_mut()
                .for_each(|value| follow_line(moving, value));
        }
        Value::Array(values) => values
            .iter_mut()
            .for_each(|value| follow_line(moving, value)),
        _ => {}
    }
}

pub(crate) fn kept_by_overrule(core: &Core, project: &str, id: u64) -> bool {
    let prefix = format!("{project}|");
    (core.chiefs().state.locked().overrules.iter())
        .any(|(key, overrule)| key.starts_with(&prefix) && overrule.rule == Some(id))
}

pub(crate) fn rule_changed(core: &Core, line: RuleChange, agent: &str) {
    let title = match (&line.commit, &line.was) {
        (Some(_), _) => "Now a check",
        (None, Some(_)) => "Rule changed",
        (None, None) => "Rule removed",
    };
    rule_line(core, line, title, agent);
}

pub(crate) fn rule_back(core: &Core, line: RuleChange, agent: &str) {
    rule_line(core, line, "Rule back", agent);
}

pub(crate) fn rule_moved(core: &Core, line: RuleChange) {
    if let Some(chief) = chief_at(core, &line.project) {
        let key = rule_key(&line);
        put_row(
            core,
            &chief,
            key,
            sikemux_fold::update::rule_change_notice("Rule moved", line),
        );
    }
}

fn rule_line(core: &Core, line: RuleChange, title: &str, agent: &str) {
    let key = rule_key(&line);
    let chief = chief_at(core, &line.project);
    match chief {
        Some(chief) => {
            let update = sikemux_fold::update::rule_change_notice(title, line);
            put_row(core, &chief, key, update);
        }
        None => in_chat(core, key, line, title, agent),
    }
}

fn in_chat(core: &Core, key: String, line: RuleChange, title: &str, agent: &str) {
    let update = sikemux_fold::update::rule_change_notice(title, line.clone());
    (core.chiefs().lines_in_chats.locked()).insert(key, (agent.to_owned(), line));
    if let Some(feed) = core.chats().heard(agent) {
        emit_row(&feed, agent, update, epoch_ms());
    }
}

pub(crate) fn rule_lines_back(core: &Core, project: &str, back: impl Fn(&RuleChange) -> bool) {
    let picked = |line: &RuleChange| line.project == project && !line.restored && back(line);
    if let Some(chief) = chief_at(core, project) {
        let lines = core.chiefs().read(&chief, |seat| {
            (seat.rows.iter())
                .filter_map(|row| {
                    serde_json::from_value(row.update.get("ruleChange")?.clone()).ok()
                })
                .filter(|line| picked(line))
                .collect::<Vec<RuleChange>>()
        });
        for mut line in lines.unwrap_or_default() {
            line.restored = true;
            let key = rule_key(&line);
            put_row(core, &chief, key, rule_back_notice(line));
        }
    }
    let in_chats: Vec<(String, String, RuleChange)> =
        (core.chiefs().lines_in_chats.locked().iter())
            .filter(|(_, (_, line))| picked(line))
            .map(|(key, (agent, line))| (key.clone(), agent.clone(), line.clone()))
            .collect();
    for (key, agent, mut line) in in_chats {
        line.restored = true;
        in_chat(core, key, line, "Rule back", &agent);
    }
}

fn rule_back_notice(line: RuleChange) -> Value {
    sikemux_fold::update::rule_change_notice("Rule back", line)
}

fn rule_key(line: &RuleChange) -> String {
    let moved = if line.moved { "|moved" } else { "" };
    format!("rule|{}|{}{moved}", line.project, line.rule)
}

pub(crate) fn undoable(
    core: &Core,
    project: &str,
    goal: Option<u64>,
    decision: u64,
) -> Result<Overrule, String> {
    let key = overrule_key(project, goal, decision);
    (core.chiefs().state.locked().overrules.get(&key).cloned())
        .ok_or_else(|| "Only a decision you overruled can be put back".to_owned())
}

pub(crate) async fn overrule_undone(
    core: &Arc<Core>,
    project: &str,
    goal: Option<u64>,
    decision: (u64, &str),
    overrule: Overrule,
) {
    let (id, text) = decision;
    core.chiefs()
        .change(|saved| saved.overrules.remove(&overrule_key(project, goal, id)));
    let still_kept = overrule.rule.is_some_and(|rule| {
        super::super::memory::retire_persons_rule(core, project, rule, &overrule.words)
            .inspect_err(|error| {
                eprintln!("sikemux core: an undone Overrule's rule was not retired: {error}");
            })
            .is_err()
            && super::super::memory::still_held(core, project, rule)
    });
    let said = first_sentence(text);
    let stands = format!(
        "The person undid their overrule of this decision, which an agent wrote as {said}. It stands again: go by it."
    );
    for agent in overrule.told {
        let why = "because the person undid their overrule of a decision you heard of";
        if let Err(error) =
            super::super::messages::work_from_sikemux(core, agent, stands.clone(), why).await
        {
            eprintln!("sikemux core: an agent did not hear an Overrule was undone: {error}");
        }
    }
    let undone = OverruledDecision {
        project: project.to_owned(),
        goal,
        decision: id,
        text: sentence(text),
        rule: overrule.rule,
        org: None,
        waiting: false,
        undone: true,
        still_kept,
        stopped_auto: false,
    };
    let update = sikemux_fold::update::overruled_notice("Overrule undone", undone);
    decided_line_moved(core, project, goal, id, &update);
    if let Some(chief) = chief_at(core, project) {
        put_row(
            core,
            &chief,
            format!("overrule|{}", overrule_key(project, goal, id)),
            update,
        );
        let named = match goal {
            Some(goal) => format!("decision {id} of goal #{goal}"),
            None => format!("decision {id} of the project"),
        };
        note(
            core,
            &chief,
            format!(
                "The person undid their overrule of {named}, which an agent wrote as {said}. It stands again."
            ),
        );
    }
}
