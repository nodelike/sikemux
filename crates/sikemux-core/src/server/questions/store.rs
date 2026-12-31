use super::wording::Wording;
use super::*;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "stage")]
pub(super) enum Stage {
    /// Sent to the agent that started the asker. `ended_at` is when that
    /// agent's turn ended after it was handed the question.
    #[serde(rename_all = "camelCase")]
    Lead {
        lead_id: String,
        lead_name: String,
        ended_at: Option<u64>,
    },
    /// Put to the person. `lead` is the agent it went to first, which left it unanswered.
    #[serde(rename_all = "camelCase")]
    Person { lead: Option<(String, String)> },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Question {
    pub(super) id: String,
    pub(super) agent_id: String,
    pub(super) name: String,
    pub(super) cli: String,
    pub(super) project: String,
    /// The asker's own words, which its chat shows the question under.
    pub(super) asked: String,
    /// What the person is asked, which a lead that passes it on may reword.
    pub(super) text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) header: Option<String>,
    pub(super) choices: Vec<QuestionChoice>,
    /// The asker waits for the answer; otherwise it goes on and hears the answer later.
    pub(super) blocked: bool,
    /// The agent whose work it is about, when that is not the asker.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) about: Option<CallAsker>,
    /// The page that shows what it is about.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) page: Option<CallPage>,
    /// Pages after the first, when it names several.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) more_pages: Vec<CallPage>,
    /// Where a do call's task is done, or the change a look call shows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) link: Option<CallLink>,
    /// Live browser tab attached to a do call for zero-reload human takeover.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) tab: Option<CallTab>,
    /// What the agent it is about, else the asker, had in front on its desk.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) front: Option<CallFront>,
    /// What the asker, or the agent it is about, opened for the person just before.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) opened: Vec<CallOpened>,
    pub(super) at: u64,
    pub(super) stage: Stage,
    /// The linked host it was also put to the person on, where its asker's team
    /// is led from.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) relayed: Option<String>,
    /// The host it was relayed to took it, so that host lists it for phones and this one does not.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) relay_taken: bool,
    /// Why the answer the person gave it here never reached its asker on another host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) undelivered: Option<String>,
    /// The linked host its asker runs on, when it is put to the person here
    /// for an agent there.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) from_host: Option<String>,
    /// The teammate on the Team plan who escalated this ask, when it comes from another member.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) from_person: Option<sikemux_view::teammates::Teammate>,
    /// The plugin tool call the person approves or turns down with their
    /// answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) approval: Option<Approval>,
    /// The dialog in the asker's process that waits on the answer, which then
    /// goes to it rather than arriving as a message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) dialog: Option<String>,
    /// The questions the agent it is about asked its asker, which wait for this one's answer
    /// rather than going to the person as well.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) holds: Vec<String>,
    /// Linked board task number (Plane 2 -> Plane 1 linkage).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) task_id: Option<u64>,
    /// Optional work identifier linked to this question (e.g. `"#7"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) work_id: Option<String>,
}

impl Question {
    pub(super) fn view(&self) -> AgentQuestion {
        let (state, via_note) = match &self.stage {
            Stage::Lead { .. } => (QuestionState::Lead, None),
            Stage::Person { lead } => (
                QuestionState::Open,
                lead.as_ref()
                    .map(|(_, name)| format!("@{name} didn't answer")),
            ),
        };
        AgentQuestion {
            id: self.id.clone(),
            agent_id: self.agent_id.clone(),
            name: self.name.clone(),
            cli: self.cli.clone(),
            project: self.project.clone(),
            asked: self.asked.clone(),
            text: self.text.clone(),
            header: self.header.clone(),
            choices: self.choices.clone(),
            multi: false,
            blocked: self.blocked,
            assumption: None,
            at: self.at,
            state,
            via_note: self.undelivered.clone().or(via_note),
            answer: None,
            ticket: None,
            production: false,
        }
    }

    /// Every page it names, the first one first.
    pub(super) fn pages(&self) -> impl Iterator<Item = &CallPage> {
        self.page.iter().chain(&self.more_pages)
    }

    /// The option of its call that lets a plugin call it holds run.
    pub(super) fn allows(&self) -> Option<String> {
        let approving = self.approval.as_ref()?.approving()?;
        Some((approving + 1).to_string())
    }

