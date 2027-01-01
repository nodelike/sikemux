use super::*;

/// A card added as `adding` asks, by `maker`, or the person or Sikemux when none.
pub(super) fn new_card(core: &Core, id: u64, adding: Adding, maker: Option<String>) -> Card {
    let now = epoch_ms();
    let is_standing = adding.lifecycle.is_standing();
    let mut subject_keys = Vec::new();
    for raw in &adding.subject_keys {
        if let Some(norm) = arrival::normalize_subject_key(raw) {
            if subject_keys.len() < arrival::MAX_SUBJECT_KEYS && !subject_keys.contains(&norm) {
                subject_keys.push(norm);
            }
        }
    }
    Card {
        id,
        title: adding.title,
        details: adding.details,
        acceptance: adding.acceptance,
        status: if is_standing {
            CardStatus::Watching
        } else {
            CardStatus::Open
        },
        owner: None,
        parent: adding.parent,
        depends_on: adding.depends_on,
        created_by: maker.map(|agent| Maker {
            name: Some(name_of(core, &agent)),
            id: agent,
        }),
        team: None,
        result: None,
        ticket: adding.ticket,
        trigger: adding.trigger,
        fired_on: adding.fired_on,
        about: adding.about,
        ci: adding.ci.map(|broke| broke.failures).unwrap_or_default(),
        thought_dump: adding.thought_dump,
        arrivals: Vec::new(),
        recordings: Vec::new(),
        goal: goal::Goal::default(),
        at: now,
        updated_at: now,
        acted_at: now,
        dropped: None,
        opened_at: None,
        checked: None,
        commits: Vec::new(),
        pulls: Vec::new(),
        asked: None,
        group: adding.group,
        stage: adding.stage,
        trust_tier: adding.trust_tier,
        external_blocker: adding.external_blocker,
        external_blockers: Vec::new(),
        wait_barriers: Vec::new(),
        baton_history: adding.baton_history,
        active_asks: Vec::new(),
        status_before_ask: None,
        lifecycle: adding.lifecycle,
        standing: is_standing.then(sikemux_view::work::StandingSummary::default),
        subject_keys,
        quiet_noop: false,
    }
}

pub fn add_card(
    core: &Arc<Core>,
    project: &str,
    by: &By,
    adding: Adding,
    holder: Option<&str>,
) -> Result<(u64, Value), String> {
    let boards = core.boards();
    let mut state = boards.state.locked();
    archive::make_room(boards, &mut state, project);
    let now = epoch_ms();
    let board = state.made(project);
    let matched = if !adding.lifecycle.is_standing() && !adding.subject_keys.is_empty() {
        board.find_by_subject_id_at(&adding.subject_keys, now)
    } else {
        None
    }
    .or_else(|| arrival::Key::of(&adding).and_then(|key| arrival::holder(board, &key)));
    if let Some(id) = matched {
        let card = board.card_mut(id)?;
        if card.status == CardStatus::Done {
            card.status = CardStatus::Open;
            card.checked = None;
            card.quiet_noop = false;
        }
        let notice = arrival::arrived_again(card, &adding);
        let mut view = agent_view(core, board, board.card(id)?, true);
        boards.save(&mut state, project);
        send_notices(core, notice.into_iter().collect());
        if let Some(fields) = view.as_object_mut() {
            fields.insert(
                "note".into(),
                "It was on the board already, so it went to the card that holds it.".into(),
            );
        }
        return Ok((id, view));
    }
    if board.cards.len() >= MAX_CARDS {
        return Err(format!(
            "This project's board already holds {MAX_CARDS} cards, the most it may, and none of its finished ones can leave it yet; finish or remove some before adding more"
        ));
    }
    let goal = adding.parent.is_none();
    board.check_parent(None, adding.parent)?;
    board.check_depends(None, &adding.depends_on)?;
    let id = board.next.max(1);
    board.next = id + 1;
    let maker = match by {
        By::Person | By::Auto(_) => None,
        By::Agent(agent) => Some(agent.clone()),
    };
    let mut card = new_card(core, id, adding, maker);
    let mut note = None;
    let mut took_by = None;
    if let Some(agent) = holder {
        if board.waits_on(&card).is_empty() {
            take(core, &mut card, agent);
            took_by = Some(agent.to_owned());
        } else {
            note = Some(
                "It waits on cards not done yet, so it stays open; you will hear when you can claim it.",
            );
        }
    }
    board.cards.push(card);
    remember_team(core, board, id);
    let card = board.card(id)?;
    let bind_work = took_by.map(|agent| {
        let root = board.goal_above(card);
        let max_usd = root.goal.ledger().budget.as_ref().and_then(|b| b.max_usd);
        (agent, root.id, max_usd)
    });
    let mut view = agent_view(core, board, card, true);
    boards.save(&mut state, project);
    drop(state);
    if let Some((agent, root_id, max_usd)) = bind_work {
        (core.board_above().swarm_bind_agent_work)(core, &agent, project, root_id, max_usd);
    }
    let creator = match by {
        By::Agent(agent) => Some(agent.as_str()),
        By::Person | By::Auto(_) => holder,
    };
    if let Some(creator) = creator.filter(|_| goal) {
        (core.board_above().goal_name_new)(core, project, id, creator);
    }
    if let (Some(note), Some(fields)) = (note, view.as_object_mut()) {
        fields.insert("note".into(), note.into());
    }
    Ok((id, view))
}

/// What a trigger's firing is about, such as one pull request: every firing about it goes to the
/// card the first one added, and to the agent that holds it.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Subject {
    pub about: String,
    /// The commit it brought, which is no news to the card's agent when that agent made it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    /// Canonical domain-agnostic subject keys (`github:pr:...`, `sentry:issue:...`, `mail:thread:...`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keys: Vec<String>,
    /// Human-readable subject title derived from structured event metadata.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

/// Where a trigger's firing went on the board.
#[derive(Debug, PartialEq)]
pub enum TriggerCard {
    /// To a card that holds it already, whose agent the board tells itself, or needs nobody told.
    Kept,
    /// To a card nobody holds, for an agent of its own to take up with `hand_off::carry`.
    TakeUp { card: u64, task: String },
    /// To the card of its subject, whose agent has closed or finished: `hand_off::carry` reopens
    /// that agent and sends it `text`, or starts one on `task` when it cannot.
    Owner {
        card: u64,
        agent: String,
        text: String,
        task: String,
    },
}

