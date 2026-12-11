//! Event and input controller bridging keyboard/mouse/paste events and `CoreUpdate`s
//! with `AppState` and `ClientAction`s.

use crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::{Position, Rect};
use sikemux_view::calls::AnswerCallParams;
use sikemux_view::changed::Topic;
use sikemux_view::chat::ChatPart;
use tokio::sync::mpsc;

use crate::client::{ClientAction, CoreUpdate};
use crate::store::chat::ChatStore;
use crate::store::{
    AppState, ConnectionState, FocusPane, LayoutTier, LeftRow, NarrowTab, Overlay,
    ProjectChildKind, RightAgentRow, RightTab,
};
use crate::terminal;

pub enum LoopSignal {
    Continue,
    Suspend,
    Quit,
}

/// Applies one incoming `CoreUpdate` to `AppState` and enqueues any follow-up `ClientAction`s.
pub fn handle_core_update(
    state: &mut AppState,
    update: CoreUpdate,
    actions: &mpsc::UnboundedSender<ClientAction>,
) {
    match update {
        CoreUpdate::Connected {
            place,
            version,
            socket,
        } => {
            state.place_for_mut(&place).connection = ConnectionState::Connected { version, socket };
            if let Some(agent_id) = state.place().active_agent.clone() {
                let _ = actions.send(ClientAction::AttachChat {
                    place,
                    agent_id,
                    since: None,
                });
            }
        }
        CoreUpdate::Disconnected {
            place,
            socket,
            reason,
        } => {
            let pstate = state.place_for_mut(&place);
            let had_chat = pstate.active_agent.is_some();
            pstate.connection = ConnectionState::Reconnecting {
                socket,
                reason: reason.clone(),
            };
            if had_chat {
                state.show_toast(format!("Disconnected: {reason}"), true);
            }
        }
        CoreUpdate::DeviceView { place, view } => {
            let prev_agent = state.place_for_mut(&place).active_agent.clone();
            let picked = state.on_device_view(place.clone(), *view);
            let next_agent = state.place_for_mut(&place).active_agent.clone();
            if prev_agent != next_agent {
                if let Some(old) = prev_agent {
                    let _ = actions.send(ClientAction::DetachChat {
                        place: place.clone(),
                        agent_id: old,
                    });
                }
                match next_agent {
                    Some(agent_id) => {
                        let _ = actions.send(ClientAction::AttachChat {
                            place: place.clone(),
                            agent_id: agent_id.clone(),
                            since: None,
                        });
                        let _ = actions.send(ClientAction::SetOnScreen {
                            place: place.clone(),
                            agent_ids: vec![agent_id],
                            focused: true,
                        });
                    }
                    None => {
                        let _ = actions.send(ClientAction::SetOnScreen {
                            place: place.clone(),
                            agent_ids: Vec::new(),
                            focused: false,
                        });
                    }
                }
            } else if let Some(agent_id) = picked {
                let _ = actions.send(ClientAction::AttachChat {
                    place: place.clone(),
                    agent_id: agent_id.clone(),
                    since: None,
                });
                let _ = actions.send(ClientAction::SetOnScreen {
                    place: place.clone(),
                    agent_ids: vec![agent_id],
                    focused: true,
                });
            }
            if place == state.active_place {
                state.sync_agent_selected();
            }
            if state.place().git_status.is_none() {
                if let Some(repo) = state.active_project_path() {
                    let _ = actions.send(ClientAction::LoadGitStatus {
                        place: place.clone(),
                        repo: repo.clone(),
                    });
                    let _ = actions.send(ClientAction::LoadProjectEntries { place, root: repo });
                }
            }
        }
        CoreUpdate::ChatAttached {
            place,
            agent_id,
            view,
            mark,
        } => {
            let store = ChatStore::from_live(*view, mark);
            state.place_for_mut(&place).chats.insert(agent_id, store);
        }
        CoreUpdate::ChatChanges {
            place,
            agent_id,
            seq,
            changes,
        } => {
            if let Some(chat) = state.place_for_mut(&place).chats.get_mut(&agent_id) {
                chat.apply_changes(seq, changes);
            }
        }
        CoreUpdate::ChatOlderPage {
            place,
            agent_id,
            page,
        } => {
            if let Some(chat) = state.place_for_mut(&place).chats.get_mut(&agent_id) {
                chat.prepend_page(*page);
            }
        }
        CoreUpdate::ToolDetailLoaded {
            place,
            agent_id,
            tool_call_id,
            detail,
        } => {
            if let Some(chat) = state.place_for_mut(&place).chats.get_mut(&agent_id) {
                chat.insert_tool_detail(tool_call_id, *detail);
            }
        }
        CoreUpdate::ChatFindResults {
            place,
            agent_id,
            rows,
        } => {
            let first = rows.first().cloned();
            let count = rows.len();
            if let Some(chat) = state.place_for_mut(&place).chats.get_mut(&agent_id) {
                chat.find_rows = rows;
                chat.find_index = 0;
                if let Some(id) = first {
                    chat.jump_to_row(id);
                }
            }
            state.show_toast(format!("{count} matches found"), false);
        }
        CoreUpdate::GitStatusLoaded {
            place,
            repo,
            status,
            owners,
        } => {
            let first_file = status
                .files
                .first()
                .map(|f| (f.path.clone(), f.is_staged()));
            let pstate = state.place_for_mut(&place);
            pstate.git_repo = Some(repo.clone());
            pstate.git_status = Some(*status);
            pstate.change_owners = owners;
            if pstate.selected_file.is_none() {
                if let Some((path, staged)) = first_file {
                    pstate.selected_file = Some(path.clone());
                    let _ = actions.send(ClientAction::LoadFileDiff {
                        place,
                        repo,
                        path,
                        staged,
                    });
                }
            }
        }
        CoreUpdate::FileDiffLoaded { place, path, rows } => {
            let pstate = state.place_for_mut(&place);
            pstate.selected_file = Some(path);
            pstate.file_diff = rows;
            pstate.diff_scroll = 0;
        }
        CoreUpdate::AgentReviewLoaded { place, review } => {
            state.place_for_mut(&place).agent_review = Some(*review);
        }
        CoreUpdate::HostsLoaded { place, hosts } => {
            let pstate = state.place_for_mut(&place);
            pstate.hosts = hosts;
            pstate.hosts_error = None;
        }
        CoreUpdate::HostsUnavailable { place, reason } => {
            state.place_for_mut(&place).hosts_error = Some(reason);
        }
        CoreUpdate::PaletteLoaded { palette } => {
            state.apply_palette(&palette);
        }
        CoreUpdate::ThemesLoaded { themes } => {
            state.place_mut().themes = themes;
        }
        CoreUpdate::ProjectEntriesLoaded { place, entries } => {
            state.place_for_mut(&place).project_entries = entries;
        }
        CoreUpdate::ChatStarted { place, agent_id } => {
            if place == state.active_place {
                state.remember_active_agent();
            }
            let prev = state.place_for_mut(&place).active_agent.clone();
            if let Some(old) = prev.filter(|old| old != &agent_id) {
                let _ = actions.send(ClientAction::DetachChat {
                    place: place.clone(),
                    agent_id: old,
                });
            }
            let pstate = state.place_for_mut(&place);
            pstate.active_agent = Some(agent_id.clone());
            if let Some(pid) = pstate.active_project.clone() {
                pstate.project_active_agent.insert(pid, agent_id.clone());
            }
            if place == state.active_place {
                state.sync_agent_selected();
            }
            state.focus = FocusPane::Composer;
            state.narrow_tab = NarrowTab::Chat;
            let _ = actions.send(ClientAction::AttachChat {
                place: place.clone(),
                agent_id: agent_id.clone(),
                since: None,
            });
            let _ = actions.send(ClientAction::SetOnScreen {
                place,
                agent_ids: vec![agent_id],
                focused: true,
            });
            state.show_toast("Started chat", false);
        }
        CoreUpdate::TopicChanged { place, topic } => match topic {
            Topic::Git => {
                if let Some(repo) = state.active_project_path() {
                    let _ = actions.send(ClientAction::LoadGitStatus { place, repo });
                }
            }
            Topic::Hosts => {
                let _ = actions.send(ClientAction::LoadHosts { place });
            }
            Topic::Preferences => {
                let _ = actions.send(ClientAction::LoadTheme { theme_id: None });
            }
            _ => {}
        },
        CoreUpdate::Notice { text, is_error } => {
            state.show_toast(text, is_error);
        }
    }
}

