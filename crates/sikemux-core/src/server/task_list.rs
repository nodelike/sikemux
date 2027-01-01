//! A project's one list of tasks: the calls open for the person, then the work on its board. The
//! Tasks view draws it and the chief's digest reads it.

use std::sync::Arc;

use sikemux_calls::board::BoardParams;
use sikemux_view::calls::{CallState, PersonCall};
use sikemux_view::task_list::{ProjectTasks, TaskFact, TaskHolder, TaskOf, TaskRow, TaskSection};

use super::board;
use super::connection::blocking;
use super::workspace_state::WorkspaceParts;
use super::Core;

pub(crate) async fn read(core: &Arc<Core>, params: BoardParams) -> Result<ProjectTasks, String> {
    let read = core.clone();
    blocking(move || {
        let folder = board::project_at(&read, &params.project)?;
        let mut tasks = of_folder(&read, &folder);
        super::peer::heed_asking_sync(&read, &mut tasks.shared_by);
        Ok(tasks)
    })
    .await
    .map_err(|error| error.to_string())
}

pub(crate) fn of_folder(core: &Core, folder: &str) -> ProjectTasks {
    let open_calls: Vec<PersonCall> = super::person_calls::shown(core)
        .into_iter()
        .filter(|call| call.state == CallState::Open && call.project == folder)
        .collect();
    let mut rows: Vec<TaskRow> = open_calls
        .iter()
        .filter(|call| call.waits_on_person())
        .map(call_row)
        .collect();
    let peer = super::peer::folder_snapshot(core, folder);
    let work_context = super::work::build_context(
        core,
        folder,
        sikemux_process::clock::epoch_ms(),
        open_calls,
        peer.tasks.clone(),
    );
    let (board_rows, work) = board::work::task_rows_and_work_stream(core, folder, work_context);
    rows.extend(board_rows);
    for holder in rows.iter_mut().filter_map(|row| row.holder.as_mut()) {
        if core.workspaces().agent(&holder.agent_id).is_none() {
            holder.face = core.faces().of_closed(&holder.agent_id);
            holder.cli = (core.names().ran_session(&holder.agent_id)).map(|ran| ran.provider);
        }
    }
    sikemux_base::sort::by(&mut rows, |one, other| {
        (one.section.cmp(&other.section)).then(other.since.cmp(&one.since))
    });
    ProjectTasks {
        project: folder.to_owned(),
        rows,
        teammates: peer.tasks,
        shared_by: peer.shared_by,
        asked: super::teammate_asks::of_project(core, folder),
        work: Some(work),
    }
}

fn call_row(call: &PersonCall) -> TaskRow {
    let count = |count: usize| u32::try_from(count).unwrap_or(u32::MAX);
    // What a teammate did with a request is only read: its one answer is no choice.
    let notice = call.work.is_some() && !call.is_work_request();
    TaskRow {
        of: TaskOf::Call {
            id: call.id.clone(),
        },
        section: TaskSection::ForYou,
        title: call.name().to_owned(),
        fact: Some(TaskFact::Call {
            choices: if notice { 0 } else { count(call.options.len()) },
            page: call.page.is_some(),
            pictures: count(
                call.options
                    .iter()
                    .filter(|option| option.picture.is_some())
                    .count(),
            ),
        }),
        holder: Some(TaskHolder {
            agent_id: call.asker.agent_id.clone(),
            name: call.asker.name.clone(),
            cli: None,
            face: None,
        }),
        since: call.raised_at,
        dropped: None,
        asked: false,
        proof: call.proof.clone(),
        task_id: call.task_id,
        work_id: call.work_id.clone(),
        ask_ids: vec![call.id.clone()],
        needs_you: true,
        lifecycle: sikemux_view::work::WorkLifecycle::Finite,
        standing: None,
        trigger_count: 0,
        rule_count: 0,
        suggested_rule_count: 0,
        summary: None,
        result: None,
        group: None,
        stage: None,
        external_url: None,
    }
}

