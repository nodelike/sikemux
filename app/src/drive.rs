//! Drives the window from step files, for the real-window checks of the test bundle only: it
//! is built with the `drive` feature, which no release build turns on. Steps come over the
//! socket named by `SIKEMUX_GPUI_DRIVE`, a named pipe on Windows, and go through the window's
//! own event dispatch, so nothing is posted to the system and no Accessibility grant is needed.
//!
//! Steps, one per line and ended by a line `end`, in points from the window's top-left corner:
//!   activate | move x y | click x y | double x y | right x y | drag x1 y1 x2 y2 [steps]
//!   key cmd+shift+p | text some words | scroll x y dx dy [steps] [momentum] | wait seconds
//!   state, answered with what the desks hold and where the keys are, as JSON on its line
//!   register, which takes the core's window calls without activating the window
//!   resize width height, in points
//!   frames start, then frames, answered with how far apart the window's frames came in between

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use gpui_kit::{
    point, px, AnyWindowHandle, App, AsyncApp, Entity, Focusable, Keystroke, Modifiers,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, PlatformInput, Point,
    ScrollDelta, ScrollEvent, ScrollSource, TouchPhase, Window,
};
use serde_json::{json, Value};
use sikemux_client::local;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

use crate::desk::{DeskItem, DeskKind};
use crate::workbench::Workbench;

pub use crate::accounts::{stage as stage_accounts, Staged as StagedAccounts};
pub use crate::picture::OrgLogos;
pub use crate::servers::stage_card as stage_server_card;
pub use crate::voice::orb::alone as voice_orb;
pub use crate::voice::stage as stage_voice;

const SETTLE: Duration = Duration::from_millis(60);
const FRAME: Duration = Duration::from_millis(16);
/// As long as a person holds a click: GPUI listens for the release only once a frame has
/// drawn after the press.
const PRESS: Duration = Duration::from_millis(80);

/// Whether the test app opens without taking the person's keys, for checks run while they work.
pub fn stays_behind() -> bool {
    std::env::var_os("SIKEMUX_GPUI_DRIVE_BEHIND").is_some()
}

/// Listens for step files while the test bundle runs, and answers each with what it did.
pub fn listen(window: AnyWindowHandle, bench: Entity<Workbench>, cx: &mut App) {
    let Some(path) = std::env::var_os("SIKEMUX_GPUI_DRIVE") else {
        return;
    };
    let (runs, mut asked) = mpsc::unbounded_channel::<(String, mpsc::UnboundedSender<String>)>();
    std::thread::spawn(move || {
        let runtime = match tokio::runtime::Builder::new_current_thread()
            .enable_io()
            .build()
        {
            Ok(runtime) => runtime,
            Err(error) => return eprintln!("sikemux: the window driver could not start: {error}"),
        };
        if let Err(error) = runtime.block_on(serve(PathBuf::from(path), runs)) {
            eprintln!("sikemux: the window driver could not listen: {error}");
        }
    });
    cx.spawn(async move |cx| {
        while let Some((steps, said)) = asked.recv().await {
            for line in steps.lines().map(str::trim) {
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                let _ = said.send(match run(line, window, &bench, cx).await {
                    Ok(None) => format!("did: {line}\n"),
                    Ok(Some(answer)) => format!("did: {line} {answer}\n"),
                    Err(problem) => format!("{problem}: {line}\n"),
                });
                cx.background_executor().timer(SETTLE).await;
            }
            let _ = said.send("done\n".to_string());
        }
    })
    .detach();
}

/// Takes one step file at a time on the driver's socket, or its named pipe on Windows, and
/// writes back each line the window says about it.
async fn serve(
    path: PathBuf,
    runs: mpsc::UnboundedSender<(String, mpsc::UnboundedSender<String>)>,
) -> std::io::Result<()> {
    let _ = std::fs::remove_file(&path);
    let mut listener = local::Listener::bind(&path)?;
    loop {
        let (reading, mut writing) = tokio::io::split(listener.accept().await?);
        let mut lines = BufReader::new(reading).lines();
        let mut steps = Vec::new();
        while let Ok(Some(line)) = lines.next_line().await {
            if line.trim() == "end" {
                break;
            }
            steps.push(line);
        }
        let (said, mut saying) = mpsc::unbounded_channel();
        if runs.send((steps.join("\n"), said)).is_err() {
            return Ok(());
        }
        while let Some(line) = saying.recv().await {
            let _ = writing.write_all(line.as_bytes()).await;
        }
    }
}

