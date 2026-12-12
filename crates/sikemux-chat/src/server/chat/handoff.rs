//! Handing a chat that has begun to another agent, or forking it into a new chat. The agent
//! taking over starts a fresh session, and its first message carries what the chat said with the
//! person, chosen to fit a budget rather than written up by an agent: the first request, the
//! latest exchanges word for word, and how the commands run went. Every app shows it before then.

use crate::server::chat_state::ChatParts;
use crate::server::workspace_state::WorkspaceParts;
pub use sikemux_calls::chat::{ChatHandedOff, DropHandoffParams, HandOffParams};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_view::chat::{Handoff, HandoffSide};
use sikemux_wire::protocol::ChatContext;

pub use super::feed::Exchange;
use super::feed::{Feed, HandedOver};
use crate::agent_accounts::by_hand;
use crate::agent_catalog::AgentKind;
use crate::server::workspace::{AgentPatch, ChatChoice, UpdateAgentParams};
use crate::server::{Core, CoreError, CoreResult};
use crate::sessions::transcript::{self, Said};
use sikemux_view::workspace::WorkspaceAgent;

const COMMANDS: usize = 20;
const COMMAND_CHARS: usize = 200;
const FILES: usize = 40;
const DECISIONS: usize = 40;
const DECISION_DAYS: u64 = 14;
const LINE_CHARS: usize = 600;
/// The latest turns read from a sleeping chat's saved session.
const SESSION_TURNS: usize = 60;

struct HandoffBudget {
    total_chars: usize,
    request_chars: usize,
    longest_said: usize,
    files_chars: usize,
    work_chars: usize,
    decisions_chars: usize,
    rules_chars: usize,
    note_chars: usize,
}

impl HandoffBudget {
    fn for_target(provider: &str, model: Option<&str>) -> Self {
        let window = sikemux_drivers::server::chat::cap::effective_window(provider, model);
        let total_tokens =
            sikemux_drivers::server::chat::cap::window_pct(window, 8, 16_000, 64_000);
        let total_chars = usize::try_from(total_tokens.saturating_mul(4)).unwrap_or(256_000);
        Self {
            total_chars,
            request_chars: (total_chars * 12 / 100).clamp(8_000, 24_000),
            longest_said: (total_chars * 9 / 100).clamp(6_000, 18_000),
            files_chars: (total_chars * 3 / 100).clamp(1_500, 6_000),
            work_chars: (total_chars * 6 / 100).clamp(4_000, 12_000),
            decisions_chars: (total_chars * 10 / 100).clamp(6_000, 20_000),
            rules_chars: (total_chars * 6 / 100).clamp(3_000, 10_000),
            note_chars: (total_chars * 4 / 100).clamp(2_000, 8_000),
        }
    }
}

/// A handoff waiting for the chat's next message.
#[derive(Clone, Serialize, Deserialize)]
pub struct Pending {
    context: ChatContext,
    /// What the apps show of it; none for a fresh session's brief, which the chat's line shows.
    shown: Option<Handoff>,
    /// The fresh session a brief was built for, the only one that takes it.
    session: Option<String>,
    /// The model and agent the chat is handed over from.
    #[serde(default)]
    from: Option<HandoffSide>,
    /// What the chat ran on before it was handed over, which switching back to resumes.
    #[serde(default)]
    back: Option<RanOn>,
}

/// The agent, account, model and session a chat ran on.
#[derive(Clone, Serialize, Deserialize)]
struct RanOn {
    provider: String,
    profile_id: Option<String>,
    model: Option<String>,
    model_provider: Option<String>,
    effort: Option<String>,
    resume_id: Option<String>,
}

impl RanOn {
    fn of(agent: &WorkspaceAgent) -> Self {
        Self {
            provider: agent.provider.clone(),
            profile_id: agent.profile_id.clone(),
            model: agent.model.clone(),
            model_provider: agent.model_provider.clone(),
            effort: agent.effort.clone(),
            resume_id: agent.resume_id.clone(),
        }
    }
}

/// The handoffs waiting, by the agent whose next message carries each, each also on disk so a
/// core that starts after this one still sends what its apps show.
#[derive(Default)]
pub struct Handoffs {
    folder: Option<PathBuf>,
    pending: std::sync::Mutex<HashMap<String, Pending>>,
}

impl Handoffs {
    pub fn new(data_dir: Option<&Path>) -> Self {
        let folder = data_dir.map(|dir| dir.join("handoffs"));
        let mut pending = HashMap::new();
        let files = (folder.as_deref()).and_then(|folder| std::fs::read_dir(folder).ok());
        for file in files.into_iter().flatten().flatten() {
            let path = file.path();
            let agent = path.file_stem().and_then(|stem| stem.to_str());
            let read = std::fs::read(&path).ok();
            let kept = read.and_then(|bytes| serde_json::from_slice::<Pending>(&bytes).ok());
            if let (Some(agent), Some(kept)) = (agent, kept) {
                pending.insert(agent.to_owned(), kept);
            }
        }
        Self {
            folder,
            pending: std::sync::Mutex::new(pending),
        }
    }

