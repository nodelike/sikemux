//! Writes what the TUI draws as cell grids for `scripts/tui-shots.py` to turn into pictures.
//!
//! `cargo run -p sikemux-tui --example capture -- --out DIR` draws the demo scenes.
//! `--live @Name --size 200x52` draws the running core's chat with that agent instead; it only
//! reads, and never tells the core the chat is on screen.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "a developer tool"
)]

// rustfmt reaches this module through the tests. The push check formats this file with only
// its own folder beside it, where the path leads nowhere.
#[rustfmt::skip]
#[path = "../tests/support/mod.rs"]
mod support;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use sikemux_tui::app;
use sikemux_tui::client::{self, ClientAction, CoreUpdate};
use sikemux_tui::demo::demo_state;
use sikemux_tui::store::{AppState, FocusPane, NarrowTab, Overlay, RightTab};
use sikemux_tui::terminal::TerminalCaps;
use sikemux_view::theme::{ThemeSource, ThemeSummary};
use tokio::sync::mpsc;

struct Args {
    out: PathBuf,
    live: Option<String>,
    sizes: Vec<(u16, u16)>,
    unfolded: bool,
    dump_view: bool,
}

fn parse_args() -> Args {
    let mut args = std::env::args().skip(1);
    let mut parsed = Args {
        out: PathBuf::from("target/tui-review/grids"),
        live: None,
        sizes: Vec::new(),
        unfolded: false,
        dump_view: false,
    };
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--out" => parsed.out = PathBuf::from(args.next().expect("--out DIR")),
            "--live" => parsed.live = Some(args.next().expect("--live @Name")),
            "--size" => {
                let size = args.next().expect("--size COLSxROWS");
                let (cols, rows) = size.split_once('x').expect("COLSxROWS");
                parsed
                    .sizes
                    .push((cols.parse().expect("cols"), rows.parse().expect("rows")));
            }
            "--unfolded" => parsed.unfolded = true,
            "--dump-view" => parsed.dump_view = true,
            other => {
                eprintln!("unknown argument: {other}");
                std::process::exit(2);
            }
        }
    }
    parsed
}

fn write_grid(out: &Path, name: &str, state: &mut AppState, cols: u16, rows: u16) {
    let parser = support::render_via_vt100(state, cols, rows);
    let grid = support::grid_json(name, &parser);
    std::fs::create_dir_all(out).expect("create out dir");
    let path = out.join(format!("{name}.json"));
    std::fs::write(&path, serde_json::to_vec(&grid).expect("serialize grid")).expect("write grid");
    println!("{}", path.display());
}

