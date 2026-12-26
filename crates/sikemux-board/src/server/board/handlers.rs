use super::*;

pub async fn add(core: &Arc<Core>, request: &HarnessRequest) -> Result<Value, String> {
    let agent = crate::server::caller::agent_of(request, "task_add")?;
    let params = &request.params;
    if ["ticket", "key", "url"]
        .iter()
        .any(|key| params.get(*key).is_some_and(|value| !value.is_null()))
    {
        return Err(
            "Only the person puts a Jira or Linear ticket on the board; add the card without one"
                .into(),
        );
    }
    let adding = Adding::from_params(params)?;
    let claim = match params.get("claim") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(claim)) => *claim,
        Some(_) => return Err("claim must be a boolean".into()),
    };
    let (core, request) = (core.clone(), request.clone());
    blocking(move || {
        let project = crate::server::caller::project_of(&core, &request);
        let holder = claim.then_some(agent.as_str());
        add_card(&core, &project, &By::Agent(agent.clone()), adding, holder)
            .map(|(_, view)| view)
            .map_err(Into::into)
    })
    .await
    .map_err(|error| error.to_string())
}

pub async fn claim(core: &Arc<Core>, request: &HarnessRequest) -> Result<Value, String> {
    let agent = crate::server::caller::agent_of(request, "task_claim")?;
    let id = card_id(request.params.get("task").unwrap_or(&Value::Null), "task")?;
    let (core, request) = (core.clone(), request.clone());
    blocking(move || {
        let project = crate::server::caller::project_of(&core, &request);
        claim_card(&core, &project, &agent, id).map_err(Into::into)
    })
    .await
    .map_err(|error| error.to_string())
}

pub async fn update(core: &Arc<Core>, request: &HarnessRequest) -> Result<Value, String> {
    let agent = crate::server::caller::agent_of(request, "task_update")?;
    let id = card_id(request.params.get("task").unwrap_or(&Value::Null), "task")?;
    let changes = Changes::from_params(&request.params)?;
    let (view, notices) = {
        let (core, request) = (core.clone(), request.clone());
        blocking(move || {
            let project = crate::server::caller::project_of(&core, &request);
            change_card(&core, &project, &By::Agent(agent), id, changes).map_err(Into::into)
        })
        .await
        .map_err(|error| error.to_string())?
    };
    send_notices(core, notices);
    Ok(view)
}

pub async fn list(core: &Arc<Core>, request: &HarnessRequest) -> Result<Value, String> {
    let _agent = crate::server::caller::agent_of(request, "task_list")?;
    let one = match request.params.get("task") {
        None | Some(Value::Null) => None,
        Some(value) => Some(card_id(value, "task")?),
    };
    let (core, request) = (core.clone(), request.clone());
    blocking(move || {
        let project = crate::server::caller::project_of(&core, &request);
        let state = core.boards().state.locked();
        let Some(board) = state.of(&project) else {
            if let Some(id) = one {
                return Err(format!("There is no card #{id} on this project's board").into());
            }
            return Ok(json!({ "project": project, "tasks": [], "note": "The project has no tasks; add one with task_add." }));
        };
        if let Some(id) = one {
            return Ok(agent_view(&core, board, board.card(id)?, true));
        }
        let all_done = request.params.get("done") == Some(&Value::Bool(true));
        let mut closed: Vec<&Card> = board
            .cards
            .iter()
            .filter(|card| card.listed() && card.is_closed())
            .collect();
        closed.sort_by_key(|card| std::cmp::Reverse((card.ended_at().max(card.at()), card.id)));
        let hidden_done = if all_done {
            0
        } else {
            closed.len().saturating_sub(RECENT_DONE)
        };
        let shown_closed: HashSet<u64> = closed
            .iter()
            .take(closed.len() - hidden_done)
            .map(|card| card.id)
            .collect();
        let rank = |card: &Card| {
            let is_closed = card.is_closed();
            let bucket = if is_closed {
                2
            } else if card.is_person_requested(board) {
                0
            } else {
                1
            };
            let recency = if is_closed {
                card.ended_at().max(card.at())
            } else {
                card.updated_at().max(card.at())
            };
            (bucket, std::cmp::Reverse((recency, card.id)))
        };
        let mut cards: Vec<&Card> = board
            .cards
            .iter()
            .filter(|card| card.listed())
            .filter(|card| !card.is_closed() || shown_closed.contains(&card.id))
            .collect();
        cards.sort_by_key(|card| rank(card));
        board.place_cards();
        let listed: Vec<Value> = cards
            .iter()
            .map(|card| agent_view(&core, board, card, false))
            .collect();
        board.forget_places();
        let mut note = "Active person-requested tasks come first, then other active tasks, newest first, with recent completed or dropped tasks at the end. Pass task for one task in full.".to_string();
        if hidden_done > 0 {
            note.push_str(&format!(" {hidden_done} older completed or dropped tasks are left out; pass done to list them."));
        }
        Ok(json!({
            "project": project,
            "tasks": listed,
            "note": note,
        }))
    })
    .await
    .map_err(|error| error.to_string())
}