/// Single serialized SignalWithStart choke point for trigger arrivals: correlates against
/// existing Finite Work by `subject_keys` (or trigger key) and atomically updates or creates +
/// reserves `taking_up` under one lock so concurrent webhook storms never race into duplicates.
pub fn add_for_trigger(
    core: &Arc<Core>,
    project: &str,
    (trigger, host): (u64, &str),
    title: &str,
    details: &str,
    subject: Option<Subject>,
) -> Result<TriggerCard, String> {
    let write = own_writes::OwnWrite::TriggerCard {
        trigger,
        host: host.to_owned(),
        title: title.to_owned(),
        details: details.to_owned(),
        subject: subject.clone(),
    };
    if own_writes::sent_home(core, project, write) {
        return Ok(TriggerCard::Kept);
    }
    let effective_title = subject
        .as_ref()
        .and_then(|sub| sub.title.as_deref())
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .unwrap_or(title);
    let mut subject_keys = Vec::new();
    if let Some(sub) = &subject {
        for raw in &sub.keys {
            if let Some(norm) = arrival::normalize_subject_key(raw) {
                if !subject_keys.contains(&norm) {
                    subject_keys.push(norm);
                }
            }
        }
    }
    let adding = Adding {
        title: effective_title.to_owned(),
        details: details.to_owned(),
        trigger: Some(trigger),
        fired_on: Some(host.to_owned()),
        about: subject
            .as_ref()
            .map(|sub| sub.about.trim().to_owned())
            .filter(|about| !about.is_empty()),
        subject_keys,
        ..Adding::default()
    };

    let boards = core.boards();
    let mut state = boards.state.locked();
    archive::make_room(boards, &mut state, project);
    let now = epoch_ms();
    let board = state.made(project);
    let keys = arrival::keys_from_adding(&adding);

    let matched = if !keys.is_empty() {
        board.find_by_subject_id_at(&keys, now)
    } else {
        None
    }
    .or_else(|| {
        if subject.is_some() {
            let key = arrival::Key::of(&adding)?;
            board
                .cards
                .iter()
                .rev()
                .find(|card| !card.is_standing() && key.held_by(card))
                .map(|card| card.id)
        } else {
            arrival::Key::of(&adding).and_then(|key| arrival::holder(board, &key))
        }
    });

    if let Some(id) = matched {
        if let Some(sub) = &subject {
            let card = board.card_mut(id)?;
            arrival::keep(card, &adding);
            let own_push = (sub.head.as_ref())
                .is_some_and(|head| card.commits.iter().any(|commit| commit.sha == *head));
            if own_push || card.dropped.is_some() {
                boards.save(&mut state, project);
                return Ok(TriggerCard::Kept);
            }
            if let Some(agent) = card.owner_id().map(str::to_owned) {
                let reopened = card.status == CardStatus::Done;
                card.status = CardStatus::Progress;
                card.checked = None;
                card.quiet_noop = false;
                let about_label = if !sub.about.trim().is_empty() {
                    sub.about.as_str()
                } else {
                    keys.first().map(String::as_str).unwrap_or("this subject")
                };
                let text = format!(
                    "{}\n\nThis came again about {}, which {} holds{}.\n\n{}",
                    adding.title,
                    about_label,
                    card.label(),
                    if reopened { " and is open again" } else { "" },
                    adding.details
                );
                let task = sikemux_fold::trigger::titled(&card.title, &adding.details);
                let starting = state
                    .work_of(project, id)
                    .is_some_and(|work| work.taking_up);
                if !starting && !core.agent_now(&agent).open() {
                    state.change_work(project, id, |work| work.taking_up = true);
                }
                boards.save(&mut state, project);
                return Ok(match starting {
                    true => TriggerCard::Kept,
                    false => TriggerCard::Owner {
                        card: id,
                        agent,
                        text,
                        task,
                    },
                });
            }
            if let Some(asked) = card.asked.as_ref() {
                let notify_to = asked
                    .owners
                    .last()
                    .map(|holder| holder.agent.clone())
                    .or_else(|| asked.in_turn.then(|| asked.to.clone()));
                let card_label = card.label();
                if card.status == CardStatus::Done {
                    card.quiet_noop = false;
                }
                boards.save(&mut state, project);
                drop(state);
                if let Some(to) = notify_to {
                    send_notices(
                        core,
                        vec![Notice {
                            to,
                            text: format!(
                                "A follow-up event (\"{}\") arrived on the same subject, and it went to {card_label}, which already holds it, rather than new work. {} shows what arrived, under arrivals.",
                                adding.title,
                                sikemux_base::cli::tool_hints::work_read_id(id as i64),
                            ),
                        }],
                    );
                }
                return Ok(TriggerCard::Kept);
            }
            if card.status == CardStatus::Done {
                card.status = CardStatus::Open;
                card.checked = None;
                card.quiet_noop = false;
            }
            let (can_take, task) = {
                let card = board.card(id)?;
                let can_take = card.status != CardStatus::Done
                    && holder(core, card).is_none()
                    && board.waits_on(card).is_empty();
                let task =
                    can_take.then(|| sikemux_fold::trigger::titled(&card.title, &card.details));
                (can_take, task)
            };
            let taking_up = state
                .work_of(project, id)
                .is_some_and(|work| work.taking_up);
            if !can_take || taking_up {
                boards.save(&mut state, project);
                return Ok(TriggerCard::Kept);
            }
            let task = task.unwrap_or_default();
            state.change_work(project, id, |work| work.taking_up = true);
            boards.save(&mut state, project);
            return Ok(TriggerCard::TakeUp { card: id, task });
        }

        let notice = arrival::arrived_again(board.card_mut(id)?, &adding);
        let (can_take, task) = {
            let card = board.card(id)?;
            let can_take = card.status != CardStatus::Done
                && holder(core, card).is_none()
                && board.waits_on(card).is_empty();
            let task = can_take.then(|| sikemux_fold::trigger::titled(&card.title, &card.details));
            (can_take, task)
        };
        let taking_up = state
            .work_of(project, id)
            .is_some_and(|work| work.taking_up);
        let result = if can_take && !taking_up {
            state.change_work(project, id, |work| work.taking_up = true);
            TriggerCard::TakeUp {
                card: id,
                task: task.unwrap_or_default(),
            }
        } else {
            TriggerCard::Kept
        };
        boards.save(&mut state, project);
        drop(state);
        send_notices(core, notice.into_iter().collect());
        return Ok(result);
    }

    if board.cards.len() >= MAX_CARDS {
        return Err(format!(
            "This project's board already holds {MAX_CARDS} cards, the most it may, and none of its finished ones can leave it yet; finish or remove some before adding more"
        ));
    }
    let id = board.next.max(1);
    board.next = id + 1;
    let card = new_card(core, id, adding, None);
    let task = sikemux_fold::trigger::titled(&card.title, &card.details);
    board.cards.push(card);
    remember_team(core, board, id);
    state.change_work(project, id, |work| work.taking_up = true);
    boards.save(&mut state, project);
    Ok(TriggerCard::TakeUp { card: id, task })
}