async fn run(
    line: &str,
    window: AnyWindowHandle,
    bench: &Entity<Workbench>,
    cx: &mut AsyncApp,
) -> Result<Option<String>, &'static str> {
    if line == "state" {
        return window
            .update(cx, |_, window, cx| bench.read(cx).drive_state(window, cx))
            .map(|state| Some(state.to_string()))
            .map_err(|_| "the window is gone");
    }
    if line == "frames start" {
        FRAMES.with_borrow_mut(|frames| *frames = Some(vec![std::time::Instant::now()]));
        return send(window, cx, |window, _| window.on_next_frame(framed)).map(|()| None);
    }
    if line == "frames" {
        let frames = FRAMES
            .with_borrow_mut(Option::take)
            .ok_or("frames were not started")?;
        return Ok(Some(frame_times(&frames).to_string()));
    }
    if line == "register" {
        bench.read_with(cx, |bench, _| {
            let _ = bench.asks.send(crate::core::Ask::RegisterWindow);
        });
        return Ok(None);
    }
    acted(line, window, cx).await.map(|()| None)
}

async fn acted(line: &str, window: AnyWindowHandle, cx: &mut AsyncApp) -> Result<(), &'static str> {
    let (verb, rest) = line.split_once(' ').unwrap_or((line, ""));
    let words: Vec<&str> = rest.split_whitespace().collect();
    let number = |at: usize| words.get(at).and_then(|word| word.parse::<f32>().ok());
    let at = |from: usize| Some(point(px(number(from)?), px(number(from + 1)?)));
    match verb {
        "activate" => send(window, cx, |window, _| window.activate_window()),
        "resize" => {
            let to = at(0).ok_or("bad step")?;
            send(window, cx, |window, _| {
                window.resize(gpui_kit::size(to.x, to.y));
            })
        }
        "wait" => {
            let seconds = number(0).unwrap_or(1.);
            cx.background_executor()
                .timer(Duration::from_secs_f32(seconds))
                .await;
            Ok(())
        }
        "move" => {
            let position = at(0).ok_or("bad step")?;
            input(window, cx, moved(position, None))
        }
        "click" | "double" | "right" => {
            let position = at(0).ok_or("bad step")?;
            let button = if verb == "right" {
                MouseButton::Right
            } else {
                MouseButton::Left
            };
            input(window, cx, moved(position, None))?;
            let clicks = if verb == "double" { 2 } else { 1 };
            for count in 1..=clicks {
                input(window, cx, down(position, button, count))?;
                cx.background_executor().timer(PRESS).await;
                input(window, cx, up(position, button, count))?;
            }
            Ok(())
        }
        "drag" => {
            let (from, to) = (at(0).ok_or("bad step")?, at(2).ok_or("bad step")?);
            let steps = number(4).map_or(20, |steps| steps.max(1.) as usize);
            input(window, cx, moved(from, None))?;
            input(window, cx, down(from, MouseButton::Left, 1))?;
            for step in 1..=steps {
                let along = step as f32 / steps as f32;
                let position = from + (to - from) * along;
                input(window, cx, moved(position, Some(MouseButton::Left)))?;
                cx.background_executor().timer(FRAME).await;
            }
            input(window, cx, up(to, MouseButton::Left, 1))
        }
        "key" => {
            let os = cx.update(|cx| cx.platform_info().os);
            let keystroke = keystroke(rest, os).ok_or("bad step")?;
            send(window, cx, |window, cx| {
                window.dispatch_keystroke(keystroke, cx);
            })
        }
        "text" => {
            for character in rest.chars() {
                let typed = Keystroke {
                    modifiers: Modifiers::default(),
                    key: character.to_lowercase().to_string(),
                    key_char: Some(character.to_string()),
                };
                send(window, cx, |window, cx| {
                    window.dispatch_keystroke(typed, cx);
                })?;
                cx.background_executor().timer(FRAME).await;
            }
            Ok(())
        }
        "scroll" => {
            let position = at(0).ok_or("bad step")?;
            let delta = at(2).ok_or("bad step")?;
            let steps = number(4).map_or(10, |steps| steps.max(1.) as usize);
            let piece = delta / steps as f32;
            input(window, cx, moved(position, None))?;
            input(
                window,
                cx,
                wheel(position, Point::default(), TouchPhase::Started),
            )?;
            for _ in 0..steps {
                input(window, cx, wheel(position, piece, TouchPhase::Moved))?;
                cx.background_executor().timer(FRAME).await;
            }
            input(
                window,
                cx,
                wheel(position, Point::default(), TouchPhase::Ended),
            )?;
            if words.contains(&"momentum") {
                for fade in [0.9, 0.75, 0.6, 0.45, 0.3, 0.15] {
                    input(window, cx, wheel(position, piece * fade, TouchPhase::Moved))?;
                    cx.background_executor().timer(FRAME).await;
                }
            }
            Ok(())
        }
        _ => Err("unknown step"),
    }
}

