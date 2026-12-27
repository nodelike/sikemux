use serde::Deserialize;
use serde_json::Value;
use sikemux_view::chat::{
    AgentLetter, AgentNotice, AsyncTask, ChatPart, ChatRole, ClosedCard, EndedTasks, FailureKind,
    KeptRule, LetterKind, NoticeSeverity, NoticeState, OverruledDecision, RuleChange, SignInCard,
    SubagentCard, SubagentState, TaskNotice, TaskState, TaskUsage, TurnStart,
};

use crate::parse::{
    notice_state, replayed_turn_start, subagent_state, task_state, text_of, workflow_agents,
};
use crate::state::{CardPlace, Row, Transcript, Within};
use crate::update::stamped_at;
use crate::{ended, send, Fold};

impl Fold {
    pub(crate) fn patch_card(&mut self, session: &str, patch: impl FnOnce(&mut SubagentCard)) {
        let Some(place) = self.cards.get(session) else {
            return;
        };
        let (within, row, part) = (place.within.clone(), place.row.clone(), place.part);
        let Some(transcript) = self.transcript(&within) else {
            return;
        };
        let Some(position) = transcript.position(&row) else {
            return;
        };
        let Some(held) = transcript.rows.get_mut(position) else {
            return;
        };
        let Some(ChatPart::Subagent { subagent, .. }) = held.msg.parts.get_mut(part) else {
            return;
        };
        let before = subagent.clone();
        patch(subagent);
        if *subagent == before {
            return;
        }
        held.touch_part(part);
        transcript.touch(position);
        self.note_main_change(&within, position);
        if within.is_none() {
            self.refresh_running_subagents();
        }
    }

    pub(crate) fn refresh_running_subagents(&mut self) {
        let running: Vec<SubagentCard> = self
            .main
            .rows
            .iter()
            .flat_map(|row| row.msg.parts.iter())
            .filter_map(|part| match part {
                ChatPart::Subagent { subagent, .. } if subagent.state == SubagentState::Running => {
                    Some(subagent.clone())
                }
                _ => None,
            })
            .collect();
        if running != self.head.running_subagents {
            self.head.running_subagents = running;
            self.set_head("runningSubagents");
        }
    }

    pub(crate) fn spawn_subagent(&mut self, index: u64, within: &Within, update: &Value) -> bool {
        let Some(session) = text_of(update.get("subagentSessionId")) else {
            return false;
        };
        if self.cards.contains_key(session) {
            self.patch_card(session, |card| {
                if card.state != SubagentState::Running {
                    card.state = SubagentState::Running;
                    if let Some(can_stop) = update.get("canStop").and_then(Value::as_bool) {
                        card.can_stop = can_stop;
                    }
                }
            });
            return false;
        }
        let card = SubagentCard {
            session_id: session.to_owned(),
            name: text_of(update.get("name")).unwrap_or("Subagent").to_owned(),
            task: text_of(update.get("task")).unwrap_or_default().to_owned(),
            state: SubagentState::Running,
            tokens: None,
            calls: 0,
            model: text_of(update.get("model")).map(str::to_owned),
            last_tool: None,
            can_stop: update.get("canStop").and_then(Value::as_bool) == Some(true),
        };
        let after_text = self
            .transcript(within)
            .and_then(|transcript| transcript.rows.last())
            .is_some_and(super::stream::row_has_visible_text);
        let Some((row, part)) = self.append_part(
            index,
            within,
            |id| ChatPart::Subagent { id, subagent: card },
            after_text,
        ) else {
            return false;
        };
        self.cards.insert(
            session.to_owned(),
            CardPlace {
                within: within.clone(),
                row,
                part,
            },
        );
        self.subs.insert(session.to_owned(), Transcript::default());
        if within.is_none() {
            self.refresh_running_subagents();
        }
        true
    }

    pub(crate) fn set_subagent_state(&mut self, update: &Value, at: u64) {
        let (Some(session), Some(state)) = (
            text_of(update.get("subagentSessionId")),
            text_of(update.get("state")).and_then(subagent_state),
        ) else {
            return;
        };
        if state != SubagentState::Running {
            self.settle_transcript(&Some(session.to_owned()), at, true);
        }
        self.patch_card(session, |card| card.state = state);
    }