/// Processes a keyboard event against the active overlay or focused pane.
pub fn handle_key(
    state: &mut AppState,
    key: KeyEvent,
    actions: &mpsc::UnboundedSender<ClientAction>,
) -> LoopSignal {
    if key.kind == KeyEventKind::Release {
        return LoopSignal::Continue;
    }

    // Global hard shortcuts
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        match key.code {
            KeyCode::Char('q') => {
                state.should_quit = true;
                return LoopSignal::Quit;
            }
            KeyCode::Char('c') => {
                if state.composer.is_empty() && matches!(state.overlay, Overlay::None) {
                    if state.active_agent_busy() {
                        if let Some(agent_id) = state.place().active_agent.clone() {
                            let _ = actions.send(ClientAction::CancelTurn {
                                place: state.active_place.clone(),
                                agent_id,
                            });
                        }
                    } else {
                        state.should_quit = true;
                        return LoopSignal::Quit;
                    }
                } else {
                    state.composer.clear();
                    state.overlay = Overlay::None;
                }
                return LoopSignal::Continue;
            }
            KeyCode::Char('z') => return LoopSignal::Suspend,
            KeyCode::Char('k') => {
                state.overlay = Overlay::QuickSwitch {
                    query: String::new(),
                    selected: 0,
                };
                return LoopSignal::Continue;
            }
            _ => {}
        }
    }

    if !matches!(state.overlay, Overlay::None) {
        handle_overlay_key(state, key, actions);
        return LoopSignal::Continue;
    }

    // Inline Ask quick-answer when FocusPane::Ask or composer is empty and an attention/ask is open
    if state.focus == FocusPane::Ask && handle_ask_key(state, key, actions) {
        return LoopSignal::Continue;
    }

    // Tab cycles focus panes cleanly
    if key.code == KeyCode::Tab && state.composer.active_mention().is_none() {
        cycle_focus(state, false);
        return LoopSignal::Continue;
    }
    if key.code == KeyCode::BackTab {
        cycle_focus(state, true);
        return LoopSignal::Continue;
    }

    // Composer captures typing when focused
    if state.focus == FocusPane::Composer {
        handle_composer_key(state, key, actions);
        return LoopSignal::Continue;
    }

    // Non-composer global navigation & commands
    let tier = LayoutTier::of_width(state.last_size.0);
    match key.code {
        KeyCode::Char('1') if tier == LayoutTier::Narrow => {
            state.narrow_tab = NarrowTab::Projects;
            state.focus = FocusPane::LeftRail;
        }
        KeyCode::Char('2') if tier == LayoutTier::Narrow => {
            state.narrow_tab = NarrowTab::Chat;
            state.focus = FocusPane::Composer;
        }
        KeyCode::Char('3') if tier == LayoutTier::Narrow => {
            state.narrow_tab = NarrowTab::Agents;
            state.right_tab = RightTab::Agents;
            state.focus = FocusPane::RightRail;
        }
        KeyCode::Char('4') if tier == LayoutTier::Narrow => {
            state.narrow_tab = NarrowTab::Files;
            state.right_tab = RightTab::Files;
            state.focus = FocusPane::RightRail;
            load_active_git_status(state, actions);
        }
        KeyCode::Char('?') => state.overlay = Overlay::Help,
        KeyCode::Char('i') => {
            state.focus = FocusPane::Composer;
            state.narrow_tab = NarrowTab::Chat;
        }
        KeyCode::Char('n') => {
            let active_idx = state
                .place()
                .active_project
                .as_deref()
                .and_then(|pid| state.visible_projects().iter().position(|p| p.id == pid))
                .unwrap_or(0);
            state.overlay = Overlay::NewChat {
                project_idx: active_idx,
                launcher_idx: 0,
                model_idx: 0,
                field: 0,
            };
        }
        KeyCode::Char('/') => {
            state.overlay = Overlay::FindInChat {
                query: String::new(),
            };
        }
        KeyCode::Char('t') => {
            state.overlay = Overlay::ThemePicker { selected: 0 };
        }
        KeyCode::Char('g') | KeyCode::Char('[') | KeyCode::Char(']') => {
            toggle_right_tab(state, actions);
        }
        KeyCode::Char('a') | KeyCode::Char('s') => {
            state.toggle_all_projects();
            let scope = if state.all_projects {
                "All projects".to_owned()
            } else {
                state.active_project_name()
            };
            state.show_toast(format!("Agents scope: {scope}"), false);
        }
        KeyCode::Char('f') => {
            if let Some(chat) = state.active_chat_mut() {
                chat.toggle_all_folds();
            }
        }
        KeyCode::Char('p') => {
            load_older_turns(state, actions);
        }
        KeyCode::Char('y') => {
            copy_latest_reply(state);
        }
        KeyCode::Char('w') => {
            if let Some(agent_id) = state.place().active_agent.clone() {
                let _ = actions.send(ClientAction::WakeChat {
                    place: state.active_place.clone(),
                    agent_id,
                });
            }
        }
        KeyCode::Char('X') => {
            if let Some(agent_id) = state.place().active_agent.clone() {
                let _ = actions.send(ClientAction::CloseChat {
                    place: state.active_place.clone(),
                    agent_id,
                });
            }
        }
        KeyCode::Esc => {
            if state.active_agent_busy() {
                if let Some(agent_id) = state.place().active_agent.clone() {
                    let _ = actions.send(ClientAction::CancelTurn {
                        place: state.active_place.clone(),
                        agent_id,
                    });
                }
            } else if !state.active_calls().is_empty() || !state.active_attentions().is_empty() {
                state.focus = FocusPane::Ask;
            } else {
                state.focus = FocusPane::Composer;
            }
        }
        _ => match state.focus {
            FocusPane::LeftRail => handle_left_rail_key(state, key, actions),
            FocusPane::Transcript => handle_transcript_key(state, key, actions),
            FocusPane::RightRail => handle_right_rail_key(state, key, actions),
            FocusPane::Ask | FocusPane::Composer => {}
        },
    }

    LoopSignal::Continue
}