/// `cmd+shift+p` as the keystroke GPUI reports, with the step files' key names. Shift with a
/// symbol or digit is the character it types, so `cmd+shift+[` is `cmd-{`.
fn keystroke(combo: &str, os: gpui_kit::OperatingSystem) -> Option<Keystroke> {
    let parts: Vec<&str> = combo.trim().split('+').collect();
    let (key, held) = parts.split_last()?;
    let key = match *key {
        "return" => "enter",
        "esc" => "escape",
        "delete" => "backspace",
        "forwarddelete" => "delete",
        key => key,
    };
    let held: Vec<&str> = held.iter().map(|part| part.trim()).collect();
    let spelled = held
        .iter()
        .copied()
        .chain([key])
        .collect::<Vec<_>>()
        .join("-");
    let mut pressed = Keystroke::parse_with_os(&spelled, os).ok()?;
    if let Some(typed) = crate::keymap::shifted(&pressed.key).filter(|_| pressed.modifiers.shift) {
        pressed.key = typed.to_owned();
        pressed.modifiers.shift = false;
    }
    Some(pressed)
}

fn moved(position: Point<Pixels>, pressed_button: Option<MouseButton>) -> PlatformInput {
    PlatformInput::MouseMove(MouseMoveEvent {
        position,
        pressed_button,
        modifiers: Modifiers::default(),
    })
}

fn down(position: Point<Pixels>, button: MouseButton, click_count: usize) -> PlatformInput {
    PlatformInput::MouseDown(MouseDownEvent {
        button,
        position,
        modifiers: Modifiers::default(),
        click_count,
        first_mouse: false,
    })
}

fn up(position: Point<Pixels>, button: MouseButton, click_count: usize) -> PlatformInput {
    PlatformInput::MouseUp(MouseUpEvent {
        button,
        position,
        modifiers: Modifiers::default(),
        click_count,
    })
}

fn wheel(position: Point<Pixels>, delta: Point<Pixels>, touch_phase: TouchPhase) -> PlatformInput {
    PlatformInput::Scroll(ScrollEvent {
        position,
        delta: ScrollDelta::Pixels(delta),
        modifiers: Modifiers::default(),
        touch_phase,
        source: ScrollSource::Pointer,
    })
}

fn input(
    window: AnyWindowHandle,
    cx: &mut AsyncApp,
    event: PlatformInput,
) -> Result<(), &'static str> {
    send(window, cx, |window, cx| {
        window.dispatch_event(event, cx);
    })
}