/// The agent being started or reopened on trigger card `card` has started, or could not.
pub fn taken_up(core: &Core, project: &str, card: u64) {
    (core.boards().state.locked()).change_work(project, card, |work| work.taking_up = false);
}

pub fn triggers_changed(core: &Core, project: &str) {
    core.changed(What::ReadIn(Topic::Boards, Some(project), None));
}

/// The project's check passed on `sha` of its branch, which holds commits of `agents`: the card
/// each of them works now keeps it, to close by itself once its owner leaves it.
pub fn check_passed(core: &Arc<Core>, project: &str, agents: &[String], sha: &str) {
    let write = own_writes::OwnWrite::CheckPassed {
        agents: agents.to_vec(),
        sha: sha.to_owned(),
    };
    if own_writes::sent_home(core, project, write) {
        return;
    }
    let mut state = core.boards().state.locked();
    let Some(board) = state.of_mut(project) else {
        return;
    };
    let working: Vec<u64> = (agents.iter())
        .filter_map(|agent| {
            (board.cards.iter())
                .filter(|card| {
                    card.status == CardStatus::Progress
                        && card.owner_id() == Some(agent.as_str())
                        && !board.is_goal(card)
                })
                .max_by_key(|card| card.acted_at)
                .map(|card| card.id)
        })
        .collect();
    if working.is_empty() {
        return;
    }
    for card in (board.cards.iter_mut()).filter(|card| working.contains(&card.id)) {
        card.checked = Some(sha.to_owned());
    }
    core.boards().save(&mut state, project);
    drop(state);
    core.boards().wake.now();
}

const MAX_COMMITS: usize = 100;

/// `agent` made `commits`, each a sha and subject, oldest first: the card it works now keeps
/// them. Landed ones are made again on the project's branch, so they replace those of the same
/// subject that had not landed.
pub fn committed(
    core: &Core,
    project: &str,
    agent: &str,
    commits: &[(String, String)],
    landed: bool,
) {
    let write = own_writes::OwnWrite::Committed {
        agent: agent.to_owned(),
        commits: commits.to_vec(),
        landed,
    };
    if own_writes::sent_home(core, project, write) {
        return;
    }
    let mut state = core.boards().state.locked();
    let key = state.key(project);
    let Some(board) = state.of_mut(project) else {
        return;
    };
    let Some(id) = board.open_working_card(agent).map(|card| card.id) else {
        return;
    };
    let Ok(card) = board.card_mut(id) else {
        return;
    };
    if landed {
        card.commits.retain(|known| {
            known.landed || !commits.iter().any(|(_, subject)| *subject == known.subject)
        });
    }
    let at = epoch_ms();
    for (sha, subject) in commits {
        if !card.commits.iter().any(|known| known.sha == *sha) {
            card.commits.push(CardCommit {
                sha: sha.clone(),
                subject: subject.clone(),
                at,
                landed,
            });
        }
    }
    let over = card.commits.len().saturating_sub(MAX_COMMITS);
    card.commits.drain(..over);
    core.boards().save(&mut state, project);
    drop(state);
    if landed && !commits.is_empty() {
        let _ = core.boards().working_state.record_landed_commit_watermark(
            &key,
            id,
            commits,
            Some(agent),
            at,
        );
    }
}

/// What the code host says of `pull`, which card `id`'s commits went up in.
pub fn pull_seen(core: &Core, project: &str, id: u64, pull: CardPull) {
    let write = own_writes::OwnWrite::PullSeen {
        card: id,
        pull: pull.clone(),
    };
    if own_writes::sent_home(core, project, write) {
        return;
    }
    let mut state = core.boards().state.locked();
    let Some(card) = (state.of_mut(project)).and_then(|board| board.card_mut(id).ok()) else {
        return;
    };
    match card
        .pulls
        .iter_mut()
        .find(|known| known.number == pull.number)
    {
        Some(known) if *known == pull => return,
        Some(known) => *known = pull,
        None => card.pulls.push(pull),
    }
    core.boards().save(&mut state, project);
}

/// Whether card `id` is one the board closed by itself, which the person's reopening puts back.
pub(super) fn closed_by_check(core: &Core, project: &str, id: u64) -> bool {
    let state = core.boards().state.locked();
    (state.of(project))
        .and_then(|board| board.card(id).ok())
        .is_some_and(|card| card.status == CardStatus::Done && card.checked.is_some())
}

pub fn ci_card(core: &Core, project: &str) -> Option<CiCard> {
    let state = core.boards().state.locked();
    let card = (state.of(project)?.cards.iter())
        .find(|card| card.status != CardStatus::Done && !card.ci.is_empty())?;
    Some(CiCard {
        label: card.label(),
        owner: card.owner_id().map(str::to_owned),
    })
}

pub(super) fn take(core: &Core, card: &mut Card, agent: &str) {
    card.hold(Owner::of(core, agent));
}