    /// It as a call to the person.
    pub(super) fn call(&self) -> PersonCall {
        let (mut options, pick) = call_options(&self.choices);
        // What an approval holds is shown as it was written.
        let wording = match self.approval {
            Some(_) => Wording::whole(&self.text),
            None => Wording::of(&self.text, &mut options, pick.as_deref()),
        };
        PersonCall {
            id: self.id.clone(),
            project: self.project.clone(),
            title: self.header.clone(),
            asker: CallAsker {
                agent_id: self.agent_id.clone(),
                name: self.name.clone(),
                cli: self.cli.clone(),
                chief: false,
            },
            joined: Vec::new(),
            about: self.about.clone(),
            from_person: self.from_person.clone(),
            from_note: None,
            forwarded: None,
            returned_by: None,
            page: self.page.clone(),
            more_pages: self.more_pages.clone(),
            shown_in: Vec::new(),
            link: self.link.clone(),
            tab: self.tab.clone(),
            front: self.front.clone(),
            question: wording.question,
            headline: String::new(),
            context: wording.context,
            assumption: None,
            options,
            pick,
            against: wording.against,
            evidence: Vec::new(),
            opened: self.opened.clone(),
            action: self
                .approval
                .as_ref()
                .and_then(|approval| approval.action_summary()),
            brief: None,
            place: None,
            can_hand_back: false,
            multi: false,
            raised_at: self.at,
            state: CallState::Open,
            snoozed_until: None,
            answer: None,
            outcome: None,
            proof: None,
            lane: sikemux_view::attention::AttentionLane::Immediate,
            deck_release_at: None,
            outbound_hold: self
                .approval
                .as_ref()
                .is_some_and(|approval| approval.is_budget_hold()),
            work: None,
            task_id: self.task_id,
            work_id: self.work_id.clone(),
            org_project_request: None,
            approval_preview: self
                .approval
                .as_ref()
                .and_then(|approval| approval.preview().cloned()),
            updating: None,
            replied_version: None,
            updated_at: None,
        }
    }

    /// Whether this host lists it where every host's questions are gathered, as phones and the
    /// inbox do: a question another host took to put to the person is listed there alone.
    pub(super) fn listed_for_devices(&self) -> bool {
        self.asks_person() && !(self.relayed.is_some() && self.relay_taken)
    }

    /// Like [`Self::listed_for_devices`], falling back locally when the relayed host is unreachable.
    pub(super) fn listed_for_devices_on(&self, core: &Core) -> bool {
        if !self.asks_person() {
            return false;
        }
        match (self.relayed.as_deref(), self.relay_taken) {
            (Some(host), true) => !core.hosts().reachable(host),
            _ => true,
        }
    }

    pub(super) fn asks_person(&self) -> bool {
        matches!(self.stage, Stage::Person { .. })
    }

    pub(super) fn is_about(&self, agent: &str) -> bool {
        (self.about.as_ref()).is_some_and(|about| about.agent_id == agent)
    }

    /// Its id and title, as a list of calls names it to an agent.
    pub(super) fn listed(&self) -> String {
        let title = self.header.as_deref().unwrap_or(&self.text);
        format!("{} \"{title}\"", self.id)
    }

    pub(super) fn lead_id(&self) -> Option<&str> {
        match &self.stage {
            Stage::Lead { lead_id, .. } => Some(lead_id),
            Stage::Person { .. } => None,
        }
    }

    /// Whether `lead` was handed the question, before or after it went on
    /// to the person.
    pub(super) fn went_to(&self, lead: &str) -> bool {
        match &self.stage {
            Stage::Lead { lead_id, .. } => lead_id == lead,
            Stage::Person {
                lead: Some((lead_id, _)),
            } => lead_id == lead,
            Stage::Person { lead: None } => false,
        }
    }
}

/// The questions still open, kept in the data folder.
#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct QuestionsRecord {
    pub(super) open: Vec<Question>,
}

/// A question the person answered, kept until its asker reads the answer.
#[derive(Clone)]
pub(super) struct Answered {
    pub(super) question: Question,
    /// What it was answered with; none for a secret.
    pub(super) answer: Option<String>,
}