    fn file(&self, agent_id: &str) -> Option<PathBuf> {
        Some(self.folder.as_ref()?.join(format!("{agent_id}.json")))
    }

    fn set(&self, agent_id: &str, pending: Pending) {
        if let Some(file) = self.file(agent_id) {
            let written = (file.parent().map_or(Ok(()), std::fs::create_dir_all)).and_then(|()| {
                std::fs::write(&file, serde_json::to_vec(&pending).unwrap_or_default())
            });
            if let Err(error) = written {
                eprintln!("sikemux core: a handoff was not kept on disk: {error}");
            }
        }
        self.pending.locked().insert(agent_id.to_owned(), pending);
    }

    /// Stages a baton handoff context onto `agent_id` for its next message.
    pub fn stage_baton(
        &self,
        agent_id: &str,
        context: ChatContext,
        from: Option<HandoffSide>,
        shown: Option<Handoff>,
    ) {
        self.set(
            agent_id,
            Pending {
                context,
                shown,
                session: None,
                from,
                back: None,
            },
        );
    }

    /// Has `agent_id`'s next message carry the brief of the fresh `session` it goes to.
    pub fn carry(&self, agent_id: &str, context: ChatContext, session: &str) {
        let pending = Pending {
            context,
            shown: None,
            session: Some(session.to_owned()),
            from: None,
            back: None,
        };
        self.set(agent_id, pending);
    }

    /// Has `agent_id`'s next message in any new session carry a relocation brief.
    pub fn stage_relocation(&self, agent_id: &str, context: ChatContext) {
        let pending = Pending {
            context,
            shown: None,
            session: None,
            from: None,
            back: None,
        };
        self.set(agent_id, pending);
    }

    pub fn has_pending(&self, agent_id: &str) -> bool {
        self.pending.locked().contains_key(agent_id)
    }

    /// What goes with `agent_id`'s next message, in `session`, once, and the model and agent
    /// it was handed over from. A brief built for another session is let go.
    pub fn take(
        &self,
        agent_id: &str,
        session: &str,
    ) -> Option<(ChatContext, Option<HandoffSide>)> {
        let pending = self.pending.locked().remove(agent_id)?;
        self.unkeep(agent_id);
        (pending.session.as_deref())
            .is_none_or(|built_for| built_for == session)
            .then_some((pending.context, pending.from))
    }

    fn back(&self, agent_id: &str) -> Option<(RanOn, Option<HandoffSide>)> {
        let pending = self.pending.locked();
        let pending = pending.get(agent_id)?;
        Some((pending.back.clone()?, pending.from.clone()))
    }

    pub fn shown(&self, agent_id: &str) -> Option<Handoff> {
        (self.pending.locked().get(agent_id)).and_then(|pending| pending.shown.clone())
    }

    pub fn forget(&self, agent_id: &str) -> bool {
        let had = self.pending.locked().remove(agent_id).is_some();
        if had {
            self.unkeep(agent_id);
        }
        had
    }

    fn unkeep(&self, agent_id: &str) {
        if let Some(file) = self.file(agent_id) {
            let _ = std::fs::remove_file(file);
        }
    }
}

fn tokens(chars: usize) -> u64 {
    chars.div_ceil(4) as u64
}

fn cut_start(text: &str, most: usize) -> String {
    let text = text.trim();
    let kept: String = text.chars().take(most).collect();
    match kept.len() < text.len() {
        true => format!("{kept} [cut]"),
        false => kept,
    }
}

fn cut_end(text: &str, most: usize) -> String {
    let text = text.trim();
    let skip = text.chars().count().saturating_sub(most);
    match skip {
        0 => text.to_owned(),
        _ => format!("[cut] {}", text.chars().skip(skip).collect::<String>()),
    }
}

fn shell_command(title: &str) -> Option<&str> {
    for prefix in [
        "Bash ",
        "shell ",
        "exec_command ",
        "shell_command ",
        "run_command ",
    ] {
        if let Some(cmd) = title.strip_prefix(prefix) {
            let cmd = cmd.trim();
            if !cmd.is_empty() {
                return Some(cmd);
            }
        }
    }
    None
}

fn bounded_lines(lines: &[String], max_items: usize, max_chars: usize) -> String {
    let mut out = String::new();
    let mut used = 0usize;
    let total = lines.len();
    let mut shown = 0usize;
    for raw in lines.iter().take(max_items) {
        let line = cut_start(raw, LINE_CHARS);
        let len = line.chars().count() + 1;
        if used + len > max_chars {
            break;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&line);
        used += len;
        shown += 1;
    }
    if shown < total && shown > 0 {
        out.push_str(&format!("\n- and {} more", total - shown));
    }
    out
}