pub fn claim_card(core: &Core, project: &str, agent: &str, id: u64) -> Result<Value, String> {
    let boards = core.boards();
    let mut state = boards.state.locked();
    let board = state
        .of_mut(project)
        .ok_or_else(|| format!("There is no card #{id} on this project's board"))?;
    let card = board.card(id)?;
    if card.owner_id() == Some(agent) && card.status == CardStatus::Progress {
        let card = board.card_mut(id)?;
        card.acted_at = epoch_ms();
        let card = board.card(id)?;
        let root = board.goal_above(card);
        let (root_id, max_usd) = (
            root.id,
            root.goal.ledger().budget.as_ref().and_then(|b| b.max_usd),
        );
        let view = agent_view(core, board, card, true);
        boards.save(&mut state, project);
        drop(state);
        (core.board_above().swarm_bind_agent_work)(core, agent, project, root_id, max_usd);
        return Ok(view);
    }
    if card.status == CardStatus::Done {
        return Err(format!("#{id} is done already"));
    }
    if let Some(owner) = holder(core, card).filter(|owner| *owner != agent) {
        return Err(format!(
            "{} has #{id} already; pick another card, or message {} about it",
            name_of(core, owner),
            name_of(core, owner)
        ));
    }
    let waits = board.waits_on(card);
    if !waits.is_empty() {
        let list: Vec<String> = waits.iter().map(|id| format!("#{id}")).collect();
        return Err(format!(
            "#{id} waits on {} not done yet; you will hear when you can claim it",
            list.join(", ")
        ));
    }
    take(core, board.card_mut(id)?, agent);
    remember_team(core, board, id);
    let card = board.card(id)?;
    let root = board.goal_above(card);
    let (root_id, max_usd) = (
        root.id,
        root.goal.ledger().budget.as_ref().and_then(|b| b.max_usd),
    );
    let view = agent_view(core, board, card, true);
    boards.save(&mut state, project);
    drop(state);
    (core.board_above().swarm_bind_agent_work)(core, agent, project, root_id, max_usd);
    Ok(view)
}

/// Appends a message to a card's thread (`arrivals`) without overwriting `result`,
/// saving the board and notifying the card's active owner when different from `sender_id`.
/// Returns the notified owner's agent id, if any.
pub fn append_card_message(
    core: &Arc<Core>,
    project: &str,
    id: u64,
    sender_id: &str,
    sender_label: &str,
    text: &str,
) -> Result<Option<String>, String> {
    let body = text.trim();
    if body.is_empty() {
        return Err("message text must be nonempty".into());
    }
    let boards = core.boards();
    let mut state = boards.state.locked();
    let board = state
        .of_mut(project)
        .ok_or_else(|| format!("There is no work item work_{id} in this project"))?;
    let card = board
        .card_mut(id)
        .map_err(|_| format!("There is no work item work_{id} in this project"))?;
    let now = epoch_ms();
    card.arrivals.push(arrival::Arrival {
        title: format!("Message from {sender_label}"),
        details: clipped(body, 4000),
        at: now,
    });
    if card.arrivals.len() > arrival::MAX_ARRIVALS {
        let excess = card.arrivals.len() - arrival::MAX_ARRIVALS;
        card.arrivals.drain(..excess);
    }
    card.updated_at = now;
    let notify_owner = holder(core, card)
        .filter(|owner| *owner != sender_id)
        .map(str::to_owned);
    let card_title = card.title.clone();
    boards.save(&mut state, project);
    drop(state);
    if let Some(owner) = &notify_owner {
        send_notices(
            core,
            vec![Notice {
                to: owner.clone(),
                text: format!(
                    "New message on work_{id} ({card_title}) from {sender_label}:\n{body}"
                ),
            }],
        );
    }
    Ok(notify_owner)
}

/// Changes a card and says who should hear of it.
pub fn change_card(
    core: &Core,
    project: &str,
    by: &By,
    id: u64,
    changes: Changes,
) -> Result<(Value, Vec<Notice>), String> {
    if changes.is_empty() {
        return Err(
            "Say what changes: title, details, status, lifecycle, result, dependsOn or parent"
                .into(),
        );
    }
    let mut state = core.boards().state.locked();
    let (changed, effects) =
        change_in_with_side_effects(core, &mut state, project, by, id, changes)?;
    core.boards().save(&mut state, project);
    drop(state);
    if effects.pause_triggers {
        let _ = (core.board_above().work_pause_triggers)(core, project, id);
    }
    if !effects.cancel_trigger_ids.is_empty() {
        (core.board_above().triggers_cancel_ids)(core, &effects.cancel_trigger_ids);
    }
    if let Some((kind, is_agent, agent_id, to_group)) = effects.baton_hop {
        (core.board_above().baton_hop)(
            core,
            id,
            kind,
            is_agent,
            agent_id.as_deref(),
            to_group.as_deref(),
        );
    }
    Ok(changed)
}

#[derive(Default)]
pub(super) struct ChangeSideEffects {
    pause_triggers: bool,
    pub(super) cancel_trigger_ids: Vec<u64>,
    baton_hop: Option<(
        sikemux_view::work::BatonHopKind,
        bool,
        Option<String>,
        Option<String>,
    )>,
}

/// Changes a card on the boards held locked: the one way a card's status moves. Says who
/// should hear of it.
pub(super) fn change_in(
    core: &Core,
    state: &mut State,
    project: &str,
    by: &By,
    id: u64,
    changes: Changes,
) -> Result<(Value, Vec<Notice>, Vec<u64>), String> {
    change_in_with_side_effects(core, state, project, by, id, changes)
        .map(|((view, notices), effects)| (view, notices, effects.cancel_trigger_ids))
}

fn actor_label(core: &Core, by: &By) -> String {
    match by {
        By::Person => (core.board_above().person_name)(core).unwrap_or_else(|| "You".to_owned()),
        By::Auto(who) => (*who).to_owned(),
        By::Agent(agent) => name_of(core, agent),
    }
}

fn record_lifecycle_arrival(card: &mut Card, now: u64, title: &str, reason: Option<&str>) {
    let details = reason
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .unwrap_or("")
        .to_owned();
    card.arrivals.push(super::arrival::Arrival {
        at: now,
        title: title.to_owned(),
        details,
    });
    if card.arrivals.len() > super::arrival::MAX_ARRIVALS {
        let excess = card.arrivals.len() - super::arrival::MAX_ARRIVALS;
        card.arrivals.drain(..excess);
    }
}

