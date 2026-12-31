//! Films the app for posts, the way the launch reel was made: a scene moves a drawn cursor and a
//! camera over the real window, drawn offscreen a sixtieth of a second at a time, while a
//! throwaway core and a stand-in Claude answer it. `film/film.sh` builds what it needs and runs
//! it; scenes live in `film/scenes`.
//!   cargo run --example film -- <scene.film> --core <sikemux-host> --claude <sikemux-fake-claude>
//!     --work <folder> --out <clip.mp4, or a folder for stills> [--events <file.json>]
//!     [--wallpaper <png>] [--lockup <png>] [--height 1440] [--blur] [--draft]
//!     [--stills 1.5,4] [--grid]
//!
//! The window's native views, the desk's browser and the pages agents show, live in a stand-in
//! window offscreen, and each picture of the window has them laid over it where they sit.
//!
//! A scene is a step a line, `#` starting a comment; a step ending in `&` plays on while the
//! next ones start. A place is in window points: `x,y`, a box `x,y,w,h`, or the quoted label of
//! a control the window reports. Times are in seconds. In quoted text `\n` breaks the line.
//!   stage W H / window W H      the frame and the window in its middle, in points
//!   replies FILE                the stand-in agents' scripted replies (see sikemux-fake-claude)
//!   team FOLDER ORIGIN          wakes the core on the account FOLDER, beside the scene, recorded:
//!                               its orgs, what teammates share and its copies of their boards;
//!                               each project step without its own REMOTE gets ORIGIN
//!   project NAME FOLDER [REMOTE] copies FOLDER, beside the scene, into a new git project
//!   org-catalog FILE [SLUG=CHANGE]... has the team's org list the projects in FILE, beside the
//!                               scene, and the core sync with it. A CHANGE is archived, gone
//!                               or viewer; ORG=asks has the person ask to add a project and
//!                               ORG=decides has them answer the requests FILE lists
//!   signed-in                   signs the film's core in to a local accounts API, as the
//!                               person and host the world's sikemuxAccount names; a
//!                               scene with a host step and none of these signs in first
//!   signed-out                  signs Antigravity out; its sign-in in a terminal asks for a
//!                               code: 4821 signs it in, 0000 ends well but leaves it signed out
//!   worked-in "NAME" CHATS MINUTES
//!                               a repository Claude ran CHATS chats in before Sikemux came, the
//!                               last one MINUTES ago
//!   installer waits|fails       has the next agent's installer stay at its download, or stop
//!   account "NAME" USED DAYS [EMAIL "ADVERTISED"]
//!                               signs in one more Claude account called NAME with USED percent
//!                               of its week gone, ending in DAYS, as EMAIL and going by ADVERTISED
//!   antigravity-account "NAME" [EMAIL FILE]
//!                               signs in one more Antigravity account called NAME, as EMAIL with
//!                               the limits FILE gives as `agy -p /usage` prints them
//!   antigravity-is EMAIL FILE   has the first Antigravity account be EMAIL, with FILE's limits
//!   slow S                      has Antigravity take S seconds to start from here on
//!   claude-version V            has the stand-in Claude say it is release V, as an old one
//!   tailnet [signed-out|no-https|no-funnel|no-operator]
//!                               has Tailscale run beside the film's core, on the tailnet the
//!                               world names: signed out of it, with its HTTPS or public links
//!                               off, or on a Linux host that may not change what it serves; a
//!                               later step changes which
//!   pick CONFIG VALUE           picks VALUE for the last chat's CONFIG, such as its model
//!   host NAME                   signs in another host on the same account, a throwaway core
//!                               of its own holding a copy of the last project
//!   joins HOST "NAME" PLATFORM [left]  has a device of that name join HOST, or `here`, with a
//!                               ticket from the account, then has the person remove it there
//!   saved HOST "TITLE"          saves a Claude chat titled TITLE in the last project, on HOST
//!                               or `here`
//!   asleep HOST                 stops HOST answering, as a computer gone to sleep
//!   project-on HOST NAME REMOTE gives HOST a project NAME of its own, with REMOTE as its origin
//!   chat-on HOST "TITLE"        starts a chat titled TITLE on HOST, in its last project
//!   claude-on HOST              signs HOST's Claude in, so a worker asked for here starts there
//!   orgrole ROLE "ORG"          has the owner of ORG, an org the person is a member of, give
//!                               them ROLE there: admin or user
//!   orgplan active|lapsed "ORG" sets ORG's plan; hosts see it at the next orgrole
//!   orgkey HOST "ORG" PROVIDER  saves a key to PROVIDER in ORG's vault from HOST, or `here`
//!   chat NAME [AGENT [MODEL]]   opens a chat named NAME in the last project, first in its strip,
//!                               on AGENT (Claude unless named) and MODEL
//!   title "TEXT"                gives the last chat that title
//!   trigger "TITLE" SECONDS     sets the last chat a trigger that sends it TITLE every SECONDS
//!   say "TEXT" [FILE...]        sends the last chat TEXT, as the person, with no typing shown,
//!                               with FILEs under film/scenes attached
//!   pause ID                    pauses trigger ID as the person does
//!   auto SLOTS DOLLARS          turns Auto on in the last project, SLOTS at once, up to DOLLARS
//!   page ID FILE                keeps FILE as the page a scripted page_show call names by ID
//!   open FILE|terminal|git      opens FILE of the last project, a new terminal or Git in a tab
//!   core METHOD "JSON"          calls the core's METHOD with JSON, $project standing for the
//!                               last project's folder, $chat for the last chat and $checkout
//!                               for the checkout an earlier call answered, and $team for the
//!                               recorded team's server, as in $team/org_acme
//!   patch FILE                  applies FILE, a diff beside the scene, to the last project unstaged
//!   prefer KEY [VALUE]          sets a preference, VALUE as JSON or else as text, or puts
//!                               back the world's; $projects stands for the projects' folder
//!   settle S                    lets the core and the window catch up, unfilmed
//!   use-window N                goes on in the Nth window open, 1 being the first
//!   hold S                      gives the core S real seconds with the film's time stopped, so
//!                               an answer that takes a round trip lands between two frames
//!   record                      starts filming; the steps before it play unseen
//!   cursor P / move P [S]       puts the cursor at P, or glides it there
//!   click [P] / dclick [P] / rclick [P]    clicks, gliding to P first
//!   press / release / drag P [S]           holds the button, lets it go, or drags to P
//!   drop P FILE...              drops FILEs, as from Finder, at P
//!   js "SCRIPT"                 runs SCRIPT in every web page showing, as a hand on it would
//!   type "TEXT" [PER_SECOND]    types at a person's pace
//!   key NAME                    presses a key such as enter or cmd-k
//!   modifiers cmd|ctrl|none     holds those keys down alone, or lets them go
//!   zoom P SCALE [S] / zoom BOX [S] / zoom out [S]    moves the camera
//!   pinch FACTOR [S]            pinches at the cursor, above 1 to zoom in
//!   pan DX,DY [S] / scroll DY [S]          two-finger scrolls at the cursor
//!   shape arrow|hand|beam|auto  which pointer is drawn
//!   settings PAGE [SECTION]     opens settings at the page of that name, at its SECTION
//!   ask NAME AGENT TASK "TEXT"  the teammate NAME's agent AGENT asks the core about task TASK
//!                               of the shared project over the peer link, on a recorded team
//!   work-request NAME AGENT "TITLE" "DETAILS" ["FILES" [PAGE "PAGE TITLE"]]
//!                               the teammate NAME sends a work request over the peer link, from
//!                               their agent AGENT or `-` for none, naming the comma-separated
//!                               FILES and carrying the page PAGE, beside the scene
//!   chat-share NAME "TITLE" PAGE ["NOTE"]
//!                               the teammate NAME sends a copy of a chat of theirs over the peer
//!                               link, written out as the page PAGE beside the scene
//!   work-status NAME STAGE TASK "TITLE" ["NOTE"]
//!                               NAME reports the request TITLE the person sent them as research,
//!                               build, declined or done, as their task TASK or `-` for none
//!   wait S / mark KIND / still NAME / end [HOLD]
//!   snap NAME [1x]              saves the window alone as drawn, without the stage or cursor;
//!                               1x also saves NAME-1x, as a display that is not Retina shows it
//!   opens NAME KEY S            presses KEY to open a chat and watches its composer for S real
//!                               seconds: says when it is first drawn and saves each look it has
//!                               as NAME and the milliseconds it took, failing if its placeholder,
//!                               trust mode or model changes
//!   toast "TEXT"                shows a toast saying TEXT, as a finished download does
//!   voice dictate "WORDS" / voice cleaning / voice off
//!                               dictation into the composer with the keyboard, else the chat in
//!                               front, as the mic hears WORDS, then as they are cleaned up, then
//!                               done
//!   voice call STATE ["STATUS"] a live call with the chat in front that is listening, thinking
//!                               (doing STATUS), speaking, barge or muted; minimized, open or end;
//!                               or `says WHO "NOW" ["BEFORE"]` for its captions
//!   calls FILE                  puts the calls FILE lists, as the core's view writes them, to
//!                               the person: each asked by the agent of its asker's name, in the
//!                               project of its project's name, raised its raisedAt ms ago
//!   shared PROJECT ORG          shows a project as shared with an org of the scene's servers
//!   servers FILE                shows the servers FILE lists, as the core lists them, in place of
//!                               the core's own; an org's logo is a PNG beside the scene, and
//!                               $team/ before an org's id makes it the recorded team's
//!   server-card CARD FILE       opens the add-server card on what FILE says a server answered:
//!                               found, trust or waiting; no browser opens
//!   limits FILE                 shows the accounts FILE lists, with their plan limits and resets,
//!                               in place of the core's own