#[derive(Default)]
pub(super) struct State {
    pub(super) open: Vec<Question>,
    /// The rule each agent was last sent back to over what it offered, so the same rule does not
    /// send it back again until a turn ends offering nothing a rule is about.
    pub(super) followed_rules: HashMap<String, String>,
    /// The agents whose last turn ended saying they wait with nothing set to wake them: false when
    /// that turn sent them back, true when they ended so again after being sent back.
    pub(super) unwoken: HashMap<String, bool>,
    /// Bounded 1-shot guard for `@Chief` turns ending with a prose offer/question or unlinked
    /// deliverable artifact instead of calling `ask`: false after the single bounce, true if it
    /// repeats on the next turn end.
    pub(super) prose_ask_bounced: HashMap<String, bool>,
    /// Oldest first.
    pub(super) answered: Vec<Answered>,
    /// Something changed that the window has not been sent yet.
    pub(super) dirty: bool,
    /// The window connection last sent the questions.
    pub(super) told_window: Option<ClientId>,
    /// The person's open questions phones were told of, and whose they are.
    pub(super) told_phones: HashMap<String, String>,
    /// Every question put to the person that devices'
    /// views last showed, and whose they are.
    pub(super) shown_devices: HashMap<String, String>,
    pub(super) keeper: Keeper,
    /// The open questions also put to the person on another host, and which.
    pub(super) relayed_to: HashMap<String, String>,
    /// Notes for askers whose pick was cleared, by asker, not yet sent.
    pub(super) unpicked: Vec<(String, String)>,
}

pub(crate) struct Questions {
    pub(super) state: Mutex<State>,
    pub(super) kept: Kept,
    pub(super) pictures: Option<std::path::PathBuf>,
    /// Moves questions on and tells the window and phones of them.
    pub(crate) wake: Wake,
}

#[derive(Clone)]
pub(crate) struct ForPerson {
    pub id: String,
    pub agent_id: String,
    pub text: String,
    /// The answers it can be given in one tap, in order.
    pub answers: Vec<String>,
    /// The picture each of `answers` shows, when its asker gave them.
    pub pictures: Vec<Option<String>>,
    pub at: u64,
}

/// A question's choices as a call's options, each named by its place, and the one marked as the pick.
pub(super) fn call_options(choices: &[QuestionChoice]) -> (Vec<CallOption>, Option<String>) {
    let id = |index: usize| (index + 1).to_string();
    let options = (choices.iter().enumerate())
        .map(|(index, choice)| CallOption {
            id: id(index),
            label: sikemux_view::calls::strip_option_prefix(index, &choice.label).to_owned(),
            detail: choice.detail.clone(),
            picture: choice.picture.clone(),
        })
        .collect();
    let pick = choices.iter().position(|choice| choice.recommended).map(id);
    (options, pick)
}

pub(super) struct Asked {
    pub(super) text: String,
    pub(super) header: Option<String>,
    pub(super) choices: Vec<QuestionChoice>,
    pub(super) blocked: bool,
    pub(super) about: Option<CallAsker>,
    pub(super) pages: Vec<CallPage>,
    pub(super) link: Option<CallLink>,
    pub(super) tab: Option<CallTab>,
    pub(super) front: Option<CallFront>,
    pub(super) approval: Option<Approval>,
    pub(super) dialog: Option<String>,
    pub(super) task_id: Option<u64>,
    pub(super) work_id: Option<String>,
}

impl Questions {
    pub(crate) fn rename_project(
        &self,
        old_root: &Path,
        new_root: &Path,
        old_worktrees: &Path,
        new_worktrees: &Path,
    ) {
        let rebase = |text: &str| {
            sikemux_process::files::rebase_project_path(
                Path::new(text),
                old_root,
                new_root,
                old_worktrees,
                new_worktrees,
            )
            .map(|rebased| rebased.to_string_lossy().into_owned())
        };
        let mut state = self.state.locked();
        let mut changed = false;
        for question in &mut state.open {
            if let Some(next) = rebase(&question.project) {
                question.project = next;
                changed = true;
            }
        }
        for answered in &mut state.answered {
            if let Some(next) = rebase(&answered.question.project) {
                answered.question.project = next;
            }
        }
        if changed {
            state.dirty = true;
            let record = QuestionsRecord {
                open: state.open.clone(),
            };
            self.kept.save(&record);
        }
        drop(state);
        if changed {
            self.wake.now();
        }
    }

