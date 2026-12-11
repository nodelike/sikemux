//! `sikemux-tui` binary entrypoint.
//! Connects to the local Sikemux core over its socket, runs a synchronized alt-screen
//! Ratatui event loop with ~16ms coalesced resizes, 0-wakeup idle sleep, and restores
//! terminal state (including Kitty Graphics GPU images) on exit, panic, or SIGTSTP/SIGCONT.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use crossterm::event::{Event as TermEvent, EventStream};
use futures_util::StreamExt;
use tokio::sync::mpsc;

use sikemux_tui::app::{self, LoopSignal};
use sikemux_tui::client::{self, CoreUpdate};
use sikemux_tui::graphics::{GraphicsEngine, GraphicsMode};
use sikemux_tui::store::{AppState, ConnectionState};
use sikemux_tui::terminal::{TerminalCaps, TerminalSession, ThemeMode};
use sikemux_tui::ui;

struct CliArgs {
    socket: Option<PathBuf>,
    theme_mode: ThemeMode,
    graphics: GraphicsMode,
    no_color: bool,
    demo: bool,
    probe: bool,
}

fn parse_args() -> Result<Option<CliArgs>, String> {
    let mut args = std::env::args().skip(1);
    let mut parsed = CliArgs {
        socket: None,
        theme_mode: ThemeMode::Auto,
        graphics: GraphicsMode::Auto,
        no_color: false,
        demo: false,
        probe: false,
    };
    while let Some(arg) = args.next() {
        if let Some(mode) = arg.strip_prefix("--graphics=") {
            parsed.graphics = GraphicsMode::parse(mode)
                .ok_or_else(|| format!("invalid --graphics: {mode} (use auto, kitty, off)"))?;
            continue;
        }
        if let Some(mode) = arg.strip_prefix("--theme-mode=") {
            parsed.theme_mode = ThemeMode::parse(mode)
                .ok_or_else(|| format!("invalid --theme-mode: {mode} (use auto, dark, light)"))?;
            continue;
        }
        if let Some(path) = arg.strip_prefix("--socket=") {
            parsed.socket = Some(PathBuf::from(path));
            continue;
        }
        match arg.as_str() {
            "-h" | "--help" => {
                print_help();
                return Ok(None);
            }
            "-V" | "--version" => {
                println!("sikemux-tui {}", env!("CARGO_PKG_VERSION"));
                return Ok(None);
            }
            "--socket" => {
                let path = args.next().ok_or("--socket requires a path")?;
                parsed.socket = Some(PathBuf::from(path));
            }
            "--theme-mode" => {
                let mode = args.next().ok_or("--theme-mode requires auto|dark|light")?;
                parsed.theme_mode = ThemeMode::parse(&mode).ok_or_else(|| {
                    format!("invalid --theme-mode: {mode} (use auto, dark, light)")
                })?;
            }
            "--graphics" => {
                let mode = args.next().ok_or("--graphics requires auto|kitty|off")?;
                parsed.graphics = GraphicsMode::parse(&mode)
                    .ok_or_else(|| format!("invalid --graphics: {mode} (use auto, kitty, off)"))?;
            }
            "--no-color" => parsed.no_color = true,
            "--demo" => parsed.demo = true,
            "--probe" => parsed.probe = true,
            other => return Err(format!("unknown argument: {other} (try --help)")),
        }
    }
    Ok(Some(parsed))
}

fn print_help() {
    println!(
        "sikemux-tui {}\n\nUsage: sikemux-tui [options]\n\nOptions:\n  --socket PATH                 Connect to a specific Sikemux core socket\n  --theme-mode auto|dark|light  Override terminal background detection\n  --graphics auto|kitty|off     Control Kitty Graphics icons and buddies (default: auto)\n  --no-color                    Disable ANSI colors (also honors NO_COLOR)\n  --demo                        Run with local demo fixture data\n  --probe                       Run a read-only core and terminal probe and exit\n  -h, --help                    Show this help\n  -V, --version                 Show version",
        env!("CARGO_PKG_VERSION")
    );
}

#[tokio::main]
async fn main() {
    let args = match parse_args() {
        Ok(Some(a)) => a,
        Ok(None) => return,
        Err(err) => {
            eprintln!("sikemux-tui: {err}");
            std::process::exit(2);
        }
    };

    if let Err(err) = run(args).await {
        eprintln!("sikemux-tui: {err}");
        std::process::exit(1);
    }
}