pub fn handle_paste(state: &mut AppState, text: &str) {
    match &mut state.overlay {
        Overlay::QuickSwitch { query, .. } | Overlay::FindInChat { query } => {
            query.push_str(text);
        }
        Overlay::None => {
            state.focus = FocusPane::Composer;
            let collapsed = state.composer.insert_paste(text);
            if collapsed {
                state.show_toast("Collapsed large paste into pill", false);
            }
        }
        _ => {}
    }
}

pub fn handle_mouse(
    state: &mut AppState,
    event: MouseEvent,
    actions: &mpsc::UnboundedSender<ClientAction>,
) {
    let pos = Position::new(event.column, event.row);
    match event.kind {
        MouseEventKind::ScrollUp => {
            if rect_contains(state.ui_rects.right_rail, pos) && state.right_tab == RightTab::Files {
                state.place_mut().diff_scroll = state.place().diff_scroll.saturating_sub(3);
            } else {
                scroll_transcript(state, -3);
            }
        }
        MouseEventKind::ScrollDown => {
            if rect_contains(state.ui_rects.right_rail, pos) && state.right_tab == RightTab::Files {
                state.place_mut().diff_scroll = state.place().diff_scroll.saturating_add(3);
            } else {
                scroll_transcript(state, 3);
            }
        }
        MouseEventKind::Down(MouseButton::Left) if matches!(state.overlay, Overlay::None) => {
            if rect_contains(state.ui_rects.right_tab_agents, pos) {
                state.right_tab = RightTab::Agents;
                state.narrow_tab = NarrowTab::Agents;
                state.focus = FocusPane::RightRail;
            } else if rect_contains(state.ui_rects.right_tab_files, pos) {
                state.right_tab = RightTab::Files;
                state.narrow_tab = NarrowTab::Files;
                state.focus = FocusPane::RightRail;
                load_active_git_status(state, actions);
            } else if rect_contains(state.ui_rects.scope_project_pill, pos) {
                state.all_projects = false;
                state.sync_agent_selected();
                state.focus = FocusPane::RightRail;
            } else if rect_contains(state.ui_rects.scope_all_pill, pos) {
                state.all_projects = true;
                state.sync_agent_selected();
                state.focus = FocusPane::RightRail;
            } else if rect_contains(state.ui_rects.left_rail, pos) {
                state.focus = FocusPane::LeftRail;
                let rel_y = pos.y.saturating_sub(state.ui_rects.left_rail.y) as usize;
                if let Some(Some(row_idx)) = state.ui_rects.left_row_indices.get(rel_y).copied() {
                    state.left_selected = row_idx;
                    activate_left_row(state, actions);
                }
            } else if rect_contains(state.ui_rects.agents_list_area, pos) {
                state.focus = FocusPane::RightRail;
                let rel_y = pos.y.saturating_sub(state.ui_rects.agents_list_area.y) as usize;
                if let Some(Some(row_idx)) = state.ui_rects.agents_row_indices.get(rel_y).copied() {
                    state.agent_selected = row_idx;
                    activate_right_agent_row(state, actions);
                }
            } else if rect_contains(state.ui_rects.files_list_area, pos) {
                state.focus = FocusPane::RightRail;
                let rel_y = pos.y.saturating_sub(state.ui_rects.files_list_area.y) as usize;
                if rel_y > 0 {
                    let idx = state.ui_rects.files_row_offset.saturating_add(rel_y - 1);
                    let len = state
                        .place()
                        .git_status
                        .as_ref()
                        .map(|s| s.files.len())
                        .unwrap_or(0);
                    if idx < len {
                        state.file_selected = idx;
                        request_selected_diff(state, actions);
                    }
                }
            } else if rect_contains(state.ui_rects.composer_area, pos) {
                state.focus = FocusPane::Composer;
            } else if rect_contains(state.ui_rects.center_transcript, pos) {
                state.focus = FocusPane::Transcript;
            }
        }
        _ => {}
    }
}

fn rect_contains(rect: Rect, pos: Position) -> bool {
    rect.width > 0 && rect.height > 0 && rect.contains(pos)
}

fn toggle_right_tab(state: &mut AppState, actions: &mpsc::UnboundedSender<ClientAction>) {
    match state.right_tab {
        RightTab::Agents => {
            state.right_tab = RightTab::Files;
            state.narrow_tab = NarrowTab::Files;
            state.focus = FocusPane::RightRail;
            load_active_git_status(state, actions);
        }
        RightTab::Files => {
            state.right_tab = RightTab::Agents;
            state.narrow_tab = NarrowTab::Agents;
            state.focus = FocusPane::RightRail;
        }
    }
}

fn load_active_git_status(state: &AppState, actions: &mpsc::UnboundedSender<ClientAction>) {
    if let Some(repo) = state.active_project_path() {
        let _ = actions.send(ClientAction::LoadGitStatus {
            place: state.active_place.clone(),
            repo,
        });
    }
}

fn cycle_focus(state: &mut AppState, reverse: bool) {
    let has_ask = !state.active_calls().is_empty() || !state.active_attentions().is_empty();
    let mut order = vec![FocusPane::LeftRail, FocusPane::Transcript];
    if has_ask {
        order.push(FocusPane::Ask);
    }
    order.push(FocusPane::Composer);
    order.push(FocusPane::RightRail);
    let idx = order.iter().position(|p| *p == state.focus).unwrap_or(0);
    let next = if reverse {
        if idx == 0 {
            order.len().saturating_sub(1)
        } else {
            idx - 1
        }
    } else {
        (idx + 1) % order.len()
    };
    if let Some(&pane) = order.get(next) {
        state.focus = pane;
    }
}

