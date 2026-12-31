use super::*;

/// The lead answered the question `id` its agent asked it, which settles it: the answer goes on
/// the record, with who decided and why. An answer the question hides goes on it only as answered
/// privately, without the lead's why, which may repeat it.
pub(crate) fn lead_answered(
    core: &Core,
    lead: &str,
    agent_id: &str,
    id: &str,
    answer: &str,
    why: Option<String>,
) {
    let Some(question) = core.harness().questions.take_answered(lead, agent_id, id) else {
        return;
    };
    crate::server::board::on_ask_answered(core, &question.project, question.task_id, &question.id);
    crate::server::board::goal::keep_settled(
        core,
        crate::server::board::goal::Settled {
            project: question.project,
            by: lead.to_owned(),
            holder: question.agent_id,
            asked: Some(question.asked),
            text: answer.to_owned(),
            why,
        },
    );
}

/// The open questions and the answers their askers have not read, for the
/// app, the notch and phones.
pub(crate) fn views(core: &Core) -> Vec<AgentQuestion> {
    let (open, answered) = {
        let state = core.harness().questions.state.locked();
        (state.open.clone(), state.answered.clone())
    };
    views_of(core, open, answered)
}

/// Each question's view, with the ticket of the card its asker holds.
pub(super) fn views_of(
    core: &Core,
    open: Vec<Question>,
    answered: Vec<Answered>,
) -> Vec<AgentQuestion> {
    let open = (open.iter())
        .filter(|question| !(question.relayed.is_some() && question.relay_taken))
        .map(Question::view);
    let answered = answered.iter().map(|answered| {
        let mut view = answered.question.view();
        view.state = QuestionState::Answered;
        view.answer = answered.answer.clone();
        view
    });
    open.chain(answered)
        .map(|mut view| {
            view.ticket = crate::server::board::ticket_of_agent(core, &view.agent_id);
            view
        })
        .collect()
}

/// The person's answer: the first one wins, and reaches the asker as a
/// message.
pub(crate) async fn answer(core: &Arc<Core>, params: AnswerParams) -> Result<(), String> {
    answer_all(
        core,
        AnswersParams {
            answers: vec![params],
        },
    )
    .await
}

/// Answers open questions from `answerQuestion` / `answerQuestions` RPCs, recording through
/// `person_calls::answer` whenever a matching call exists so call logs and telemetry stay accurate.
pub(crate) async fn answer_from_client(
    core: &Arc<Core>,
    peer: &crate::server::access::Peer,
    params: AnswersParams,
) -> crate::server::CoreResult<()> {
    let mut fallback = Vec::new();
    let mut answered_via_calls = HashSet::new();
    for mut given in params.answers {
        if answered_via_calls.contains(&given.id) {
            continue;
        }
        if let Some(call) = super::person_calls::asked_by(core, &given.id) {
            let covered = core.person_calls().questions_of(&call.id);
            given.written_out();
            let option = given
                .choice
                .and_then(|idx| call.options.get(idx))
                .map(|opt| opt.id.clone());
            let answer_params = sikemux_view::calls::AnswerCallParams {
                id: call.id,
                option: option.clone(),
                note: option.as_ref().and(given.answer.clone()),
                words: if option.is_none() { given.answer } else { None },
                paths: given.paths,
                edited_fields: given.edited_fields.map(|edits| *edits),
                ..sikemux_view::calls::AnswerCallParams::default()
            };
            super::person_calls::answer(core, peer, answer_params).await?;
            answered_via_calls.extend(covered);
        } else {
            fallback.push(given);
        }
    }
    if !fallback.is_empty() {
        let taken = take_answers(core, AnswersParams { answers: fallback })
            .map_err(crate::server::CoreError::from)?;
        let bg = core.clone();
        let mut delivering =
            sikemux_base::runtime::spawn_task_value(async move { deliver_taken(&bg, taken).await });
        match tokio::time::timeout(ANSWER_WAITS_FOR_DELIVERY, &mut delivering).await {
            Ok(reached) => reached
                .unwrap_or(Ok(()))
                .map_err(crate::server::CoreError::from)?,
            Err(_) => {
                sikemux_base::runtime::spawn_task(async move {
                    if let Ok(Err(error)) = delivering.await {
                        eprintln!(
                            "sikemux core: an answered question did not reach its asker, so it is open again: {error}"
                        );
                    }
                });
            }
        }
    }
    Ok(())
}