mod director;
#[cfg(feature = "drive")]
mod limits;
mod linked;
#[cfg(target_os = "macos")]
mod native;
mod scene;
mod tailnet;
mod teammates;
mod world;

use director::*;
use linked::*;
use scene::*;
use sikemux_process::command::{Child, ChildStdin, Stdio};
use sikemux_wire::protocol::ask;
use std::cell::RefCell;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};
use teammates::Teammates;
use world::*;

use anyhow::{anyhow, bail, Context as _};
use film_frame::{Compositor, Picture, Pointer, Setup, Shape, View};
use gpui::{
    point, px, size, AnyWindowHandle, AppContext, Bounds, ElementId, ExternalPaths, FileDropEvent,
    HeadlessAppContext, Keystroke, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, PinchEvent, PlatformInput, Role, ScrollDelta, ScrollEvent, ScrollSource,
    SharedString, Styled as _, TouchPhase,
};
use serde_json::{json, Value};
use sikemux_client::client::CoreClient;
use sikemux_gpui::{core, icons, theme, workbench};

const FPS: f64 = 60.;
/// The model the stand-in Claude and the seeded year of activity say did the work.
const SEEDED_MODEL: &str = "claude-opus-4-5";

struct Args {
    scene: PathBuf,
    scenes_dir: Option<PathBuf>,
    core: PathBuf,
    claude: PathBuf,
    work: PathBuf,
    out: PathBuf,
    events: Option<PathBuf>,
    wallpaper: Option<PathBuf>,
    lockup: Option<PathBuf>,
    height: u32,
    blur: bool,
    draft: bool,
    stills: Option<Vec<f64>>,
    grid: bool,
    world: Value,
}