fn handle_composer_key(
    state: &mut AppState,
    key: KeyEvent,
    actions: &mpsc::UnboundedSender<ClientAction>,
) {
    // Handle active `@` mention autocomplete first
    if let Some(active) = state.composer.active_mention() {
        let cands = state.mention_candidates(&active.query);
        if !cands.is_empty() {
            match key.code {
                KeyCode::Up => {
                    state.composer.mention_selected =
                        state.composer.mention_selected.saturating_sub(1);
                    return;
                }
                KeyCode::Down => {
                    state.composer.mention_selected =
                        (state.composer.mention_selected + 1).min(cands.len().saturating_sub(1));
                    return;
                }
                KeyCode::Tab | KeyCode::Enter => {
                    if let Some(chosen) = cands.get(state.composer.mention_selected) {
                        state.composer.apply_mention(&active, chosen);
                    }
                    return;
                }
                _ => {}
            }
        }
    }

    match (key.code, key.modifiers) {
        (KeyCode::Esc, _) => {
            if state.active_agent_busy() {
                if let Some(agent_id) = state.place().active_agent.clone() {
                    let _ = actions.send(ClientAction::CancelTurn {
                        place: state.active_place.clone(),
                        agent_id,
                    });
                }
            } else {
                state.focus = FocusPane::Transcript;
            }
        }
        (KeyCode::Enter, mods)
            if mods.contains(KeyModifiers::SHIFT) || mods.contains(KeyModifiers::ALT) =>
        {
            state.composer.insert_newline();
        }
        (KeyCode::Char('s'), KeyModifiers::ALT) => {
            submit_composer(state, true, actions);
        }
        (KeyCode::Enter, mods) if mods.contains(KeyModifiers::CONTROL) => {
            submit_composer(state, true, actions);
        }
        (KeyCode::Enter, _) => {
            submit_composer(state, false, actions);
        }
        (KeyCode::Backspace, _) => state.composer.backspace(),
        (KeyCode::Delete, _) => state.composer.delete(),
        (KeyCode::Left, _) => state.composer.move_left(),
        (KeyCode::Right, _) => state.composer.move_right(),
        (KeyCode::Up, _) => state.composer.move_up(),
        (KeyCode::Down, _) => state.composer.move_down(),
        (KeyCode::Home, _) => state.composer.move_home(),
        (KeyCode::End, _) => state.composer.move_end(),
        (KeyCode::Char('a'), KeyModifiers::CONTROL) => state.composer.move_home(),
        (KeyCode::Char('e'), KeyModifiers::CONTROL) => state.composer.move_end(),
        (KeyCode::Char('u'), KeyModifiers::CONTROL) => state.composer.kill_to_start(),
        (KeyCode::Char('k'), KeyModifiers::CONTROL) => state.composer.kill_to_end(),
        (KeyCode::Char('w'), KeyModifiers::CONTROL) => state.composer.delete_word_back(),
        (KeyCode::Char(c), mods)
            if !mods.contains(KeyModifiers::CONTROL) && !mods.contains(KeyModifiers::ALT) =>
        {
            let mut buf = [0u8; 4];
            state.composer.insert_text(c.encode_utf8(&mut buf));
        }
        _ => {}
    }
}

fn submit_composer(
    state: &mut AppState,
    steer: bool,
    actions: &mpsc::UnboundedSender<ClientAction>,
) {
    let Some(agent_id) = state.place().active_agent.clone() else {
        state.show_toast("Select or start a chat first (press n)", true);
        return;
    };
    let Some(submitted) = state.composer.take_submission() else {
        return;
    };
    let _ = actions.send(ClientAction::SendPrompt {
        place: state.active_place.clone(),
        agent_id,
        text: submitted.text,
        paths: submitted.paths,
        context: submitted.context,
        steer,
    });
    if let Some(chat) = state.active_chat_mut() {
        chat.scroll_to_bottom();
    }
    state.show_toast(
        if steer {
            "Steered agent"
        } else {
            "Sent message"
        },
        false,
    );
}

fn handle_left_rail_key(
    state: &mut AppState,
    key: KeyEvent,
    actions: &mpsc::UnboundedSender<ClientAction>,
) {
    let rows = state.left_rows();
    if rows.is_empty() {
        return;
    }
    state.left_selected = state.left_selected.min(rows.len().saturating_sub(1));

    match key.code {
        KeyCode::Up | KeyCode::Char('k') => {
            state.left_selected = state.left_selected.saturating_sub(1);
        }
        KeyCode::Down | KeyCode::Char('j') => {
            state.left_selected = (state.left_selected + 1).min(rows.len() - 1);
        }
        KeyCode::Left | KeyCode::Char('h') => {
            if let Some(row) = rows.get(state.left_selected).cloned() {
                match row {
                    LeftRow::HostsHeader => state.hosts_collapsed = true,
                    LeftRow::ProjectsHeader => state.projects_collapsed = true,
                    LeftRow::ProjectChild { project_id, .. } => {
                        select_left_row(state, &LeftRow::Project { project_id });
                    }
                    _ => {}
                }
            }
        }
        KeyCode::Right | KeyCode::Char('l') => {
            if let Some(row) = rows.get(state.left_selected).cloned() {
                match row {
                    LeftRow::HostsHeader => state.hosts_collapsed = false,
                    LeftRow::ProjectsHeader => state.projects_collapsed = false,
                    LeftRow::Project { project_id }
                        if state.place().active_project.as_deref() != Some(project_id.as_str()) =>
                    {
                        select_project(state, &project_id, actions, false);
                        select_left_row(state, &LeftRow::Project { project_id });
                    }
                    _ => {}
                }
            }
        }
        KeyCode::Enter | KeyCode::Char(' ') => {
            activate_left_row(state, actions);
        }
        _ => {}
    }
}

fn activate_left_row(state: &mut AppState, actions: &mpsc::UnboundedSender<ClientAction>) {
    let rows = state.left_rows();
    let Some(row) = rows.get(state.left_selected).cloned() else {
        return;
    };
    match row {
        LeftRow::HostsHeader => {
            state.hosts_collapsed = !state.hosts_collapsed;
        }
        LeftRow::ThisHost => {
            state.show_toast("Connected to This host", false);
        }
        LeftRow::LinkedHost { index } => {
            let name = state
                .place()
                .hosts
                .get(index)
                .map(|h| h.name.clone())
                .unwrap_or_else(|| "host".to_owned());
            state.show_toast(format!("{name}: remote switching lands in Phase 2"), false);
        }
        LeftRow::ProjectsHeader => {
            state.projects_collapsed = !state.projects_collapsed;
        }
        LeftRow::Project { project_id } => {
            select_project(state, &project_id, actions, true);
            select_left_row(state, &LeftRow::Project { project_id });
        }
        LeftRow::ProjectChild { project_id, kind } => {
            let changed = select_project(state, &project_id, actions, false);
            match kind {
                ProjectChildKind::Agents => {
                    state.all_projects = false;
                    state.right_tab = RightTab::Agents;
                    state.narrow_tab = NarrowTab::Agents;
                    state.focus = FocusPane::RightRail;
                    state.sync_agent_selected();
                }
                ProjectChildKind::Changes => {
                    state.right_tab = RightTab::Files;
                    state.narrow_tab = NarrowTab::Files;
                    state.focus = FocusPane::RightRail;
                    if !changed {
                        load_active_git_status(state, actions);
                    }
                }
                ProjectChildKind::Asks => {
                    let ask_agent = state.device_view().and_then(|v| {
                        v.calls
                            .iter()
                            .find(|c| {
                                c.state == sikemux_view::calls::CallState::Open
                                    && !c.snoozed()
                                    && c.project == project_id
                            })
                            .map(|c| c.asker.agent_id.clone())
                            .or_else(|| {
                                v.attentions.iter().find_map(|attn| {
                                    v.inbox
                                        .agents
                                        .iter()
                                        .chain(v.inbox.kept.iter())
                                        .find(|a| {
                                            a.agent_id == attn.agent_id
                                                && a.project.as_deref() == Some(project_id.as_str())
                                        })
                                        .map(|a| a.agent_id.clone())
                                })
                            })
                    });
                    if let Some(agent_id) = ask_agent {
                        select_agent(state, agent_id, actions);
                        state.focus = FocusPane::Ask;
                    }
                }
            }
        }
    }
}