/// Applies a bidirectional `Finite <-> Standing` transition in place, returning `true` if
/// triggers bound to this work must be auto-paused (after releasing `boards.state`).
fn apply_lifecycle_transition(
    core: &Core,
    board_key: &str,
    card: &mut Card,
    sole_progress_owner: bool,
    target: sikemux_view::work::WorkLifecycle,
    reason: Option<&str>,
    now: u64,
) -> bool {
    if card.lifecycle == target {
        return false;
    }
    match target {
        sikemux_view::work::WorkLifecycle::Standing => {
            card.lifecycle = sikemux_view::work::WorkLifecycle::Standing;
            let summary =
                core.boards()
                    .runs
                    .summary(board_key, card.id, now, card.standing.as_ref());
            card.standing = Some(summary);
            let waits = waits_on_person_with_sole_owner(core, card, sole_progress_owner);
            let has_run = core.boards().runs.has_active_run(board_key, card.id);
            let has_live_owner = holder(core, card).is_some();
            let is_idle_for_watch = matches!(card.status, CardStatus::Open | CardStatus::Done)
                || (card.status == CardStatus::Progress && !has_run && !has_live_owner);
            if card.dropped.is_none() && !waits && is_idle_for_watch {
                card.status = CardStatus::Watching;
            }
            card.checked = None;
            record_lifecycle_arrival(card, now, "Switched to standing work", reason);
            false
        }
        sikemux_view::work::WorkLifecycle::Finite => {
            card.lifecycle = sikemux_view::work::WorkLifecycle::Finite;
            if let Some(summary) = card.standing.as_mut() {
                summary.paused_at = None;
                summary.paused_by = None;
                summary.next_run_at = None;
            }
            if matches!(card.status, CardStatus::Watching | CardStatus::Paused) {
                card.status = CardStatus::Open;
            }
            record_lifecycle_arrival(card, now, "Switched to finite work", reason);
            true
        }
    }
}