/// The list as lines of the chief's digest: the queued tasks the person asked for, each by its
/// number, and how many sit in each section.
pub(crate) fn words(tasks: &ProjectTasks, ago: impl Fn(u64) -> String) -> Vec<String> {
    let asked: Vec<String> = (tasks.rows.iter())
        .filter(|row| row.asked && row.section == TaskSection::Queued)
        .filter_map(|row| match row.of {
            TaskOf::Task { id } => Some(format!("#{id} \"{}\", {}", row.title, ago(row.since))),
            TaskOf::Call { .. } => None,
        })
        .collect();
    let mut lines = Vec::new();
    if !asked.is_empty() {
        lines.push(format!(
            "What the person asked for that nobody is on (pass its work_id to {} or {}): {}",
            sikemux_base::cli::tool_hints::WORKER_SPAWN,
            sikemux_base::cli::tool_hints::MESSAGE,
            asked.join("; ")
        ));
    }
    let sections = [
        (TaskSection::ForYou, "for the person"),
        (TaskSection::Standing, "standing"),
        (TaskSection::Finished, "finished, needs verification"),
        (TaskSection::Moving, "moving"),
        (TaskSection::Queued, "queued"),
        (TaskSection::Dropped, "dropped"),
        (TaskSection::Verified, "verified and folded"),
    ];
    let counts: Vec<String> = (sections.into_iter())
        .filter_map(|(section, words)| {
            let count = (tasks.rows.iter())
                .filter(|row| row.section == section)
                .count();
            (count > 0).then(|| format!("{count} {words}"))
        })
        .collect();
    if !counts.is_empty() {
        lines.push(format!("Tasks: {}", counts.join(", ")));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::protocol::HarnessRequest;
    use crate::server::access::Peer;
    use crate::server::board::{Adding, BoardColumn, By, CardStatus};
    use crate::server::names::Adopted;
    use crate::server::person_calls;
    use crate::server::questions::{self, AnswerParams, AnswersParams};
    use crate::server::workspace::{add_project, AddProjectParams, AddProjectParamsExt};
    use crate::server::ServerCore;
    use serde_json::json;
    use sikemux_process::clock::epoch_ms;
    use sikemux_view::calls::SnoozeCallParams;

    #[tokio::test]
    async fn work_ask_linkage_derives_needs_you_without_double_counting_and_auto_transitions() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let project_dir = dir.path().join("work-ask-non-git");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&project_dir).unwrap();

        let core = Core::new(Default::default(), Some(&data)).unwrap();
        let project = add_project(&core, AddProjectParams::at(project_dir.clone()))
            .await
            .unwrap();
        let folder = project.path.to_string_lossy().into_owned();

        let draft = serde_json::from_value(json!({
            "id": "worker-1",
            "project": project.id,
            "title": "Worker",
            "cwd": folder,
            "provider": "claude",
            "launcher": "claude",
            "permissionMode": "auto",
        }))
        .unwrap();
        core.workspaces().put_agent_draft(draft).unwrap();
        core.names().adopt(
            Adopted {
                agent_id: "worker-1",
                name: "Worker",
                project: folder.clone(),
                parent: None,
                provider: "claude",
                reports: false,
                task: None,
            },
            ["worker-1".to_owned()].into(),
        );

        let (card1, _) = board::add_card(
            &core,
            &folder,
            &By::Agent("worker-1".into()),
            Adding {
                title: "Draft Q3 roadmap".into(),
                ..Adding::default()
            },
            Some("worker-1"),
        )
        .unwrap();
        let (card2, _) = board::add_card(
            &core,
            &folder,
            &By::Agent("worker-1".into()),
            Adding {
                title: "Prep board deck".into(),
                ..Adding::default()
            },
            Some("worker-1"),
        )
        .unwrap();
        let (card3, _) = board::add_card(
            &core,
            &folder,
            &By::Person,
            Adding {
                title: "Review Q3 budget".into(),
                ..Adding::default()
            },
            None,
        )
        .unwrap();

        // 1. Raise ask linked explicitly to card #1.
        let asked1 = questions::ask(
            &core,
            &HarnessRequest {
                id: "ask-1".into(),
                project: folder.clone(),
                agent_id: Some("worker-1".into()),
                method: "agent.ask".into(),
                params: json!({
                    "question": "Prioritize onboarding or billing first?",
                    "choices": ["Onboarding", "Billing"],
                    "task": card1,
                }),
            },
        )
        .await
        .unwrap();
        let ask1_id = asked1["id"].as_str().unwrap().to_owned();
        assert_eq!(asked1["delivery"], json!("saved_and_notified"));
        assert!(asked1["next"]
            .as_str()
            .is_some_and(|next| next.contains("do_not_retry")));
        questions::settle(&core);

        // Card #1 derives needs_you=true / BoardColumn::Needs; sibling card #2 owned by same
        // agent stays Progress with needs_you=false (zero cross-card double-counting).
        let board_view = board::project_view(&core, &folder);
        let c1 = board_view.cards.iter().find(|c| c.id == card1).unwrap();
        let c2 = board_view.cards.iter().find(|c| c.id == card2).unwrap();
        assert!(c1.needs_you);
        assert_eq!(c1.column, BoardColumn::Needs);
        assert_eq!(c1.active_asks, vec![ask1_id.clone()]);
        assert_eq!(c1.question.as_deref(), Some(ask1_id.as_str()));
        assert!(!c2.needs_you);
        assert_eq!(c2.column, BoardColumn::Progress);
        assert!(c2.active_asks.is_empty());

        // ProjectTasks reports 1 ForYou call row linked to card #1, Task #1 carries needs_you +
        // ask_ids, and needs_you_count() is 1 (zero Plane 1 + Plane 2 double-counting).
        let tasks = of_folder(&core, &folder);
        let for_you: Vec<_> = tasks
            .rows
            .iter()
            .filter(|r| r.section == TaskSection::ForYou)
            .collect();
        assert_eq!(for_you.len(), 1);
        assert_eq!(for_you[0].task_id, Some(card1));
        assert_eq!(for_you[0].work_id.as_deref(), Some("#1"));
        let task1_row = tasks
            .rows
            .iter()
            .find(|r| r.of == TaskOf::Task { id: card1 })
            .unwrap();
        assert!(task1_row.needs_you);
        assert_eq!(task1_row.ask_ids, vec![ask1_id.clone()]);
        assert_eq!(tasks.needs_you_count(), 1);

        // 2. Snoozing suppresses needs_you without breaking active_asks linkage; expiry restores it.
        let snooze_until = epoch_ms() + 60_000;
        person_calls::snooze(
            &core,
            &Peer::App,
            SnoozeCallParams {
                id: ask1_id.clone(),
                until: Some(snooze_until),
            },
        )
        .unwrap();
        let board_snoozed = board::project_view(&core, &folder);
        let c1_snoozed = board_snoozed.cards.iter().find(|c| c.id == card1).unwrap();
        assert_eq!(c1_snoozed.active_asks, vec![ask1_id.clone()]);
        assert!(!c1_snoozed.needs_you);
        assert_eq!(c1_snoozed.column, BoardColumn::Progress);
        let tasks_snoozed = of_folder(&core, &folder);
        assert_eq!(tasks_snoozed.needs_you_count(), 0);

        let (resurfaced, _) = person_calls::sweep_snoozes_at(&core, snooze_until + 1);
        assert!(resurfaced);
        let board_resurfaced = board::project_view(&core, &folder);
        let c1_resurfaced = board_resurfaced
            .cards
            .iter()
            .find(|c| c.id == card1)
            .unwrap();
        assert!(c1_resurfaced.needs_you);
        assert_eq!(c1_resurfaced.column, BoardColumn::Needs);
        assert_eq!(of_folder(&core, &folder).needs_you_count(), 1);

        // 3. Answering clears active_asks and transitions card #1 back to Progress (needs_you=false).
        questions::answer_all(
            &core,
            AnswersParams {
                answers: vec![AnswerParams {
                    id: ask1_id.clone(),
                    choice: Some(0),
                    ..AnswerParams::default()
                }],
            },
        )
        .await
        .unwrap();
        questions::settle(&core);
        let board_after_answer_1 = board::project_view(&core, &folder);
        let c1_done = board_after_answer_1
            .cards
            .iter()
            .find(|c| c.id == card1)
            .unwrap();
        assert!(c1_done.active_asks.is_empty());
        assert!(!c1_done.needs_you);
        assert_eq!(c1_done.status, CardStatus::Progress);
        assert_eq!(c1_done.column, BoardColumn::Progress);
        assert_eq!(of_folder(&core, &folder).needs_you_count(), 0);

        // 4. Linking an ask to an Open card (#3) via workId moves it to Progress/Needs, and
        // withdrawing restores CardStatus::Open; answering advances/keeps it in Progress.
        let asked3 = questions::ask(
            &core,
            &HarnessRequest {
                id: "ask-3".into(),
                project: folder.clone(),
                agent_id: Some("worker-1".into()),
                method: "agent.ask".into(),
                params: json!({
                    "question": "Approve the Q3 travel budget?",
                    "workId": format!("#{card3}"),
                }),
            },
        )
        .await
        .unwrap();
        let ask3_id = asked3["id"].as_str().unwrap().to_owned();
        questions::settle(&core);

        let board_c3 = board::project_view(&core, &folder);
        let c3 = board_c3.cards.iter().find(|c| c.id == card3).unwrap();
        assert!(c3.needs_you);
        assert_eq!(c3.status, CardStatus::Progress);
        assert_eq!(c3.column, BoardColumn::Needs);

        let _ = questions::ask(
            &core,
            &HarnessRequest {
                id: "ask-3-withdraw".into(),
                project: folder.clone(),
                agent_id: Some("worker-1".into()),
                method: "agent.ask".into(),
                params: json!({
                    "edit": ask3_id,
                    "withdraw": true,
                }),
            },
        )
        .await
        .unwrap();
        questions::settle(&core);

        let board_c3_restored = board::project_view(&core, &folder);
        let c3_restored = board_c3_restored
            .cards
            .iter()
            .find(|c| c.id == card3)
            .unwrap();
        assert!(c3_restored.active_asks.is_empty());
        assert!(!c3_restored.needs_you);
        assert_eq!(c3_restored.status, CardStatus::Open);
        assert_eq!(c3_restored.column, BoardColumn::Open);

        // 5. Verify answered transition on Open card (#3) moves and keeps it in Progress.
        assert!(board::link_ask(&core, &folder, card3, "ask-answered-test"));
        assert!(board::on_ask_answered(
            &core,
            &folder,
            Some(card3),
            "ask-answered-test"
        ));
        let board_c3_answered = board::project_view(&core, &folder);
        let c3_answered = board_c3_answered
            .cards
            .iter()
            .find(|c| c.id == card3)
            .unwrap();
        assert!(c3_answered.active_asks.is_empty());
        assert!(!c3_answered.needs_you);
        assert_eq!(c3_answered.status, CardStatus::Progress);
        assert_eq!(c3_answered.column, BoardColumn::Progress);
    }
}