/// The active project's rows open and the last one's close, which moves every row below them.
fn select_left_row(state: &mut AppState, row: &LeftRow) {
    if let Some(position) = state.left_rows().iter().position(|each| each == row) {
        state.left_selected = position;
    }
}

fn switch_active_project_meta(
    state: &mut AppState,
    project_id: &str,
    path: String,
    actions: &mpsc::UnboundedSender<ClientAction>,
) {
    let pstate = state.place_mut();
    pstate.active_project = Some(project_id.to_owned());
    pstate.git_repo = None;
    pstate.git_status = None;
    pstate.selected_file = None;
    pstate.file_diff.clear();
    pstate.diff_scroll = 0;
    pstate.change_owners = None;
    state.file_selected = 0;
    let _ = actions.send(ClientAction::LoadGitStatus {
        place: state.active_place.clone(),
        repo: path.clone(),
    });
    let _ = actions.send(ClientAction::LoadProjectEntries {
        place: state.active_place.clone(),
        root: path,
    });
}

fn select_project(
    state: &mut AppState,
    project_id: &str,
    actions: &mpsc::UnboundedSender<ClientAction>,
    focus_chat: bool,
) -> bool {
    let proj = state
        .visible_projects()
        .into_iter()
        .find(|p| p.id == project_id)
        .map(|p| (p.name.clone(), p.path.to_string_lossy().into_owned()));
    let Some((name, path)) = proj else {
        return false;
    };

    state.remember_active_agent();

    let changed = state.place().active_project.as_deref() != Some(project_id);
    state.all_projects = false;
    if changed {
        switch_active_project_meta(state, project_id, path, actions);
        state.show_toast(format!("Project: {name}"), false);
    } else {
        state.place_mut().active_project = Some(project_id.to_owned());
    }

    let current_in_project = state
        .active_agent_shown()
        .is_some_and(|a| a.project.as_deref() == Some(project_id));
    if changed || !current_in_project {
        let next_agent = state.pick_project_agent(project_id);
        if let Some(ref agent_id) = next_agent {
            state
                .place_mut()
                .project_active_agent
                .insert(project_id.to_owned(), agent_id.clone());
        }
        apply_active_agent(state, next_agent, actions);
    } else {
        state.sync_agent_selected();
    }

    if focus_chat {
        if state.place().active_agent.is_some() {
            state.narrow_tab = NarrowTab::Chat;
            state.focus = FocusPane::Composer;
        } else if LayoutTier::of_width(state.last_size.0) == LayoutTier::Narrow {
            state.narrow_tab = NarrowTab::Chat;
            state.focus = FocusPane::Transcript;
        } else if state.focus == FocusPane::Composer {
            state.focus = FocusPane::Transcript;
        }
    }

    changed
}

fn handle_transcript_key(
    state: &mut AppState,
    key: KeyEvent,
    actions: &mpsc::UnboundedSender<ClientAction>,
) {
    match key.code {
        KeyCode::Up | KeyCode::Char('k') => scroll_transcript(state, -1),
        KeyCode::Down | KeyCode::Char('j') => scroll_transcript(state, 1),
        KeyCode::PageUp | KeyCode::Char('u') => {
            let step = (state.last_transcript_viewport / 2).max(4) as isize;
            scroll_transcript(state, -step);
        }
        KeyCode::PageDown | KeyCode::Char('d') => {
            let step = (state.last_transcript_viewport / 2).max(4) as isize;
            scroll_transcript(state, step);
        }
        KeyCode::Char('G') => {
            if let Some(chat) = state.active_chat_mut() {
                chat.scroll_to_bottom();
            }
        }
        KeyCode::Char('e') => {
            // Expand the latest tool call in the transcript and fetch its detail lazily.
            let latest_tool = state.active_chat().and_then(|c| {
                c.view.rows.iter().rev().find_map(|r| {
                    r.parts.iter().rev().find_map(|p| match p {
                        ChatPart::Tool { tool, .. } => Some(tool.tool_call_id.clone()),
                        _ => None,
                    })
                })
            });
            if let (Some(agent_id), Some(tool_call_id)) =
                (state.place().active_agent.clone(), latest_tool)
            {
                let needs_fetch = state
                    .active_chat_mut()
                    .is_some_and(|c| c.toggle_tool(&tool_call_id));
                if needs_fetch {
                    let _ = actions.send(ClientAction::LoadToolDetail {
                        place: state.active_place.clone(),
                        agent_id,
                        tool_call_id,
                    });
                }
            }
        }
        _ => {}
    }
}

fn handle_ask_key(
    state: &mut AppState,
    key: KeyEvent,
    actions: &mpsc::UnboundedSender<ClientAction>,
) -> bool {
    if let Some(attn) = state.active_attentions().first().cloned() {
        let option_id = match key.code {
            KeyCode::Char('a') => Some(attn.choices.allow_once.clone()),
            KeyCode::Char('A') => Some(attn.choices.allow_always.clone()),
            KeyCode::Char('d') => Some(attn.choices.reject.clone()),
            _ => None,
        };
        if let Some(opt) = option_id {
            let _ = actions.send(ClientAction::AnswerPermission {
                place: state.active_place.clone(),
                agent_id: attn.agent_id.clone(),
                request_id: attn.id.clone(),
                option_id: opt,
            });
            state.focus = FocusPane::Composer;
            return true;
        }
    }

    if let Some(call) = state.active_calls().first().cloned() {
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                state.ask_option_selected = state.ask_option_selected.saturating_sub(1);
                return true;
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if !call.options.is_empty() {
                    state.ask_option_selected =
                        (state.ask_option_selected + 1).min(call.options.len() - 1);
                }
                return true;
            }
            KeyCode::Char(c @ '1'..='4') => {
                let idx = (c as usize).saturating_sub('1' as usize);
                if let Some(opt) = call.options.get(idx) {
                    send_call_answer(state, call.id.clone(), opt.id.clone(), actions);
                    return true;
                }
            }
            KeyCode::Enter => {
                if let Some(opt) = call.options.get(state.ask_option_selected) {
                    send_call_answer(state, call.id.clone(), opt.id.clone(), actions);
                    return true;
                }
            }
            KeyCode::Char('s') => {
                let _ = actions.send(ClientAction::SnoozeCall {
                    place: state.active_place.clone(),
                    id: call.id.clone(),
                });
                state.focus = FocusPane::Composer;
                return true;
            }
            KeyCode::Char('x') if call.can_hand_back => {
                let _ = actions.send(ClientAction::CallNotMine {
                    place: state.active_place.clone(),
                    id: call.id.clone(),
                });
                state.focus = FocusPane::Composer;
                return true;
            }
            _ => {}
        }
    }
    false
}