pub fn boards(core: &Core) -> Vec<ProjectBoard> {
    let state = core.boards().state.locked();
    state
        .boards
        .values()
        .map(|board| board_view(core, board))
        .collect()
}

pub fn project_view(core: &Core, project: &str) -> ProjectBoard {
    let state = core.boards().state.locked();
    match state.of(project) {
        Some(board) => board_view(core, board),
        None => board_view(core, &Board::empty(&state.key(project), project)),
    }
}

/// How `project`'s board is set up.
pub fn settings_of(core: &Core, project: &str) -> BoardSettings {
    (core.boards().state.locked().of(project))
        .map(|board| board.settings.clone())
        .unwrap_or_default()
}

pub fn project_at(core: &Core, path: &str) -> Result<String, String> {
    if Path::new(path).is_absolute() && path.len() <= 4096 {
        Ok(core.workspaces().project_of(Path::new(path)))
    } else {
        Err("project must be the project's absolute path".into())
    }
}

trait BoardAddParamsExt: Sized {
    fn adding(self) -> Result<Adding, String>;
}

impl BoardAddParamsExt for BoardAddParams {
    fn adding(self) -> Result<Adding, String> {
        Ok(Adding {
            title: title_of(&self.title)?,
            details: given_text("details", self.details)?.unwrap_or_default(),
            acceptance: given_text("acceptance", self.acceptance)?.unwrap_or_default(),
            parent: self.parent.filter(|id| *id > 0),
            depends_on: distinct_cards(self.depends_on, "dependsOn")?,
            ticket: self.ticket.map(BoardTicketParams::ticket).transpose()?,
            lifecycle: self.lifecycle.unwrap_or_default(),
            ..Adding::default()
        })
    }
}

trait BoardUpdateParamsExt: Sized {
    fn changes(self) -> Result<Changes, String>;
}

impl BoardUpdateParamsExt for BoardUpdateParams {
    fn changes(self) -> Result<Changes, String> {
        Ok(Changes {
            title: self.title.as_deref().map(title_of).transpose()?,
            details: given_text("details", self.details)?,
            acceptance: given_text("acceptance", self.acceptance)?,
            status: self.status,
            result: given_text("result", self.result)?,
            depends_on: self
                .depends_on
                .map(|ids| distinct_cards(ids, "dependsOn"))
                .transpose()?,
            parent: self.parent.map(|id| (id > 0).then_some(id)),
            drop: self.undrop.then_some(Dropping::Undrop),
            opened: self.opened,
            lifecycle: self.lifecycle,
            ..Changes::default()
        })
    }
}

/// One project's board, empty when it has no cards yet.
pub async fn board(core: &Arc<Core>, params: BoardParams) -> Result<ProjectBoard, String> {
    let core = core.clone();
    blocking(move || {
        let project = project_at(&core, &params.project)?;
        Ok(project_view(&core, &project))
    })
    .await
    .map_err(|error| error.to_string())
}

pub async fn person_add(core: &Arc<Core>, params: BoardAddParams) -> Result<ProjectBoard, String> {
    let core = core.clone();
    blocking(move || {
        let project = project_at(&core, &params.project)?;
        let owner = params.owner.clone();
        if let Some(owner) = &owner {
            let here = core
                .names()
                .get(owner)
                .is_some_and(|named| named.project == project);
            if !here || !core.open_agents().contains(owner) {
                return Err(format!("There is no open agent {owner} in this project").into());
            }
        }
        add_card(
            &core,
            &project,
            &By::Person,
            params.adding()?,
            owner.as_deref(),
        )?;
        Ok(project_view(&core, &project))
    })
    .await
    .map_err(|error| error.to_string())
}

