//! What the agents may use on this Mac: dictation, the island over the notch,
//! and the phone simulators.

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::Disableable;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, AnyElement, App, Context, Div, Entity, InteractiveElement, ParentElement, SharedString,
    Styled, Window,
};
use serde_json::Value;
use sikemux_simulator::SimStatus;
use sikemux_view::notch::NotchSettings;
use sikemux_view::notch::{NotchDisplays, NotchFullScreen, NotchOpenWith, NotchPeeks};
use sikemux_view::prefs::PreferenceChange;
use std::cell::Cell;
use std::path::Path;
use std::time::{Duration, Instant};

use crate::icons::Icon;
use crate::settings::index::Page::{Developer, General};
use crate::settings::index::Sub::Notch;
use crate::settings::index::{row, section, within, Entry};
use crate::settings::rows::{self, Choice};
use crate::theme::SPACE_4;
use crate::ui::{self, Clicks, Tone};
use crate::voice::Phase;
use crate::workbench::Workbench;

/// What a search finds of the island, dictation and the simulators, wherever they now live.
pub(in crate::settings) const ENTRIES: &[Entry] = &[
    row(General, "Basics", "Hold right ⌥ to dictate", "dictate with right option voice dictation microphone speech push to talk hold speech model parakeet download neural engine"),
    row(General, "Notifications", "Play a sound", "sound when an agent needs you notch sound alert"),
    row(General, "Notifications", "Notch island", "notch dynamic island menu bar overlay agents running"),
    within(Notch, section(General, "Island", "notch dynamic island")),
    within(Notch, row(General, "Island", "Show the island", "notch dynamic island enable disable")),
    within(Notch, row(General, "Island", "Peek open when", "peek when finished needs you notch")),
    within(Notch, row(General, "Island", "Answer permissions there", "answer permissions in the notch allow deny permission")),
    within(Notch, section(General, "Advanced", "notch display opening full screen trackpad")),
    within(Notch, row(General, "Advanced", "Show on", "notch display monitor external screen")),
    within(Notch, row(General, "Advanced", "Open by", "open with notch hover click")),
    within(Notch, row(General, "Advanced", "In full-screen apps", "notch fullscreen hide")),
    within(Notch, row(General, "Advanced", "Trackpad feedback", "haptic feedback haptics trackpad force touch tick vibration swipe")),
    within(Notch, row(General, "Advanced", "Step aside for Sikemux Dev", "notch dev build development")),
    section(Developer, "Phones and simulators", "ios simulator android emulator iphone ipad xcode devicehub phone mobile avd pixel sdk adb"),
    row(Developer, "Phones and simulators", "Let agents drive simulators and Android devices", "iphone android tap swipe app test mobile simulator"),
    row(Developer, "Phones and simulators", "Show the device's frame", "bezel frame buttons"),
    row(Developer, "iPhone and iPad", "iPhone and iPad", "phones and simulators ios simulator xcode runtime idb helper"),
    row(Developer, "Android", "Android", "phones and simulators android emulator sdk avd adb"),
    row(Developer, "iPhone and iPad", "Xcode", "phones and simulators xcode-select developer tools"),
    row(Developer, "iPhone and iPad", "iOS runtimes", "phones and simulators ios version runtime"),
    row(Developer, "iPhone and iPad", "Simulator helper", "phones and simulators download idb"),
    row(Developer, "Android", "Android SDK", "phones and simulators emulator sdk android_home set up install download"),
    row(Developer, "Android", "Virtual devices", "phones and simulators emulator avd pixel"),
];

pub struct Fields {
    /// Whether Phones and simulators shows what iPhone and iPad, and Android, run with.
    ios_open: Cell<bool>,
    android_open: Cell<bool>,
    /// Whether a Sikemux Dev island runs, and when that was last looked at.
    dev_island: Cell<Option<(Instant, bool)>>,
    displays: Choice,
    full_screen: Choice,
    peeks: Choice,
    /// Whether the simulator can run here, once asked.
    sim_status: Option<SimStatus>,
    /// Xcode, its iOS runtimes and the helper, once read; none when they could not be.
    sim_setup: Option<Option<Value>>,
    /// The Android SDK, its emulator and virtual devices, once read.
    android: Option<Value>,
}