fn send_call_answer(
    state: &mut AppState,
    id: String,
    option_id: String,
    actions: &mpsc::UnboundedSender<ClientAction>,
) {
    let params = AnswerCallParams {
        id,
        option: Some(option_id),
        ..AnswerCallParams::default()
    };
    let _ = actions.send(ClientAction::AnswerCall {
        place: state.active_place.clone(),
        params,
    });
    state.ask_option_selected = 0;
    state.focus = FocusPane::Composer;
}

fn handle_right_rail_key(
    state: &mut AppState,
    key: KeyEvent,
    actions: &mpsc::UnboundedSender<ClientAction>,
) {
    match key.code {
        KeyCode::Left | KeyCode::Right | KeyCode::Char('h') | KeyCode::Char('l') => {
            toggle_right_tab(state, actions);
        }
        KeyCode::Up | KeyCode::Char('k') => match state.right_tab {
            RightTab::Agents => {
                state.agent_selected = state.agent_selected.saturating_sub(1);
            }
            RightTab::Files => {
                state.file_selected = state.file_selected.saturating_sub(1);
                request_selected_diff(state, actions);
            }
        },
        KeyCode::Down | KeyCode::Char('j') => match state.right_tab {
            RightTab::Agents => {
                let len = state.right_agent_rows().len();
                if len > 0 {
                    state.agent_selected = (state.agent_selected + 1).min(len - 1);
                }
            }
            RightTab::Files => {
                let len = state
                    .place()
                    .git_status
                    .as_ref()
                    .map(|s| s.files.len())
                    .unwrap_or(0);
                if len > 0 {
                    state.file_selected = (state.file_selected + 1).min(len - 1);
                    request_selected_diff(state, actions);
                }
            }
        },
        KeyCode::Enter => {
            if state.right_tab == RightTab::Agents {
                activate_right_agent_row(state, actions);
            }
        }
        KeyCode::PageDown | KeyCode::Char('d') if state.right_tab == RightTab::Files => {
            state.place_mut().diff_scroll = state.place().diff_scroll.saturating_add(10);
        }
        KeyCode::PageUp | KeyCode::Char('u') if state.right_tab == RightTab::Files => {
            state.place_mut().diff_scroll = state.place().diff_scroll.saturating_sub(10);
        }
        _ => {}
    }
}

fn activate_right_agent_row(state: &mut AppState, actions: &mpsc::UnboundedSender<ClientAction>) {
    let rows = state.right_agent_rows();
    if let Some(row) = rows.get(state.agent_selected) {
        match row {
            RightAgentRow::Agent { agent, .. } => {
                let agent_id = agent.agent_id.clone();
                select_agent(state, agent_id, actions);
            }
            RightAgentRow::Pinned { recent } | RightAgentRow::Recent { recent } => {
                let _ = actions.send(ClientAction::ResumeChat {
                    place: state.active_place.clone(),
                    recent: recent.id.clone(),
                });
                state.show_toast(format!("Resuming {}", recent.title), false);
            }
        }
    }
}

fn handle_overlay_key(
    state: &mut AppState,
    key: KeyEvent,
    actions: &mpsc::UnboundedSender<ClientAction>,
) {
    if key.code == KeyCode::Esc {
        state.overlay = Overlay::None;
        return;
    }
    let current = std::mem::replace(&mut state.overlay, Overlay::None);
    match current {
        Overlay::Help => {
            state.overlay = Overlay::None;
        }
        Overlay::NewChat {
            mut project_idx,
            mut launcher_idx,
            mut model_idx,
            mut field,
        } => {
            let proj_len = state.visible_projects().len().max(1);
            let launch_len = state
                .device_view()
                .map(|v| v.workspace.launchers.len())
                .unwrap_or(0)
                .max(1);
            let model_len = state
                .device_view()
                .and_then(|v| v.workspace.launchers.get(launcher_idx))
                .and_then(|l| l.model.as_ref())
                .map(|m| m.choices.len())
                .unwrap_or(0)
                .max(1);

            match key.code {
                KeyCode::Up | KeyCode::Char('k') => field = field.saturating_sub(1),
                KeyCode::Down | KeyCode::Char('j') => field = (field + 1).min(2),
                KeyCode::Left | KeyCode::Char('h') => match field {
                    0 => project_idx = project_idx.saturating_sub(1),
                    1 => {
                        launcher_idx = launcher_idx.saturating_sub(1);
                        model_idx = 0;
                    }
                    _ => model_idx = model_idx.saturating_sub(1),
                },
                KeyCode::Right | KeyCode::Char('l') => match field {
                    0 => project_idx = (project_idx + 1) % proj_len,
                    1 => {
                        launcher_idx = (launcher_idx + 1) % launch_len;
                        model_idx = 0;
                    }
                    _ => model_idx = (model_idx + 1) % model_len,
                },
                KeyCode::Enter => {
                    let project = state
                        .visible_projects()
                        .get(project_idx)
                        .map(|p| p.id.clone());
                    let launcher = state
                        .device_view()
                        .and_then(|v| v.workspace.launchers.get(launcher_idx))
                        .cloned();
                    if let (Some(project), Some(launcher)) = (project, launcher) {
                        let model = launcher
                            .model
                            .as_ref()
                            .and_then(|m| m.choices.get(model_idx))
                            .map(|c| c.value.clone());
                        let _ = actions.send(ClientAction::StartChat {
                            place: state.active_place.clone(),
                            launcher: launcher.id,
                            project,
                            model,
                            effort: None,
                            permission_mode: None,
                        });
                        state.show_toast("Starting new chat...", false);
                        return;
                    }
                }
                _ => {}
            }
            state.overlay = Overlay::NewChat {
                project_idx,
                launcher_idx,
                model_idx,
                field,
            };
        }
        Overlay::QuickSwitch {
            mut query,
            mut selected,
        } => {
            let needle = query.to_ascii_lowercase();
            let matching: Vec<String> = state
                .device_view()
                .map(|v| {
                    v.inbox
                        .agents
                        .iter()
                        .chain(v.inbox.kept.iter())
                        .filter(|a| {
                            let name = a.name.as_deref().unwrap_or(&a.title);
                            needle.is_empty()
                                || name.to_ascii_lowercase().contains(&needle)
                                || a.title.to_ascii_lowercase().contains(&needle)
                        })
                        .map(|a| a.agent_id.clone())
                        .collect()
                })
                .unwrap_or_default();
            match key.code {
                KeyCode::Up => selected = selected.saturating_sub(1),
                KeyCode::Down => {
                    if !matching.is_empty() {
                        selected = (selected + 1).min(matching.len() - 1);
                    }
                }
                KeyCode::Backspace => {
                    query.pop();
                    selected = 0;
                }
                KeyCode::Enter => {
                    if let Some(agent_id) = matching.get(selected).cloned() {
                        select_agent(state, agent_id, actions);
                        return;
                    }
                }
                KeyCode::Char(c) => {
                    query.push(c);
                    selected = 0;
                }
                _ => {}
            }
            state.overlay = Overlay::QuickSwitch { query, selected };
        }
        Overlay::ThemePicker { mut selected } => {
            let len = state.place().themes.len();
            match key.code {
                KeyCode::Up | KeyCode::Char('k') => selected = selected.saturating_sub(1),
                KeyCode::Down | KeyCode::Char('j') if len > 0 => {
                    selected = (selected + 1).min(len - 1);
                }
                KeyCode::Enter => {
                    if let Some(theme) = state.place().themes.get(selected).cloned() {
                        let _ = actions.send(ClientAction::LoadTheme {
                            theme_id: Some(theme.id),
                        });
                        state.show_toast(format!("Theme: {}", theme.name), false);
                        return;
                    }
                }
                _ => {}
            }
            state.overlay = Overlay::ThemePicker { selected };
        }
        Overlay::FindInChat { mut query } => {
            match key.code {
                KeyCode::Backspace => {
                    query.pop();
                }
                KeyCode::Enter => {
                    if let Some(agent_id) = state.place().active_agent.clone() {
                        if !query.trim().is_empty() {
                            let _ = actions.send(ClientAction::FindInChat {
                                place: state.active_place.clone(),
                                agent_id,
                                query: query.clone(),
                            });
                            return;
                        }
                    }
                }
                KeyCode::Char(c) => query.push(c),
                _ => {}
            }
            state.overlay = Overlay::FindInChat { query };
        }
        Overlay::None => {}
    }
}