    pub(crate) fn spawn_task(&mut self, update: &Value) {
        let Some(id) = text_of(update.get("asyncTaskId")) else {
            return;
        };
        if self.head.tasks.iter().any(|task| task.async_task_id == id) {
            return;
        }
        self.head.tasks.push(AsyncTask {
            async_task_id: id.to_owned(),
            name: text_of(update.get("name"))
                .unwrap_or("Background task")
                .to_owned(),
            task_type: text_of(update.get("taskType"))
                .unwrap_or_default()
                .to_owned(),
            description: text_of(update.get("description"))
                .unwrap_or_default()
                .to_owned(),
            state: TaskState::Running,
            can_stop: update.get("canStop") == Some(&Value::Bool(true)),
            summary: None,
            last_tool_name: None,
            output_file_path: text_of(update.get("outputFilePath")).map(str::to_owned),
            usage: None,
            owner: text_of(update.get("owner")).map(str::to_owned),
            agents: Vec::new(),
        });
        self.set_head("tasks");
    }

    pub(crate) fn patch_task(&mut self, index: u64, update: &Value) {
        let id = text_of(update.get("asyncTaskId"));
        let Some(position) = self
            .head
            .tasks
            .iter()
            .position(|task| Some(task.async_task_id.as_str()) == id)
        else {
            return;
        };
        let state = text_of(update.get("state")).and_then(task_state);
        // A task that reached its end has nothing left to watch or stop, so it
        // leaves the composer and says how it went in the transcript instead.
        if let Some(ended @ (TaskState::Completed | TaskState::Failed | TaskState::Stopped)) = state
        {
            let task = self.head.tasks.remove(position);
            self.set_head("tasks");
            let notice = TaskNotice {
                name: task.name.clone(),
                state: match ended {
                    TaskState::Completed => NoticeState::Completed,
                    TaskState::Failed => NoticeState::Failed,
                    _ => NoticeState::Stopped,
                },
                summary: text_of(update.get("summary"))
                    .map(str::to_owned)
                    .or(task.summary),
                task_type: (!task.task_type.is_empty()).then_some(task.task_type),
                subagent: None,
            };
            let between = !self.head.running;
            self.add_notice(
                index,
                &task.async_task_id,
                notice,
                stamped_at(update),
                between,
            );
            return;
        }
        let Some(task) = self.head.tasks.get_mut(position) else {
            return;
        };
        let text = |key: &str| text_of(update.get(key)).map(str::to_owned);
        if let Some(state) = state {
            task.state = state;
        }
        if let Some(description) = text("description") {
            task.description = description;
        }
        task.summary = text("summary").or(task.summary.take());
        task.last_tool_name = text("lastToolName").or(task.last_tool_name.take());
        task.output_file_path = text("outputFilePath").or(task.output_file_path.take());
        if let Some(usage) = update.get("usage").and_then(|usage| {
            Some(TaskUsage {
                total_tokens: usage.get("totalTokens")?.as_u64()?,
                tool_uses: usage.get("toolUses")?.as_u64()?,
                duration_ms: usage.get("durationMs")?.as_u64()?,
            })
        }) {
            task.usage = Some(usage);
        }
        if let Some(agents) = update.get("agents").and_then(workflow_agents) {
            task.agents = agents;
        }
        self.set_head("tasks");
    }

    /// Work that ends while the agent is idle is what wakes it, so its notice
    /// stands between the turns, saying why the next one began, rather than at
    /// the end of the last one.
    pub(crate) fn add_notice(
        &mut self,
        index: u64,
        task: &str,
        notice: TaskNotice,
        at: Option<u64>,
        between: bool,
    ) {
        if !self.notices.insert(task.to_owned()) {
            return;
        }
        if notice.subagent.is_none() {
            self.add_ended_task(index, notice, at, between);
            return;
        }
        if !between {
            self.append_part(index, &None, |id| ChatPart::Notice { id, notice }, false);
            return;
        }
        self.push_between(index, at, |id| ChatPart::Notice { id, notice });
    }