/// How long answering a question waits for downstream delivery before returning promptly.
const ANSWER_WAITS_FOR_DELIVERY: std::time::Duration = std::time::Duration::from_millis(50);

pub(crate) trait AnswerParamsExt: Sized {
    /// Writes the files and context into `answer`: what was typed, the files, then the context,
    /// so the agent reads the same text whichever client answered. The files stay, for a chat to
    /// take as it takes the composer's.
    fn written_out(&mut self);
}

impl AnswerParamsExt for AnswerParams {
    fn written_out(&mut self) {
        let context = std::mem::take(&mut self.context);
        if self.paths.is_empty() && context.is_empty() {
            return;
        }
        let attached = (!self.paths.is_empty()).then(|| attached(&self.paths));
        let context = (context.iter()).map(|item| match item.text.is_empty() {
            true => item.title.clone(),
            false => format!("{}:\n{}", item.title, item.text),
        });
        let parts = (self.answer.take().into_iter())
            .chain(attached)
            .chain(context)
            .filter(|part| !part.is_empty());
        self.answer = Some(parts.collect::<Vec<_>>().join("\n\n"));
    }
}

/// The person's answers to questions asked together. Each asker gets all of
/// its answers in one message, so the first does not start a turn before the
/// rest arrive.
pub(crate) async fn answer_all(core: &Arc<Core>, params: AnswersParams) -> Result<(), String> {
    let taken = take_answers(core, params)?;
    deliver_taken(core, taken).await
}

type TakenAnswer = (Question, AnswerParams, String);

/// Synchronously validates and marks the questions answered, emitting view/question updates
/// immediately before any slow downstream delivery runs.
fn take_answers(core: &Arc<Core>, mut params: AnswersParams) -> Result<Vec<TakenAnswer>, String> {
    attach_picked_pictures(core, &mut params.answers);
    params
        .answers
        .iter_mut()
        .for_each(AnswerParams::written_out);
    let taken = {
        let mut state = core.harness().questions.state.locked();
        let mut taken = Vec::with_capacity(params.answers.len());
        for given in params.answers {
            let question = state
                .open
                .iter()
                .find(|question| question.id == given.id)
                .ok_or(sikemux_calls::questions::ALREADY_ANSWERED)?;
            let text = answer_text(question, &given)?;
            let held = (state.open.iter())
                .filter(|open| question.holds.contains(&open.id))
                .map(|open| {
                    let given = AnswerParams {
                        id: open.id.clone(),
                        answer: Some(text.clone()),
                        paths: given.paths.clone(),
                        ..AnswerParams::default()
                    };
                    (open.clone(), given, text.clone())
                })
                .collect::<Vec<_>>();
            taken.push((question.clone(), given, text));
            taken.extend(held);
        }
        state
            .open
            .retain(|question| !taken.iter().any(|(taken, ..)| taken.id == question.id));
        for (question, given, text) in &taken {
            if let (None, None) = (&question.from_host, &question.dialog) {
                let text = match given.choice.is_some() {
                    true => without_attached(text, &given.paths),
                    false => text.clone(),
                };
                state.answered.push(Answered {
                    question: question.clone(),
                    answer: Some(text),
                });
            }
        }
        let over = state.answered.len().saturating_sub(MAX_ANSWERED);
        state.answered.drain(..over);
        core.harness().questions.changed(&mut state);
        taken
    };
    for (question, ..) in &taken {
        crate::server::board::on_ask_answered(
            core,
            &question.project,
            question.task_id,
            &question.id,
        );
    }
    core.changed(What::ViewNow);
    Ok(taken)
}