fn apply_active_agent(
    state: &mut AppState,
    next: Option<String>,
    actions: &mpsc::UnboundedSender<ClientAction>,
) {
    let place = state.active_place.clone();
    let prev = state.place().active_agent.clone();
    if prev != next {
        if let Some(old) = prev {
            let _ = actions.send(ClientAction::DetachChat {
                place: place.clone(),
                agent_id: old,
            });
        }
        state.place_mut().active_agent = next.clone();
        match next {
            Some(agent_id) => {
                let since = state
                    .place()
                    .chats
                    .get(&agent_id)
                    .and_then(|c| c.mark.clone());
                let _ = actions.send(ClientAction::AttachChat {
                    place: place.clone(),
                    agent_id: agent_id.clone(),
                    since,
                });
                let _ = actions.send(ClientAction::SetOnScreen {
                    place,
                    agent_ids: vec![agent_id],
                    focused: true,
                });
            }
            None => {
                let _ = actions.send(ClientAction::SetOnScreen {
                    place,
                    agent_ids: Vec::new(),
                    focused: false,
                });
            }
        }
    }
    state.sync_agent_selected();
}

fn select_agent(
    state: &mut AppState,
    agent_id: String,
    actions: &mpsc::UnboundedSender<ClientAction>,
) {
    state.remember_active_agent();

    let agent_project = state.agent_shown(&agent_id).and_then(|a| a.project.clone());
    if let Some(pid) = agent_project {
        state
            .place_mut()
            .project_active_agent
            .insert(pid.clone(), agent_id.clone());
        if state.place().active_project.as_deref() != Some(pid.as_str()) {
            let path = state
                .visible_projects()
                .into_iter()
                .find(|p| p.id == pid)
                .map(|p| p.path.to_string_lossy().into_owned());
            if let Some(path) = path {
                switch_active_project_meta(state, &pid, path, actions);
            } else {
                state.place_mut().active_project = Some(pid.clone());
            }
            select_left_row(state, &LeftRow::Project { project_id: pid });
        }
    } else if let Some(pid) = state.place().active_project.clone() {
        state
            .place_mut()
            .project_active_agent
            .insert(pid, agent_id.clone());
    }

    apply_active_agent(state, Some(agent_id), actions);
    state.narrow_tab = NarrowTab::Chat;
    state.focus = FocusPane::Composer;
}

fn load_older_turns(state: &mut AppState, actions: &mpsc::UnboundedSender<ClientAction>) {
    let Some(agent_id) = state.place().active_agent.clone() else {
        return;
    };
    let req = state.active_chat_mut().and_then(|chat| {
        if chat.loading_older {
            return None;
        }
        let before = chat.view.older_before?;
        let feed = chat.feed()?.to_owned();
        chat.loading_older = true;
        Some((feed, before))
    });
    if let Some((feed, before)) = req {
        let _ = actions.send(ClientAction::LoadOlder {
            place: state.active_place.clone(),
            agent_id,
            feed,
            before,
        });
    }
}

fn request_selected_diff(state: &AppState, actions: &mpsc::UnboundedSender<ClientAction>) {
    let Some(repo) = state.place().git_repo.clone() else {
        return;
    };
    let Some(file) = state
        .place()
        .git_status
        .as_ref()
        .and_then(|s| s.files.get(state.file_selected))
    else {
        return;
    };
    let _ = actions.send(ClientAction::LoadFileDiff {
        place: state.active_place.clone(),
        repo,
        path: file.path.clone(),
        staged: file.is_staged(),
    });
}

fn scroll_transcript(state: &mut AppState, delta: isize) {
    let heights = state.last_transcript_heights.clone();
    let viewport = state.last_transcript_viewport;
    if let Some(chat) = state.active_chat_mut() {
        chat.scroll_by(delta, &heights, viewport);
    }
}