    /// A task that ended during a turn joins that turn's line of ended tasks, and one that ended
    /// while the agent was idle joins the line just before it when nothing came since; otherwise
    /// it starts a line of its own.
    pub(crate) fn add_ended_task(
        &mut self,
        index: u64,
        notice: TaskNotice,
        at: Option<u64>,
        between: bool,
    ) {
        let turn_tasks = self.turn_tasks.clone();
        let Some(transcript) = self.transcript(&None) else {
            return;
        };
        let rows = &transcript.rows;
        let joins = if between {
            (rows.iter().enumerate().next_back())
                .filter(|(_, last)| last.msg.role == ChatRole::Assistant && !last.local)
                .map(|(at, last)| (at, last.msg.parts.len().saturating_sub(1)))
        } else {
            turn_tasks.and_then(|(row, part)| Some((transcript.position(&row)?, part)))
        };
        let joins = joins.filter(|&(position, part)| {
            matches!(
                transcript
                    .rows
                    .get(position)
                    .and_then(|row| row.msg.parts.get(part)),
                Some(ChatPart::Tasks { .. })
            )
        });
        if let Some((position, row, part)) = joins
            .and_then(|(position, part)| Some((position, transcript.rows.get_mut(position)?, part)))
        {
            if let Some(ChatPart::Tasks { tasks, .. }) = row.msg.parts.get_mut(part) {
                ended::add(tasks, notice);
            }
            row.touch_part(part);
            transcript.touch(position);
            self.note_main_change(&None, position);
            return;
        }
        let mut tasks = EndedTasks::default();
        ended::add(&mut tasks, notice);
        let part = |id| ChatPart::Tasks { id, tasks };
        if between {
            self.push_between(index, at, part);
        } else {
            self.turn_tasks = self.append_part(index, &None, part, false);
        }
    }

    /// A row of its own between the turns, holding only `part`.
    pub(crate) fn push_between(
        &mut self,
        index: u64,
        at: Option<u64>,
        part: impl FnOnce(String) -> ChatPart,
    ) -> Option<(String, usize)> {
        self.close_open_assistant(&None, false);
        let id = self.row_id(index, &None);
        let mut row = Row::new(id, ChatRole::Assistant, index);
        row.msg.opens_turn = Some(TurnStart { at });
        let part_id = row.open_part();
        row.push_part(part(part_id));
        let place = (row.msg.id.clone(), row.msg.parts.len() - 1);
        let position = self.main.push(row);
        self.note_main_change(&None, position);
        Some(place)
    }

    /// Claude Code tells itself a background task ended in a tag the person
    /// never sees. History keeps it, and it is the only record of why the next
    /// turn began.
    pub(crate) fn harness_notice(&mut self, index: u64, update: &Value) -> bool {
        let Some(text) = update.pointer("/content/text").and_then(Value::as_str) else {
            return false;
        };
        if !text.contains("<task-notification>") {
            return false;
        }
        let tag = |name: &str| -> Option<String> {
            let open = format!("<{name}>");
            let close = format!("</{name}>");
            let start = text.find(&open)? + open.len();
            let (inside, _) = text.get(start..)?.split_once(&close)?;
            Some(inside.trim().to_owned())
        };
        let (Some(task), Some(state)) = (
            tag("task-id"),
            tag("status").as_deref().and_then(notice_state),
        ) else {
            return true;
        };
        let summary = tag("summary");
        let name = summary
            .as_deref()
            .and_then(|summary| {
                let (_, after) = summary.split_once('"')?;
                let (name, _) = after.split_once('"')?;
                (!name.is_empty()).then(|| name.to_owned())
            })
            .or(summary)
            .unwrap_or_else(|| "Background task".into());
        // History marks the notice that woke the agent; one that came mid-turn belongs to that turn.
        let woke = !self.head.running && replayed_turn_start(update).is_some();
        let notice = TaskNotice {
            name,
            state,
            summary: None,
            task_type: None,
            subagent: text_of(update.get("subagentSessionId")).map(str::to_owned),
        };
        self.add_notice(index, &task, notice, stamped_at(update), woke);
        true
    }