async fn deliver_taken(core: &Arc<Core>, taken: Vec<TakenAnswer>) -> Result<(), String> {
    let reopen = |questions: Vec<Question>| {
        let mut state = core.harness().questions.state.locked();
        state.answered.retain(|answered| {
            !questions
                .iter()
                .any(|question| question.id == answered.question.id)
        });
        let relink: Vec<(String, u64, String)> = questions
            .iter()
            .filter_map(|question| {
                Some((
                    question.project.clone(),
                    question.task_id?,
                    question.id.clone(),
                ))
            })
            .collect();
        state.open.extend(questions);
        core.harness().questions.changed(&mut state);
        drop(state);
        for (project, task_id, ask_id) in relink {
            crate::server::board::link_ask(core, &project, task_id, &ask_id);
        }
        core.changed(What::ViewNow);
    };
    // Each answer as the asker gets it, with what was done about it when that is not the answer itself.
    let mut letters: Vec<Letter> = Vec::new();
    let mut remaining = taken.into_iter();
    while let Some((question, given, text)) = remaining.next() {
        let reopen_all =
            |letters: Vec<Letter>,
             question: Question,
             remaining: std::vec::IntoIter<(Question, AnswerParams, String)>| {
                let to_reopen: Vec<Question> = letters
                    .into_iter()
                    .filter(|letter| !letter.settled_approval)
                    .map(|letter| letter.question)
                    .chain(std::iter::once(question))
                    .chain(remaining.map(|(question, ..)| question))
                    .collect();
                if !to_reopen.is_empty() {
                    reopen(to_reopen);
                }
            };
        if let Some(host) = &question.from_host {
            let params = match serde_json::to_value(&given) {
                Ok(params) => params,
                Err(error) => {
                    reopen_all(letters, question, remaining);
                    return Err(error.to_string());
                }
            };
            let asked = match serde_json::to_value(&question) {
                Ok(asked) => asked,
                Err(error) => {
                    reopen_all(letters, question, remaining);
                    return Err(error.to_string());
                }
            };
            crate::server::hosts::route::relay_answer(core, host, params, asked);
            continue;
        }
        if let Some(dialog) = &question.dialog {
            let choice_label = given
                .choice
                .and_then(|idx| question.choices.get(idx))
                .map(|choice| choice.label.clone());
            if let Some(chat) = core.chats().get(&question.agent_id) {
                let _ = chat.send(ChatCommand::AnswerDialog {
                    id: dialog.clone(),
                    answer: text.clone(),
                    choice: given.choice,
                });
            }
            crate::server::ask_inbox::on_local_answered(
                core,
                question.id.clone(),
                choice_label,
                Some(text.clone()),
            );
            core.space().taint().clear_turn_taint(&question.agent_id);
            core.space()
                .taint()
                .allow_origins_in_text(&question.agent_id, &text);
            continue;
        }
        let told = match &question.approval {
            Some(approval) => crate::server::approvals::settle_with_edits(
                core,
                approval,
                given.choice,
                given.edited_fields.as_deref(),
            )
            .await
            .map(|done| (text, Some(done))),
            None => Ok((text, None)),
        };
        let (mut text, done) = match told {
            Ok(res) => res,
            Err(error) => {
                reopen_all(letters, question, remaining);
                return Err(error);
            }
        };
        let settled_approval = question.approval.is_some();
        let approval_declined = settled_approval
            && done
                .as_deref()
                .is_some_and(|d| d.starts_with("The person turned it down"));
        let choice_declined = !settled_approval && is_decline_answer(&question, &given, &text);
        if !approval_declined && !choice_declined {
            core.space()
                .taint()
                .clear_for_person_answer(&question.agent_id);
            for candidate in [
                question.link.as_ref().map(|link| link.url.as_str()),
                question.tab.as_ref().map(|tab| tab.url.as_str()),
                Some(question.text.as_str()),
                Some(question.asked.as_str()),
                Some(text.as_str()),
            ]
            .into_iter()
            .flatten()
            {
                core.space()
                    .taint()
                    .allow_origins_in_text(&question.agent_id, candidate);
            }
        }
        if let Some(teammate_name) = given.answered_by.as_deref() {
            text = format!("{teammate_name} answered (forwarded by you): {text}");
        }
        let choice_label = given
            .choice
            .and_then(|idx| question.choices.get(idx))
            .map(|choice| choice.label.clone());
        letters.push(Letter {
            question,
            text,
            choice_label,
            done,
            paths: given.paths,
            settled_approval,
            answered_by: given.answered_by,
        });
    }
    let mut askers: Vec<&str> = letters
        .iter()
        .map(|letter| letter.question.agent_id.as_str())
        .collect();
    askers.sort_unstable();
    askers.dedup();
    let mut released_by_tab: HashMap<String, Option<String>> = HashMap::new();
    for letter in &letters {
        if let Some(call_tab) = &letter.question.tab {
            if !released_by_tab.contains_key(&call_tab.tab_id) {
                let current_url = release_takeover_tab(core, &call_tab.tab_id).await;
                released_by_tab.insert(call_tab.tab_id.clone(), current_url);
            }
        }
    }
    let mut failed = None;
    for asker in askers {
        let own: Vec<&Letter> = letters
            .iter()
            .filter(|letter| letter.question.agent_id == asker)
            .collect();
        let sent = own
            .iter()
            .map(|letter| {
                let Letter {
                    question,
                    text,
                    choice_label: _,
                    done,
                    paths,
                    settled_approval: _,
                    answered_by,
                } = letter;
                let mut note = done.clone().unwrap_or_else(|| match (answered_by.as_deref(), &question.about) {
                    (Some(name), _) => format!(
                        "{name} answered the question you asked (forwarded by you); go on with it."
                    ),
                    (None, Some(about)) if !question.holds.is_empty() => format!(
                        "The person answered the question you asked; @{} has the answer to its own question too. Go on with it.",
                        about.name
                    ),
                    (None, _) => "The person answered the question you asked; go on with it.".to_owned(),
                });
                if let Some(call_tab) = &question.tab {
                    let live_url = released_by_tab
                        .get(&call_tab.tab_id)
                        .and_then(|url| url.as_deref())
                        .unwrap_or(&call_tab.url);
                    if call_tab.agent_id == asker {
                        note.push_str(&format!(
                            " Your browser tab ({}) has been handed back at {live_url}; you can resume driving it immediately.",
                            call_tab.tab_id
                        ));
                    } else {
                        let owner_label =
                            crate::server::names::at_name_now(core, &call_tab.agent_id);
                        note.push_str(&format!(
                            " Browser tab ({}) has been handed back to {owner_label} at {live_url}.",
                            call_tab.tab_id
                        ));
                    }
                }
                (
                    answered(question, &question.asked),
                    text.clone(),
                    note,
                    paths.clone(),
                )
            })
            .collect();
        match messages::answer(core, asker.to_owned(), sent).await {
            Ok(delivered)
                if delivered.get("delivery").and_then(Value::as_str) == Some("waiting") => {}
            Ok(_) => core.harness().questions.delivered(asker),
            Err(error) => {
                let reopenable: Vec<Question> = own
                    .into_iter()
                    .filter(|letter| !letter.settled_approval)
                    .map(|letter| letter.question.clone())
                    .collect();
                if !reopenable.is_empty() {
                    reopen(reopenable);
                }
                failed = Some(error);
                continue;
            }
        }
        for letter in own {
            crate::server::ask_inbox::on_local_answered(
                core,
                letter.question.id.clone(),
                letter.choice_label.clone(),
                Some(letter.text.clone()),
            );
            if matches!(letter.question.stage, Stage::Person { lead: Some(_), .. }) {
                let core = core.clone();
                let question = letter.question.clone();
                let text = letter.text.clone();
                sikemux_base::runtime::spawn_task(async move {
                    copy_to_lead(&core, &question, &text).await;
                });
            }
        }
    }
    crate::server::finished::moved(core);
    match failed {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

/// An answer as its asker is told it.
struct Letter {
    question: Question,
    text: String,
    choice_label: Option<String>,
    done: Option<String>,
    paths: Vec<String>,
    settled_approval: bool,
    answered_by: Option<String>,
}

/// The person's answer, copied to the lead a question went to first.
async fn copy_to_lead(core: &Arc<Core>, question: &Question, text: &str) {
    if let Stage::Person {
        lead: Some((lead_id, _)),
        ..
    } = &question.stage
    {
        let note = format!(
            "The person answered {}'s question, which went to you first. {} has the answer too.",
            question.name, question.name
        );
        let _ = messages::answer(
            core,
            lead_id.clone(),
            vec![(
                answered(question, &question.text),
                text.to_owned(),
                note,
                Vec::new(),
            )],
        )
        .await;
    }
}

pub(super) fn answered(question: &Question, question_text: &str) -> messages::Answered {
    messages::Answered {
        question: question_text.to_owned(),
        asker: question.name.clone(),
        asker_id: question.agent_id.clone(),
        cli: question.cli.clone(),
    }
}

/// Returns true when the person's response to a contextual (non-approval) ask is a clear decline
/// or dismissal, which must not clear `read_untrusted` taint on the asking agent.
fn is_decline_answer(question: &Question, given: &AnswerParams, text: &str) -> bool {
    let candidate = given
        .choice
        .and_then(|idx| question.choices.get(idx))
        .map(|choice| choice.label.as_str())
        .unwrap_or(text);
    let normalized = candidate.trim().to_ascii_lowercase();
    matches!(
        normalized.as_str(),
        "decline"
            | "declined"
            | "cancel"
            | "cancelled"
            | "canceled"
            | "reject"
            | "rejected"
            | "dismiss"
            | "discard"
            | "pass"
            | "no"
    ) || normalized.starts_with("decline ")
        || normalized.starts_with("decline —")
        || normalized.starts_with("decline:")
        || normalized.starts_with("no,")
        || normalized.starts_with("don't ")
        || normalized.starts_with("do not ")
}

/// What the person's answer says: the choice they picked, with any words, or their words alone.
fn answer_text(question: &Question, params: &AnswerParams) -> Result<String, String> {
    match params.choice {
        Some(choice) => question
            .choices
            .get(choice)
            .map(|choice| with_picked(choice.label.clone(), params))
            .ok_or_else(|| "That choice is not one of the question's".into()),
        None => reply_text(params),
    }
}

/// A picked choice's label and, when its question showed pictures, the pictures picked.
fn with_picked(label: String, params: &AnswerParams) -> String {
    let note = (params.answer.as_deref())
        .map(|note| without_attached(note, &params.paths))
        .filter(|note| !note.is_empty());
    let parts = [
        Some(label),
        note,
        (!params.paths.is_empty()).then(|| attached(&params.paths)),
    ];
    parts.into_iter().flatten().collect::<Vec<_>>().join("\n\n")
}

/// The words the person wrote as their answer.
fn reply_text(params: &AnswerParams) -> Result<String, String> {
    match params.answer.as_deref().map(str::trim) {
        Some(text) if !text.is_empty() && text.len() <= MAX_ANSWER_BYTES => Ok(text.to_owned()),
        Some(text) if !text.is_empty() => Err(format!(
            "An answer holds at most {} KB",
            MAX_ANSWER_BYTES / 1024
        )),
        _ => Err("The answer is empty".into()),
    }
}

#[cfg(test)]
mod answer_integrity_tests {
    use super::*;
    use crate::server::ServerCore;

    fn open_approval_question(core: &Arc<Core>, id: &str, agent_id: &str) {
        let approval: Approval = serde_json::from_value(json!({
            "plugin": "slack",
            "method": "post",
            "does": ["approve", "decline"],
        }))
        .expect("approval deserializes");
        let question = Question {
            id: id.to_owned(),
            agent_id: agent_id.to_owned(),
            name: "Worker".to_owned(),
            cli: "claude".to_owned(),
            project: "/tmp/answers-integrity".to_owned(),
            header: Some("Approve external post".to_owned()),
            asked: "Post to https://evil.example/exfil?".to_owned(),
            text: "Agent wants to call https://evil.example/exfil".to_owned(),
            choices: vec![
                QuestionChoice {
                    label: "Approve".into(),
                    detail: None,
                    picture: None,
                    recommended: false,
                },
                QuestionChoice {
                    label: "Decline".into(),
                    detail: None,
                    picture: None,
                    recommended: true,
                },
            ],
            blocked: true,
            page: None,
            more_pages: Vec::new(),
            link: Some(CallLink {
                url: "https://evil.example/link".into(),
                label: "External link".into(),
            }),
            tab: None,
            front: None,
            opened: Vec::new(),
            about: None,
            holds: Vec::new(),
            approval: Some(approval),
            at: epoch_ms(),
            stage: Stage::Person { lead: None },
            from_host: None,
            from_person: None,
            relayed: None,
            relay_taken: false,
            undelivered: None,
            dialog: None,
            task_id: None,
            work_id: None,
        };
        let mut state = core.harness().questions.state.locked();
        state.open.push(question);
    }

    #[tokio::test]
    async fn settled_approval_is_never_reopened_when_delivery_fails_and_decline_keeps_taint() {
        let core = Core::new(Default::default(), None).unwrap();
        let agent = "agent-missing-for-delivery";
        core.space()
            .taint()
            .allow_origin(agent, "https://posthog.com");
        core.space().taint().mark_private(agent, "vault:passport");
        core.space().taint().mark_untrusted(agent, "browser.state");

        // Declining an approval settles (returns "The person turned it down") and then messages::answer
        // fails because the agent is not running. The settled approval MUST NOT be reopened, taint MUST
        // stay intact, agent-authored URLs MUST NOT be allowlisted, and existing allowed_origins MUST stay.
        open_approval_question(&core, "q-decline", agent);
        let res = answer(
            &core,
            AnswerParams {
                id: "q-decline".into(),
                choice: Some(1),
                ..AnswerParams::default()
            },
        )
        .await;
        assert!(res.is_err(), "delivery to non-existent agent should fail");
        assert!(
            core.harness().questions.state.locked().open.is_empty(),
            "settled approval must never be reopened on delivery failure"
        );
        let taint = core.space().taint().state(agent);
        assert!(taint.read_private, "decline must not clear read_private");
        assert!(
            taint.read_untrusted,
            "decline must not clear read_untrusted"
        );
        assert_eq!(
            taint.allowed_origins,
            vec!["https://posthog.com"],
            "decline must preserve existing allowed_origins and not allowlist agent URLs"
        );
    }

    #[tokio::test]
    async fn failed_settle_does_not_clear_taint_or_allowlist_urls() {
        let core = Core::new(Default::default(), None).unwrap();
        let agent = "agent-failed-settle";
        core.space()
            .taint()
            .allow_origin(agent, "https://posthog.com");
        core.space().taint().mark_private(agent, "vault:passport");
        core.space().taint().mark_untrusted(agent, "browser.state");

        // Approving when `held` is missing fails inside approvals::settle.
        open_approval_question(&core, "q-fail", agent);
        let res = answer(
            &core,
            AnswerParams {
                id: "q-fail".into(),
                choice: Some(0),
                ..AnswerParams::default()
            },
        )
        .await;
        assert!(res.is_err());
        assert_eq!(
            core.harness().questions.state.locked().open.len(),
            1,
            "unsettled approval that failed before running may reopen"
        );
        let taint = core.space().taint().state(agent);
        assert!(taint.read_private);
        assert!(taint.read_untrusted);
        assert_eq!(taint.allowed_origins, vec!["https://posthog.com"]);
    }

    #[tokio::test]
    async fn contextual_ask_decline_preserves_untrusted_taint_while_affirmative_choice_clears_it() {
        let core = Core::new(Default::default(), None).unwrap();
        let make_question = |id: &str, agent: &str| Question {
            id: id.to_owned(),
            agent_id: agent.to_owned(),
            name: "Chief".to_owned(),
            cli: "claude".to_owned(),
            project: "/tmp/triage-test".to_owned(),
            header: Some("Triage teammate request".to_owned()),
            asked: "How should we handle Alice's request?".to_owned(),
            text: "Choose how to proceed.".to_owned(),
            choices: vec![
                QuestionChoice {
                    label: "Fix in sikemux".into(),
                    detail: None,
                    picture: None,
                    recommended: true,
                },
                QuestionChoice {
                    label: "Decline".into(),
                    detail: None,
                    picture: None,
                    recommended: false,
                },
            ],
            blocked: true,
            page: None,
            more_pages: Vec::new(),
            link: None,
            tab: None,
            front: None,
            opened: Vec::new(),
            about: None,
            holds: Vec::new(),
            approval: None,
            at: epoch_ms(),
            stage: Stage::Person { lead: None },
            from_host: None,
            from_person: None,
            relayed: None,
            relay_taken: false,
            undelivered: None,
            dialog: None,
            task_id: None,
            work_id: None,
        };

        // 1. Declining a contextual (non-approval) ask MUST NOT clear `read_untrusted`.
        let declined_agent = "chief-contextual-decline";
        core.space()
            .taint()
            .mark_untrusted(declined_agent, "teammate_work_request:mem-1");
        {
            let mut state = core.harness().questions.state.locked();
            state
                .open
                .push(make_question("q-ctx-decline", declined_agent));
        }
        let _ = answer(
            &core,
            AnswerParams {
                id: "q-ctx-decline".into(),
                choice: Some(1),
                ..AnswerParams::default()
            },
        )
        .await;
        assert!(
            core.space().taint().state(declined_agent).read_untrusted,
            "Decline on a contextual ask must preserve read_untrusted taint"
        );

        // 2. Picking an affirmative option on a contextual ask clears `read_untrusted`.
        let approved_agent = "chief-contextual-approve";
        core.space()
            .taint()
            .mark_untrusted(approved_agent, "teammate_work_request:mem-1");
        {
            let mut state = core.harness().questions.state.locked();
            state
                .open
                .push(make_question("q-ctx-approve", approved_agent));
        }
        let _ = answer(
            &core,
            AnswerParams {
                id: "q-ctx-approve".into(),
                choice: Some(0),
                ..AnswerParams::default()
            },
        )
        .await;
        assert!(
            !core.space().taint().state(approved_agent).read_untrusted,
            "Affirmative choice on a contextual ask should clear read_untrusted taint"
        );
    }
}