fn copy_latest_reply(state: &mut AppState) {
    let text = state.active_chat().and_then(|chat| {
        chat.view.rows.iter().rev().find_map(|row| {
            let mut buf = String::new();
            for part in &row.parts {
                if let ChatPart::Text { text, .. } = part {
                    if !buf.is_empty() {
                        buf.push('\n');
                    }
                    buf.push_str(text);
                }
            }
            (!buf.is_empty()).then_some(buf)
        })
    });
    match text {
        Some(body) => {
            if terminal::copy_to_clipboard(&body, state.caps.in_tmux).is_ok() {
                state.show_toast("Copied latest reply (OSC 52)", false);
            } else {
                state.show_toast("Clipboard copy failed", true);
            }
        }
        None => state.show_toast("Nothing to copy yet", true),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo::demo_state;
    use crate::place::Place;
    use sikemux_view::layout::{Pane, PaneKind, ProjectLayout, Tab};

    fn drain_actions(rx: &mut mpsc::UnboundedReceiver<ClientAction>) -> Vec<ClientAction> {
        let mut out = Vec::new();
        while let Ok(action) = rx.try_recv() {
            out.push(action);
        }
        out
    }

    fn press_enter(state: &mut AppState, tx: &mpsc::UnboundedSender<ClientAction>) {
        handle_key(state, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), tx);
    }

    fn select_project_via_left_rail(
        state: &mut AppState,
        project_id: &str,
        tx: &mpsc::UnboundedSender<ClientAction>,
    ) {
        state.focus = FocusPane::LeftRail;
        let idx = state
            .left_rows()
            .iter()
            .position(
                |row| matches!(row, LeftRow::Project { project_id: pid } if pid == project_id),
            )
            .expect("project row exists in left rail");
        state.left_selected = idx;
        press_enter(state, tx);
    }

    #[test]
    fn switching_projects_focuses_project_agent_and_restores_previous() {
        let mut state = demo_state();
        state.sync_agent_selected();
        let (tx, mut rx) = mpsc::unbounded_channel();

        // Start on proj-sikemux viewing non-chief agent-cli.
        assert_eq!(
            state.place().active_project.as_deref(),
            Some("proj-sikemux")
        );
        assert_eq!(state.place().active_agent.as_deref(), Some("agent-cli"));

        // Switch to proj-front: should focus agent-web, detach agent-cli, attach agent-web, and focus composer.
        select_project_via_left_rail(&mut state, "proj-front", &tx);
        assert_eq!(state.place().active_project.as_deref(), Some("proj-front"));
        assert_eq!(state.place().active_agent.as_deref(), Some("agent-web"));
        assert_eq!(state.focus, FocusPane::Composer);
        assert_eq!(state.narrow_tab, NarrowTab::Chat);

        let right_rows = state.right_agent_rows();
        assert!(matches!(
            right_rows.get(state.agent_selected),
            Some(RightAgentRow::Agent { agent, .. }) if agent.agent_id == "agent-web"
        ));

        let actions = drain_actions(&mut rx);
        assert!(actions.iter().any(|a| matches!(
            a,
            ClientAction::DetachChat { agent_id, .. } if agent_id == "agent-cli"
        )));
        assert!(actions.iter().any(|a| matches!(
            a,
            ClientAction::AttachChat { agent_id, .. } if agent_id == "agent-web"
        )));
        assert!(actions.iter().any(|a| matches!(
            a,
            ClientAction::SetOnScreen { agent_ids, focused: true, .. }
                if agent_ids.as_slice() == ["agent-web"]
        )));

        // Switch back to proj-sikemux: should restore remembered agent-cli (not @Chief).
        select_project_via_left_rail(&mut state, "proj-sikemux", &tx);
        assert_eq!(
            state.place().active_project.as_deref(),
            Some("proj-sikemux")
        );
        assert_eq!(state.place().active_agent.as_deref(), Some("agent-cli"));
        assert_eq!(state.focus, FocusPane::Composer);

        let right_rows = state.right_agent_rows();
        assert!(matches!(
            right_rows.get(state.agent_selected),
            Some(RightAgentRow::Agent { agent, .. }) if agent.agent_id == "agent-cli"
        ));

        let actions = drain_actions(&mut rx);
        assert!(actions.iter().any(|a| matches!(
            a,
            ClientAction::DetachChat { agent_id, .. } if agent_id == "agent-web"
        )));
        assert!(actions.iter().any(|a| matches!(
            a,
            ClientAction::AttachChat { agent_id, .. } if agent_id == "agent-cli"
        )));
    }

    #[test]
    fn switching_project_prefers_layout_tab_then_chief() {
        let mut state = demo_state();
        // Start on proj-front so proj-sikemux has not been remembered in this session yet.
        state.place_mut().active_project = Some("proj-front".into());
        state.place_mut().active_agent = Some("agent-web".into());
        state.place_mut().project_active_agent.clear();
        let (tx, mut rx) = mpsc::unbounded_channel();

        // Without a layout tab on proj-sikemux, falls back to @Chief.
        select_project_via_left_rail(&mut state, "proj-sikemux", &tx);
        assert_eq!(state.place().active_agent.as_deref(), Some("agent-chief"));
        drain_actions(&mut rx);

        // Reset memory and set core GUI active tab on proj-sikemux to agent-audit.
        state.place_mut().active_project = Some("proj-front".into());
        state.place_mut().active_agent = Some("agent-web".into());
        state.place_mut().project_active_agent.clear();
        if let Some(view) = state.place_mut().device_view.as_mut() {
            view.layout.projects.insert(
                "proj-sikemux".into(),
                ProjectLayout {
                    active: Some("tab-audit".into()),
                    tabs: vec![Tab {
                        id: "tab-audit".into(),
                        title: None,
                        pane: Pane::View {
                            id: "pane-audit".into(),
                            kind: PaneKind::Agent,
                            target: "agent-audit".into(),
                        },
                        preview: false,
                    }],
                },
            );
        }

        select_project_via_left_rail(&mut state, "proj-sikemux", &tx);
        assert_eq!(state.place().active_agent.as_deref(), Some("agent-audit"));
    }

    #[test]
    fn switching_to_empty_project_clears_agent_and_stays_clear_on_device_view() {
        let mut state = demo_state();
        let (tx, mut rx) = mpsc::unbounded_channel();

        // proj-bench has zero open agents.
        select_project_via_left_rail(&mut state, "proj-bench", &tx);
        assert_eq!(state.place().active_project.as_deref(), Some("proj-bench"));
        assert_eq!(state.place().active_agent, None);
        // Focus stays out of Composer so `n` can immediately open NewChat for proj-bench.
        assert_ne!(state.focus, FocusPane::Composer);

        let actions = drain_actions(&mut rx);
        assert!(actions.iter().any(|a| matches!(
            a,
            ClientAction::DetachChat { agent_id, .. } if agent_id == "agent-cli"
        )));
        assert!(actions.iter().any(|a| matches!(
            a,
            ClientAction::SetOnScreen { agent_ids, focused: false, .. } if agent_ids.is_empty()
        )));
        assert!(!actions
            .iter()
            .any(|a| matches!(a, ClientAction::AttachChat { .. })));

        // A subsequent DeviceView refresh must not hijack active_agent back to another project.
        let view = state
            .device_view()
            .cloned()
            .expect("demo device view present");
        handle_core_update(
            &mut state,
            CoreUpdate::DeviceView {
                place: Place::This,
                view: Box::new(view),
            },
            &tx,
        );
        assert_eq!(state.place().active_project.as_deref(), Some("proj-bench"));
        assert_eq!(state.place().active_agent, None);
    }

    #[test]
    fn quick_switch_cross_project_updates_project_and_remembers_both() {
        let mut state = demo_state();
        let (tx, mut rx) = mpsc::unbounded_channel();

        // Open QuickSwitch (^K), search "Briar" (agent-web in proj-front), press Enter.
        handle_key(
            &mut state,
            KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL),
            &tx,
        );
        for ch in "Briar".chars() {
            handle_key(
                &mut state,
                KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE),
                &tx,
            );
        }
        press_enter(&mut state, &tx);
        drain_actions(&mut rx);

        assert_eq!(state.place().active_project.as_deref(), Some("proj-front"));
        assert_eq!(state.place().active_agent.as_deref(), Some("agent-web"));
        assert_eq!(state.focus, FocusPane::Composer);
        assert_eq!(
            state
                .place()
                .project_active_agent
                .get("proj-sikemux")
                .map(String::as_str),
            Some("agent-cli")
        );
        assert_eq!(
            state
                .place()
                .project_active_agent
                .get("proj-front")
                .map(String::as_str),
            Some("agent-web")
        );
    }
}