async fn run(args: CliArgs) -> Result<(), String> {
    let caps = TerminalCaps::detect(args.theme_mode, args.no_color, args.graphics);

    if args.probe {
        let candidates = client::resolve_socket_candidates(args.socket)?;
        let report = tokio::time::timeout(
            Duration::from_secs(8),
            client::probe_local_core(&candidates),
        )
        .await
        .map_err(|_| "core probe timed out after 8s".to_owned())??;
        println!("socket: {}", report.socket.display());
        println!(
            "core: v{} (pid {}, protocol {})",
            report.core_version, report.core_pid, report.protocol
        );
        println!("graphics: {}", caps.graphics_summary());
        println!(
            "workspace: {} projects, {} active agents, {} recent chats, {} open asks",
            report.projects, report.active_agents, report.recent_chats, report.open_asks
        );
        if let Some(proj) = &report.first_project {
            println!("first project: {proj}");
        }
        if !report.sample_agents.is_empty() {
            println!("sample agents: {}", report.sample_agents.join(", "));
        }
        println!("theme: {}", if report.theme_ok { "ok" } else { "fallback" });
        println!("hosts: {}", report.hosts_result);
        println!("git.status: {}", report.git_status_result);
        println!("chat attach: {}", report.attach_result);
        return Ok(());
    }

    let mut session = TerminalSession::enter(caps.clone())
        .map_err(|e| format!("failed to enter terminal: {e}"))?;

    let (updates_tx, mut updates_rx) = mpsc::unbounded_channel::<CoreUpdate>();
    let (actions_tx, initial_socket) = if args.demo {
        let (tx, _rx) = mpsc::unbounded_channel();
        (tx, String::new())
    } else {
        let candidates = client::resolve_socket_candidates(args.socket)?;
        let first = candidates
            .first()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        (client::spawn_local_bridge(candidates, updates_tx), first)
    };

    let mut state = if args.demo {
        let mut s = sikemux_tui::demo::demo_state();
        s.graphics = GraphicsEngine::new(caps.kitty_graphics, caps.cell_metrics);
        s.caps = caps.clone();
        s.theme =
            sikemux_tui::theme::TuiTheme::default_aura_noir(caps.no_color, caps.dark_background);
        s
    } else {
        let mut s = AppState::new(caps);
        s.place_mut().connection = ConnectionState::Connecting {
            socket: initial_socket,
        };
        s
    };
    state.graphics.attach_sink(session.graphics_sink());

    let mut term_events = EventStream::new();
    let mut dirty = true;
    let mut pending_resize_deadline: Option<Instant> = None;
    let frame_tick = Duration::from_millis(16);

    loop {
        if dirty && pending_resize_deadline.is_none_or(|d| Instant::now() >= d) {
            pending_resize_deadline = None;
            session
                .draw(|frame| ui::draw(frame, &mut state))
                .map_err(|e| format!("draw error: {e}"))?;
            dirty = false;
        }

        let next_deadline = [
            pending_resize_deadline,
            state.toast.as_ref().map(|t| t.until),
        ]
        .into_iter()
        .flatten()
        .min();

        let timer = async {
            match next_deadline {
                Some(deadline) => tokio::time::sleep_until(deadline.into()).await,
                None => std::future::pending::<()>().await,
            }
        };

        tokio::select! {
            _ = timer => {
                let now = Instant::now();
                if state.toast.as_ref().is_some_and(|t| now >= t.until) {
                    state.toast = None;
                    dirty = true;
                }
                if pending_resize_deadline.is_some() {
                    dirty = true;
                }
            }
            maybe_update = updates_rx.recv() => {
                if let Some(update) = maybe_update {
                    app::handle_core_update(&mut state, update, &actions_tx);
                    // Drain any queued bursts before redrawing to avoid back-to-back paints.
                    while let Ok(more) = updates_rx.try_recv() {
                        app::handle_core_update(&mut state, more, &actions_tx);
                    }
                    dirty = true;
                }
            }
            maybe_event = term_events.next() => {
                match maybe_event {
                    Some(Ok(TermEvent::Key(key))) => {
                        match app::handle_key(&mut state, key, &actions_tx) {
                            LoopSignal::Continue => dirty = true,
                            LoopSignal::Suspend => {
                                session
                                    .suspend()
                                    .map_err(|e| format!("suspend/resume failed: {e}"))?;
                                state.graphics.invalidate_uploads();
                                dirty = true;
                            }
                            LoopSignal::Quit => break,
                        }
                    }
                    Some(Ok(TermEvent::Paste(text))) => {
                        app::handle_paste(&mut state, &text);
                        dirty = true;
                    }
                    Some(Ok(TermEvent::Mouse(mouse))) => {
                        app::handle_mouse(&mut state, mouse, &actions_tx);
                        dirty = true;
                    }
                    Some(Ok(TermEvent::Resize(_, _))) => {
                        // Day-1 Rule 4: coalesce SIGWINCH resize storms over ~16ms.
                        pending_resize_deadline = Some(Instant::now() + frame_tick);
                        dirty = true;
                    }
                    Some(Ok(TermEvent::FocusGained | TermEvent::FocusLost)) => {
                        dirty = true;
                    }
                    Some(Err(_)) | None => break,
                }
            }
        }

        if state.should_quit {
            break;
        }
    }

    Ok(())
}