/// Asks whether the simulator can run here and, when it can, what it would run with.
pub fn read_simulator(bench: &Workbench, cx: &mut Context<Workbench>) {
    let android = bench.sims.read(cx).android_info();
    cx.spawn(async move |bench, cx| {
        let android = android.await;
        let _ = bench.update(cx, |bench, cx| {
            super::change_fields(bench, cx, |fields, _| fields.device.android = android);
        });
    })
    .detach();
    let status = bench.sims.read(cx).status();
    cx.spawn(async move |bench, cx| {
        let status = status.await;
        let usable = status.as_ref().is_some_and(SimStatus::usable);
        let setup = match usable {
            true => bench
                .update(cx, |bench, cx| bench.sims.read(cx).setup())
                .ok(),
            false => None,
        };
        let setup = match setup {
            Some(setup) => Some(setup.await),
            None => None,
        };
        let _ = bench.update(cx, |bench, cx| {
            super::change_fields(bench, cx, |fields, _| {
                fields.device.sim_status = status;
                fields.device.sim_setup = setup;
            });
        });
    })
    .detach();
}

fn xcode(path: Option<&str>) -> String {
    match path {
        None => t!("No Xcode is selected. Install Xcode, or choose one with xcode-select.").into(),
        Some(path) if path.contains("CommandLineTools") => t!("Only the Command Line Tools are selected, and simulators need Xcode. Install Xcode, or choose it with xcode-select.").into(),
        Some(path) => path.to_owned(),
    }
}

/// Changes one of the island's settings, keeping the rest.
fn set_notch(bench: &Workbench, edit: impl FnOnce(&mut NotchSettings)) {
    let mut notch = bench.preferences().notch.clone();
    edit(&mut notch);
    crate::settings::set(bench, PreferenceChange::Notch(notch));
}

/// How long a look at whether Sikemux Dev runs holds.
const DEV_ISLAND_FRESH: Duration = Duration::from_secs(2);

impl Fields {
    fn dev_island_runs(&self) -> bool {
        if let Some((at, runs)) = self.dev_island.get() {
            if at.elapsed() < DEV_ISLAND_FRESH {
                return runs;
            }
        }
        let runs = dev_island_holds_lock();
        self.dev_island.set(Some((Instant::now(), runs)));
        runs
    }

    pub fn new(bench: &Workbench, window: &mut Window, cx: &mut Context<Workbench>) -> Self {
        let notch = bench.preferences().notch.clone();
        let choice = |labels: Vec<&'static str>,
                      chosen: usize,
                      pick: fn(&mut NotchSettings, usize),
                      window: &mut Window,
                      cx: &mut Context<Workbench>| {
            Choice::new(
                labels,
                chosen,
                move |bench, at, _| set_notch(bench, |notch| pick(notch, at)),
                window,
                cx,
            )
        };
        Self {
            ios_open: Cell::new(false),
            android_open: Cell::new(false),
            dev_island: Cell::new(Some((Instant::now(), dev_island_holds_lock()))),
            sim_status: None,
            sim_setup: None,
            android: None,
            displays: choice(
                vec![
                    t!("Every display"),
                    t!("Built-in display only"),
                    t!("The display under the pointer"),
                ],
                match notch.displays {
                    NotchDisplays::All => 0,
                    NotchDisplays::BuiltIn => 1,
                    NotchDisplays::Pointer => 2,
                },
                |notch, at| {
                    if let Some(&displays) = [
                        NotchDisplays::All,
                        NotchDisplays::BuiltIn,
                        NotchDisplays::Pointer,
                    ]
                    .get(at)
                    {
                        notch.displays = displays;
                    }
                },
                window,
                cx,
            ),
            full_screen: choice(
                vec![
                    t!("Hide unless an agent needs you"),
                    t!("Always show"),
                    t!("Always hide"),
                ],
                match notch.full_screen {
                    NotchFullScreen::NeedsYou => 0,
                    NotchFullScreen::Always => 1,
                    NotchFullScreen::Never => 2,
                },
                |notch, at| {
                    if let Some(&full_screen) = [
                        NotchFullScreen::NeedsYou,
                        NotchFullScreen::Always,
                        NotchFullScreen::Never,
                    ]
                    .get(at)
                    {
                        notch.full_screen = full_screen;
                    }
                },
                window,
                cx,
            ),
            peeks: choice(
                vec![
                    t!("An agent needs you or finishes"),
                    t!("An agent needs you"),
                    t!("Never"),
                ],
                match notch.peeks {
                    NotchPeeks::All => 0,
                    NotchPeeks::NeedsYou => 1,
                    NotchPeeks::Never => 2,
                },
                |notch, at| {
                    if let Some(&peeks) =
                        [NotchPeeks::All, NotchPeeks::NeedsYou, NotchPeeks::Never].get(at)
                    {
                        notch.peeks = peeks;
                    }
                },
                window,
                cx,
            ),
        }
    }
}