    pub(crate) fn agent_notice(&mut self, index: u64, update: &Value) {
        let letter =
            (update.get("letter")).and_then(|letter| AgentLetter::deserialize(letter).ok());
        if let Some(letter) = letter {
            self.push_letter(index, stamped_at(update), letter);
            return;
        }
        let Some(title) = text_of(update.get("title")) else {
            return;
        };
        // The stopped task's own line already says so.
        if title == "Task stopped by user" {
            return;
        }
        if update.get("workerPage").is_some() {
            return;
        }
        let severity = match text_of(update.get("severity")) {
            Some("warning") => NoticeSeverity::Warning,
            Some("error") => NoticeSeverity::Error,
            _ => NoticeSeverity::Info,
        };
        let notice = AgentNotice {
            severity,
            title: title.to_owned(),
            description: text_of(update.get("description")).map(str::to_owned),
            goal: update
                .get("goal")
                .and_then(|goal| serde_json::from_value(goal.clone()).ok()),
            rule: update
                .get("rule")
                .and_then(|rule| serde_json::from_value(rule.clone()).ok()),
            overruled: update
                .get("overruled")
                .and_then(|overruled| serde_json::from_value(overruled.clone()).ok()),
            week: update
                .get("week")
                .and_then(|week| serde_json::from_value(week.clone()).ok()),
            rule_change: update
                .get("ruleChange")
                .and_then(|rule_change| serde_json::from_value(rule_change.clone()).ok()),
            decided: update
                .get("decided")
                .and_then(|decided| serde_json::from_value(decided.clone()).ok()),
            closed_card: update
                .get("closedCard")
                .and_then(|closed| serde_json::from_value(closed.clone()).ok()),
            sign_in: update
                .get("signIn")
                .and_then(|card| serde_json::from_value(card.clone()).ok()),
        };
        if let Some(card) = notice.sign_in.as_ref() {
            if self.sign_in_again(card) {
                return;
            }
            if card.open() {
                self.earlier_sign_ins_leave(&card.agent_id);
            }
        }
        if let Some(overruled) = notice.overruled.as_ref() {
            if self.decision_line_moved(overruled, &notice.title) {
                return;
            }
        }
        if notice.decided.is_some() && self.head.running {
            (self.decided_in_turn).push((index, stamped_at(update), notice));
            return;
        }
        if let Some(updated) = notice.rule.as_ref() {
            if self.kept_rule_updated(updated, &notice.title) {
                return;
            }
        }
        if let Some(back) = notice
            .rule_change
            .as_ref()
            .filter(|rule_change| rule_change.restored)
        {
            if self.rule_restored(back) || back.back_by.is_none() {
                return;
            }
        }
        if let Some(reopened) = notice.closed_card.as_ref().filter(|closed| closed.reopened) {
            if self.card_reopened(reopened, &notice.title) {
                return;
            }
        }
        // A chat a usage limit stopped says when it resumes, or that it no longer will.
        if let Some(failure) = self
            .head
            .failure
            .as_mut()
            .filter(|failure| failure.kind == FailureKind::Limit)
        {
            if update.get("resumesAt").is_some() {
                failure.resumes_at = update.get("resumesAt").and_then(Value::as_u64);
                self.head_dirty.insert("failure");
            }
            if let Some(other) = text_of(update.get("carryOnWith")) {
                failure.carry_on_with = Some(other.to_owned());
                self.head_dirty.insert("failure");
            }
        }
        // Between turns a goal's line, a decision's, an Overrule's and a week's count stand on their own, so
        // the turn before keeps its fold and line.
        let own_line = notice.goal.is_some()
            || notice.overruled.is_some()
            || notice.decided.is_some()
            || notice.rule.as_ref().is_some_and(|rule| rule.undone)
            || notice.week.is_some()
            || notice.rule_change.is_some()
            || notice.closed_card.is_some()
            || notice.sign_in.is_some();
        if own_line && !self.head.running {
            let at = stamped_at(update);
            self.push_between(index, at, |id| ChatPart::AgentNotice { id, notice });
            return;
        }
        self.append_part(
            index,
            &None,
            |id| ChatPart::AgentNotice { id, notice },
            false,
        );
    }

    pub(crate) fn push_letter(&mut self, index: u64, at: Option<u64>, mut letter: AgentLetter) {
        let mid_turn = self.head.running;
        if !mid_turn {
            self.close_open_assistant(&None, true);
        }
        if letter.kind == LetterKind::Answer && !letter.question.is_empty() {
            letter.question_tree = Some(send::read(&letter.question));
        } else {
            letter.tree = Some(send::read(&letter.text));
        }
        let mut row = Row::new(self.row_id(index, &None), ChatRole::User, index);
        row.local = true;
        row.mid_turn = mid_turn;
        row.msg.sent_at = at;
        row.msg.letters = vec![letter];
        let position = self.main.push(row);
        self.note_main_change(&None, position);
    }

    /// The chat shows one card of a page, its newest version, where it was last shown: every
    /// other card of page `id`, or of one titled the same, leaves.
    pub(crate) fn earlier_cards_leave(&mut self, id: &str, title: &str, kept: (&str, usize)) {
        let mut tools = Vec::new();
        for (position, row) in self.main.rows.iter().enumerate() {
            for (at, part) in row.msg.parts.iter().enumerate() {
                if (row.msg.id.as_str(), at) == kept {
                    continue;
                }
                if let ChatPart::Tool {
                    page: Some(page), ..
                } = part
                {
                    if page.id == id || page.title == title {
                        tools.push((position, at));
                    }
                }
            }
        }
        for &(position, at) in &tools {
            let Some(row) = self.main.rows.get_mut(position) else {
                continue;
            };
            if let Some(ChatPart::Tool { page, .. }) = row.msg.parts.get_mut(at) {
                *page = None;
            }
            row.touch_part(at);
            self.main.touch(position);
            self.note_main_change(&None, position);
        }
    }