fn send(
    window: AnyWindowHandle,
    cx: &mut AsyncApp,
    act: impl FnOnce(&mut gpui_kit::Window, &mut App),
) -> Result<(), &'static str> {
    window
        .update(cx, |_, window, cx| act(window, cx))
        .map_err(|_| "the window is gone")
}

/// Notes when each frame came while frames are being timed, and asks for the next.
fn framed(window: &mut gpui_kit::Window, _: &mut App) {
    let timing = FRAMES.with_borrow_mut(|frames| {
        frames
            .as_mut()
            .map(|frames| frames.push(std::time::Instant::now()))
            .is_some()
    });
    if timing {
        window.on_next_frame(framed);
    }
}

/// The gaps between frames in milliseconds: how many, the middle, the slowest twentieth and
/// hundredth, the longest, how many passed 25 and 50 ms, and when each past 50 ms ended, in ms
/// from the start.
fn frame_times(frames: &[std::time::Instant]) -> Value {
    let pairs = || frames.iter().zip(frames.iter().skip(1));
    let long: Vec<[f64; 2]> = pairs()
        .filter_map(|(before, after)| {
            let gap = (*after - *before).as_secs_f64() * 1000.;
            let at = (*after - *frames.first()?).as_secs_f64() * 1000.;
            (gap > 50.).then_some([at.round(), gap.round()])
        })
        .collect();
    let mut gaps: Vec<f64> = pairs()
        .map(|(before, after)| (*after - *before).as_secs_f64() * 1000.)
        .collect();
    sikemux_base::sort::by(&mut gaps, f64::total_cmp);
    let at = |share: f64| {
        gaps.get(((gaps.len() as f64 * share) as usize).min(gaps.len().saturating_sub(1)))
            .copied()
            .unwrap_or(0.)
    };
    json!({
        "frames": gaps.len(),
        "p50": at(0.5),
        "p95": at(0.95),
        "p99": at(0.99),
        "max": gaps.last().copied().unwrap_or(0.),
        "over25": gaps.iter().filter(|gap| **gap > 25.).count(),
        "over50": gaps.iter().filter(|gap| **gap > 50.).count(),
        "long": long,
    })
}

thread_local! {
    static FRAMES: RefCell<Option<Vec<std::time::Instant>>> = const { RefCell::new(None) };
    static SPOTS: RefCell<BTreeMap<String, [f32; 4]>> = const { RefCell::new(BTreeMap::new()) };
}

/// An invisible mark over its parent that notes where the parent was last drawn, so a check
/// can click a control it cannot otherwise find.
pub fn spot(name: String) -> gpui_kit::AnyElement {
    use gpui_kit::{IntoElement, Styled};
    gpui_kit::canvas(
        move |bounds, window, _| {
            let shown = bounds.intersect(&window.content_mask().bounds);
            SPOTS.with(|spots| {
                let mut spots = spots.borrow_mut();
                if shown.size.width <= gpui_kit::px(0.) || shown.size.height <= gpui_kit::px(0.) {
                    spots.remove(&name);
                    return;
                }
                let frame = [
                    shown.left(),
                    shown.top(),
                    shown.size.width,
                    shown.size.height,
                ];
                spots.insert(name.clone(), frame.map(f32::from));
            });
        },
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0()
    .into_any_element()
}

/// Forgets the spots whose names start with `prefix`, for a view about to draw them again, so
/// one it no longer draws is not left where it last was.
pub fn forget_spots(prefix: &str) {
    SPOTS.with(|spots| {
        spots
            .borrow_mut()
            .retain(|name, _| !name.starts_with(prefix))
    });
}

/// Every spot's last frame, left, top, width and height, by name: the part of it not clipped
/// away, as where a click can land; one scrolled wholly out of view has none.
pub fn spots() -> serde_json::Value {
    SPOTS.with(|spots| serde_json::json!(*spots.borrow()))
}

/// Writes when something happened, in milliseconds since the epoch, to the test bundle's log,
/// so a real-window run can tell when a core answer reached each thread.
pub fn trace(what: std::fmt::Arguments) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_millis());
    eprintln!("sikemux trace {now} {what}");
}