/// Whether a Sikemux Dev build's island runs, so this one's can step aside for it. A dev build
/// never offers to step aside for itself.
pub(in crate::settings) fn dev_island_runs(bench: &Workbench, cx: &App) -> bool {
    match super::fields(bench, cx) {
        Some(fields) => fields.device.dev_island_runs(),
        None => dev_island_holds_lock(),
    }
}

/// Whether the dev island holds its lock in the core's state folder, as the core and the
/// island itself tell.
#[cfg(unix)]
fn dev_island_holds_lock() -> bool {
    use std::os::fd::AsRawFd;
    if cfg!(debug_assertions) {
        return false;
    }
    let Some(socket) = sikemux_corekit::default_socket_path() else {
        return false;
    };
    let folder = socket
        .parent()
        .map_or_else(std::env::temp_dir, Path::to_path_buf);
    let Ok(file) = std::fs::File::open(folder.join("notch.dev.lock")) else {
        return false;
    };
    // SAFETY: flock only reads the descriptor of a file this function owns.
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_SH | libc::LOCK_NB) } == 0 {
        // SAFETY: as above; releases the lock just taken.
        unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_UN) };
        return false;
    }
    std::io::Error::last_os_error().raw_os_error() == Some(libc::EWOULDBLOCK)
}

#[cfg(not(unix))]
fn dev_island_holds_lock() -> bool {
    false
}

/// A switch for one of the island's settings, off while the island is.
fn notch_switch(
    id: &'static str,
    set: fn(&mut NotchSettings, bool),
    on: bool,
    enabled: bool,
    this: &Entity<Workbench>,
) -> Switch {
    let this = this.clone();
    Switch::new(id).checked(on).disabled(!enabled).on_change(
        move |on: &bool, _: &mut Window, cx: &mut App| {
            let on = *on;
            this.update(cx, |bench, _| set_notch(bench, |notch| set(notch, on)))
        },
    )
}