#[derive(Default)]
struct WorkspaceSnapshot {
    modified_files: Vec<String>,
    open_work: Vec<String>,
    decisions: Vec<String>,
    rules: Option<String>,
    handoff_note: Option<String>,
}

fn snapshot_for(core: &Core, project: &str, agent_id: &str, cwd: &Path) -> WorkspaceSnapshot {
    let modified_files: Vec<String> =
        (core.chat_above().handoff_files)(core, project, agent_id, cwd)
            .into_iter()
            .map(|file| format!("- `{file}`"))
            .collect();
    let open_work = (core.chat_above().open_work)(core, agent_id);
    let since = epoch_ms().saturating_sub(DECISION_DAYS * 24 * 60 * 60_000);
    let decisions: Vec<String> =
        (core.chat_above().board_standing_since)(core, project, since, DECISIONS)
            .into_iter()
            .map(|decision| match &decision.why {
                Some(why) => format!("- #{} {} ({why})", decision.id, decision.says()),
                None => format!("- #{} {}", decision.id, decision.says()),
            })
            .collect();
    let rules = (core.chat_above().memory_after_compaction)(core, agent_id);
    let handoff_note = core
        .chats()
        .get(agent_id)
        .and_then(|chat| chat.rotation.handoff())
        .or_else(|| {
            core.chats()
                .sessions
                .kept(agent_id)
                .and_then(|kept| kept.handoff())
        });
    WorkspaceSnapshot {
        modified_files,
        open_work,
        decisions,
        rules,
        handoff_note,
    }
}

fn snapshot(core: &Core, source: &WorkspaceAgent) -> WorkspaceSnapshot {
    snapshot_for(core, &source.project, &source.id, &source.cwd)
}

/// What the chat said, from the feed the core holds of it, or for a chat asleep without one, from
/// its agent's saved session.
fn said(core: &Core, agent: &WorkspaceAgent) -> Option<HandedOver> {
    if let Ok(feed) = core.chats().readable(&agent.id) {
        return Some(feed.handed_over());
    }
    let session = agent.resume_id.as_deref()?;
    let kind = AgentKind::from_name(&agent.provider)?;
    let book = core.workspaces().accounts().unwrap_or_default();
    let homes = (book.with_built_ins().profiles.into_iter())
        .filter(|profile| profile.provider == agent.provider)
        .filter_map(|profile| profile.config_path.map(PathBuf::from));
    let path = homes
        .map(Some)
        .chain([None])
        .find_map(|home| transcript::locate(kind, home.as_deref(), session))?;
    let latest = transcript::read(kind, &path, None, SESSION_TURNS).ok()?;
    let first = transcript::read(kind, &path, Some(0), 1).ok();
    let first_ask = first.and_then(|first| {
        first.said.into_iter().find_map(|(_, _, said)| match said {
            Said::Asked(text) => Some(text),
            _ => None,
        })
    });
    let mut exchanges: Vec<Exchange> = Vec::new();
    let mut commands: Vec<(String, String, Option<bool>)> = Vec::new();
    for (_, _, said) in latest.said {
        match said {
            Said::Asked(text) => exchanges.push(Exchange {
                asked: text.trim().to_owned(),
                answered: String::new(),
                person: false,
            }),
            Said::Message(text) => {
                if let Some(exchange) = exchanges.last_mut() {
                    exchange.answered.push_str(&text);
                }
            }
            Said::Tool { id, title, failed } => match title {
                Some(title) => {
                    if let Some(cmd) = shell_command(&title) {
                        commands.push((id, cmd.to_owned(), Some(failed)));
                    }
                }
                None if failed => {
                    if let Some((_, _, outcome)) =
                        commands.iter_mut().rev().find(|(each, ..)| *each == id)
                    {
                        *outcome = Some(true);
                    }
                }
                None => {}
            },
            _ => {}
        }
    }
    if let Some(first_ask) = first_ask.map(|text| text.trim().to_owned()) {
        if exchanges
            .first()
            .is_none_or(|exchange| exchange.asked != first_ask)
        {
            exchanges.insert(
                0,
                Exchange {
                    asked: first_ask,
                    answered: String::new(),
                    person: false,
                },
            );
        }
    }
    exchanges.retain(|exchange| !exchange.asked.is_empty() || !exchange.answered.trim().is_empty());
    let commands = commands
        .into_iter()
        .map(|(_, cmd, failed)| (cmd, failed))
        .collect();
    Some((exchanges, commands))
}