fn args() -> anyhow::Result<Args> {
    let all: Vec<String> = std::env::args().skip(1).collect();
    let option = |name: &str| {
        all.iter()
            .position(|arg| arg == name)
            .and_then(|at| all.get(at + 1).cloned())
    };
    let flag = |name: &str| all.iter().any(|arg| arg == name);
    let path = |name: &str| {
        option(name)
            .map(PathBuf::from)
            .ok_or_else(|| anyhow!("{name} is needed"))
    };
    let draft = flag("--draft");
    Ok(Args {
        scene: all
            .first()
            .map(PathBuf::from)
            .ok_or_else(|| anyhow!("which scene?"))?,
        scenes_dir: option("--scenes-dir").map(PathBuf::from).or_else(|| {
            let default = PathBuf::from("film/scenes");
            default.is_dir().then_some(default)
        }),
        core: path("--core")?,
        claude: path("--claude")?,
        work: path("--work")?,
        out: path("--out")?,
        events: option("--events").map(PathBuf::from),
        wallpaper: option("--wallpaper").map(PathBuf::from),
        lockup: option("--lockup").map(PathBuf::from),
        height: option("--height")
            .and_then(|height| height.parse().ok())
            .unwrap_or(if draft { 1080 } else { 1440 }),
        blur: flag("--blur"),
        draft,
        stills: option("--stills").map(|list| {
            list.split(',')
                .filter_map(|seconds| seconds.trim().parse().ok())
                .collect()
        }),
        grid: flag("--grid"),
        world: match option("--world") {
            Some(path) => serde_json::from_str(&std::fs::read_to_string(&path)?)
                .with_context(|| format!("reading {path}"))?,
            None => Value::Null,
        },
    })
}