pub async fn person_update(
    core: &Arc<Core>,
    params: BoardUpdateParams,
) -> Result<ProjectBoard, String> {
    let (view, notices) = {
        let core = core.clone();
        blocking(move || {
            let project = project_at(&core, &params.project)?;
            let id = card_number(Some(params.id), "id")?;
            let changes = params.changes()?;
            let moving_off_done = changes
                .status
                .is_some_and(|status| status != CardStatus::Done);
            let (was_done, prev_owner, prev_group) = {
                let state = core.boards().state.locked();
                state
                    .of(&project)
                    .and_then(|board| board.card(id).ok())
                    .map(|card| {
                        let owner = card.owner_id().map(str::to_owned).or_else(|| {
                            card.asked.as_ref().and_then(|asked| {
                                asked
                                    .landed_by
                                    .clone()
                                    .or_else(|| asked.last_owners.last().cloned())
                                    .or_else(|| asked.owners.last().map(|o| o.agent.clone()))
                            })
                        });
                        (card.status == CardStatus::Done, owner, card.group.clone())
                    })
                    .unwrap_or((false, None, None))
            };
            let reopening = moving_off_done && closed_by_check(&core, &project, id);
            let (_, notices) = change_card(&core, &project, &By::Person, id, changes)?;
            (core.board_above().work_inline_action)(&core, id);
            if reopening {
                (core.board_above().chief_card_reopened)(&core, &project, id);
            }
            if moving_off_done && (was_done || reopening) {
                (core.board_above().work_reopened)(
                    &core,
                    &project,
                    id,
                    prev_owner.as_deref(),
                    prev_group.as_deref(),
                );
            }
            Ok((project_view(&core, &project), notices))
        })
        .await
        .map_err(|error| error.to_string())?
    };
    send_notices(core, notices);
    Ok(view)
}

/// Whether `params` lets a project spend further before the person hears of it.
pub fn raises_spend_ceiling(core: &Core, params: &BoardSettingsParams) -> bool {
    let (Some(ceiling), Ok(project)) = (params.spend_ceiling, project_at(core, &params.project))
    else {
        return false;
    };
    let now = settings_of(core, &project).spend_ceiling;
    ceiling.unwrap_or(spend::STEP_USD) > now.unwrap_or(spend::STEP_USD)
}

/// The person sets who lands the project's work, what counts as landed and the spend they hear
/// of. Answers with the board.
pub async fn person_settings(
    core: &Arc<Core>,
    params: BoardSettingsParams,
) -> Result<ProjectBoard, String> {
    let core = core.clone();
    blocking(move || {
        let project = project_at(&core, &params.project)?;
        if params.spend_ceiling == Some(Some(0)) {
            return Err("spendCeiling must be at least 1 dollar".into());
        }
        let role_routes = params.role_routes.map(clean_role_routes).transpose()?;
        if params.landing.is_some()
            || params.landed.is_some()
            || params.spend_ceiling.is_some()
            || role_routes.is_some()
        {
            let mut state = core.boards().state.locked();
            let board = state.made(&project);
            if let Some(landing) = params.landing {
                board.settings.landing = landing;
            }
            if let Some(landed) = params.landed {
                board.settings.landed = landed;
            }
            if let Some(spend_ceiling) = params.spend_ceiling {
                board.settings.spend_ceiling = spend_ceiling;
            }
            if let Some(role_routes) = role_routes {
                board.settings.role_routes = role_routes;
            }
            core.boards().save(&mut state, &project);
        }
        core.changed(What::Read(crate::server::changed::Topic::Playbook));
        Ok(project_view(&core, &project))
    })
    .await
    .map_err(|error| error.to_string())
}

/// Shares the project's board with the org `org`, or with nobody. Answers the org it was shared
/// with before.
pub async fn person_share(
    core: &Arc<Core>,
    project: String,
    org: Option<String>,
) -> Result<Option<String>, String> {
    let core = core.clone();
    blocking(move || {
        let project = project_at(&core, &project)?;
        let mut state = core.boards().state.locked();
        let board = state.made(&project);
        let before = std::mem::replace(&mut board.settings.shared_with, org);
        if board.settings.shared_with != before {
            core.boards().save(&mut state, &project);
        }
        Ok(before)
    })
    .await
    .map_err(|error| error.to_string())
}