    pub(crate) fn drop_main_part(&mut self, position: usize, at: usize) {
        let Some(row) = self.main.rows.get_mut(position) else {
            return;
        };
        row.drop_part(at);
        let id = row.msg.id.clone();
        let moves =
            |within: &Within, row: &str, part: usize| within.is_none() && row == id && part > at;
        for place in self.tools.values_mut() {
            if moves(&place.within, &place.row, place.part) {
                place.part -= 1;
            }
        }
        for place in self.cards.values_mut() {
            if moves(&place.within, &place.row, place.part) {
                place.part -= 1;
            }
        }
        if let Some((row, part)) = self.turn_tasks.as_mut() {
            if moves(&None, row, *part) {
                *part -= 1;
            }
        }
        self.main.touch(position);
        self.note_main_change(&None, position);
    }

    /// An agent that asks again has one open sign-in card, where it asked last.
    pub(crate) fn earlier_sign_ins_leave(&mut self, agent: &str) {
        let mut earlier = Vec::new();
        for (position, row) in self.main.rows.iter().enumerate() {
            for (at, part) in row.msg.parts.iter().enumerate() {
                if matches!(part, ChatPart::AgentNotice { notice, .. }
                    if notice.sign_in.as_ref().is_some_and(|card| card.agent_id == agent && card.open()))
                {
                    earlier.push((position, at));
                }
            }
        }
        for &(position, at) in earlier.iter().rev() {
            self.drop_main_part(position, at);
        }
    }

    /// A sign-in card moved on: the row that holds it shows it as it is now. Answers whether the
    /// chat held that row.
    pub(crate) fn sign_in_again(&mut self, card: &SignInCard) -> bool {
        let found = (self.main.rows.iter().enumerate().rev()).find_map(|(position, held)| {
            let part = held.msg.parts.iter().position(|part| {
                matches!(part, ChatPart::AgentNotice { notice, .. }
                if notice.sign_in.as_ref().is_some_and(|shown| shown.id == card.id))
            })?;
            Some((position, part))
        });
        let Some((position, part)) = found else {
            return false;
        };
        let Some(held) = self.main.rows.get_mut(position) else {
            return false;
        };
        if let Some(ChatPart::AgentNotice { notice, .. }) = held.msg.parts.get_mut(part) {
            notice.sign_in = Some(Box::new(card.clone()));
        }
        held.touch_part(part);
        self.main.touch(position);
        self.note_main_change(&None, position);
        true
    }

    /// A rule an agent took off the list or reworded is back: its line says so. Answers whether
    /// the chat held that line.
    /// The person reopened a card the board closed by itself: its line says so in place, rather
    /// than as a new line. Answers whether the chat held that line.
    pub(crate) fn card_reopened(&mut self, reopened: &ClosedCard, title: &str) -> bool {
        let found = (self.main.rows.iter().enumerate().rev()).find_map(|(position, held)| {
            let part = held.msg.parts.iter().position(|part| {
                matches!(part, ChatPart::AgentNotice { notice, .. }
                if notice.closed_card.as_ref().is_some_and(|line| {
                    line.project == reopened.project && line.card == reopened.card && !line.reopened
                }))
            })?;
            Some((position, part))
        });
        let Some((position, part)) = found else {
            return false;
        };
        let Some(held) = self.main.rows.get_mut(position) else {
            return false;
        };
        if let Some(ChatPart::AgentNotice { notice, .. }) = held.msg.parts.get_mut(part) {
            notice.closed_card = Some(Box::new(reopened.clone()));
            notice.title = title.to_owned();
        }
        held.touch_part(part);
        self.main.touch(position);
        self.note_main_change(&None, position);
        true
    }

