//! Which releases updates come from and when they were last checked, and whether usage
//! is shared.

use crate::core::Target;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    div, px, AnyElement, App, Context, Entity, InteractiveElement, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, Window,
};
use sikemux_accounts as accounts;
use sikemux_calls::call;
use sikemux_calls::params::NoParams;
use sikemux_view::device::Flag;
use sikemux_view::prefs::PreferenceChange;
use sikemux_view::prefs::UpdateChannel;
use sikemux_view::updates::UpdateState;

use crate::icons::Icon;
use crate::screens::whats_new::RELEASES;
use crate::settings::index::Page::About;
use crate::settings::index::{row, section, Entry};
use crate::settings::rows;
use crate::theme::{Tokens, SPACE_1H, SPACE_2, SPACE_3H, SPACE_4, TEXT_2XS_H, TEXT_XS};
use crate::toast;
use crate::ui;
use crate::ui::Clicks;
use crate::workbench::Workbench;

/// What a search finds on this page.
pub(in crate::settings) const ENTRIES: &[Entry] = &[
    section(About, "Updates", "version upgrade release sikemux"),
    row(About, "Updates", "Version", "version build sikemux"),
    row(
        About,
        "Updates",
        "Check now",
        "check for updates last checked now",
    ),
    row(
        About,
        "Updates",
        "Install updates automatically",
        "install updates automatic automatically idle ask me auto update",
    ),
    row(
        About,
        "Updates",
        "Release channel",
        "channel nightly stable staff prerelease beta get",
    ),
    section(About, "Privacy", "analytics telemetry tracking"),
    row(
        About,
        "Privacy",
        "Share usage and crash reports",
        "analytics telemetry tracking opt out posthog crash reports sentry do_not_track what's sent",
    ),
    section(About, "Help", "help"),
    row(
        About,
        "Help",
        "What’s new",
        "what's new changelog release notes",
    ),
    row(About, "Help", "Welcome tour", "show welcome onboarding"),
    row(
        About,
        "Help",
        "Runtime diagnostics",
        "troubleshooting diagnostics doctor",
    ),
    row(
        About,
        "Help",
        "Report a bug",
        "bug report issue feedback problem github",
    ),
];

/// Follows `channel`, once the person has heard what they'd lose on it.
fn follow(bench: &mut Workbench, channel: UpdateChannel, cx: &mut Context<Workbench>) {
    let set = move |bench: &mut Workbench| {
        crate::settings::set(bench, PreferenceChange::UpdateChannel(channel))
    };
    let account = bench.this_view().and_then(|view| view.account.as_deref());
    let staff = account.is_some_and(|account| account.flags.contains(&Flag::StaffFeed));
    let preview = accounts::shown_orgs(account)
        .filter(|org| org.preview)
        .map(|org| org.name.clone())
        .collect::<Vec<_>>();
    if staff
        || preview.is_empty()
        || channel != UpdateChannel::Stable
        || bench.preferences().update_channel == UpdateChannel::Stable
    {
        return set(bench);
    }
    bench.confirm(
        t!("Switch to stable releases?"),
        t!(
            "Team is in preview for people on nightly. On stable, this host stops showing {orgs}: no shared boards or rules, no teammates, and agents here stop using its keys. Nothing is deleted, and it all comes back on nightly. On app.sikemux.com you can still read it, leave it or hand it over.",
            orgs = preview.join(", ")
        ),
        t!("Switch to stable"),
        false,
        move |bench, yes, _, _| {
            if yes {
                set(bench);
            }
        },
        cx,
    );
}