/// What the chat hands over from what it said, which ran on `from`, or nothing when the person
/// has not said anything in it yet.
fn build(
    said: HandedOver,
    workspace: &WorkspaceSnapshot,
    from: &str,
    source: &str,
    forked: bool,
    target_provider: &str,
    target_model: Option<&str>,
) -> Option<Pending> {
    let (exchanges, commands) = said;
    let first = exchanges.first()?;
    let budget = HandoffBudget::for_target(target_provider, target_model);
    let mut room = budget.total_chars;
    let mut sections: Vec<String> = Vec::new();

    let ran: Vec<String> = commands
        .iter()
        .rev()
        .take(COMMANDS)
        .rev()
        .map(|(command, failed)| {
            let outcome = match failed {
                Some(false) => "succeeded",
                Some(true) => "failed",
                None => "did not finish",
            };
            let command = cut_start(&command.replace('\n', " "), COMMAND_CHARS);
            format!("- `{command}` {outcome}")
        })
        .collect();
    let ran = ran.join("\n");
    let files = bounded_lines(&workspace.modified_files, FILES, budget.files_chars);
    let work = bounded_lines(&workspace.open_work, usize::MAX, budget.work_chars);
    let decisions = bounded_lines(&workspace.decisions, DECISIONS, budget.decisions_chars);
    let rules = workspace
        .rules
        .as_deref()
        .map(|rules| {
            super::cap::clip_lines(rules, budget.rules_chars, "use memory_list for the rest")
        })
        .unwrap_or_default();
    let handoff_note = workspace
        .handoff_note
        .as_deref()
        .map(|note| cut_start(note, budget.note_chars))
        .unwrap_or_default();
    let request = cut_start(&first.asked, budget.request_chars);
    room = room.saturating_sub(
        ran.chars().count()
            + files.chars().count()
            + work.chars().count()
            + decisions.chars().count()
            + rules.chars().count()
            + handoff_note.chars().count()
            + request.chars().count(),
    );

    let mut picked: Vec<String> = Vec::new();
    for exchange in exchanges.iter().rev() {
        let speaker = if exchange.person {
            "The person"
        } else {
            "Prompt"
        };
        let asked = cut_start(&exchange.asked, budget.longest_said);
        let answered = cut_end(&exchange.answered, budget.longest_said);
        let formatted = if answered.is_empty() {
            format!("{speaker}: {asked}\n\nThe agent: (no reply yet)")
        } else {
            format!("{speaker}: {asked}\n\nThe agent: {answered}")
        };
        let Some(left) = room.checked_sub(formatted.chars().count() + 7) else {
            if picked.is_empty() {
                picked.push(formatted);
            }
            break;
        };
        room = left;
        picked.push(formatted);
    }
    picked.reverse();
    let left_out = exchanges.len() - picked.len();
    if !rules.is_empty() {
        sections.push(format!("## Active rules and standing policy\n\n{rules}"));
    }
    if !handoff_note.is_empty() {
        sections.push(format!(
            "## Previous session's handoff note\n\n{handoff_note}"
        ));
    }
    if left_out > 0 {
        let heading = if first.person {
            "## The person's first request"
        } else {
            "## First prompt"
        };
        sections.push(format!("{heading}\n\n{request}"));
    }
    sections.push(format!(
        "## The latest exchanges, word for word\n\n{}",
        picked.join("\n\n---\n\n")
    ));
    if !files.is_empty() {
        sections.push(format!("## Modified files\n\n{files}"));
    }
    if !work.is_empty() {
        sections.push(format!("## Work in hand\n\n{work}"));
    }
    if !decisions.is_empty() {
        sections.push(format!("## Recent decisions\n\n{decisions}"));
    }
    if !ran.is_empty() {
        sections.push(format!("## Commands run, newest last\n\n{ran}"));
    }

    let label = crate::agent_catalog::agent(from).map_or(from, |agent| agent.label);
    let any_person = exchanges.iter().any(|exchange| exchange.person);
    let opening = match (forked, any_person) {
        (true, true) => format!("This chat is a fork of one the person had with {label}."),
        (false, true) => {
            format!("The person had this chat with {label} until now, and you take it over.")
        }
        (true, false) => format!("This chat is a fork of one {label} ran."),
        (false, false) => format!("This chat ran with {label} until now, and you take it over."),
    };
    let omitted = match left_out {
        0 => String::new(),
        1 => " One earlier exchange is left out.".to_owned(),
        count => format!(" {count} earlier exchanges are left out."),
    };
    let text = format!(
        "{opening} Below is what Sikemux picked from it to fit, not a summary.{omitted} \
         agent_read with agent {source} reads the whole chat. Its reasoning, tool results and \
         attachments are not carried over.\n\n{}",
        sections.join("\n\n")
    );
    let shown = Handoff {
        from: from.to_owned(),
        forked_from: forked.then(|| source.to_owned()),
        tokens: tokens(text.chars().count()),
        request: left_out > 0,
        exchanges: picked.len() as u32,
        left_out: left_out as u32,
        commands: commands.len().min(COMMANDS) as u32,
    };
    let title = format!("This chat so far, with {label}");
    let context = crate::sessions::for_agent::sikemux_context("handoff", &title, &text);
    Some(Pending {
        context,
        shown: Some(shown),
        session: None,
        from: None,
        back: None,
    })
}