/// Which child repositories of a polyrepo folder are opted into sharing; none means all.
pub fn shared_children(core: &Core, project: &str) -> Option<Vec<String>> {
    let state = core.boards().state.locked();
    state.of(project)?.shared_children.clone()
}

/// Saves which child repositories of a polyrepo folder are opted into sharing.
pub async fn set_shared_children(
    core: &Arc<Core>,
    project: String,
    children: Option<Vec<String>>,
) -> Result<(), String> {
    let core = core.clone();
    blocking(move || {
        let project = project_at(&core, &project)?;
        let mut state = core.boards().state.locked();
        let board = state.made(&project);
        if board.shared_children != children {
            board.shared_children = children;
            core.boards().save(&mut state, &project);
        }
        Ok(())
    })
    .await
    .map_err(|error| error.to_string())
}

/// Whether the person explicitly paused sharing for this project.
pub fn share_paused(core: &Core, project: &str) -> bool {
    let state = core.boards().state.locked();
    state.of(project).is_some_and(|board| board.share_paused)
}

/// Pauses or resumes sharing for this project without changing its org or child selection.
pub async fn set_share_paused(
    core: &Arc<Core>,
    project: String,
    paused: bool,
) -> Result<(), String> {
    let core = core.clone();
    blocking(move || {
        let project = project_at(&core, &project)?;
        let mut state = core.boards().state.locked();
        let board = state.made(&project);
        if board.share_paused != paused {
            board.share_paused = paused;
            core.boards().save(&mut state, &project);
        }
        Ok(())
    })
    .await
    .map_err(|error| error.to_string())
}

/// The board's share takes `now`, what the account lists, unless it changed from `was` meanwhile.
pub async fn share_follows_account(
    core: &Arc<Core>,
    project: String,
    was: Option<String>,
    now: Option<String>,
) -> Result<(), String> {
    let core = core.clone();
    blocking(move || {
        let project = project_at(&core, &project)?;
        let mut state = core.boards().state.locked();
        let board = state.made(&project);
        if board.settings.shared_with == was {
            board.settings.shared_with = now;
            core.boards().save(&mut state, &project);
        }
        Ok(())
    })
    .await
    .map_err(|error| error.to_string())
}

/// Who passes what lands in `project`: Sikemux once it is on the branch, or the person.
pub fn landing(core: &Core, project: &str) -> Landing {
    let state = core.boards().state.locked();
    (state.of(project)).map_or_else(Default::default, |board| board.settings.landing)
}

fn clean_role_routes(
    routes: Vec<sikemux_view::playbook::RoleRoute>,
) -> Result<Vec<sikemux_view::playbook::RoleRoute>, String> {
    let mut cleaned: Vec<sikemux_view::playbook::RoleRoute> = Vec::new();
    for route in routes {
        let role = route.role.trim().to_ascii_lowercase();
        if role.is_empty() {
            return Err("roleRoutes entries must have a non-empty role".into());
        }
        let mut chain = Vec::with_capacity(route.chain.len());
        for candidate in route.chain {
            let cli = candidate.cli.trim().to_ascii_lowercase();
            if cli.is_empty() {
                return Err(format!("role \"{role}\" has a candidate with an empty cli"));
            }
            let trim_opt = |value: Option<String>| {
                value
                    .map(|text| text.trim().to_owned())
                    .filter(|text| !text.is_empty())
            };
            chain.push(sikemux_view::playbook::RoleCandidate {
                cli,
                model: trim_opt(candidate.model),
                effort: trim_opt(candidate.effort),
                provider: trim_opt(candidate.provider),
            });
        }
        cleaned.retain(|existing| existing.role != role);
        if !chain.is_empty() {
            cleaned.push(sikemux_view::playbook::RoleRoute {
                role,
                chain,
                custom: true,
            });
        }
    }
    Ok(cleaned)
}

/// What the person set to count as landed in `project`, when they did.
pub fn landed_set(core: &Core, project: &str) -> Option<sikemux_view::turn::Landed> {
    let state = core.boards().state.locked();
    state.of(project)?.settings.landed
}