fn main() -> anyhow::Result<()> {
    let args = args()?;
    let scene_text = std::fs::read_to_string(&args.scene)
        .with_context(|| format!("reading {}", args.scene.display()))?;
    let steps = read_scene(&scene_text)?;
    let header = |verb: &str| steps.iter().find(|step| step.verb == verb);
    let pair = |verb: &str, fallback: (f32, f32)| {
        header(verb)
            .and_then(|step| Some((step.number(0)?, step.number(1)?)))
            .unwrap_or(fallback)
    };
    let stage = pair("stage", (1760., 990.));
    let window_size = pair("window", (1520., 900.));
    let scene_dir = args
        .scene
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
    let replies = header("replies")
        .map(|step| {
            step.text(0)
                .map(|file| resolve_scene_path(&scene_dir, args.scenes_dir.as_deref(), file))
        })
        .transpose()?;
    let team = header("team")
        .map(|step| -> anyhow::Result<_> {
            Ok((
                resolve_scene_path(&scene_dir, args.scenes_dir.as_deref(), step.text(0)?),
                step.text(1)?.to_owned(),
            ))
        })
        .transpose()?;
    std::fs::create_dir_all(&args.work)?;
    if let Some(step) = header("claude-version") {
        let claude = args.work.join("home/.claude");
        std::fs::create_dir_all(&claude)?;
        std::fs::write(claude.join("fake-version"), step.text(0)?)?;
    }
    if let Some(step) = header("tailnet") {
        let machines =
            (args.world.get("tailnet")).ok_or_else(|| anyhow!("the world names no tailnet"))?;
        tailnet::serve(&args.work.join("home"), machines, step)?;
    }
    let clock = args.work.join("clock");
    std::fs::write(&clock, "0")?;
    let asks = (steps.iter()).any(|step| {
        matches!(
            step.verb.as_str(),
            "ask" | "chat-share" | "work-request" | "work-status" | "a2a" | "trust"
        )
    });
    let account = (steps.iter())
        .any(|step| matches!(step.verb.as_str(), "signed-in" | "host"))
        .then(|| {
            let account = (args.world.get("sikemuxAccount"))
                .ok_or_else(|| anyhow!("the world names no sikemuxAccount"))?;
            Account::start(&args.work, account)
        })
        .transpose()?;
    let mut world = World::start(&args, replies, team, asks, &clock, account, &steps)?;
    if let Some(origin) = header("origin") {
        world.origin = Some(origin.text(0)?.to_owned());
    }

    let bench = Rc::new(RefCell::new(None));
    let kept = bench.clone();
    let mut cx = HeadlessAppContext::with_platform(
        gpui_platform::bench_text_system(),
        Arc::new(icons::Icons),
        gpui_platform::current_headless_renderer,
    );
    #[cfg(target_os = "macos")]
    let stand_in = native::StandIn::open(window_size);
    let link = core::start(core::Home::at(world.socket.clone()));
    let window = cx.update(|cx| {
        gpui_kit::init(cx);
        theme::install(cx);
        cx.set_reduce_motion(false);
        cx.open_window(
            gpui::WindowOptions {
                window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds {
                    origin: point(px(0.), px(0.)),
                    size: size(px(window_size.0), px(window_size.1)),
                })),
                focus: false,
                show: false,
                ..Default::default()
            },
            |window, cx| {
                let view = cx.new(|cx| workbench::Workbench::new(link, window, cx));
                *kept.borrow_mut() = Some(view.clone());
                // Clear over the window's ground, as the app's own windows are.
                cx.new(|cx| {
                    gpui_kit::base::Root::new(view, window, cx).bg(gpui_kit::transparent_black())
                })
            },
        )
    })?;
    // A GIF plays only in the window in front, as on the Mac.
    cx.update_window(window.into(), |_, window, _| window.activate_window())?;
    if let Some(bench) = bench.borrow().clone() {
        cx.update(|cx| {
            let _ = bench.read(cx).asks.send(core::Ask::RegisterWindow);
        });
    }
    cx.update_window(window.into(), |_, window, cx| window.draw(cx).clear(cx))?;
    let density = cx.capture_screenshot(window.into())?.width() as f32 / window_size.0;

    let output_height = args.height;
    let output_width = ((output_height as f32 * stage.0 / stage.1 / 2.).round() * 2.) as u32;
    let compositor = Compositor::new(Setup {
        stage,
        window: window_size,
        density,
        output: (output_width, output_height),
        wallpaper: args.wallpaper.as_deref(),
        lockup: args.lockup.as_deref(),
    });
    let origin = compositor.window_origin();
    let (sink, stills) = match &args.stills {
        Some(times) => {
            std::fs::create_dir_all(&args.out)?;
            let frames = times
                .iter()
                .map(|seconds| (seconds * FPS).round() as u64)
                .collect();
            (Sink::Stills { frames }, args.out.clone())
        }
        None => {
            let partial = args.out.with_extension("partial.mp4");
            let mut ffmpeg = sikemux_process::user_environment::command("ffmpeg")
                .args([
                    "-y",
                    "-loglevel",
                    "error",
                    "-f",
                    "rawvideo",
                    "-pix_fmt",
                    "rgba",
                ])
                .args(["-s", &format!("{output_width}x{output_height}")])
                .args(["-framerate", &FPS.to_string(), "-i", "-"])
                .args([
                    "-c:v",
                    "libx264",
                    "-preset",
                    if args.draft { "veryfast" } else { "slow" },
                ])
                .args([
                    "-crf",
                    if args.draft { "23" } else { "14" },
                    "-pix_fmt",
                    "yuv420p",
                ])
                .args(["-profile:v", "high", "-movflags", "+faststart"])
                .arg(&partial)
                .stdin(Stdio::piped())
                .spawn()
                .context("starting ffmpeg")?;
            let input = ffmpeg.stdin.take();
            let folder = args
                .out
                .parent()
                .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
            (
                Sink::Video {
                    ffmpeg,
                    input,
                    partial,
                    out: args.out.clone(),
                },
                folder,
            )
        }
    };
    let mut director = Director {
        cx,
        window: window.into(),
        stage,
        origin,
        pictures_a_frame: if args.blur { 2 } else { 1 },
        ticks: 0,
        waited_ms: 0.,
        clock,
        recording: false,
        recorded: 0,
        pointer: Pointer {
            x: window_size.0 * 0.75,
            y: window_size.1 * 0.8,
            press: 0.,
            opacity: 1.,
            shape: Shape::Arrow,
        },
        held: false,
        sent: None,
        forced: None,
        view: View {
            x: 0.,
            y: 0.,
            width: stage.0,
        },
        end: 0.,
        tweens: Vec::new(),
        next_id: 0,
        lens: None,
        bench: bench.borrow().clone(),
        #[cfg(target_os = "macos")]
        stand_in,
        calls: Vec::new(),
        servers: Vec::new(),
        team_server: world.team_server()?,
        logos: Vec::new(),
        shares: Vec::new(),
        published: Vec::new(),
        #[cfg(feature = "drive")]
        limits: None,
        scenes: (scene_dir, args.scenes_dir.clone()),
        update: None,
        least: None,
        signed_in: (world.account.is_none())
            .then(|| args.world.pointer("/signedIn/name"))
            .flatten()
            .and_then(Value::as_str)
            .map(|name| sikemux_view::device::AccountInfo {
                name: Some(name.into()),
                email: args
                    .world
                    .pointer("/signedIn/email")
                    .and_then(Value::as_str)
                    .map(Into::into),
                picture_hash: None,
                staff: false,
                flags: Vec::new(),
                features: None,
                orgs: Vec::new(),
                last_fold_id: None,
                pending_approval: false,
                pending_approval_reason: None,
            }),
        compositor,
        output: (output_width, output_height),
        sink,
        still: None,
        snap: None,
        stills,
        grid: args.grid,
        events: Vec::new(),
        seed: 7,
        moments: 0,
        began: Instant::now(),
        spent: [Duration::ZERO; 4],
    };
    let mut played = Ok(());
    for step in &steps {
        let taken = match world.take(step) {
            Ok(taken) => taken,
            Err(error) => {
                played = Err(error.context(format!("line {}", step.line)));
                break;
            }
        };
        if taken {
            continue;
        }
        let ran = match step.verb.as_str() {
            "moment" => step
                .text(0)
                .and_then(|name| world.chat_named(name))
                .and_then(|agent| {
                    director.moment(agent, step.text(1).is_ok_and(|size| size == "show"))
                }),
            _ => director.run(step),
        };
        if let Err(error) = ran {
            played = Err(error);
            break;
        }
    }
    while director.recording && !director.tweens.is_empty() && played.is_ok() {
        played = director.frame();
    }
    drop(world);
    let played = match played {
        Err(error) if error.is::<Finished>() => Ok(()),
        other => other,
    };
    if let Sink::Video {
        mut ffmpeg,
        input,
        partial,
        out,
    } = std::mem::replace(&mut director.sink, Sink::Stills { frames: Vec::new() })
    {
        drop(input);
        let encoded = ffmpeg.wait()?;
        if played.is_ok() && encoded.success() {
            std::fs::rename(&partial, &out)?;
            println!(
                "film: wrote {} ({:.1} s)",
                out.display(),
                director.recorded as f64 / FPS
            );
        } else {
            let _ = std::fs::remove_file(&partial);
        }
    }
    if let Some(events) = &args.events {
        std::fs::write(
            events,
            serde_json::to_string_pretty(&json!({
                "fps": FPS,
                "seconds": director.recorded as f64 / FPS,
                "events": director.events,
            }))?,
        )?;
    }
    played
}