/// `provider`'s `model`, or the model its chat runs on now, named as the chat's model picker
/// names it.
pub fn side(feed: Option<&Feed>, provider: &str, model: Option<&str>) -> HandoffSide {
    let picker = (feed.and_then(Feed::config_options))
        .and_then(|options| sikemux_fold::pickers::pickers(&options).0);
    let value = (model.map(str::to_owned)).or_else(|| picker.as_ref().map(|p| p.current.clone()));
    let choice = (picker.as_ref().zip(value.as_deref()))
        .and_then(|(picker, value)| picker.choices.iter().find(|choice| choice.value == value));
    let maker = (choice.and_then(|choice| choice.maker.clone())).or_else(|| {
        crate::agent_catalog::agent(provider)
            .and_then(|agent| agent.maker)
            .map(str::to_owned)
    });
    HandoffSide {
        agent: provider.to_owned(),
        model: choice.map(|choice| choice.label.clone()).or(value),
        maker,
    }
}

/// Extracted chat and workspace state used to assemble a resumable baton packet.
pub struct BatonSourceData {
    pub exchanges: Vec<Exchange>,
    pub commands: Vec<(String, Option<bool>)>,
    pub modified_files: Vec<String>,
    pub open_work: Vec<String>,
    pub decisions: Vec<String>,
    pub handoff_note: Option<String>,
    pub model_label: Option<String>,
}

pub fn extract_for_baton(core: &Core, agent: &WorkspaceAgent) -> BatonSourceData {
    let (exchanges, commands) = said(core, agent).unwrap_or_default();
    let ws = snapshot(core, agent);
    let model_label = side(
        core.chats().readable(&agent.id).ok().as_deref(),
        &agent.provider,
        agent.model.as_deref(),
    )
    .model;
    let modified_files =
        (core.chat_above().handoff_files)(core, &agent.project, &agent.id, &agent.cwd);
    BatonSourceData {
        exchanges,
        commands,
        modified_files,
        open_work: ws.open_work,
        decisions: ws.decisions,
        handoff_note: ws.handoff_note,
        model_label,
    }
}

/// Tells the chat's apps what its next message hands over, or that nothing waits to be.
pub fn tell(core: &Core, agent_id: &str) {
    if let Some(feed) = core.chats().heard(agent_id) {
        feed.set_handoff(core.chats().handoffs.shown(agent_id));
    }
}

/// Hands the chat to another agent, or forks it, and has the chat that carries on wait for the
/// person with the handoff shown. A chat that has said nothing yet just moves.
pub async fn hand_off(core: &Arc<Core>, params: HandOffParams) -> CoreResult<ChatHandedOff> {
    let source = core.workspaces().agent_or_gone(&params.agent_id)?;
    if !params.fork && core.chats().at_work(&params.agent_id) {
        return Err("Stop the chat's turn before handing it to another agent".into());
    }
    let earlier = (!params.fork)
        .then(|| core.chats().handoffs.back(&params.agent_id))
        .flatten();
    if let Some((back, _)) = earlier.as_ref().filter(|(back, _)| {
        back.provider == params.provider
            && (params.profile_id.is_none() || params.profile_id == back.profile_id)
    }) {
        return go_back(core, source, back.clone(), params).await;
    }
    let said = said(core, &source)
        .ok_or_else(|| CoreError::from("Sikemux no longer has what this chat said"))?;
    let workspace = snapshot(core, &source);
    let ran_on = (earlier.as_ref()).map_or(source.provider.as_str(), |(back, _)| &back.provider);
    let pending = build(
        said,
        &workspace,
        ran_on,
        &source.id,
        params.fork,
        &params.provider,
        params.model.as_deref(),
    );
    if params.fork {
        let pending =
            pending.ok_or_else(|| CoreError::from("This chat has nothing to hand over yet"))?;
        let launcher = match &params.profile_id {
            Some(profile) => format!("{}:{profile}", params.provider),
            None => params.provider.clone(),
        };
        let choice = ChatChoice {
            launcher,
            project: source.project.clone(),
            permission_mode: Some(source.permission_mode),
            model: params.model,
            effort: None,
            resume_id: None,
            cwd: source.worktree.is_some().then(|| source.cwd.clone()),
            title: None,
            terminal: false,
        };
        let agent_id = (core.chat_above().start_new)(core, choice).await?;
        core.chats().handoffs.set(&agent_id, pending);
        tell(core, &agent_id);
        return Ok(ChatHandedOff {
            agent_id,
            project: source.project,
        });
    }
    let agent_id = params.agent_id;
    let (back, from) = match earlier {
        Some((back, from)) => (back, from),
        None => (
            RanOn::of(&source),
            Some(side(
                core.chats().readable(&agent_id).ok().as_deref(),
                &source.provider,
                source.model.as_deref(),
            )),
        ),
    };
    let patch = AgentPatch {
        provider: Some(params.provider),
        profile_id: Some(params.profile_id),
        model: Some(params.model),
        model_provider: Some(params.model_provider),
        effort: Some(None),
        resume_id: Some(None),
        ..AgentPatch::default()
    };
    let pending = pending.map(|pending| Pending {
        from,
        back: Some(back),
        ..pending
    });
    restart(core, agent_id, patch, pending, source.project).await
}