    /// Moves a merging project's questions, with the card each is about and who leads it.
    pub(crate) fn move_project(
        &self,
        moving: &ProjectMove,
        items: &mut Items,
        name_of: impl Fn(&str) -> Option<String>,
    ) {
        let mut state = self.state.locked();
        let State { open, answered, .. } = &mut *state;
        let answered = answered.iter_mut().map(|answered| &mut answered.question);
        let mut changed = false;
        for question in open.iter_mut().chain(answered) {
            let ours = question.project == moving.from.folder;
            if ours {
                if let Stage::Lead {
                    lead_id, lead_name, ..
                } = &mut question.stage
                {
                    if let Some(chief) = moving.answers_to(items, lead_id, &question.id) {
                        chief.clone_into(lead_id);
                        if let Some(name) = name_of(lead_id) {
                            *lead_name = name;
                        }
                        changed = true;
                    }
                }
            }
            if !moving.takes(items, &question.project, &question.id) {
                continue;
            }
            question.project.clone_from(&moving.into.folder);
            question.task_id = question.task_id.map(|card| moving.card(card));
            if let Some(card) =
                (question.work_id.as_deref()).and_then(|work| work.strip_prefix('#')?.parse().ok())
            {
                question.work_id = Some(format!("#{}", moving.card(card)));
            }
            changed = true;
        }
        if !changed {
            return;
        }
        state.dirty = true;
        self.kept.save(&QuestionsRecord {
            open: state.open.clone(),
        });
        drop(state);
        self.wake.now();
    }

    /// Takes up the questions left open by agents `known` says still exist.
    pub(crate) fn new(data_dir: Option<&Path>, known: impl Fn(&str) -> bool) -> Self {
        let kept = Kept::new(data_dir, FILE);
        let mut record: QuestionsRecord = kept.load();
        let mut keeper = Keeper::new(data_dir.is_some());
        record.open.retain_mut(|question| {
            let known = known(&question.agent_id);
            match &mut question.approval {
                Some(approval) if known => keeper.restore(&question.id, approval),
                Some(_) => {
                    keeper.forget(&question.id);
                    false
                }
                None => known,
            }
        });
        let pictures = data_dir.map(|dir| dir.join(PICTURES));
        if let Some(entries) = pictures
            .as_deref()
            .and_then(|dir| std::fs::read_dir(dir).ok())
        {
            let chosen = (record.open.iter())
                .flat_map(|question| question.choices.iter())
                .filter_map(|choice| choice.picture.clone());
            let shown: HashSet<String> = chosen.collect();
            for entry in entries.flatten() {
                if !shown.contains(&*entry.path().to_string_lossy()) {
                    let _ = std::fs::remove_file(entry.path());
                }
            }
        }
        Self {
            pictures,
            state: Mutex::new(State {
                dirty: !record.open.is_empty(),
                open: record.open,
                keeper,
                ..State::default()
            }),
            kept,
            wake: Wake::default(),
        }
    }

    pub(crate) fn has_open(&self, agent_id: &str) -> bool {
        self.state
            .locked()
            .open
            .iter()
            .any(|question| question.agent_id == agent_id)
    }

    pub(crate) fn has_open_for_lead(&self, agent_id: &str) -> bool {
        self.state
            .locked()
            .open
            .iter()
            .any(|question| question.agent_id == agent_id && question.lead_id().is_some())
    }

    pub(crate) fn has_open_tab_ask(&self, agent_id: &str) -> bool {
        self.state
            .locked()
            .open
            .iter()
            .any(|question| question.agent_id == agent_id && question.tab.is_some())
    }

    pub(crate) fn has_open_about(&self, agent_id: &str) -> bool {
        self.state
            .locked()
            .open
            .iter()
            .any(|question| question.is_about(agent_id))
    }

    /// The open questions changed: the window is told, and they are kept.
    pub(super) fn changed(&self, state: &mut State) {
        self.kept.save(&QuestionsRecord {
            open: state.open.clone(),
        });
        let waiting = state
            .open
            .iter()
            .filter_map(|question| Some((question.id.as_str(), question.approval.as_ref()?)));
        state.keeper.keep(waiting);
        state.dirty = true;
        self.wake.now();
    }

    pub(crate) fn is_open(&self, id: &str) -> bool {
        (self.state.locked().open.iter()).any(|question| question.id == id)
    }