fn change_in_with_side_effects(
    core: &Core,
    state: &mut State,
    project: &str,
    by: &By,
    id: u64,
    changes: Changes,
) -> Result<((Value, Vec<Notice>), ChangeSideEffects), String> {
    let board_key = state.key(project);
    let board = state
        .of_mut(project)
        .ok_or_else(|| format!("There is no card #{id} on this project's board"))?;
    let before = board.card(id)?.clone();
    if let By::Agent(agent) = by {
        if !may_change(core, agent, holder(core, &before)) {
            let owner = before.owner_name(core).unwrap_or_default();
            let shown = before.owner_at_name(core).unwrap_or_default();
            let called = match before.owner_id() {
                Some(owner_id) => crate::server::names::called(&owner, owner_id),
                None => shown.clone(),
            };
            return Err(format!(
                "#{id} is {shown}'s; message {called} with {} to change it",
                sikemux_base::cli::tool_hints::message_to(&called),
            ));
        }
        if changes.status == Some(CardStatus::Progress) && before.status != CardStatus::Progress {
            return Err(format!(
                "Claim #{id} with {} to start on it",
                sikemux_base::cli::tool_hints::work_claim_id(id as i64),
            ));
        }
    }
    if let Some(depends_on) = &changes.depends_on {
        board.check_depends(Some(id), depends_on)?;
    }
    if let Some(Dropping::Drop {
        instead: Some(instead),
        ..
    }) = &changes.drop
    {
        if *instead == id {
            return Err(format!("#{id} cannot replace itself"));
        }
        board.card(*instead)?;
    }
    if changes.opened && before.status != CardStatus::Done {
        return Err(format!("#{id} is not done yet"));
    }
    if let Some(parent) = changes.parent {
        board.check_parent(Some(id), parent)?;
        let keeps = !before.goal.is_none() || !board.decided.on_goal(id).is_empty();
        if parent.is_some() && keeps {
            return Err(format!(
                "#{id} is a goal that keeps decisions or rules of its own, so it stays at the top"
            ));
        }
    }
    let blocked_before = board.blocked();
    let only_opened = changes.opened
        && Changes {
            opened: false,
            ..changes.clone()
        }
        .is_empty();
    let sole_progress_owner = board
        .card(id)
        .ok()
        .and_then(Card::owner_id)
        .is_some_and(|owner| {
            !core.workspaces().is_chief(owner) && !board.has_other_progress_card_owned_by(id, owner)
        });
    let card = board.card_mut(id)?;
    if changes
        .details
        .as_deref()
        .is_some_and(|details| crate::cut::cut_of(details, &card.details))
    {
        return Err(format!(
            "Nothing changed: those details are card #{id}'s cut short, as a list shows them. Read them whole with {} first.",
            sikemux_base::cli::tool_hints::work_read_id(id as i64),
        ));
    }
    let is_result_only_change = changes.result.is_some()
        && changes.title.is_none()
        && changes.details.is_none()
        && changes.acceptance.is_none()
        && changes.status.is_none()
        && changes.drop.is_none()
        && changes.lifecycle.is_none()
        && changes.depends_on.is_none()
        && changes.parent.is_none()
        && changes.group.is_none()
        && changes.stage.is_none()
        && changes.trust_tier.is_none()
        && changes.external_blocker.is_none()
        && changes.baton_hop.is_none();
    if let Some(title) = changes.title {
        card.title = title;
    }
    if let Some(details) = changes.details {
        card.details = details;
    }
    if let Some(acceptance) = changes.acceptance {
        card.acceptance = acceptance;
    }
    if let Some(result) = changes.result {
        card.result = (!result.is_empty()).then_some(result);
    }
    if let Some(depends_on) = changes.depends_on {
        card.depends_on = depends_on;
    }
    if let Some(parent) = changes.parent {
        card.parent = parent;
    }
    let previous_group = card.group.clone();
    if let Some(group) = changes.group {
        card.group = group;
    }
    if let Some(stage) = changes.stage {
        card.stage = stage;
    }
    if let Some(trust_tier) = changes.trust_tier {
        card.trust_tier = trust_tier;
    }
    if let Some(external_blocker) = changes.external_blocker {
        card.external_blocker = external_blocker;
    }
    let now = epoch_ms();
    let by_agent_id = match by {
        By::Agent(agent) => Some(agent.clone()),
        _ => None,
    };
    let mut emitted_baton_hop = None;
    if let Some(mut hop) = changes.baton_hop {
        let kind = hop.kind.unwrap_or(if matches!(by, By::Person) {
            sikemux_view::work::BatonHopKind::TookOver
        } else {
            sikemux_view::work::BatonHopKind::HandedOff
        });
        hop.kind = Some(kind);
        emitted_baton_hop = Some((kind, hop.agent, by_agent_id.clone(), hop.to_group.clone()));
        card.baton_history.push(hop);
    } else if previous_group != card.group {
        let (actor, agent) = match by {
            By::Person => ("You".to_owned(), false),
            By::Auto(who) => ((*who).to_owned(), true),
            By::Agent(agent) => (name_of(core, agent), true),
        };
        let kind = if matches!(by, By::Person) {
            sikemux_view::work::BatonHopKind::TookOver
        } else {
            sikemux_view::work::BatonHopKind::HandedOff
        };
        emitted_baton_hop = Some((kind, agent, by_agent_id.clone(), card.group.clone()));
        // The groups say the move; a summary would only repeat them.
        card.baton_history.push(sikemux_view::work::BatonHop {
            actor,
            agent,
            through: None,
            at: now,
            summary: String::new(),
            kind: Some(kind),
            from_group: previous_group,
            to_group: card.group.clone(),
        });
    }
    if changes
        .status
        .is_some_and(|status| status != CardStatus::Done)
    {
        card.checked = None;
    }
    let mut quiet_noop_close = false;
    match changes.status {
        Some(CardStatus::Open) => {
            card.status = CardStatus::Open;
            card.owner = None;
            card.team = None;
            card.quiet_noop = false;
            if let Some(asked) = card.asked.as_mut() {
                asked.completed_at = None;
                asked.completed_by = None;
            }
        }
        Some(CardStatus::Watching) => {
            card.status = CardStatus::Watching;
            card.quiet_noop = false;
            if let Some(summary) = card.standing.as_mut() {
                summary.paused_at = None;
                summary.paused_by = None;
            }
        }
        Some(CardStatus::Paused) => {
            card.status = CardStatus::Paused;
            let summary = card
                .standing
                .get_or_insert_with(sikemux_view::work::StandingSummary::default);
            summary.paused_at = Some(now);
            summary.paused_by = Some(actor_label(core, by));
            summary.next_run_at = None;
        }
        Some(CardStatus::Done) => {
            card.status = CardStatus::Done;
            card.active_asks.clear();
            card.status_before_ask = None;
            if let Some(asked) = card.asked.as_mut() {
                asked.completed_at.get_or_insert(now);
                asked.completed_by = Some(actor_label(core, by));
                if asked.outcome.is_none() {
                    asked.outcome = card.result.clone();
                }
                asked.owners.clear();
                asked.in_turn = false;
                asked.nobody_since = None;
            }
            if card.trigger.is_some()
                && card.asked.is_none()
                && card.result.as_deref().is_some_and(arrival::is_noop_outcome)
            {
                card.quiet_noop = true;
                quiet_noop_close = true;
            }
            if let (None, By::Agent(agent)) = (holder(core, card), by) {
                card.owner = Some(Owner::of(core, agent));
            }
        }
        Some(CardStatus::Progress) => {
            card.status = CardStatus::Progress;
            card.quiet_noop = false;
            if let Some(asked) = card.asked.as_mut() {
                asked.completed_at = None;
                asked.completed_by = None;
            }
            if let Some(summary) = card.standing.as_mut() {
                summary.paused_at = None;
                summary.paused_by = None;
            }
        }
        None => {}
    }
    let pause_triggers = match changes.lifecycle {
        Some(target) => apply_lifecycle_transition(
            core,
            &board_key,
            card,
            sole_progress_owner,
            target,
            None,
            now,
        ),
        None => false,
    };
    let mut cancel_trigger_ids = Vec::new();
    match changes.drop {
        Some(Dropping::Drop { why, instead }) => {
            card.active_asks.clear();
            card.status_before_ask = None;
            card.dropped = Some(CardDropped {
                at: now,
                by: dropper(core, by),
                why,
                instead,
            });
            for tid in barriers::collect_card_chaser_triggers(card) {
                if !cancel_trigger_ids.contains(&tid) {
                    cancel_trigger_ids.push(tid);
                }
            }
        }
        Some(Dropping::Undrop) => card.dropped = None,
        None if changes.status.is_some() => card.dropped = None,
        None => {}
    }
    if card.status == CardStatus::Done {
        for tid in barriers::collect_card_chaser_triggers(card) {
            if !cancel_trigger_ids.contains(&tid) {
                cancel_trigger_ids.push(tid);
            }
        }
    }
    if changes.opened {
        card.opened_at = Some(now);
    }
    let quiet_noop_result_only = card.is_standing()
        && is_result_only_change
        && card.result.as_deref().is_some_and(arrival::is_noop_outcome);
    if !only_opened && !quiet_noop_close && !quiet_noop_result_only {
        card.updated_at = now;
    }
    remember_team(core, board, id);
    let after = board.card(id)?.clone();
    if before.title != after.title {
        (core.board_above().goal_title_forget)(core, project, id);
    }
    if after.status == CardStatus::Done {
        board.ci_failing.forget(&after.ci);
    }
    let changer = match by {
        By::Person => Some("The person".to_owned()),
        By::Auto(who) => Some((*who).to_owned()),
        By::Agent(agent) if before.owner_id() != Some(agent.as_str()) => Some(name_of(core, agent)),
        By::Agent(_) => None,
    };
    let mut notices = Vec::new();
    if let (Some(changer), Some(owner), CardStatus::Progress) =
        (changer, before.owner_id(), before.status)
    {
        let text = if after.owner.is_none() {
            format!(
                "{changer} moved your card {} back to Open, so it is no longer yours. Stop working on it unless they tell you otherwise.",
                before.label()
            )
        } else if after.status == CardStatus::Done {
            format!("{changer} marked your card {} done.", after.label())
        } else {
            format!(
                "{changer} changed your card {}; {} shows it as it is now.",
                after.label(),
                sikemux_base::cli::tool_hints::work_read_id(id as i64),
            )
        };
        notices.push(Notice {
            to: owner.to_owned(),
            text,
        });
    }
    notices.extend(unblocked(board, &blocked_before, by));
    let view = agent_view(core, board, &after, false);
    let closed_now = (before.status != CardStatus::Done && before.dropped.is_none())
        && (after.status == CardStatus::Done || after.dropped.is_some());
    if closed_now {
        if let Some(owner) = before.owner_id().or_else(|| after.owner_id()) {
            if !has_open_ask(state, owner) {
                let by_self = matches!(by, By::Agent(agent) if agent == owner);
                (core.board_above().task_closed)(core, owner, by_self);
            }
        }
    }
    if before.status != CardStatus::Done && after.status == CardStatus::Done {
        (core.board_above().card_done)(core, project, id, after.result.as_deref());
    }
    Ok((
        (view, notices),
        ChangeSideEffects {
            pause_triggers,
            cancel_trigger_ids,
            baton_hop: emitted_baton_hop,
        },
    ))
}