/// Puts a chat handed over but not yet written to back on the agent and session it ran on, with
/// nothing left to hand over.
async fn go_back(
    core: &Arc<Core>,
    source: WorkspaceAgent,
    back: RanOn,
    params: HandOffParams,
) -> CoreResult<ChatHandedOff> {
    let book = core.workspaces().accounts().unwrap_or_default();
    let profile_id = back
        .profile_id
        .filter(|id| by_hand(&back.provider) || book.can_keep(&back.provider, id, &source.cwd));
    let patch = AgentPatch {
        provider: Some(back.provider),
        profile_id: Some(profile_id),
        model: Some(params.model.or(back.model)),
        model_provider: Some(params.model_provider.or(back.model_provider)),
        effort: Some(back.effort),
        resume_id: Some(back.resume_id),
        ..AgentPatch::default()
    };
    restart(core, params.agent_id, patch, None, source.project).await
}

/// Stops the chat, moves it onto what `patch` says with `pending` waiting for its next message,
/// and starts it again.
async fn restart(
    core: &Arc<Core>,
    agent_id: String,
    patch: AgentPatch,
    pending: Option<Pending>,
    project: String,
) -> CoreResult<ChatHandedOff> {
    core.chats().resets.cancel(&agent_id);
    if let Some(chat) = core.chats().get(&agent_id) {
        core.workspaces()
            .note_stopping(chat.agent_id(), chat.current_now());
        core.chats().stop(&agent_id);
    }
    crate::server::workspace::update_agent(
        core,
        UpdateAgentParams {
            agent_id: agent_id.clone(),
            patch,
        },
    )?;
    match pending {
        Some(pending) => core.chats().handoffs.set(&agent_id, pending),
        None => {
            core.chats().handoffs.forget(&agent_id);
        }
    }
    (core.chat_above().start_saved)(core, &agent_id, true).await?;
    tell(core, &agent_id);
    Ok(ChatHandedOff { agent_id, project })
}

/// Whether `context` is a Sikemux chat handoff context.
pub fn is_handoff(context: &ChatContext) -> bool {
    context
        .uri
        .strip_prefix(sikemux_wire::protocol::FOR_AGENT_URI)
        == Some("handoff")
}

/// Builds a full handoff context when a resumed chat had to start a fresh vendor session
/// (for example after an Antigravity account switch or a missing Codex thread).
pub fn for_fresh_session(core: &Core, chat: &super::Chat) -> Option<ChatContext> {
    let said = chat.feed.handed_over();
    let project = core.workspaces().project_of(&chat.launch.cwd);
    let workspace = snapshot_for(core, &project, chat.agent_id(), &chat.launch.cwd);
    let model = chat.current_launch().model;
    let pending = build(
        said,
        &workspace,
        chat.provider(),
        chat.agent_id(),
        false,
        chat.provider(),
        model.as_deref(),
    )?;
    Some(pending.context)
}

/// Builds a text-only handoff context carrying prior answered exchanges when recovering from a
/// poisoned vendor session (e.g. Antigravity pre-generation 400 INVALID_ARGUMENT).
pub fn for_poisoned_recovery(core: &Core, chat: &super::Chat) -> Option<ChatContext> {
    let said = strip_trailing_unanswered(chat.feed.handed_over());
    if said.0.is_empty() {
        return None;
    }
    let project = core.workspaces().project_of(&chat.launch.cwd);
    let workspace = snapshot_for(core, &project, chat.agent_id(), &chat.launch.cwd);
    let model = chat.current_launch().model;
    let pending = build(
        said,
        &workspace,
        chat.provider(),
        chat.agent_id(),
        false,
        chat.provider(),
        model.as_deref(),
    )?;
    Some(pending.context)
}

fn strip_trailing_unanswered((mut exchanges, commands): HandedOver) -> HandedOver {
    while exchanges
        .last()
        .is_some_and(|exchange| exchange.answered.trim().is_empty())
    {
        exchanges.pop();
    }
    (exchanges, commands)
}