fn demo_scenes(out: &Path) {
    let scene = |right: RightTab, focus: FocusPane| {
        let mut state = demo_state();
        state.right_tab = right;
        state.focus = focus;
        state
    };

    let mut wide = scene(RightTab::Agents, FocusPane::Composer);
    write_grid(out, "wide_200x52", &mut wide, 200, 52);
    write_grid(out, "wide_160x48", &mut wide, 160, 48);
    write_grid(out, "medium_100x36", &mut wide, 100, 36);

    let mut unfolded = scene(RightTab::Agents, FocusPane::Transcript);
    if let Some(chat) = unfolded.active_chat_mut() {
        chat.toggle_all_folds();
    }
    write_grid(out, "wide_200x52_unfolded", &mut unfolded, 200, 52);

    let mut files = scene(RightTab::Files, FocusPane::Composer);
    let big_paste = (1..=14)
        .map(|i| format!("log line {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    files.composer.insert_text("review ");
    files.composer.insert_paste(&big_paste);
    files.composer.insert_text(" with @ch");
    write_grid(out, "wide_160x48_files", &mut files, 160, 48);

    let mut emoji = support::chat_with_emoji_bubble();
    support::render_via_vt100(&mut emoji, 160, 48);
    support::scroll(&mut emoji, -200);
    write_grid(out, "wide_160x48_emoji_scrolled", &mut emoji, 160, 48);

    let overlays = [
        ("help", Overlay::Help),
        (
            "switch",
            Overlay::QuickSwitch {
                query: "si".to_owned(),
                selected: 0,
            },
        ),
        (
            "new",
            Overlay::NewChat {
                project_idx: 0,
                launcher_idx: 0,
                model_idx: 0,
                field: 1,
            },
        ),
        ("themes", Overlay::ThemePicker { selected: 0 }),
        (
            "find",
            Overlay::FindInChat {
                query: "terminal".to_owned(),
            },
        ),
    ];
    for (name, overlay) in overlays {
        let mut over = scene(RightTab::Agents, FocusPane::Transcript);
        over.overlay = overlay;
        over.place_mut().themes = [
            ("Aura Noir", true, "#a277ff"),
            ("Paper", false, "#5b5bd6"),
            ("Tokyo Night", true, "#7aa2f7"),
            ("Gruvbox", true, "#fabd2f"),
        ]
        .into_iter()
        .map(|(name, dark, acc)| ThemeSummary {
            id: name.to_lowercase(),
            name: name.to_owned(),
            dark,
            source: ThemeSource::Sikemux,
            bg: String::new(),
            line: String::new(),
            acc: acc.to_owned(),
            swatches: Vec::new(),
        })
        .collect();
        write_grid(out, &format!("overlay_{name}_160x48"), &mut over, 160, 48);
    }

    let mut narrow = scene(RightTab::Agents, FocusPane::Composer);
    narrow.narrow_tab = NarrowTab::Chat;
    write_grid(out, "narrow_60x28_chat", &mut narrow, 60, 28);

    let mut projects = scene(RightTab::Agents, FocusPane::LeftRail);
    projects.narrow_tab = NarrowTab::Projects;
    write_grid(out, "narrow_60x28_projects", &mut projects, 60, 28);

    let mut agents = scene(RightTab::Agents, FocusPane::RightRail);
    agents.narrow_tab = NarrowTab::Agents;
    write_grid(out, "narrow_60x28_agents", &mut agents, 60, 28);
}

async fn live_scene(args: &Args, name: &str) {
    let caps = TerminalCaps {
        dumb: false,
        no_color: false,
        kitty_keyboard: true,
        in_tmux: false,
        dark_background: true,
    };
    let mut state = AppState::new(caps);
    let (updates_tx, mut updates_rx) = mpsc::unbounded_channel::<CoreUpdate>();
    let candidates = client::resolve_socket_candidates(None).expect("core socket");
    let bridge = client::spawn_local_bridge(candidates, updates_tx);
    let (actions_tx, mut actions_rx) = mpsc::unbounded_channel::<ClientAction>();

    let wanted = name.trim_start_matches('@');
    let mut target: Option<String> = None;
    let deadline = Instant::now() + Duration::from_secs(12);
    let mut settled_at: Option<Instant> = None;

    while Instant::now() < deadline {
        tokio::select! {
            Some(update) = updates_rx.recv() => {
                app::handle_core_update(&mut state, update, &actions_tx);
            }
            Some(action) = actions_rx.recv() => {
                if !matches!(action, ClientAction::SetOnScreen { .. }) {
                    let _ = bridge.send(action);
                }
            }
            _ = tokio::time::sleep(Duration::from_millis(150)) => {}
        }

        if target.is_none() {
            let found = state.device_view().and_then(|view| {
                view.inbox
                    .agents
                    .iter()
                    .chain(view.inbox.kept.iter())
                    .find(|a| a.name.as_deref() == Some(wanted))
                    .map(|a| (a.agent_id.clone(), a.project.clone()))
            });
            if let Some((agent_id, project)) = found {
                if state.place().active_agent.as_deref() != Some(agent_id.as_str()) {
                    state.place_mut().active_agent = Some(agent_id.clone());
                    let _ = bridge.send(ClientAction::AttachChat {
                        place: state.active_place.clone(),
                        agent_id: agent_id.clone(),
                        since: None,
                    });
                }
                if let Some(project) = project {
                    state.place_mut().active_project = Some(project);
                }
                target = Some(agent_id);
            }
        }
        if let Some(agent_id) = &target {
            if state.place().chats.contains_key(agent_id) && settled_at.is_none() {
                settled_at = Some(Instant::now());
            }
        }
        if settled_at.is_some_and(|at| at.elapsed() > Duration::from_millis(1500)) {
            break;
        }
    }

    let Some(agent_id) = target else {
        eprintln!("no agent named {name} on the running core");
        std::process::exit(1);
    };
    if args.dump_view {
        if let Some(chat) = state.place().chats.get(&agent_id) {
            let path = args.out.join(format!("view_{wanted}.json"));
            std::fs::create_dir_all(&args.out).expect("create out dir");
            std::fs::write(
                &path,
                serde_json::to_vec_pretty(&chat.view).expect("view json"),
            )
            .expect("write view");
            println!("{}", path.display());
        }
    }
    if args.unfolded {
        if let Some(chat) = state.active_chat_mut() {
            chat.toggle_all_folds();
        }
    }
    let suffix = if args.unfolded { "_unfolded" } else { "" };
    for (cols, rows) in &args.sizes {
        let scene = format!("live_{wanted}_{cols}x{rows}{suffix}");
        write_grid(&args.out, &scene, &mut state, *cols, *rows);
    }
}

#[tokio::main]
async fn main() {
    let args = parse_args();
    match &args.live {
        Some(name) => live_scene(&args, name).await,
        None => demo_scenes(&args.out),
    }
}