fn resolve_scene_path(scene_dir: &Path, fallback_dir: Option<&Path>, rel: &str) -> PathBuf {
    let rel = Path::new(rel);
    if rel.is_absolute() {
        return rel.to_path_buf();
    }
    let local = scene_dir.join(rel);
    if local.exists() {
        return local;
    }
    if let Some(fallback) = fallback_dir {
        let shared = fallback.join(rel);
        if shared.exists() {
            return shared;
        }
    }
    local
}

#[cfg(test)]
mod tests {
    use super::resolve_scene_path;

    #[test]
    fn resolve_scene_path_prefers_local_and_falls_back_to_scenes_dir() {
        let root =
            std::env::temp_dir().join(format!("sikemux-film-resolve-{}", std::process::id()));
        let scratch = root.join("scratch");
        let shared = root.join("film-scenes");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(scratch.join("local-only")).unwrap();
        std::fs::create_dir_all(scratch.join("both")).unwrap();
        std::fs::create_dir_all(shared.join("both")).unwrap();
        std::fs::create_dir_all(shared.join("line-shop")).unwrap();

        assert_eq!(
            resolve_scene_path(&scratch, Some(&shared), "local-only"),
            scratch.join("local-only")
        );
        assert_eq!(
            resolve_scene_path(&scratch, Some(&shared), "both"),
            scratch.join("both")
        );
        assert_eq!(
            resolve_scene_path(&scratch, Some(&shared), "line-shop"),
            shared.join("line-shop")
        );
        assert_eq!(
            resolve_scene_path(&scratch, Some(&shared), "missing"),
            scratch.join("missing")
        );
        assert_eq!(
            resolve_scene_path(&scratch, Some(&shared), "/abs/fixture"),
            std::path::PathBuf::from("/abs/fixture")
        );

        let _ = std::fs::remove_dir_all(&root);
    }
}