    pub(crate) fn open_ids(&self) -> HashSet<String> {
        (self.state.locked().open.iter())
            .map(|question| question.id.clone())
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn open_approvals_for_test(&self) -> Vec<Approval> {
        self.state
            .locked()
            .open
            .iter()
            .filter_map(|question| question.approval.clone())
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn open_calls_for_test(&self) -> Vec<PersonCall> {
        self.state
            .locked()
            .open
            .iter()
            .map(Question::call)
            .collect()
    }

    /// Open ask call ids and every page id attached to an open ask in `project`.
    pub(crate) fn open_ask_page_refs(&self, project: &str) -> (HashSet<String>, HashSet<String>) {
        let state = self.state.locked();
        let mut call_ids = HashSet::new();
        let mut page_ids = HashSet::new();
        for question in &state.open {
            if question.project == project {
                call_ids.insert(question.id.clone());
                for page in question.pages() {
                    page_ids.insert(page.id.clone());
                }
            }
        }
        (call_ids, page_ids)
    }

    pub(crate) fn blocks_on_person_active(
        &self,
        agent_id: &str,
        active: impl Fn(&str) -> bool,
    ) -> bool {
        self.state.locked().open.iter().any(|question| {
            question.agent_id == agent_id
                && question.blocked
                && question.asks_person()
                && active(&question.id)
        })
    }

    /// Like [`Self::blocks_on_person_active`], matching only questions not already explicitly
    /// linked to a board task (`task_id.is_none()`), so an ask linked to card #1 does not also
    /// mark sibling cards owned by the same agent as `needs_you`.
    pub(crate) fn blocks_on_person_unlinked_active(
        &self,
        agent_id: &str,
        active: impl Fn(&str) -> bool,
    ) -> bool {
        self.state.locked().open.iter().any(|question| {
            question.agent_id == agent_id
                && question.task_id.is_none()
                && question.blocked
                && question.asks_person()
                && active(&question.id)
        })
    }

    /// Whether question `id` is currently open, routed to the person, and passes `active`
    /// (for example, not snoozed).
    pub(crate) fn waits_on_person_id(&self, id: &str, active: impl Fn(&str) -> bool) -> bool {
        self.state
            .locked()
            .open
            .iter()
            .find(|question| question.id == id)
            .is_some_and(|question| question.asks_person() && active(&question.id))
    }

    /// The unlinked question the agent stopped for that actively waits on the person, by id.
    pub(crate) fn blocking_unlinked(
        &self,
        agent_id: &str,
        active: impl Fn(&str) -> bool,
    ) -> Option<String> {
        (self.state.locked().open.iter())
            .find(|question| {
                question.agent_id == agent_id
                    && question.task_id.is_none()
                    && question.blocked
                    && question.asks_person()
                    && active(&question.id)
            })
            .map(|question| question.id.clone())
    }

    /// Whether the agent stopped to wait for the answer to a question.
    pub(crate) fn waits_on_answer(&self, agent_id: &str) -> bool {
        self.state
            .locked()
            .open
            .iter()
            .any(|question| question.agent_id == agent_id && question.blocked)
    }

    /// Each agent that stopped for the answer to a question its lead has, with that lead's name
    /// and when it asked; its oldest such question when it has several.
    pub(crate) fn waiting_on_leads(&self) -> HashMap<String, crate::server::turn_state::OnAgent> {
        let mut waiting = HashMap::new();
        for question in self.state.locked().open.iter().filter(|q| q.blocked) {
            if let Stage::Lead {
                lead_id, lead_name, ..
            } = &question.stage
            {
                waiting.entry(question.agent_id.clone()).or_insert_with(|| {
                    crate::server::turn_state::OnAgent {
                        id: lead_id.clone(),
                        name: lead_name.clone(),
                        since: question.at,
                    }
                });
            }
        }
        waiting
    }

    /// The questions put to the person, oldest first.
    #[cfg(test)]
    pub(crate) fn for_person(&self) -> Vec<ForPerson> {
        self.for_person_matching(|question| question.listed_for_devices())
    }

    /// The questions put to the person, falling back locally when a relayed host is unreachable.
    pub(crate) fn for_person_on(&self, core: &Core) -> Vec<ForPerson> {
        self.for_person_matching(|question| question.listed_for_devices_on(core))
    }

    fn for_person_matching(&self, keep: impl Fn(&Question) -> bool) -> Vec<ForPerson> {
        let state = self.state.locked();
        (state.open.iter())
            .filter(|question| keep(question))
            .map(|question| ForPerson {
                id: question.id.clone(),
                agent_id: question.agent_id.clone(),
                text: question.text.clone(),
                answers: (question.choices.iter())
                    .map(|choice| choice.label.clone())
                    .collect(),
                pictures: match question
                    .choices
                    .iter()
                    .all(|choice| choice.picture.is_none())
                {
                    true => Vec::new(),
                    false => (question.choices.iter())
                        .map(|choice| choice.picture.clone())
                        .collect(),
                },
                at: question.at,
            })
            .collect()
    }

    /// The agent began another turn, as when the person wrote to it. A question it stopped for
    /// no longer waits, unless the call it raised is still `open`: a call waits until the person
    /// answers it. A question it did not stop for, and a plugin call waiting for the person's
    /// approval, still wait.
    pub(crate) fn turn_started(&self, agent_id: &str, open: &[String]) {
        let mut state = self.state.locked();
        let before = state.open.len();
        state.open.retain(|question| {
            let waited_on = question.blocked && question.asks_person();
            question.agent_id != agent_id
                || !waited_on
                || question.approval.is_some()
                || open.contains(&question.id)
        });
        if state.open.len() != before {
            self.changed(&mut state);
        }
    }

    /// The boards changed, which may change the ticket a question names.
    pub(crate) fn boards_changed(&self) {
        let mut state = self.state.locked();
        if !state.open.is_empty() {
            state.dirty = true;
            self.wake.now();
        }
    }

    /// The question `id` that `agent_id` asked and `lead` was handed, in the
    /// asker's own words, while it is open.
    pub(crate) fn asked_of(&self, lead: &str, agent_id: &str, id: &str) -> Option<String> {
        self.state
            .locked()
            .open
            .iter()
            .find(|question| {
                question.id == id && question.agent_id == agent_id && question.went_to(lead)
            })
            .map(|question| question.asked.clone())
    }

    /// Why `lead` can't answer `id` for the agent `name`: the call is the lead's own, or no
    /// such question is open.
    pub(crate) fn not_asked(&self, lead: &str, name: &str, id: &str) -> String {
        let name = crate::server::names::at_name(name);
        let state = self.state.locked();
        let own =
            (state.open.iter()).find(|question| question.id == id && question.agent_id == lead);
        match own {
            Some(call) => format!(
                "{id} is your own open call \"{}\", not a question {name} asked you. If it is settled, withdraw it with ask, edit: \"{id}\" and withdraw: true; then send this without answers",
                call.header.as_deref().unwrap_or(&call.text)
            ),
            None => format!(
                "{name} has no open question {id} that it asked you; it was answered already, or leave out answers to send this as a plain message"
            ),
        }
    }

    /// `agent`'s open calls that `keep` lets through, as `id "title"` items.
    pub(super) fn calls_of(&self, agent: &str, keep: impl Fn(&Question) -> bool) -> Vec<String> {
        let state = self.state.locked();
        (state.open.iter())
            .filter(|question| question.agent_id == agent && keep(question))
            .map(Question::listed)
            .collect()
    }

    /// The calls of `agent`'s that wait on the person, as `id "title"` items.
    pub(crate) fn asks_person(&self, agent: &str) -> Vec<String> {
        self.calls_of(agent, Question::asks_person)
    }

    /// What `agent` is told with the person's message while calls of its own, or of others about
    /// its work, wait on them.
    pub(crate) fn open_calls_note(
        &self,
        agent: &str,
        snoozed: impl Fn(&str) -> Option<u64>,
    ) -> Option<String> {
        let now = epoch_ms();
        let mut any_snoozed = false;
        let state = self.state.locked();
        let mut describe = |call: &Question| {
            let base = call.listed();
            match snoozed(&call.id) {
                Some(until) => {
                    any_snoozed = true;
                    format!(
                        "{base} (snoozed until {})",
                        crate::server::settling::format_until(until, now)
                    )
                }
                None => base,
            }
        };
        let own: Vec<String> = (state.open.iter())
            .filter(|call| call.agent_id == agent && call.asks_person())
            .map(&mut describe)
            .collect();
        let own = (!own.is_empty()).then(|| {
            format!(
                "Your calls still open to the person: {}. If this message settles one, withdraw it with ask, edit: its id and withdraw: true.",
                own.join("; ")
            )
        });
        let others: Vec<String> = (state.open.iter())
            .filter(|call| call.asks_person() && call.agent_id != agent && call.is_about(agent))
            .map(|call| {
                format!(
                    "{} from {}",
                    describe(call),
                    crate::server::names::at_name(&call.name)
                )
            })
            .collect();
        let others = (!others.is_empty()).then(|| {
            format!(
                "Calls about your work still open to the person: {}. If this message settles one, tell the agent that raised it.",
                others.join("; ")
            )
        });
        let deferred = any_snoozed.then(|| {
            "Snoozed calls were intentionally deferred by the person; do not nag or duplicate them."
                .to_owned()
        });
        let notes: Vec<String> = own.into_iter().chain(others).chain(deferred).collect();
        (!notes.is_empty()).then(|| notes.join("\n"))
    }

    #[cfg(test)]
    pub(crate) fn hold(&self, question: serde_json::Value) {
        let question = serde_json::from_value(question).expect("a question");
        self.state.locked().open.push(question);
    }

    #[cfg(test)]
    pub(crate) fn clear_for(&self, agent_id: &str) {
        self.state
            .locked()
            .open
            .retain(|question| question.agent_id != agent_id);
    }

    /// What `lead` is told with a report from `worker` while calls of the lead's about it are open.
    pub(crate) fn calls_about_note(&self, lead: &str, worker: &str) -> Option<String> {
        let calls = self.calls_of(lead, |call| call.is_about(worker));
        (!calls.is_empty()).then(|| {
            format!(
                "Your open calls about this agent: {}. If this report settles one, withdraw it with ask, edit: its id and withdraw: true.",
                calls.join("; ")
            )
        })
    }

    /// Closes the question `id` its agent asked `lead`, which answered it, while it is open.
    pub(super) fn take_answered(&self, lead: &str, agent_id: &str, id: &str) -> Option<Question> {
        let mut state = self.state.locked();
        let at = (state.open.iter()).position(|question| {
            question.id == id && question.agent_id == agent_id && question.went_to(lead)
        })?;
        let question = state.open.remove(at);
        self.changed(&mut state);
        Some(question)
    }

    /// The agent was handed the person's answers to its questions.
    pub(crate) fn delivered(&self, agent_id: &str) {
        let mut state = self.state.locked();
        let before = state.answered.len();
        state
            .answered
            .retain(|answered| answered.question.agent_id != agent_id);
        if state.answered.len() != before {
            self.changed(&mut state);
        }
    }

    /// The person wrote to `agent_id` directly, so a call about its work no longer stands behind
    /// the pick its asker made before: the pick is cleared and the asker told to edit or withdraw.
    pub(crate) fn steered(&self, agent_id: &str) {
        let mut state = self.state.locked();
        let mut notes = Vec::new();
        for question in &mut state.open {
            let about = question
                .about
                .as_ref()
                .filter(|about| about.agent_id == agent_id);
            let Some(about) = about.filter(|_| question.asks_person()) else {
                continue;
            };
            let picked = question
                .choices
                .iter_mut()
                .filter(|choice| choice.recommended);
            if picked.map(|choice| choice.recommended = false).count() == 0 {
                continue;
            }
            let named = question
                .header
                .clone()
                .unwrap_or_else(|| clipped(&question.text, 80));
            let note = format!(
                "The person wrote to @{} directly after your call \"{named}\", so its pick was \
                 cleared. If it still stands, give the pick again with ask edit: \"{}\" and pick; \
                 if not, edit it or withdraw it with withdraw: true.",
                about.name, question.id
            );
            notes.push((question.agent_id.clone(), note));
        }
        if !notes.is_empty() {
            state.unpicked.extend(notes);
            self.changed(&mut state);
        }
    }

    /// Returns the pending approval attached to an open question, if any.
    pub(crate) fn approval_of(&self, id: &str) -> Option<Approval> {
        let state = self.state.locked();
        state
            .open
            .iter()
            .find(|question| question.id == id && question.asks_person())
            .and_then(|question| question.approval.clone())
    }

    /// The person typed into the terminal of an agent that asked them
    /// something, which answers it there.
    pub(crate) fn typed(&self, agent_id: &str) {
        let mut state = self.state.locked();
        let before = state.open.len();
        state
            .open
            .retain(|question| !(question.agent_id == agent_id && question.asks_person()));
        if state.open.len() != before {
            self.changed(&mut state);
        }
    }

    fn snapshot_person_question(question: &Question) -> Option<PersonAskSnapshot> {
        (question.listed_for_devices() && question.from_host.is_none()).then(|| PersonAskSnapshot {
            id: question.id.clone(),
            agent_id: question.agent_id.clone(),
            name: question.name.clone(),
            project: question.project.clone(),
            work_id: question.work_id.clone(),
            header: question.header.clone(),
            text: question.text.clone(),
            choices: question.choices.clone(),
            pages: question.pages().map(|page| page.id.clone()).collect(),
            link: question.link.clone(),
            at: question.at,
        })
    }

    /// Snapshots open local person-facing questions for E2EE `/v1/ask-inbox` publication.
    pub(crate) fn open_person_snapshots(&self) -> Vec<PersonAskSnapshot> {
        let state = self.state.locked();
        state
            .open
            .iter()
            .filter_map(Self::snapshot_person_question)
            .collect()
    }

    /// Snapshots a single open local person-facing question by `ask_id`, if present.
    pub(crate) fn open_person_snapshot(&self, ask_id: &str) -> Option<PersonAskSnapshot> {
        let state = self.state.locked();
        state
            .open
            .iter()
            .find(|question| question.id == ask_id)
            .and_then(Self::snapshot_person_question)
    }

    /// Matches a remote choice label (or 0-based index) against an open question.
    /// Returns `None` if the question is no longer open locally.
    pub(crate) fn match_choice_index(
        &self,
        ask_id: &str,
        choice: Option<&str>,
    ) -> Option<Option<usize>> {
        let state = self.state.locked();
        let question = state.open.iter().find(|question| question.id == ask_id)?;
        let Some(wanted) = choice.map(str::trim).filter(|s| !s.is_empty()) else {
            return Some(None);
        };
        if let Some(idx) = question
            .choices
            .iter()
            .position(|c| c.label.trim().eq_ignore_ascii_case(wanted))
        {
            return Some(Some(idx));
        }
        if let Ok(idx) = wanted.parse::<usize>() {
            if idx < question.choices.len() {
                return Some(Some(idx));
            }
        }
        Some(None)
    }

    /// Closes an open local question when `/v1/ask-inbox` reports it withdrawn or expired.
    pub(crate) fn close_from_inbox(&self, ask_id: &str) -> Option<(String, Option<u64>)> {
        let mut state = self.state.locked();
        let pos = state
            .open
            .iter()
            .position(|question| question.id == ask_id)?;
        let removed = state.open.remove(pos);
        self.changed(&mut state);
        Some((removed.project, removed.task_id))
    }

    #[cfg(test)]
    pub(crate) fn push_test_person_dialog(
        &self,
        id: &str,
        agent_id: &str,
        project: &str,
        text: &str,
        choices: Vec<QuestionChoice>,
    ) {
        let mut state = self.state.locked();
        state.open.push(Question {
            id: id.to_owned(),
            agent_id: agent_id.to_owned(),
            name: "Chief".to_owned(),
            cli: "claude".to_owned(),
            project: project.to_owned(),
            asked: text.to_owned(),
            text: text.to_owned(),
            header: Some("Test Ask".to_owned()),
            choices,
            blocked: true,
            about: None,
            page: None,
            more_pages: Vec::new(),
            link: None,
            tab: None,
            front: None,
            opened: Vec::new(),
            at: 1_760_000_000_000,
            stage: Stage::Person { lead: None },
            relayed: None,
            relay_taken: false,
            undelivered: None,
            from_host: None,
            from_person: None,
            approval: None,
            dialog: Some(format!("dlg-{id}")),
            holds: Vec::new(),
            task_id: None,
            work_id: None,
        });
        self.changed(&mut state);
    }
}

/// Read-only snapshot of an open person-facing question for E2EE ask-inbox sealing.
#[derive(Clone, Debug)]
pub(crate) struct PersonAskSnapshot {
    pub(crate) id: String,
    pub(crate) agent_id: String,
    pub(crate) name: String,
    pub(crate) project: String,
    pub(crate) work_id: Option<String>,
    pub(crate) header: Option<String>,
    pub(crate) text: String,
    pub(crate) choices: Vec<QuestionChoice>,
    pub(crate) pages: Vec<String>,
    pub(crate) link: Option<CallLink>,
    pub(crate) at: u64,
}

#[cfg(test)]
mod store_tests {
    use super::*;

    fn open_question(id: &str, agent_id: &str, at: u64) -> Question {
        Question {
            id: id.into(),
            agent_id: agent_id.into(),
            name: "Agent".into(),
            cli: "claude".into(),
            project: "/proj".into(),
            asked: format!("Q {id}"),
            text: format!("Q {id}"),
            header: None,
            choices: Vec::new(),
            blocked: true,
            about: None,
            page: None,
            more_pages: Vec::new(),
            link: None,
            tab: None,
            front: None,
            opened: Vec::new(),
            at,
            stage: Stage::Person { lead: None },
            relayed: None,
            relay_taken: false,
            undelivered: None,
            from_host: None,
            from_person: None,
            approval: None,
            dialog: None,
            holds: Vec::new(),
            task_id: None,
            work_id: None,
        }
    }

    #[test]
    fn for_person_keeps_all_open_questions_from_cli_batch() {
        let questions = Questions::new(None, |_| true);
        {
            let mut state = questions.state.locked();
            state.open.push(open_question("q1", "agent-1", 10));
            state.open.push(open_question("q2", "agent-1", 20));
        }
        let ids: Vec<String> = questions.for_person().into_iter().map(|q| q.id).collect();
        assert_eq!(ids, vec!["q1", "q2"]);
    }
}