    pub(crate) fn rule_restored(&mut self, back: &RuleChange) -> bool {
        let found = (self.main.rows.iter().enumerate().rev()).find_map(|(position, held)| {
            let part = held.msg.parts.iter().position(|part| {
                matches!(part, ChatPart::AgentNotice { notice, .. }
                if notice.rule_change.as_ref().is_some_and(|line| {
                    line.project == back.project && line.rule == back.rule && !line.restored
                }))
            })?;
            Some((position, part))
        });
        let Some((position, part)) = found else {
            return false;
        };
        let Some(held) = self.main.rows.get_mut(position) else {
            return false;
        };
        if let Some(ChatPart::AgentNotice { notice, .. }) = held.msg.parts.get_mut(part) {
            if let Some(line) = notice.rule_change.as_mut() {
                line.restored = true;
                line.back_by = back.back_by.clone();
                notice.title = "Rule back".to_owned();
            }
        }
        held.touch_part(part);
        self.main.touch(position);
        self.note_main_change(&None, position);
        true
    }

    /// The person removed or re-scoped a rule/fact kept from their words: its line in the chat
    /// updates in place rather than appending a new line. Answers whether the chat held that line.
    pub(crate) fn kept_rule_updated(&mut self, updated: &KeptRule, title: &str) -> bool {
        let found = (self.main.rows.iter().enumerate().rev()).find_map(|(position, held)| {
            let part = held.msg.parts.iter().position(|part| {
                matches!(part, ChatPart::AgentNotice { notice, .. }
                if notice.rule.as_ref().is_some_and(|rule| {
                    (&rule.project, rule.id) == (&updated.project, updated.id) && !rule.undone
                }))
            })?;
            Some((position, part))
        });
        let Some((position, part)) = found else {
            return false;
        };
        let Some(held) = self.main.rows.get_mut(position) else {
            return false;
        };
        if let Some(ChatPart::AgentNotice { notice, .. }) = held.msg.parts.get_mut(part) {
            if let Some(rule) = notice.rule.as_mut() {
                rule.undone = updated.undone;
                rule.store = updated.store;
                rule.org = updated.org.clone();
                rule.waiting = updated.waiting;
                rule.sensitive = updated.sensitive;
                if updated.sensitive {
                    rule.words.clear();
                } else if !updated.words.is_empty() {
                    rule.words = updated.words.clone();
                }
                notice.title = title.to_owned();
            }
        }
        held.touch_part(part);
        self.main.touch(position);
        self.note_main_change(&None, position);
        true
    }

    /// The person overruled a decision, or undid that: the chat's line for it, decided or
    /// overruled, says so in its place rather than as a new line. Answers whether the chat held
    /// that line.
    pub(crate) fn decision_line_moved(&mut self, now: &OverruledDecision, title: &str) -> bool {
        let key = (&now.project, now.goal, now.decision);
        let holds = |notice: &AgentNotice| {
            let decided = (notice.decided.as_ref())
                .is_some_and(|decided| (&decided.project, decided.goal, decided.decision) == key);
            let overruled = (notice.overruled.as_ref()).is_some_and(|overruled| {
                (&overruled.project, overruled.goal, overruled.decision) == key
            });
            decided || overruled
        };
        let waiting = (self.decided_in_turn.iter_mut()).find(|(_, _, notice)| holds(notice));
        if let Some((_, _, notice)) = waiting {
            notice.decided = None;
            notice.overruled = Some(Box::new(now.clone()));
            notice.title = title.to_owned();
            return true;
        }
        let found = (self.main.rows.iter().enumerate().rev()).find_map(|(position, held)| {
            let part = held.msg.parts.iter().position(
                |part| matches!(part, ChatPart::AgentNotice { notice, .. } if holds(notice)),
            )?;
            Some((position, part))
        });
        let Some((position, part)) = found else {
            return false;
        };
        let Some(held) = self.main.rows.get_mut(position) else {
            return false;
        };
        if let Some(ChatPart::AgentNotice { notice, .. }) = held.msg.parts.get_mut(part) {
            notice.decided = None;
            notice.overruled = Some(Box::new(now.clone()));
            notice.title = title.to_owned();
        }
        held.touch_part(part);
        self.main.touch(position);
        self.note_main_change(&None, position);
        true
    }

    /// The decisions held for the turn that stopped go under its reply, as part of it, or on a
    /// line of their own when it left no reply.
    pub(crate) fn place_decided(&mut self) {
        for (index, at, notice) in std::mem::take(&mut self.decided_in_turn) {
            let answered =
                (self.main.rows.last()).is_some_and(|last| last.msg.role == ChatRole::Assistant);
            match answered {
                true => {
                    self.append_part(
                        index,
                        &None,
                        |id| ChatPart::AgentNotice { id, notice },
                        false,
                    );
                }
                false => {
                    self.push_between(index, at, |id| ChatPart::AgentNotice { id, notice });
                }
            }
        }
    }
}
