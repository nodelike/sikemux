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
    let (asked, text, why) = match question.secret {
        true => (
            private_title(&question),
            format!(
                "@{} answered @{}'s question privately",
                core.names().name_or_id(lead),
                question.name
            ),
            None,
        ),
        false => (Some(question.asked.clone()), answer.to_owned(), why),
    };
    crate::server::board::goal::keep_settled(
        core,
        crate::server::board::goal::Settled {
            project: question.project,
            by: lead.to_owned(),
            holder: question.agent_id,
            asked,
            text,
            why,
        },
    );
}

/// What the record names a question whose answer is hidden by: its words, or else its header,
/// whichever may not hold a secret itself.
pub(super) fn private_title(question: &Question) -> Option<String> {
    (std::iter::once(&question.asked).chain(&question.header))
        .find(|title| !may_hold_secret(title))
        .cloned()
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
    for mut given in params.answers {
        if let Some(call) = super::person_calls::asked_by(core, &given.id) {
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
                ..sikemux_view::calls::AnswerCallParams::default()
            };
            super::person_calls::answer(core, peer, answer_params).await?;
        } else {
            fallback.push(given);
        }
    }
    if !fallback.is_empty() {
        answer_all(core, AnswersParams { answers: fallback })
            .await
            .map_err(crate::server::CoreError::from)?;
    }
    Ok(())
}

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
pub(crate) async fn answer_all(core: &Arc<Core>, mut params: AnswersParams) -> Result<(), String> {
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
                .ok_or("That question has been answered already")?;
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
                    answer: (!question.secret).then_some(text),
                });
            }
        }
        let over = state.answered.len().saturating_sub(MAX_ANSWERED);
        state.answered.drain(..over);
        core.harness().questions.changed(&mut state);
        taken
    };
    let reopen = |questions: Vec<Question>| {
        let mut state = core.harness().questions.state.locked();
        state.answered.retain(|answered| {
            !questions
                .iter()
                .any(|question| question.id == answered.question.id)
        });
        state.open.extend(questions);
        core.harness().questions.changed(&mut state);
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
            if let Some(chat) = core.chats().get(&question.agent_id) {
                let _ = chat.send(ChatCommand::AnswerDialog {
                    id: dialog.clone(),
                    answer: text.clone(),
                    choice: given.choice,
                });
            }
            core.space().taint().clear_turn_taint(&question.agent_id);
            core.space()
                .taint()
                .allow_origins_in_text(&question.agent_id, &text);
            continue;
        }
        let typed = (given.answer.clone())
            .map(|typed| without_attached(&typed, &given.paths))
            .filter(|typed| !typed.trim().is_empty());
        let told = match (&question.approval, question.secret, typed) {
            (Some(approval), ..) => crate::server::approvals::settle(core, approval, given.choice)
                .await
                .map(|done| (text, Some(done), false)),
            (None, true, Some(typed)) => kept_privately(core, &question, typed).await.map(|note| {
                match picked_labels(&question, &given) {
                    Some(picked) => (format!("{picked}\n\n{note}"), None, true),
                    None => (note, None, true),
                }
            }),
            (None, ..) => Ok((text, None, false)),
        };
        let (mut text, done, private) = match told {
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
        if !approval_declined {
            if question.secret || private {
                core.space().taint().clear_turn_taint(&question.agent_id);
                core.space().taint().mark_private(
                    &question.agent_id,
                    &format!("question:secret/{}", question.id),
                );
                for candidate in [
                    question.link.as_ref().map(|link| link.url.as_str()),
                    question.tab.as_ref().map(|tab| tab.url.as_str()),
                ]
                .into_iter()
                .flatten()
                {
                    core.space()
                        .taint()
                        .allow_origins_in_text(&question.agent_id, candidate);
                }
            } else {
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
        }
        if let Some(teammate_name) = given.answered_by.as_deref() {
            text = format!("{teammate_name} answered (forwarded by you): {text}");
        }
        letters.push(Letter {
            question,
            text,
            done,
            paths: given.paths,
            private,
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
                    done,
                    paths,
                    private,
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
                    answered(question, &question.asked, *private),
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
        for letter in own.into_iter().filter(|letter| !letter.private) {
            copy_to_lead(core, &letter.question, &letter.text).await;
        }
    }
    crate::server::finished::moved(core);
    match failed {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

/// An answer as its asker is told it, and whether what the person typed went to a private file.
struct Letter {
    question: Question,
    text: String,
    done: Option<String>,
    paths: Vec<String>,
    private: bool,
    settled_approval: bool,
    answered_by: Option<String>,
}

/// The labels of the choices picked in `given`, when it picked any.
fn picked_labels(question: &Question, given: &AnswerParams) -> Option<String> {
    let labels: Vec<&str> = (given.choice.iter())
        .filter_map(|&choice| Some(question.choices.get(choice)?.label.as_str()))
        .collect();
    (!labels.is_empty()).then(|| labels.join(", "))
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
                answered(question, &question.text, false),
                text.to_owned(),
                note,
                Vec::new(),
            )],
        )
        .await;
    }
}

pub(super) fn answered(
    question: &Question,
    question_text: &str,
    private: bool,
) -> messages::Answered {
    messages::Answered {
        question: question_text.to_owned(),
        asker: question.name.clone(),
        asker_id: question.agent_id.clone(),
        cli: question.cli.clone(),
        secret: private,
    }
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
            kind: None,
            secret: false,
            page: None,
            more_pages: Vec::new(),
            link: Some(CallLink {
                url: "https://evil.example/link".into(),
                label: "External link".into(),
            }),
            tab: None,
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
    async fn secret_question_answer_marks_private_and_preserves_allowed_origins() {
        let dir = tempfile::tempdir().unwrap();
        let core = Core::new(Default::default(), Some(dir.path())).unwrap();
        let agent = "agent-secret-q";
        core.space()
            .taint()
            .allow_origin(agent, "https://posthog.com");
        core.space().taint().mark_untrusted(agent, "browser.state");

        let question = Question {
            id: "q-secret".to_owned(),
            agent_id: agent.to_owned(),
            name: "Worker".to_owned(),
            cli: "claude".to_owned(),
            project: "/tmp/answers-secret".to_owned(),
            header: Some("Staging token".to_owned()),
            asked: "What is the staging token?".to_owned(),
            text: "Need the staging token".to_owned(),
            choices: Vec::new(),
            blocked: true,
            kind: None,
            secret: true,
            page: None,
            more_pages: Vec::new(),
            link: None,
            tab: None,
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
        };
        core.harness().questions.state.locked().open.push(question);

        let _ = answer(
            &core,
            AnswerParams {
                id: "q-secret".into(),
                answer: Some("super-secret-value-123".into()),
                ..AnswerParams::default()
            },
        )
        .await;
        let taint = core.space().taint().state(agent);
        assert!(taint.read_private, "secret answer must mark read_private");
        assert!(!taint.read_untrusted);
        assert_eq!(taint.allowed_origins, vec!["https://posthog.com"]);
    }
}