/// Metadata a trigger dispatcher reads about a work card before firing a standing run.
#[derive(Clone, Debug)]
pub struct StandingTarget {
    pub key: String,
    pub project: String,
    pub work_id: u64,
    pub title: String,
    pub details: String,
    pub paused: bool,
    pub standing_seat: Option<String>,
    pub is_standing: bool,
}

/// Inspects a work card targeted by a trigger or `workRunNow`.
pub fn standing_trigger_target(
    core: &Core,
    project: &str,
    work_id: u64,
) -> Result<StandingTarget, String> {
    let state = core.boards().state.locked();
    let key = state.key(project);
    let board = state
        .of(project)
        .ok_or_else(|| format!("There is no card #{work_id} on this project's board"))?;
    let card = board.card(work_id)?;
    let paused = card.status == CardStatus::Paused
        || card.status == CardStatus::Done
        || card.dropped.is_some();
    let standing_seat = card
        .standing
        .as_ref()
        .and_then(|summary| summary.standing_seat.clone())
        .or_else(|| card.owner_id().map(str::to_owned));
    Ok(StandingTarget {
        key,
        project: board.folder.clone(),
        work_id: card.id,
        title: card.title.clone(),
        details: card.details.clone(),
        paused,
        standing_seat,
        is_standing: card.is_standing(),
    })
}

/// Records the standing seat agent on a standing work card and moves it into `Progress` while the
/// run is active.
pub fn record_standing_seat(core: &Core, project: &str, work_id: u64, agent_id: &str) {
    let boards = core.boards();
    let mut state = boards.state.locked();
    let key = state.key(project);
    let Some(board) = state.of_mut(project) else {
        return;
    };
    let Ok(card) = board.card_mut(work_id) else {
        return;
    };
    let now = epoch_ms();
    let summary = boards
        .runs
        .summary(&key, work_id, now, card.standing.as_ref());
    let mut summary = summary;
    summary.standing_seat = Some(agent_id.to_owned());
    card.standing = Some(summary);
    if card.status != CardStatus::Paused && card.status != CardStatus::Done {
        card.status = CardStatus::Progress;
    }
    card.owner = Some(Owner::of(core, agent_id));
    card.acted_at = now;
    remember_team(core, board, work_id);
    boards.save(&mut state, project);
}

/// Transitions a work card between `Finite` and `Standing` at any time.
///
/// Switching `Standing -> Finite` auto-pauses (never deletes) all triggers bound to this work
/// and preserves all run history and playbook rules.
pub fn set_lifecycle(
    core: &Core,
    project: &str,
    by: &By,
    id: u64,
    lifecycle: sikemux_view::work::WorkLifecycle,
    reason: Option<String>,
) -> Result<(BoardCard, u32), String> {
    let now = epoch_ms();
    let (pause_triggers, _) = {
        let boards = core.boards();
        let mut state = boards.state.locked();
        let board_key = state.key(project);
        let board = state
            .of_mut(project)
            .ok_or_else(|| format!("There is no card #{id} on this project's board"))?;
        let sole_progress_owner =
            board
                .card(id)
                .ok()
                .and_then(Card::owner_id)
                .is_some_and(|owner| {
                    !core.workspaces().is_chief(owner)
                        && !board.has_other_progress_card_owned_by(id, owner)
                });
        let card = board.card_mut(id)?;
        let pause = apply_lifecycle_transition(
            core,
            &board_key,
            card,
            sole_progress_owner,
            lifecycle,
            reason.as_deref(),
            now,
        );
        card.updated_at = now;
        let _ = by;
        boards.save(&mut state, project);
        (pause, ())
    };
    let paused_triggers = if pause_triggers {
        (core.board_above().work_pause_triggers)(core, project, id)
    } else {
        0
    };
    let state = core.boards().state.locked();
    let board = state
        .of(project)
        .ok_or_else(|| format!("There is no card #{id} on this project's board"))?;
    let card = board.card(id)?;
    let view = card_view(core, board, card);
    Ok((view, paused_triggers))
}

/// Pauses or resumes a Standing Work card without deleting its triggers or rules.
pub fn set_paused(
    core: &Core,
    project: &str,
    by: &By,
    id: u64,
    paused: bool,
    reason: Option<String>,
) -> Result<BoardCard, String> {
    let now = epoch_ms();
    let boards = core.boards();
    let mut state = boards.state.locked();
    let board_key = state.key(project);
    let board = state
        .of_mut(project)
        .ok_or_else(|| format!("There is no card #{id} on this project's board"))?;
    let sole_progress_owner = board
        .card(id)
        .ok()
        .and_then(Card::owner_id)
        .is_some_and(|owner| {
            !core.workspaces().is_chief(owner) && !board.has_other_progress_card_owned_by(id, owner)
        });
    let card = board.card_mut(id)?;
    if !card.is_standing() {
        return Err(format!(
            "Card #{id} is finite work; switch it to standing work before pausing"
        ));
    }
    if paused {
        card.status = CardStatus::Paused;
        let summary = card
            .standing
            .get_or_insert_with(sikemux_view::work::StandingSummary::default);
        summary.paused_at = Some(now);
        summary.paused_by = Some(actor_label(core, by));
        summary.next_run_at = None;
        record_lifecycle_arrival(card, now, "Paused standing work", reason.as_deref());
    } else {
        if let Some(summary) = card.standing.as_mut() {
            summary.paused_at = None;
            summary.paused_by = None;
        }
        let has_run = boards.runs.has_active_run(&board_key, id);
        card.status = if has_run || waits_on_person_with_sole_owner(core, card, sole_progress_owner)
        {
            CardStatus::Progress
        } else {
            CardStatus::Watching
        };
        record_lifecycle_arrival(card, now, "Resumed standing work", reason.as_deref());
    }
    card.updated_at = now;
    boards.save(&mut state, project);
    let board = state
        .of(project)
        .ok_or_else(|| format!("There is no card #{id} on this project's board"))?;
    let card = board.card(id)?;
    Ok(card_view(core, board, card))
}

