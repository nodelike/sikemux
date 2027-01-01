//! The screens over the whole window: the setup on a first run, the release notes
//! once a new release runs, and runtime diagnostics when asked for. The core says when
//! the first two are due.

use gpui_kit::{div, AnyElement, Context, IntoElement, Window};
use sikemux_calls::call;
use sikemux_calls::usage::Step;
use sikemux_view::prefs::PreferenceChange;
use sikemux_view::prefs::Preferences;

use crate::core::Target;
use crate::screens::{diagnostics, welcome, whats_new};
use crate::workbench::Workbench;

pub enum Experience {
    Welcome(Box<welcome::Welcome>),
    WhatsNew(whats_new::WhatsNew),
    Diagnostics(diagnostics::Diagnostics),
}

impl Experience {
    /// Whether the release sky is behind it, which keeps moving while it is up.
    fn has_sky(&self) -> bool {
        !matches!(self, Experience::Diagnostics(_))
    }

    /// Whether it fills the window, rather than floating over it dimmed.
    pub fn is_page(&self) -> bool {
        !matches!(self, Experience::WhatsNew(_))
    }
}

/// Which screens this run has already shown on its own, so neither comes back once closed.
#[derive(Default)]
pub struct Shown {
    welcome: bool,
    news: bool,
}

/// A first run opens the welcome.
pub fn preferences_read(
    bench: &mut Workbench,
    preferences: &Preferences,
    cx: &mut Context<Workbench>,
) {
    if preferences.onboarding_complete || bench.shown.welcome || bench.overlays.experience.is_some()
    {
        return;
    }
    bench.shown.welcome = true;
    open_welcome(bench, cx);
}

/// A release the person has not read the notes of opens them, once the welcome is done.
pub fn whats_new_read(bench: &mut Workbench, unseen: bool, cx: &mut Context<Workbench>) {
    let unseen = unseen || test_unseen();
    if !unseen || bench.shown.news || bench.overlays.experience.is_some() {
        return;
    }
    bench.shown.news = true;
    open_whats_new(bench, cx);
}

/// The test bundle never updates by itself, so `SIKEMUX_GPUI_DRIVE_WHATS_NEW` "unseen" opens the
/// notes as an update that went in by itself would.
#[cfg(feature = "drive")]
fn test_unseen() -> bool {
    std::env::var("SIKEMUX_GPUI_DRIVE_WHATS_NEW").is_ok_and(|notes| notes == "unseen")
}

#[cfg(not(feature = "drive"))]
fn test_unseen() -> bool {
    false
}

pub fn open_welcome(bench: &mut Workbench, cx: &mut Context<Workbench>) {
    close_shown(bench, cx);
    let required = !bench.preferences().onboarding_complete;
    let signed_in = !crate::servers::orgs(bench).is_empty();
    if required {
        Target::here(&bench.asks).call_quietly::<call::FirstRunStep>(Step::SetupStarted);
    }
    bench.overlays.experience = Some(Experience::Welcome(Box::new(welcome::Welcome::new(
        required, signed_in, cx,
    ))));
    welcome::opened(bench, cx);
    crate::ui::grain::sky_shown(true, cx);
    redraw(bench, cx);
}

pub fn open_whats_new(bench: &mut Workbench, cx: &mut Context<Workbench>) {
    close_shown(bench, cx);
    bench.overlays.experience = Some(Experience::WhatsNew(whats_new::WhatsNew::default()));
    whats_new::opened(bench, cx);
    crate::ui::grain::sky_shown(true, cx);
    redraw(bench, cx);
}

pub fn open_diagnostics(bench: &mut Workbench, cx: &mut Context<Workbench>) {
    close_shown(bench, cx);
    bench.overlays.experience = Some(Experience::Diagnostics(diagnostics::Diagnostics::default()));
    diagnostics::opened(bench, cx);
    redraw(bench, cx);
}

/// Closes the screen up, counting the welcome done or the release's notes read.
pub fn close(bench: &mut Workbench, cx: &mut Context<Workbench>) {
    let Some(shown) = bench.overlays.experience.take() else {
        return;
    };
    let sky = shown.has_sky();
    match shown {
        Experience::Welcome(_) => {
            crate::settings::set(bench, PreferenceChange::OnboardingComplete(true));
        }
        Experience::WhatsNew(news) => {
            if let Some(version) = news.running() {
                if !sikemux_corekit::releases::is_same_or_newer_version(
                    &bench.preferences().last_seen_version,
                    &version,
                ) {
                    crate::settings::set(bench, PreferenceChange::LastSeenVersion(version));
                }
            }
        }
        Experience::Diagnostics(_) => {}
    }
    if sky {
        crate::ui::grain::sky_shown(false, cx);
    }
    redraw(bench, cx);
}

/// Swaps one screen for the other without counting the first as finished.
fn close_shown(bench: &mut Workbench, cx: &mut Context<Workbench>) {
    if bench
        .overlays
        .experience
        .take()
        .is_some_and(|shown| shown.has_sky())
    {
        crate::ui::grain::sky_shown(false, cx);
    }
}

/// Opening or closing one mounts or drops the part over the shell, which only the shell decides.
fn redraw(bench: &Workbench, cx: &mut Context<Workbench>) {
    bench.redraw(
        crate::workbench::PartSet::OVER | crate::workbench::PartSet::SHELL,
        cx,
    );
}

/// What the part over the shell draws.
pub fn draw(bench: &mut Workbench, window: &mut Window, cx: &mut Context<Workbench>) -> AnyElement {
    let this = cx.entity();
    match &bench.overlays.experience {
        Some(Experience::Welcome(_)) => {
            welcome::take_keys(bench, window, cx);
            welcome::render(bench, &this, window, cx)
        }
        Some(Experience::WhatsNew(_)) => {
            whats_new::take_keys(bench, window, cx);
            whats_new::render(bench, &this, window, cx)
        }
        Some(Experience::Diagnostics(_)) => {
            diagnostics::take_keys(bench, window, cx);
            diagnostics::render(bench, &this, cx)
        }
        None => div().into_any_element(),
    }
}