/// What the simulator would run with, or why it cannot run here.
fn simulator_rows(fields: &Fields, cx: &App) -> Vec<Div> {
    let unavailable = fields.sim_status.as_ref().and_then(|status| {
        (!status.usable()).then(|| {
            status
                .reason
                .clone()
                .unwrap_or_else(|| t!("The iOS Simulator is not available here.").to_owned())
        })
    });
    let read = |describe: &dyn Fn(&Value) -> String| match &fields.sim_setup {
        None => t!("Checking…").to_owned(),
        Some(None) => t!("Could not read the developer tools.").to_owned(),
        Some(Some(setup)) => describe(setup),
    };
    let about = |text: String| -> Option<SharedString> { Some(text.into()) };
    let mut found = vec![rows::row_with(
        None,
        t!("Xcode"),
        about(
            unavailable
                .clone()
                .unwrap_or_else(|| read(&|setup| xcode(setup["xcode"].as_str()))),
        ),
        div(),
        cx,
    )];
    if unavailable.is_none() {
        found.push(rows::row_with(
            None,
            t!("iOS runtimes"),
            about(read(&|setup| {
                let runtimes: Vec<&str> = setup["runtimes"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect();
                match runtimes.is_empty() {
                    true => t!("None installed. Add one in Xcode's Components settings.").into(),
                    false => runtimes.join(", "),
                }
            })),
            div(),
            cx,
        ));
        found.push(rows::row_with(
            None,
            t!("Simulator helper"),
            about(read(&|setup| {
                t!(
                    "The helper that drives simulators is {helper}.",
                    helper = setup["helper"].as_str().unwrap_or_default()
                )
            })),
            div(),
            cx,
        ));
    }
    found
}

/// The Android SDK in use and its devices, or the setup that would bring them.
fn android_rows(
    bench: &Workbench,
    fields: &Fields,
    this: &Entity<Workbench>,
    cx: &App,
) -> Vec<Div> {
    let about = |text: String| -> Option<SharedString> { Some(text.into()) };
    if let Some((step, fraction)) = bench.sims.read(cx).android_setup() {
        let percent = (fraction * 100.).round();
        return vec![rows::row_with(
            None,
            t!("Android SDK"),
            about(t!(
                "Setting up… {percent}% · {step}",
                percent = percent,
                step = step
            )),
            div(),
            cx,
        )];
    }
    let Some(android) = &fields.android else {
        return vec![rows::row_with(
            None,
            t!("Android SDK"),
            about(t!("Checking…").into()),
            div(),
            cx,
        )];
    };
    let offer = android["offer"] == true;
    let set_up = offer.then(|| {
        let this = this.clone();
        Button::new("android-set-up")
            .primary()
            .compact()
            .label(t!("Set up"))
            .on_click(move |_, _, cx| {
                this.update(cx, |bench, cx| {
                    bench
                        .sims
                        .update(cx, |sims, cx| sims.set_up_android(None, cx))
                })
            })
    });
    let sdk = match android["sdk"].as_str() {
        Some(path) => crate::ui::path::tilde(path, crate::ui::path::this_home().as_deref()),
        None => t!("Not found. Sikemux can set up its own, with no Android Studio or Java.").into(),
    };
    let mut found = vec![rows::row_with(
        None,
        t!("Android SDK"),
        about(sdk),
        div().children(set_up),
        cx,
    )];
    if let Some(version) = android["emulator"].as_str() {
        found.push(rows::row_with(
            None,
            t!("Emulator"),
            about(version.to_owned()),
            div(),
            cx,
        ));
    }
    let devices: Vec<&str> = android["devices"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    if !devices.is_empty() {
        found.push(rows::row_with(
            None,
            t!("Virtual devices"),
            about(devices.join(" · ")),
            div(),
            cx,
        ));
    }
    found
}

/// The row that turns dictation on, saying how its speech model is coming along.
pub fn dictation(bench: &Workbench, this: &Entity<Workbench>, cx: &App) -> Div {
    let dictating = bench.preferences().voice_dictation;
    let (phase, downloading, reason) = {
        let voice = bench.voice.read(cx);
        (voice.phase(), voice.downloading(), voice.reason().cloned())
    };
    let model: SharedString = match (dictating, phase, downloading, reason) {
        (_, Phase::Unsupported, _, reason) => {
            reason.unwrap_or_else(|| t!("Not available on this host.").into())
        }
        (_, _, _, Some(reason)) => reason,
        (false, _, _, _) => t!("Let go to type what you said. Speech never leaves this host. Parakeet by NVIDIA, about 600 MB, downloads when you turn it on.").into(),
        (true, Phase::Preparing, Some(fraction), _) => {
            t!("Downloading… {percent}%", percent = (fraction * 100.).round()).into()
        }
        (true, Phase::Preparing, None, _) => {
            t!("Preparing for the Neural Engine. The first time takes about half a minute.").into()
        }
        (true, Phase::Off, _, _) => t!("Not loaded.").into(),
        (true, _, _, _) => t!("Let go to type what you said. Speech never leaves this host.").into(),
    };
    rows::row_with(
        None,
        t!("Hold right ⌥ to dictate"),
        Some(model),
        rows::switch(
            "voice-dictation",
            PreferenceChange::VoiceDictation,
            dictating,
            this,
        )
        .disabled(phase == Phase::Unsupported),
        cx,
    )
}

/// The row that opens the notch island's own view, saying whether it shows.
pub fn notch_nav(bench: &Workbench, this: &Entity<Workbench>, cx: &App) -> AnyElement {
    let on = bench.preferences().notch.enabled;
    rows::nav(
        t!("Notch island"),
        None,
        Some(if on { t!("On") } else { t!("Off") }.into()),
        crate::settings::Sub::Notch,
        this,
        cx,
    )
}

/// The notch island's sound, a row of Notifications.
pub fn notch_sound(bench: &Workbench, this: &Entity<Workbench>, cx: &App) -> Div {
    let notch = &bench.preferences().notch;
    rows::row(
        t!("Play a sound"),
        None,
        notch_switch(
            "notch-sound",
            |notch, on| notch.sound = on,
            notch.sound,
            notch.enabled,
            this,
        ),
        cx,
    )
}

/// The notch island's own view: whether it shows and when it opens, then the rest folded.
pub fn notch(
    bench: &Workbench,
    fields: &Fields,
    lit: &dyn Fn(&str) -> bool,
    this: &Entity<Workbench>,
    cx: &App,
) -> Vec<AnyElement> {
    let notch = &bench.preferences().notch;
    let on = notch.enabled;
    let dimmed = |choice: &Choice| choice.view().disabled(!on);
    let island = div()
        .child(rows::row(
            t!("Show the island"),
            Some(t!(
                "Your agents in the MacBook notch. It stays after Sikemux quits, as they do."
            )),
            notch_switch(
                "notch-enabled",
                |notch, on| notch.enabled = on,
                on,
                true,
                this,
            ),
            cx,
        ))
        .child(rows::row(
            t!("Peek open when"),
            None,
            dimmed(&fields.peeks),
            cx,
        ))
        .child(rows::row(
            t!("Answer permissions there"),
            Some(t!("Allow and Deny on the island itself.")),
            notch_switch(
                "notch-answer",
                |notch, on| notch.answer_in_notch = on,
                notch.answer_in_notch,
                on,
                this,
            ),
            cx,
        ));
    let open_by = {
        let this = this.clone();
        ui::Segmented::words(
            "notch-open-by",
            vec![
                (t!("Resting the pointer").into(), None),
                (t!("Clicking").into(), None),
            ],
            usize::from(notch.open_with == NotchOpenWith::Click),
        )
        .disabled_because((!on).then(|| t!("The island is off.")))
        .on_select(move |at: &usize, _, cx| {
            let open_with = match at {
                0 => NotchOpenWith::Hover,
                _ => NotchOpenWith::Click,
            };
            this.update(cx, |bench, _| {
                set_notch(bench, |notch| notch.open_with = open_with)
            })
        })
    };
    let advanced = div()
        .child(rows::row(
            t!("Show on"),
            Some(t!("A display without a notch gets a pill in its menu bar.")),
            dimmed(&fields.displays),
            cx,
        ))
        .child(rows::row(t!("Open by"), None, open_by, cx))
        .child(rows::row(
            t!("In full-screen apps"),
            None,
            dimmed(&fields.full_screen),
            cx,
        ))
        .child(rows::row(
            t!("Trackpad feedback"),
            Some(t!("A tick as the pointer reaches the island.")),
            notch_switch(
                "notch-haptics",
                |notch, on| notch.haptics = on,
                notch.haptics,
                on,
                this,
            ),
            cx,
        ))
        .children(fields.dev_island_runs().then(|| {
            rows::row(
                t!("Step aside for Sikemux Dev"),
                Some(t!("While a dev build runs, its island takes the notch.")),
                notch_switch(
                    "notch-yield",
                    |notch, on| notch.yield_to_dev = on,
                    notch.yield_to_dev,
                    on,
                    this,
                ),
                cx,
            )
        }));
    let unfolded =
        super::fields(bench, cx).is_some_and(|fields| fields.unfolded.contains(&ADVANCED.key));
    vec![
        rows::section(n!("Island"), None, None, lit("Island"), island, cx),
        super::fold(
            ADVANCED,
            t!("Display, opening, full screen, trackpad").into(),
            unfolded,
            advanced,
            lit,
            this,
            cx,
        ),
    ]
}

const ADVANCED: super::Fold = super::Fold {
    key: "notch-advanced",
    title: n!("Advanced"),
};

/// Developer's Phones and simulators: whether agents may drive them, and what they run with.
pub fn simulators(
    bench: &Workbench,
    fields: &Fields,
    lit: &dyn Fn(&str) -> bool,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let preferences = bench.preferences();
    if lit(IOS) {
        fields.ios_open.set(true);
    }
    if lit(ANDROID) {
        fields.android_open.set(true);
    }
    let body = div()
        .child(rows::row(
            t!("Let agents drive simulators and Android devices"),
            Some(t!("Agents tap, type and read iOS simulators, Android emulators and phones plugged in with USB debugging without asking, as they do browser tabs, and their screenshots go to the agent's provider. Applies to agents started after a change.")),
            rows::switch("ios-simulator", PreferenceChange::IosSimulator, preferences.ios_simulator, this),
            cx,
        ))
        .when(preferences.ios_simulator, |body| {
            body.child(rows::row(
                t!("Show the device's frame"),
                Some(t!("Draw the phone's body around its screen.")),
                rows::switch("simulator-frame", PreferenceChange::SimulatorFrame, preferences.simulator_frame, this),
                cx,
            ))
            .child(platform(
                "simulators-ios",
                IOS,
                Icon::Apple,
                ios_summary(fields),
                &fields.ios_open,
                |fields| &fields.ios_open,
                simulator_rows(fields, cx),
                this,
                cx,
            ))
            .child(platform(
                "simulators-android",
                ANDROID,
                Icon::Android,
                android_summary(bench, fields, cx),
                &fields.android_open,
                |fields| &fields.android_open,
                android_rows(bench, fields, this, cx),
                this,
                cx,
            ))
        });
    rows::section(
        n!("Phones and simulators"),
        None,
        None,
        lit("Phones and simulators") || lit(IOS) || lit(ANDROID),
        body,
        cx,
    )
}

const IOS: &str = n!("iPhone and iPad");
const ANDROID: &str = n!("Android");

/// How the iPhone and iPad simulators stand, in a line.
fn ios_summary(fields: &Fields) -> (Tone, String) {
    if let Some(status) = fields.sim_status.as_ref().filter(|status| !status.usable()) {
        let reason = status.reason.clone();
        return (
            Tone::Failed,
            reason.unwrap_or_else(|| t!("The iOS Simulator is not available here.").to_owned()),
        );
    }
    let setup = match (&fields.sim_status, &fields.sim_setup) {
        (None, _) | (_, None) => return (Tone::Idle, t!("Checking…").to_owned()),
        (_, Some(None)) => {
            return (
                Tone::Failed,
                t!("Could not read the developer tools.").to_owned(),
            )
        }
        (_, Some(Some(setup))) => setup,
    };
    let Some(xcode) = setup["xcode"]
        .as_str()
        .filter(|path| !path.contains("CommandLineTools"))
    else {
        return (Tone::Pending, t!("Needs Xcode.").to_owned());
    };
    let app = Path::new(xcode)
        .ancestors()
        .find_map(|folder| folder.to_str()?.strip_suffix(".app"))
        .and_then(|app| Path::new(app).file_name()?.to_str())
        .unwrap_or("Xcode");
    let runtimes = setup["runtimes"].as_array().map_or(0, Vec::len);
    match runtimes {
        0 => (Tone::Pending, t!("{app} · No iOS versions yet", app = app)),
        1 => (Tone::Ok, t!("{app} · 1 iOS version", app = app)),
        count => (
            Tone::Ok,
            t!("{app} · {count} iOS versions", app = app, count = count),
        ),
    }
}

/// How the Android emulator stands, in a line.
fn android_summary(bench: &Workbench, fields: &Fields, cx: &App) -> (Tone, String) {
    if let Some((_, fraction)) = bench.sims.read(cx).android_setup() {
        let percent = (fraction * 100.).round();
        return (
            Tone::Pending,
            t!("Setting up… {percent}%", percent = percent),
        );
    }
    let Some(android) = &fields.android else {
        return (Tone::Idle, t!("Checking…").to_owned());
    };
    if android["sdk"].as_str().is_none() {
        return (Tone::Pending, t!("Needs the Android SDK.").to_owned());
    }
    let devices = android["devices"].as_array().map_or(0, Vec::len);
    match devices {
        0 => (Tone::Pending, t!("No virtual devices yet").to_owned()),
        1 => (Tone::Ok, t!("1 virtual device").to_owned()),
        count => (Tone::Ok, t!("{count} virtual devices", count = count)),
    }
}

/// A phone platform's row with how it stands, folded until clicked open on what it runs with.
#[allow(clippy::too_many_arguments)]
fn platform(
    id: &'static str,
    label: &'static str,
    brand: Icon,
    (tone, summary): (Tone, String),
    open: &Cell<bool>,
    cell: fn(&Fields) -> &Cell<bool>,
    details: Vec<Div>,
    this: &Entity<Workbench>,
    cx: &App,
) -> Div {
    let shown = open.get();
    let this = this.clone();
    let mark = super::lead(Some(tone), super::tile(brand, false, cx), cx);
    let toggle = div()
        .id(id)
        .cursor_pointer()
        .clicks(move |_, _, cx| {
            this.update(cx, |bench, cx| {
                super::change_fields(bench, cx, |fields, _| {
                    let open = cell(&fields.device);
                    open.set(!open.get());
                });
            })
        })
        .child(rows::row_with(
            Some(mark),
            crate::i18n::tr(label),
            Some(summary.into()),
            rows::chevron(format!("{id}-chevron"), shown, cx),
            cx,
        ));
    div()
        .relative()
        .child(toggle)
        .when(shown, |platform| {
            platform.child(div().pl(SPACE_4).children(details))
        })
        .children(rows::reveal_mark(label, cx))
}
