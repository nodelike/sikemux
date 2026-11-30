//! What the agents may use on this Mac: dictation, the island over the notch,
//! and the phone simulators.

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::Disableable;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, App, Context, Div, Entity, InteractiveElement, ParentElement,
    SharedString, Styled, Window,
};
use serde_json::Value;
use sikemux_simulator::SimStatus;
use sikemux_view::notch::NotchSettings;
use sikemux_view::notch::{NotchDisplays, NotchFullScreen, NotchOpenWith, NotchPeeks};
use sikemux_view::prefs::PreferenceChange;
use std::cell::Cell;

use crate::settings::index::Page::{Developer, General};
use crate::settings::index::Sub::Notch;
use crate::settings::index::{row, section, within, Entry};
use crate::settings::rows::{self, Choice};
use crate::theme::{Tokens, SPACE_2, SPACE_4, TEXT_2XS_H};
use crate::ui::{self, Clicks};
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
    row(Developer, "Phones and simulators", "iPhone and iPad", "ios simulator xcode runtime idb helper"),
    row(Developer, "Phones and simulators", "Android", "android emulator sdk avd adb"),
    row(Developer, "Phones and simulators", "Xcode", "iphone and ipad xcode-select developer tools"),
    row(Developer, "Phones and simulators", "iOS runtimes", "iphone and ipad ios version runtime"),
    row(Developer, "Phones and simulators", "Simulator helper", "iphone and ipad download idb"),
    row(Developer, "Phones and simulators", "Android SDK", "android emulator sdk android_home set up install download"),
    row(Developer, "Phones and simulators", "Virtual devices", "android emulator avd pixel"),
];

pub struct Fields {
    /// Whether the island's Advanced fold is open; a search that leads into it opens it.
    advanced: Cell<bool>,
    /// Whether Phones and simulators shows what iPhone and iPad, and Android, run with.
    ios_open: Cell<bool>,
    android_open: Cell<bool>,
    displays: Choice,
    open_with: Choice,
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

impl Fields {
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
            advanced: Cell::new(false),
            ios_open: Cell::new(false),
            android_open: Cell::new(false),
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
            open_with: choice(
                vec![t!("Resting the pointer"), t!("Clicking")],
                match notch.open_with {
                    NotchOpenWith::Hover => 0,
                    NotchOpenWith::Click => 1,
                },
                |notch, at| {
                    if let Some(&open_with) = [NotchOpenWith::Hover, NotchOpenWith::Click].get(at) {
                        notch.open_with = open_with;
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
    let advanced = div()
        .child(rows::row(
            t!("Show on"),
            Some(t!("A display without a notch gets a pill in its menu bar.")),
            dimmed(&fields.displays),
            cx,
        ))
        .child(rows::row(
            t!("Open by"),
            None,
            dimmed(&fields.open_with),
            cx,
        ))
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
        .children((!cfg!(debug_assertions)).then(|| {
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
    if lit("Advanced") {
        fields.advanced.set(true);
    }
    vec![
        rows::section(n!("Island"), None, None, lit("Island"), island, cx),
        fold(
            fields.advanced.get(),
            t!("Display, opening, full screen, trackpad"),
            lit("Advanced"),
            advanced,
            this,
            cx,
        ),
    ]
}

/// The island's Advanced section, folded to its name and what it holds until clicked.
fn fold(
    open: bool,
    hint: &'static str,
    flash: bool,
    body: Div,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let this = this.clone();
    let heading = div()
        .id("notch-advanced")
        .flex()
        .items_center()
        .gap(SPACE_2)
        .min_h(px(22.))
        .px(SPACE_4)
        .pb(SPACE_2)
        .border_b(crate::theme::border())
        .border_color(t.border)
        .cursor_pointer()
        .clicks(move |_, _, cx| {
            this.update(cx, |bench, cx| {
                super::change_fields(bench, cx, |fields, _| {
                    fields.device.advanced.set(!fields.device.advanced.get())
                });
            })
        })
        .child(rows::chevron("notch-advanced-chevron", open, cx))
        .child(ui::caps(crate::i18n::tr(n!("Advanced")), cx))
        .when(!open, |heading| {
            heading.child(
                div()
                    .ml_auto()
                    .text_size(crate::theme::ui_text(TEXT_2XS_H))
                    .text_color(t.text_tertiary)
                    .child(hint),
            )
        });
    rows::section(
        "",
        None,
        None,
        flash,
        div().child(heading).when(open, |shown| shown.child(body)),
        cx,
    )
}

/// Developer's Phones and simulators: whether agents may drive them, and what they run with.
pub fn simulators(
    bench: &Workbench,
    fields: &Fields,
    lit: &dyn Fn(&str) -> bool,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let preferences = bench.preferences();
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
                t!("iPhone and iPad"),
                &fields.ios_open,
                |fields| &fields.ios_open,
                simulator_rows(fields, cx),
                this,
                cx,
            ))
            .child(platform(
                "simulators-android",
                t!("Android"),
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
        lit("Phones and simulators"),
        body,
        cx,
    )
}

/// A phone platform's row, folded to its name until clicked open on what it runs with.
fn platform(
    id: &'static str,
    label: &'static str,
    open: &Cell<bool>,
    cell: fn(&Fields) -> &Cell<bool>,
    details: Vec<Div>,
    this: &Entity<Workbench>,
    cx: &App,
) -> Div {
    let shown = open.get();
    let this = this.clone();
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
        .child(rows::row(
            label,
            None,
            rows::chevron(format!("{id}-chevron"), shown, cx),
            cx,
        ));
    div().child(toggle).when(shown, |platform| {
        platform.child(div().pl(SPACE_4).children(details))
    })
}