/// The chat's next message goes without the handoff waiting for it.
pub fn drop_handoff(core: &Core, params: DropHandoffParams) -> CoreResult<()> {
    if core.chats().handoffs.forget(&params.agent_id) {
        tell(core, &params.agent_id);
    }
    Ok(())
}

/// Tells a chat that hit its agent's usage limit on every account it may use which other agent
/// has room to take it over, while smart accounts is on.
pub fn offer_another_agent(chat: &super::Chat, launch: &sikemux_wire::protocol::ChatLaunch) {
    let Some(core) = chat.core.upgrade() else {
        return;
    };
    let book = core.workspaces().accounts().unwrap_or_default();
    if !book.smart {
        return;
    }
    let from = chat.provider();
    // Antigravity's chat may still go on with another of its own accounts, which it offers.
    if by_hand(from) && !launch.fallbacks.is_empty() {
        return;
    }
    let Some(other) = (core.chat_above().other_agent_with_room)(&book, from, &launch.cwd) else {
        return;
    };
    let label = |kind: &str| {
        crate::agent_catalog::agent(kind).map_or(kind.to_owned(), |agent| agent.label.to_owned())
    };
    let (from, to) = (label(from), label(other));
    let mut update = sikemux_fold::update::notice(
        "info",
        &format!("{to} has room to carry this chat on"),
        Some(&format!(
            "Every {from} account it may use is out of usage. Handing it to {to} takes your words with {from} along."
        )),
    );
    if let Some(fields) = update.as_object_mut() {
        fields.insert("carryOnWith".to_owned(), serde_json::json!(other));
    }
    super::offers::tell_update(chat, update);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handoff_carries_rules_handoff_note_and_6kb_decisions_budget() {
        let decisions: Vec<String> = (1..=30)
            .map(|i| {
                format!(
                    "- #{i} Standing architecture decision number {i} covering cross-harness memory durability and routing."
                )
            })
            .collect();
        let workspace = WorkspaceSnapshot {
            modified_files: vec!["- `crates/sikemux-core/src/server/memory/brief.rs`".into()],
            open_work: vec!["- Your worker @Sabito: working on memory durability".into()],
            decisions,
            rules: Some("Rules:\n- #1 Consult Gemini 4 Neon, never Fable.".into()),
            handoff_note: Some("Finishing Wave 1 verification before landing Commit 1.".into()),
        };
        let said = (
            vec![Exchange {
                asked: "switch to antigravity".into(),
                answered: "switched cleanly".into(),
                person: true,
            }],
            Vec::new(),
        );
        let pending = build(
            said,
            &workspace,
            "claude",
            "chief-1",
            false,
            "antigravity",
            None,
        )
        .expect("handoff built");
        let text = &pending.context.text;
        assert!(text.contains("## Active rules and standing policy"));
        assert!(text.contains("Consult Gemini 4 Neon, never Fable"));
        assert!(text.contains("## Previous session's handoff note"));
        assert!(text.contains("Finishing Wave 1 verification"));
        assert!(text.contains("## Recent decisions"));
        // More than the old 1,500-char (~15 short lines / ~5 normal lines) cap must fit
        assert!(text.contains("#25 Standing architecture decision"));
    }

    #[tokio::test]
    async fn trigger_chat_handoff_preserves_completed_and_stopped_turns_and_commands() {
        use serde_json::json;
        use sikemux_fold::ChatEventKind;
        use sikemux_wire::protocol::PermissionMode;

        let feed = Feed::new("agent-kyojuro".into(), PermissionMode::Auto, None);
        feed.prompted(None, "", &[], &[], super::super::Whose::NOT_PERSON, None);
        feed.emit(
            ChatEventKind::SessionUpdate,
            json!({
                "sessionId": "s1",
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": { "type": "text", "text": "ignored system greeting" },
                },
            }),
        );

        feed.prompted(
            None,
            "PR #238 opened on nodelike/sikemux: fix mobile reconnect",
            &[],
            &[],
            super::super::Whose::NOT_PERSON,
            None,
        );
        feed.emit(ChatEventKind::TurnStarted, json!({}));
        feed.emit(
            ChatEventKind::SessionUpdate,
            json!({
                "sessionId": "s1",
                "update": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": "cmd-1",
                    "kind": "execute",
                    "title": "git fetch origin pull/238/head",
                },
            }),
        );
        feed.emit(
            ChatEventKind::SessionUpdate,
            json!({
                "sessionId": "s1",
                "update": {
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": "cmd-1",
                    "status": "completed",
                },
            }),
        );
        feed.emit(
            ChatEventKind::SessionUpdate,
            json!({
                "sessionId": "s1",
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": { "type": "text", "text": "Checked out PR #238. Reviewing the reconnect state machine." },
                },
            }),
        );
        feed.emit(
            ChatEventKind::TurnCompleted,
            json!({ "stopReason": "end_turn" }),
        );

        feed.prompted(
            None,
            "New push to PR #238: commit abc1234",
            &[],
            &[],
            super::super::Whose::NOT_PERSON,
            None,
        );
        feed.emit(ChatEventKind::TurnStarted, json!({}));
        feed.emit(
            ChatEventKind::SessionUpdate,
            json!({
                "sessionId": "s1",
                "update": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": "cmd-2",
                    "kind": "execute",
                    "title": "cargo test -p sikemux-client",
                },
            }),
        );
        feed.emit(
            ChatEventKind::SessionUpdate,
            json!({
                "sessionId": "s1",
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": { "type": "text", "text": "Running client tests before posting review..." },
                },
            }),
        );
        feed.emit(
            ChatEventKind::TurnCompleted,
            json!({ "stopReason": "cancelled" }),
        );

        let all = feed.all_exchanges(20, 6_000);
        assert_eq!(all.len(), 2);
        assert!(all.iter().all(|exchange| !exchange.person));

        let said = feed.handed_over();
        assert_eq!(said.0.len(), 2);
        assert_eq!(
            said.1,
            vec![
                ("git fetch origin pull/238/head".to_owned(), Some(false)),
                ("cargo test -p sikemux-client".to_owned(), None),
            ]
        );

        let pending = build(
            said,
            &WorkspaceSnapshot::default(),
            "claude",
            "agent-kyojuro",
            false,
            "antigravity",
            Some("gemini-4-neon"),
        )
        .expect("trigger chat handoff built");

        let shown = pending.shown.as_ref().expect("handoff metadata shown");
        assert_eq!(shown.exchanges, 2);
        assert_eq!(shown.commands, 2);

        let text = &pending.context.text;
        assert!(text.contains("This chat ran with Claude until now, and you take it over."));
        assert!(!text.contains("ignored system greeting"));
        assert!(!text.contains("The person:"));
        assert!(text.contains("Prompt: PR #238 opened on nodelike/sikemux: fix mobile reconnect"));
        assert!(
            text.contains("The agent: Checked out PR #238. Reviewing the reconnect state machine.")
        );
        assert!(text.contains("Prompt: New push to PR #238: commit abc1234"));
        assert!(text.contains("The agent: Running client tests before posting review..."));
        assert!(text.contains("- `git fetch origin pull/238/head` succeeded"));
        assert!(text.contains("- `cargo test -p sikemux-client` did not finish"));
    }

    #[test]
    fn large_webhook_trigger_prompt_respects_handoff_budget() {
        let webhook_body = format!("PR webhook payload: {}", "x".repeat(30_000));
        let mut exchanges = vec![Exchange {
            asked: webhook_body,
            answered: "Initial review summary.".into(),
            person: false,
        }];
        for i in 1..=12 {
            exchanges.push(Exchange {
                asked: format!("Follow-up webhook #{i}: {}", "y".repeat(4_000)),
                answered: format!("Reply #{i}: {}", "z".repeat(4_000)),
                person: false,
            });
        }
        let budget = HandoffBudget::for_target("codex", None);
        let pending = build(
            (exchanges, Vec::new()),
            &WorkspaceSnapshot::default(),
            "claude",
            "agent-kyojuro",
            false,
            "codex",
            None,
        )
        .expect("handoff built");
        let text = &pending.context.text;
        assert!(text.contains("## First prompt"));
        assert!(!text.contains("## The person's first request"));
        assert!(text.contains(" [cut]"));
        assert!(text.chars().count() <= budget.total_chars + 2_000);
    }

    #[test]
    fn poisoned_recovery_strips_unanswered_failed_prompt_and_keeps_text_only_history() {
        let said = strip_trailing_unanswered((
            vec![
                Exchange {
                    asked: "Inspect the crash".into(),
                    answered: "Found root cause in parser.rs".into(),
                    person: true,
                },
                Exchange {
                    asked: "Now fix it".into(),
                    answered: String::new(),
                    person: true,
                },
            ],
            Vec::new(),
        ));
        assert_eq!(said.0.len(), 1);
        let pending = build(
            said,
            &WorkspaceSnapshot::default(),
            "antigravity",
            "agent-ag",
            false,
            "antigravity",
            None,
        )
        .expect("recovery handoff built");
        assert!(is_handoff(&pending.context));
        assert!(pending.context.text.contains("Inspect the crash"));
        assert!(pending
            .context
            .text
            .contains("Found root cause in parser.rs"));
        assert!(!pending.context.text.contains("Now fix it"));
        assert!(pending
            .context
            .text
            .contains("attachments are not carried over"));
    }
}