impl Workbench {
    /// What each desk holds and where the keys are, for the test bundle's driver to check.
    pub fn drive_state(&self, window: &Window, cx: &App) -> Value {
        let desks = &self.desks.read(cx);
        let agents: std::collections::BTreeSet<&String> = (desks.strips.keys())
            .chain(desks.items.keys())
            .chain(desks.kinds.keys())
            .chain(desks.pages.keys().map(|(_, agent)| agent))
            .collect();
        let item = |item: &DeskItem| match item {
            DeskItem::File(path) => json!({ "file": path }),
            DeskItem::Terminal { session, title, .. } => {
                json!({ "terminal": title, "session": session })
            }
            DeskItem::Mod(id) => json!({ "mod": id }),
            DeskItem::TeamThread(id) => json!({ "teamThread": id }),
        };
        let desk = |agent: &String| {
            let page = desks.page(self.window_id, agent);
            let address = page.map(|page| page.address.read(cx));
            let floating = desks
                .floating
                .as_ref()
                .filter(|floating| floating.agent == *agent);
            let floating_focused = floating.is_some_and(|floating| {
                floating.input.read(cx).focus_handle(cx).is_focused(window)
            });
            let pages = desks.strips.get(agent).map(|strip| {
                (strip.tabs.iter())
                    .map(|tab| {
                        json!({
                            "title": tab.title,
                            "url": tab.url,
                            "active": tab.active,
                            "loading": tab.loading,
                            "back": tab.can_go_back,
                            "forward": tab.can_go_forward,
                        })
                    })
                    .collect::<Vec<_>>()
            });
            json!({
                "open": self.desk_open_anywhere(agent),
                "kind": match self.stored_desk_kind(agent, cx) {
                    DeskKind::Simulator => "simulator",
                    DeskKind::Calls => "calls",
                    DeskKind::Tasks => "tasks",
                    _ => "pages",
                },
                "pages": pages,
                "items": desks.items.get(agent).map(|items| items.iter().map(item).collect::<Vec<_>>()),
                "front": desks.front.get(agent).map(item),
                "pageFocused": page.is_some_and(|page| page.focus.is_focused(window)),
                "pageBounds": page.and_then(|page| page.surface.placed()).map(|frame| {
                    let bounds = frame.visible;
                    [bounds.left(), bounds.top(), bounds.size.width, bounds.size.height].map(f32::from)
                }),
                "addressFocused": floating_focused || address.is_some_and(|address| address.focus_handle(cx).is_focused(window)),
                "addressFloating": floating.is_some(),
                "address": address.map(|address| address.value().to_string()),
            })
        };
        let files = (self.editors.read(cx).open_files(cx).into_iter())
            .map(|(path, line, dirty)| json!({ "path": path, "line": line, "dirty": dirty }))
            .collect::<Vec<_>>();
        let size = window.viewport_size();
        json!({
            "window": [f32::from(size.width), f32::from(size.height)],
            "contexts": window.context_stack().iter().map(|context| format!("{context:?}")).collect::<Vec<_>>(),
            "desks": agents.into_iter().map(|agent| (agent.clone(), desk(agent))).collect::<serde_json::Map<_, _>>(),
            "files": files,
            "spots": crate::drive::spots(),
            "rail": match self.rails.page {
                sikemux_view::prefs::TabRailPage::Agents => "agents",
                sikemux_view::prefs::TabRailPage::Terminals => "terminals",
                sikemux_view::prefs::TabRailPage::Files => "files",
                sikemux_view::prefs::TabRailPage::Pages => "pages",
                sikemux_view::prefs::TabRailPage::Mods => "mods",
            },
            "railBounds": self.rails.frame.get(),
            "tree": self.files.drive_state(),
            "git": match &self.git.stream {
                Some(stream) => Some(stream.read(cx).drive_state(cx)),
                None => self.git.pane.as_ref().map(|git| git.read(cx).drive_state()),
            },
            "sky": crate::ui::grain::drive_state(window, cx),
            "voiceFrames": crate::voice::orb::frames_moved(),
        })
    }
}