pub fn render(
    bench: &Workbench,
    pages: &super::State,
    lit: &dyn Fn(&str) -> bool,
    this: &Entity<Workbench>,
    cx: &App,
) -> Vec<AnyElement> {
    let preferences = bench.preferences();
    let staff_feed = bench
        .this_view()
        .and_then(|view| view.account.as_deref())
        .is_some_and(|account| account.flags.contains(&Flag::StaffFeed));
    let on_stable = preferences.update_channel == UpdateChannel::Stable;
    let channel = {
        let this = this.clone();
        ui::Segmented::new(
            "update-channel",
            vec![
                (Icon::Shield, SharedString::from(t!("Stable"))),
                match staff_feed {
                    true => (Icon::Rocket, SharedString::from(t!("Staff"))),
                    false => (Icon::Flask, SharedString::from(t!("Nightly"))),
                },
            ],
            usize::from(!on_stable),
        )
        .on_select(move |chosen, _, cx| {
            let channel = if *chosen == 0 {
                UpdateChannel::Stable
            } else {
                UpdateChannel::Nightly
            };
            this.update(cx, |bench, cx| follow(bench, channel, cx))
        })
    };
    let channel_about = match (on_stable, staff_feed) {
        (true, _) => t!("Stable follows the latest signed release."),
        (false, true) => {
            t!("Staff gets each build of main the moment it is published, before nightly.")
        }
        (false, false) => t!("Nightly gets the newest build each day, a little rougher."),
    };
    let t = Tokens::get(cx).clone();
    let status = bench
        .reads
        .update
        .as_ref()
        .filter(|status| status.updates || status.install_command.is_some());
    let checked = status.map(|status| {
        let busy = matches!(
            status.state,
            UpdateState::Downloading | UpdateState::Installing | UpdateState::Ready
        );
        let (tone, last): (ui::Tone, SharedString) =
            match status.checked.as_ref().and_then(|checked| {
                let at = chrono::DateTime::from_timestamp_millis(checked.at as i64)?;
                Some((checked, at))
            }) {
                None => (ui::Tone::Idle, t!("Not checked yet this session.").into()),
                Some((checked, at)) => {
                    let when = at.with_timezone(&chrono::Local).format("%-I:%M:%S %p");
                    let channel = crate::updates::channel_name(checked.channel);
                    match &checked.error {
                        Some(error) => (
                            ui::Tone::Failed,
                            t!(
                                "Last {channel} check failed at {when} — {error}",
                                channel = channel,
                                when = when,
                                error = error
                            )
                            .into(),
                        ),
                        None => (
                            ui::Tone::Ok,
                            t!(
                                "Checked {channel} at {when}.",
                                channel = channel,
                                when = when
                            )
                            .into(),
                        ),
                    }
                }
            };
        let check = {
            let this = this.clone();
            ui::Button::new("update-check", t!("Check now"), ui::Variant::Outline)
                .disabled(busy)
                .on_click(move |_, _, cx| this.update(cx, check_now))
        };
        (tone, last, check)
    });
    let updates: AnyElement = match status {
        Some(status) => {
            let by_hand = crate::updates::is_pending_for(status, env!("CARGO_PKG_VERSION"))
                .then(|| crate::updates::by_installer(status))
                .flatten()
                .map(|(version, command)| {
                    let this = this.clone();
                    let about = t!(
                        "Run this in a terminal to install it: {command}",
                        command = command
                    );
                    let copy = ui::Button::new(
                        "update-copy-command",
                        t!("Copy command"),
                        ui::Variant::Outline,
                    )
                    .on_click(move |_, _, cx| {
                        this.update(cx, |bench, cx| {
                            crate::updates::copy_install_command(bench, &command, cx)
                        })
                    });
                    rows::row_with(
                        None,
                        t!("Update v{version}", version = version),
                        Some(about.into()),
                        copy,
                        cx,
                    )
                });
            let automatic = status.automatic.map(|on| {
                rows::row(
                    t!("Install updates automatically"),
                    Some(t!("Once no agent is mid-turn and you have been away 10 minutes; terminals and chats carry over. Off asks you before each one.")),
                    rows::switch(
                        "update-when-idle",
                        |on| PreferenceChange::UpdateWhenIdle(Some(on)),
                        on,
                        this,
                    ),
                    cx,
                )
            });
            div()
                .children(automatic)
                .child(rows::row_with(
                    None,
                    t!("Release channel"),
                    Some(channel_about.into()),
                    channel,
                    cx,
                ))
                .children(by_hand)
                .into_any_element()
        }
        None => {
            let this = this.clone();
            rows::row(
                t!("New versions"),
                Some(t!(
                    "This build does not update itself. Download each new release from GitHub."
                )),
                ui::Button::new("update-releases", t!("Open releases"), ui::Variant::Outline)
                    .on_click(move |_, _, cx| this.update(cx, |_, cx| cx.open_url(RELEASES))),
                cx,
            )
            .into_any_element()
        }
    };
    let privacy = {
        let open = pages.whats_sent;
        let toggling = this.clone();
        let header = rows::row(
            t!("Share usage and crash reports"),
            Some(t!(
                "Daily totals and crashes. Never your code, chats or file names."
            )),
            div()
                .flex()
                .items_center()
                .gap(SPACE_3H)
                .child(
                    div()
                        .id("share-usage-switch")
                        .clicks_keep_cursor(|_, _, cx| cx.stop_propagation())
                        .child(rows::switch(
                            "share-usage",
                            PreferenceChange::ShareUsageData,
                            preferences.share_usage_data,
                            this,
                        )),
                )
                .child(rows::chevron("whats-sent-chevron", open, cx)),
            cx,
        );
        let sent = [
            (t!("Usage"), t!("Daily totals and first-run steps, kept in the EU with PostHog")),
            (t!("Crashes"), t!("Where it crashed, the build, device and OS, and recent warnings with paths removed, kept in the EU with Sentry")),
            (t!("Never"), t!("Code, chats, prompts, commands, file names or who you are")),
            (t!("Off"), t!("Turning this off, or setting DO_NOT_TRACK, stops both")),
        ];
        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .id("whats-sent")
                    .clicks(move |_, _, cx| {
                        toggling.update(cx, |bench, cx| {
                            super::change_pages(bench, cx, |pages, _| {
                                pages.whats_sent = !pages.whats_sent
                            });
                        })
                    })
                    .child(header),
            )
            .when(open, |fold| {
                fold.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(SPACE_2)
                        .px(SPACE_4)
                        .py(SPACE_3H)
                        .border_b(crate::theme::border())
                        .border_color(t.line_soft)
                        .children(sent.into_iter().map(|(name, line)| {
                            div()
                                .flex()
                                .gap(SPACE_4)
                                .text_size(crate::theme::ui_text(TEXT_XS))
                                .child(
                                    div()
                                        .w(px(72.))
                                        .flex_none()
                                        .text_color(t.text_tertiary)
                                        .child(name),
                                )
                                .child(div().flex_1().text_color(t.text_secondary).child(line))
                        })),
                )
            })
    };
    let help = div()
        .flex()
        .flex_col()
        .child(help_link(
            "help-whats-new",
            t!("What’s new"),
            None,
            |bench, _, cx| crate::screens::experience::open_whats_new(bench, cx),
            this,
            cx,
        ))
        .child(help_link(
            "help-welcome",
            t!("Welcome tour"),
            None,
            |bench, _, cx| crate::screens::experience::open_welcome(bench, cx),
            this,
            cx,
        ))
        .child(help_link(
            "help-diagnostics",
            t!("Runtime diagnostics"),
            Some(t!(
                "What Sikemux found on this host: agents, shells and tools."
            )),
            |bench, _, cx| crate::screens::experience::open_diagnostics(bench, cx),
            this,
            cx,
        ))
        .child(help_link(
            "help-report-bug",
            t!("Report a bug"),
            Some(t!(
                "Read it over as GitHub will show it. Nothing is public until you submit."
            )),
            |bench, window, cx| {
                crate::screens::bug_report::open(bench, Default::default(), window, cx)
            },
            this,
            cx,
        ));
    let own = env!("CARGO_PKG_VERSION");
    let version = match bench.connection.version.as_str() {
        "" => t!("Version {version}", version = own),
        core if core == own => t!("Version {version}", version = core),
        core => t!("Version {own} (core {core})", own = own, core = core),
    };
    let stale_restart = crate::updates::stale_window(bench).map(|_| {
        let this = this.clone();
        ui::Button::new(
            "about-restart-update",
            t!("Restart to update"),
            ui::Variant::Primary,
        )
        .icon(Icon::Refresh)
        .on_click(move |_, _, cx| {
            this.update(cx, |bench, cx| {
                crate::updates::restart_into_update(&bench.asks, cx)
            })
        })
    });
    let (status_line, check) = match checked {
        Some((tone, last, check)) => (
            Some(
                div()
                    .flex()
                    .items_center()
                    .gap(SPACE_1H)
                    .min_w_0()
                    .child(ui::dot(tone, cx))
                    .child(
                        div()
                            .truncate()
                            .text_size(crate::theme::ui_text(TEXT_XS))
                            .text_color(t.text_tertiary)
                            .child(last),
                    ),
            ),
            Some(check),
        ),
        None => (None, None),
    };
    let app = div()
        .flex()
        .items_center()
        .gap(SPACE_3H)
        .p(SPACE_4)
        .child(
            div()
                .size(px(44.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(crate::theme::radius_3())
                .bg(t.surface_raised)
                .border(crate::theme::border())
                .border_color(t.border)
                .child(ui::icon(Icon::Logo, 22.).text_color(t.accent)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(3.))
                .child(
                    ui::text("Sikemux", 17., gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(t.text_primary),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(SPACE_2)
                        .min_w_0()
                        .child(ui::mono(version, TEXT_2XS_H, cx))
                        .children(status_line),
                ),
        )
        .children(stale_restart.or(check));
    vec![
        rows::card(lit("Updates"), app, cx),
        rows::section(n!("Updates"), None, None, lit("Updates"), updates, cx),
        rows::section(n!("Privacy"), None, None, lit("Privacy"), privacy, cx),
        rows::section(n!("Help"), None, None, lit("Help"), help, cx),
    ]
}

/// A row that closes settings and opens what `open` opens.
fn help_link(
    id: &'static str,
    label: &'static str,
    about: Option<&'static str>,
    open: fn(&mut Workbench, &mut Window, &mut Context<Workbench>),
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let this = this.clone();
    rows::row(
        label,
        about,
        ui::icon(Icon::Chevron, 13.).text_color(t.text_tertiary),
        cx,
    )
    .id(id)
    .aria_label(label)
    .test_support()
    .cursor_pointer()
    .hover(|style| style.bg(t.surface_hover))
    .clicks(move |_, window, cx| {
        this.update(cx, |bench, cx| {
            crate::settings::close(bench, window, cx);
            open(bench, window, cx);
        })
    })
    .into_any_element()
}

/// A check the person asked for, which says how it went, as on the Mac.
fn check_now(bench: &mut Workbench, cx: &mut Context<Workbench>) {
    let checked = Target::here(&bench.asks).request_typed::<call::UpdateCheck>(NoParams {});
    cx.spawn(async move |bench, cx| {
        let note = match checked.await {
            Ok(status) => {
                let channel = match status.checked.as_ref().map(|checked| checked.channel) {
                    Some(UpdateChannel::Nightly) => t!("nightly"),
                    Some(UpdateChannel::Staff) => t!("staff"),
                    _ => t!("stable"),
                };
                match status
                    .available
                    .as_ref()
                    .map(|release| &release.version)
                    .filter(|version| {
                        sikemux_corekit::build::older_version(env!("CARGO_PKG_VERSION"), version)
                    }) {
                    None => toast::info(t!("Sikemux is up to date on the {channel} channel.", channel = channel)),
                    Some(version) if status.install_command.is_some() => toast::success(
                        t!("Update v{version} is out. Settings → About has the command that installs it.", version = version),
                    ),
                    Some(version) if status.state == UpdateState::Idle => {
                        toast::success(t!("Update v{version} is ready to install.", version = version))
                    }
                    Some(_) => return,
                }
            }
            Err(error) => toast::error(error),
        };
        let _ = bench.update(cx, |bench, cx| bench.notify(note, cx));
    })
    .detach();
}