/// Promotes a standing work run into a first-class Finite child Work (`parent = Some(work_id)`),
/// inheriting the standing work's playbook rules and marking the run `Promoted`.
pub fn promote_run(
    core: &Arc<Core>,
    project: &str,
    by: &By,
    work_id: u64,
    run_id: &str,
    title: Option<String>,
    details: Option<String>,
) -> Result<(BoardCard, sikemux_view::work::WorkRun), String> {
    let (board_key, parent_title, run) = {
        let state = core.boards().state.locked();
        let key = state.key(project);
        let board = state
            .of(project)
            .ok_or_else(|| format!("There is no card #{work_id} on this project's board"))?;
        let card = board.card(work_id)?;
        let run = core
            .boards()
            .runs
            .get(&key, work_id, run_id)
            .ok_or_else(|| format!("There is no run {run_id} on work #{work_id}"))?;
        (key, card.title.clone(), run)
    };

    let run_summary = run
        .summary
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty());
    let child_title = match title.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
        Some(custom) => title_of(custom)?,
        None => {
            let fallback = if let Some(summary) = run_summary {
                format!("{}: {}", parent_title, one_line(summary))
            } else {
                format!("Follow-up from {parent_title}")
            };
            clipped(&fallback, MAX_TITLE_CHARS)
        }
    };
    let child_details = match details.as_deref().map(str::trim).filter(|d| !d.is_empty()) {
        Some(custom) => long_text("details", custom)?,
        None => {
            let mut body = format!("Promoted from standing work #{work_id} run `{run_id}`.");
            if let Some(summary) = run_summary {
                body.push_str(&format!("\n\n{summary}"));
            }
            body
        }
    };

    let adding = Adding {
        title: child_title,
        details: child_details,
        parent: Some(work_id),
        lifecycle: sikemux_view::work::WorkLifecycle::Finite,
        ..Adding::default()
    };
    let (child_id, _) = add_card(core, project, by, adding, None)?;

    let now = epoch_ms();
    let updated_run = core
        .boards()
        .runs
        .mark_promoted(&board_key, work_id, run_id, child_id, now)
        .ok_or_else(|| format!("Run {run_id} on work #{work_id} disappeared"))?;

    let mut state = core.boards().state.locked();
    if let Some(board) = state.of_mut(project) {
        if let Ok(parent_card) = board.card_mut(work_id) {
            parent_card.standing = Some(core.boards().runs.summary(
                &board_key,
                work_id,
                now,
                parent_card.standing.as_ref(),
            ));
            parent_card.updated_at = now;
        }
        core.boards().save(&mut state, project);
    }
    let board = state
        .of(project)
        .ok_or_else(|| format!("There is no card #{child_id} on this project's board"))?;
    let child = board.card(child_id)?;
    Ok((card_view(core, board, child), updated_run))
}

pub(super) fn has_open_ask(state: &State, agent: &str) -> bool {
    state.boards.values().any(|board| {
        board.cards.iter().filter_map(Card::asked).any(|asked| {
            if asked.completed_at.is_some() && asked.commit.is_none() {
                return false;
            }
            asked.owners.iter().any(|holder| holder.agent == agent)
                || (asked.commit.is_some()
                    && asked.in_build_at.is_none()
                    && asked.landed_by.as_deref() == Some(agent))
        })
    })
}

pub(super) fn dropper(core: &Core, by: &By) -> DroppedBy {
    match by {
        By::Person => DroppedBy::Person,
        By::Auto(_) => DroppedBy::Board,
        By::Agent(agent) => DroppedBy::Agent {
            id: agent.clone(),
            name: name_of(core, agent),
        },
    }
}

/// Tells the owner of each card in progress that waited on others before a change and no
/// longer does, and the maker of each such card nobody holds, else its goal's lead, that it
/// can claim it.
pub(super) fn unblocked(board: &Board, blocked_before: &[u64], by: &By) -> Vec<Notice> {
    let freed = (board.cards.iter())
        .filter(|card| blocked_before.contains(&card.id) && board.waits_on(card).is_empty());
    let mut notices: Vec<Notice> = Vec::new();
    let mut claimable: Vec<(String, Vec<String>)> = Vec::new();
    for card in freed {
        let to = match card.status {
            CardStatus::Progress => card.owner_id(),
            CardStatus::Open if card.owner.is_none() => card
                .maker_id()
                .or_else(|| board.goal_above(card).owner_id()),
            _ => None,
        };
        let Some(to) = to.filter(|to| !matches!(by, By::Agent(agent) if agent == to)) else {
            continue;
        };
        if card.status == CardStatus::Progress {
            notices.push(Notice {
                to: to.to_owned(),
                text: format!(
                    "Every card your card {} waits on is done, so it can go ahead.",
                    card.label()
                ),
            });
            continue;
        }
        match claimable.iter_mut().find(|(agent, _)| agent == to) {
            Some((_, labels)) => labels.push(card.label()),
            None => claimable.push((to.to_owned(), vec![card.label()])),
        }
    }
    notices.extend(claimable.into_iter().map(|(to, labels)| Notice {
        to,
        text: format!(
            "Nothing holds up {} any more: what it waits on is done. Claim it with {} if it is yours to do.",
            labels.join(", "),
            sikemux_base::cli::tool_hints::WORK_CLAIM,
        ),
    }));
    notices
}

pub(super) fn send_notices(core: &Arc<Core>, notices: Vec<Notice>) {
    if notices.is_empty() {
        return;
    }
    let core = core.clone();
    sikemux_base::runtime::spawn_task(async move {
        for notice in notices {
            let _ = (core.board_above().messages_from_board)(
                &core,
                notice.to,
                notice.text,
                "Sent by Sikemux's board about a card you hold, not by another agent.".to_owned(),
            )
            .await;
        }
    });
}
