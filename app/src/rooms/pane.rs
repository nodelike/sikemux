//! The main Room pane: restrained header, optional quiet inline high score,
//! breathable message feed with inline artifact cards, and quiet bottom composer.

use std::collections::HashSet;
use std::rc::Rc;

use gpui_kit::component::input::Textarea;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    div, px, relative, AnyElement, App, Context, FontWeight, Hsla, InteractiveElement, IntoElement,
    ParentElement, RenderOnce, SharedString, StatefulInteractiveElement, Styled, WeakEntity,
    Window,
};
use gpui_transcript::{Markdown, Pen};
use sikemux_view::rooms::{
    RoomArtifact, RoomFeed, RoomPost, RoomPostKind, RoomProvenance, RoomScoreboard, RoomSummary,
    VerifiedMetric,
};

use super::{
    at_name, format_number, has_score, headline_metric, metric_delta, metric_unit, normalize_topic,
    topic_name, ArtifactLoad, RoomKey, RoomState,
};
use crate::icons::Icon;
use crate::theme::{
    self, radius_2, radius_3, Tokens, SPACE_0, SPACE_1, SPACE_1H, SPACE_2, SPACE_2H, SPACE_3,
    SPACE_3H, SPACE_5, TEXT_2XS, TEXT_3XS, TEXT_SM, TEXT_XS, TEXT_XS_H,
};
use crate::ui::{self, Button, Clicks, Variant};
use crate::workbench::Workbench;

const COLUMN_MAX: f32 = 720.;

pub fn draw(
    bench: &Workbench,
    target: &str,
    _window: &Window,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let topic = normalize_topic(target);
    let Some(key) = bench.front_room_key(&topic) else {
        return ui::pane(cx)
            .child(
                div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(theme::ui_text(TEXT_XS))
                    .text_color(t.text_tertiary)
                    .child(t!("Select a project to view its rooms.")),
            )
            .into_any_element();
    };

    let state = bench.rooms.get(&key);
    let feed = state.and_then(|s| s.feed.as_ref());
    let summary = bench
        .room_summaries()
        .iter()
        .find(|s| normalize_topic(&s.topic) == topic);

    let paused = feed
        .map(|f| f.paused)
        .or_else(|| summary.map(|s| s.paused))
        .unwrap_or(false);
    let scoreboard = feed
        .and_then(|f| f.scoreboard.as_ref())
        .or_else(|| summary.and_then(|s| s.scoreboard.as_ref()));
    let artifacts: &[RoomArtifact] = feed.map_or(&[], |f| f.artifacts.as_slice());

    let weak = cx.entity().downgrade();
    let close_key = key.clone();
    let score_open = state.is_some_and(|s| s.score_popover);
    let files_open = state.is_some_and(|s| s.files_popover);

    let header = header_bar(
        bench,
        &key,
        &topic,
        paused,
        scoreboard,
        summary,
        feed,
        artifacts,
        state.is_some_and(|s| s.pausing),
        files_open,
        weak.clone(),
        cx,
    );

    let score_row = scoreboard
        .filter(|sb| has_score(sb))
        .map(|sb| score_line(&key, sb, score_open, weak.clone(), cx));

    let body = feed_area(bench, &key, &topic, state, weak.clone(), cx);
    let footer = composer_area(&key, &topic, paused, state, weak.clone(), cx);

    let score_float = scoreboard
        .filter(|sb| score_open && has_score(sb))
        .map(|sb| score_popover(&key, sb, weak.clone(), cx));
    let files_float = (files_open && !artifacts.is_empty())
        .then(|| files_popover(&key, artifacts, weak.clone(), cx));

    ui::pane(cx)
        .child(
            div()
                .id(SharedString::from(format!("room-pane:{topic}")))
                .relative()
                .size_full()
                .flex()
                .flex_col()
                .when(score_open || files_open, |pane| {
                    let close_bench = weak.clone();
                    pane.on_mouse_down(gpui_kit::MouseButton::Left, move |_, _, cx| {
                        let key = close_key.clone();
                        let _ =
                            close_bench.update(cx, |bench, cx| bench.close_room_popovers(&key, cx));
                    })
                })
                .child(header)
                .children(score_row)
                .child(body)
                .child(footer)
                .children(score_float)
                .children(files_float),
        )
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn header_bar(
    bench: &Workbench,
    key: &RoomKey,
    topic: &str,
    paused: bool,
    scoreboard: Option<&RoomScoreboard>,
    summary: Option<&RoomSummary>,
    feed: Option<&RoomFeed>,
    artifacts: &[RoomArtifact],
    pausing: bool,
    files_open: bool,
    weak: WeakEntity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let subtitle = scoreboard
        .and_then(|sb| sb.title.as_deref())
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned)
        .or_else(|| {
            (topic == "#general").then(|| t!("Project-wide updates and quick notes").to_owned())
        })
        .or_else(|| {
            summary
                .filter(|s| s.subscribers > 0)
                .map(|s| match s.subscribers {
                    1 => t!("1 agent following").to_owned(),
                    n => t!("{count} agents following", count = n),
                })
        });

    let participants = participant_faces(bench, feed, weak.clone(), cx);

    let files_button = (!artifacts.is_empty()).then(|| {
        let count = artifacts.len();
        let label = match count {
            1 => t!("1 file").to_owned(),
            n => t!("{count} files", count = n),
        };
        let key = key.clone();
        let bench_weak = weak.clone();
        div()
            .id(SharedString::from(format!("room-files-btn:{topic}")))
            .h(px(26.))
            .px(SPACE_2)
            .flex()
            .items_center()
            .gap(px(5.))
            .rounded(radius_2())
            .cursor_pointer()
            .text_size(theme::ui_text(TEXT_2XS))
            .font_weight(FontWeight::MEDIUM)
            .text_color(if files_open {
                t.text_primary
            } else {
                t.text_secondary
            })
            .when(files_open, |el| el.bg(t.surface_chosen))
            .hover(move |el| el.bg(t.surface_hover).text_color(t.text_primary))
            .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| {
                cx.stop_propagation()
            })
            .clicks(move |_, _, cx| {
                cx.stop_propagation();
                let key = key.clone();
                let _ = bench_weak.update(cx, |bench, cx| bench.toggle_room_files_popover(key, cx));
            })
            .child(ui::icon(Icon::File, 12.).text_color(t.text_tertiary))
            .child(label)
    });

    let pause_key = key.clone();
    let pause_bench = weak.clone();
    let pause_btn =
        div()
            .id(SharedString::from(format!("room-pause-btn:{topic}")))
            .h(px(26.))
            .px(SPACE_2H)
            .flex()
            .items_center()
            .gap(px(5.))
            .rounded(radius_2())
            .border(theme::border())
            .border_color(if paused {
                Hsla { a: 0.4, ..t.warn }
            } else {
                t.border
            })
            .bg(if paused {
                Hsla { a: 0.1, ..t.warn }
            } else {
                Hsla::transparent_black()
            })
            .text_size(theme::ui_text(TEXT_2XS))
            .font_weight(FontWeight::MEDIUM)
            .text_color(if paused { t.warn } else { t.text_secondary })
            .when(!pausing, |el| {
                el.cursor_pointer().hover(move |el| {
                    el.bg(if paused {
                        Hsla { a: 0.18, ..t.warn }
                    } else {
                        t.surface_hover
                    })
                    .text_color(if paused { t.warn } else { t.text_primary })
                })
            })
            .when(pausing, |el| el.opacity(0.5))
            .clicks(move |_, _, cx| {
                if pausing {
                    return;
                }
                let key = pause_key.clone();
                let _ = pause_bench.update(cx, |bench, cx| bench.set_room_paused(key, !paused, cx));
            })
            .child(
                ui::icon(if paused { Icon::Resume } else { Icon::Pause }, 11.)
                    .text_color(if paused { t.warn } else { t.text_tertiary }),
            )
            .child(if paused { t!("Resume") } else { t!("Pause") });

    div()
        .flex_none()
        .w_full()
        .h(px(44.))
        .px(px(18.))
        .flex()
        .items_center()
        .gap(SPACE_2)
        .border_b(theme::border())
        .border_color(t.border)
        .child(
            ui::text("#", 14., FontWeight::MEDIUM)
                .font_family(theme::mono_font())
                .text_color(t.text_tertiary)
                .flex_none(),
        )
        .child(
            ui::text(topic_name(topic).to_owned(), TEXT_SM, FontWeight::SEMIBOLD)
                .text_color(t.text_primary)
                .flex_none(),
        )
        .when(paused, |row| {
            row.child(
                ui::text(t!("Paused"), TEXT_2XS, FontWeight::MEDIUM)
                    .text_color(t.warn)
                    .flex_none(),
            )
        })
        .map(|row| match subtitle {
            Some(subtitle) => row.child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .ml(SPACE_1)
                    .text_size(theme::ui_text(TEXT_XS))
                    .text_color(t.text_tertiary)
                    .child(subtitle),
            ),
            None => row.child(div().flex_1()),
        })
        .children(participants)
        .children(files_button)
        .child(pause_btn)
        .into_any_element()
}

fn participant_faces(
    bench: &Workbench,
    feed: Option<&RoomFeed>,
    weak: WeakEntity<Workbench>,
    cx: &App,
) -> Option<AnyElement> {
    let feed = feed?;
    let mut seen: HashSet<String> = HashSet::new();
    let mut faces: Vec<AnyElement> = Vec::new();
    for post in feed.posts.iter().rev() {
        if post.provenance != RoomProvenance::Agent {
            continue;
        }
        let Some(agent_id) = post.author_id.as_deref() else {
            continue;
        };
        if !seen.insert(agent_id.to_owned()) {
            continue;
        }
        let Some(agent) = bench.agent_by_id(agent_id) else {
            continue;
        };
        let label = at_name(&post.author_name);
        let open_id = agent_id.to_owned();
        let open_bench = weak.clone();
        let idx = faces.len();
        faces.push(
            div()
                .id(SharedString::from(format!("room-face:{agent_id}")))
                .when(idx > 0, |el| el.ml(px(-4.)))
                .cursor_pointer()
                .tooltip(ui::tooltip(label))
                .clicks(move |_, _, cx| {
                    let id = open_id.clone();
                    let _ = open_bench.update(cx, |bench, cx| bench.open_agent(&id, cx));
                })
                .child(agent.mark(20., cx))
                .into_any_element(),
        );
        if faces.len() >= 4 {
            break;
        }
    }
    (!faces.is_empty()).then(|| {
        div()
            .flex_none()
            .mr(SPACE_1)
            .flex()
            .items_center()
            .children(faces)
            .into_any_element()
    })
}

fn score_line(
    key: &RoomKey,
    scoreboard: &RoomScoreboard,
    popover_open: bool,
    weak: WeakEntity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let Some(metric) = headline_metric(scoreboard) else {
        return div().into_any_element();
    };
    let unit = metric_unit(&metric.metric);
    let value = format!("{}{}", format_number(metric.value), unit);
    let delta = metric_delta(scoreboard, metric);

    let mut details: Vec<String> = Vec::new();
    if scoreboard.commits > 0 {
        details.push(match scoreboard.commits {
            1 => t!("1 commit").to_owned(),
            n => t!("{count} commits", count = n),
        });
    }
    if scoreboard.ci_failures > 0 {
        details.push(match scoreboard.ci_failures {
            1 => t!("1 failed check").to_owned(),
            n => t!("{count} failed checks", count = n),
        });
    }
    if scoreboard.spend_usd >= 0.01 {
        details.push(format!("${:.2}", scoreboard.spend_usd));
    }
    let detail_text = (!details.is_empty()).then(|| details.join(" · "));

    let pop_key = key.clone();
    let verified = metric.verified;
    let check_ink = if verified { t.live } else { t.text_tertiary };

    div()
        .flex_none()
        .w_full()
        .px(px(18.))
        .py(px(8.))
        .flex()
        .items_center()
        .gap(SPACE_2H)
        .border_b(theme::border())
        .border_color(t.border)
        .bg(t.surface_sunken)
        .child(
            ui::text(t!("HIGH SCORE"), TEXT_3XS, FontWeight::SEMIBOLD)
                .letter_spacing(0.08)
                .text_color(t.text_tertiary)
                .flex_none(),
        )
        .child(
            ui::text(value, 15., FontWeight::SEMIBOLD)
                .font_family(theme::mono_font())
                .font_features(theme::tabular())
                .text_color(t.text_primary)
                .flex_none(),
        )
        .child(
            ui::text(metric.metric.clone(), TEXT_XS, FontWeight::NORMAL)
                .text_color(t.text_tertiary)
                .flex_none(),
        )
        .when_some(delta, |row, (label, positive)| {
            row.child(
                ui::text(label, TEXT_2XS, FontWeight::MEDIUM)
                    .font_family(theme::mono_font())
                    .font_features(theme::tabular())
                    .text_color(if positive { t.live } else { t.text_secondary })
                    .flex_none(),
            )
        })
        .child(div().flex_1())
        .when_some(detail_text, |row, text| {
            row.child(
                div()
                    .flex_none()
                    .text_size(theme::ui_text(TEXT_2XS))
                    .text_color(t.text_tertiary)
                    .child(text),
            )
        })
        .child(
            div()
                .id(SharedString::from(format!(
                    "room-score-check:{}",
                    key.topic
                )))
                .flex_none()
                .size(px(22.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(radius_2())
                .cursor_pointer()
                .when(popover_open, |el| el.bg(t.surface_chosen))
                .hover(move |el| el.bg(t.surface_hover))
                .tooltip(ui::tooltip(if verified {
                    t!("Checked by Sikemux")
                } else {
                    t!("Score details")
                }))
                .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation()
                })
                .clicks(move |_, _, cx| {
                    cx.stop_propagation();
                    let key = pop_key.clone();
                    let _ = weak.update(cx, |bench, cx| {
                        bench.toggle_room_score_popover(key, cx);
                    });
                })
                .child(ui::icon(Icon::CheckCircle, 13.).text_color(check_ink)),
        )
        .into_any_element()
}

fn score_popover(
    key: &RoomKey,
    scoreboard: &RoomScoreboard,
    weak: WeakEntity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let Some(metric) = headline_metric(scoreboard) else {
        return div().into_any_element();
    };
    let close_key = key.clone();
    ui::float(cx)
        .id(SharedString::from(format!("room-score-pop:{}", key.topic)))
        .absolute()
        .top(px(84.))
        .right(px(16.))
        .w(px(300.))
        .p(SPACE_3)
        .flex()
        .flex_col()
        .gap(SPACE_2)
        .occlude()
        .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| {
            cx.stop_propagation()
        })
        .child(
            div()
                .flex()
                .items_center()
                .gap(SPACE_1H)
                .child(
                    ui::icon(Icon::CheckCircle, 13.).text_color(if metric.verified {
                        t.live
                    } else {
                        t.text_tertiary
                    }),
                )
                .child(
                    ui::text(
                        if metric.verified {
                            t!("Checked by Sikemux")
                        } else {
                            t!("Recorded score")
                        },
                        TEXT_XS,
                        FontWeight::SEMIBOLD,
                    )
                    .text_color(t.text_primary),
                )
                .child(div().flex_1())
                .child(
                    div()
                        .id("room-score-pop-close")
                        .cursor_pointer()
                        .text_color(t.text_tertiary)
                        .hover(move |el| el.text_color(t.text_primary))
                        .clicks(move |_, _, cx| {
                            let _ = weak
                                .update(cx, |bench, cx| bench.close_room_popovers(&close_key, cx));
                        })
                        .child(ui::icon(Icon::Close, 11.)),
                ),
        )
        .when_some(metric.cmd.as_ref(), |pop, cmd| {
            pop.child(
                div()
                    .px(SPACE_2)
                    .py(SPACE_1H)
                    .rounded(radius_2())
                    .bg(t.surface_sunken)
                    .border(theme::border())
                    .border_color(t.border)
                    .font_family(theme::mono_font())
                    .text_size(theme::ui_text(TEXT_3XS))
                    .text_color(t.text_secondary)
                    .child(cmd.clone()),
            )
        })
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .text_size(theme::ui_text(TEXT_2XS))
                .text_color(t.text_tertiary)
                .when_some(metric.exit_code, |col, code| {
                    col.child(format!("Exit code {code}"))
                })
                .when_some(scoreboard.checked_commit.as_ref(), |col, sha| {
                    let short: String = sha.chars().take(8).collect();
                    col.child(format!("Commit {short}"))
                })
                .child(format!("Updated {}", ui::time::ago(metric.at))),
        )
        .when(!scoreboard.ci_summary.is_empty(), |pop| {
            pop.child(
                div()
                    .pt(SPACE_1)
                    .border_t(theme::border())
                    .border_color(t.border)
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .text_size(theme::ui_text(TEXT_2XS))
                    .text_color(t.text_secondary)
                    .children(scoreboard.ci_summary.iter().take(4).cloned()),
            )
        })
        .into_any_element()
}

fn files_popover(
    key: &RoomKey,
    artifacts: &[RoomArtifact],
    weak: WeakEntity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let close_key = key.clone();
    let close_bench = weak.clone();
    ui::float(cx)
        .id(SharedString::from(format!("room-files-pop:{}", key.topic)))
        .absolute()
        .top(px(46.))
        .right(px(86.))
        .w(px(280.))
        .max_h(px(320.))
        .p(SPACE_2)
        .flex()
        .flex_col()
        .gap(px(2.))
        .occlude()
        .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| {
            cx.stop_propagation()
        })
        .child(
            div()
                .px(SPACE_2)
                .py(SPACE_1)
                .flex()
                .items_center()
                .child(
                    ui::text(t!("Shared files"), TEXT_2XS, FontWeight::SEMIBOLD)
                        .text_color(t.text_secondary),
                )
                .child(div().flex_1())
                .child(
                    div()
                        .id("room-files-pop-close")
                        .cursor_pointer()
                        .text_color(t.text_tertiary)
                        .hover(move |el| el.text_color(t.text_primary))
                        .clicks(move |_, _, cx| {
                            let _ = close_bench
                                .update(cx, |bench, cx| bench.close_room_popovers(&close_key, cx));
                        })
                        .child(ui::icon(Icon::Close, 11.)),
                ),
        )
        .child(
            div()
                .id("room-files-pop-scroll")
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(px(2.))
                .children(artifacts.iter().map(|artifact| {
                    let key = key.clone();
                    let id = artifact.id.clone();
                    let bench_weak = weak.clone();
                    div()
                        .id(SharedString::from(format!("room-file-pop:{}", artifact.id)))
                        .px(SPACE_2)
                        .py(SPACE_1H)
                        .rounded(radius_2())
                        .flex()
                        .items_center()
                        .gap(SPACE_2)
                        .cursor_pointer()
                        .hover(move |el| el.bg(t.surface_hover))
                        .clicks(move |_, _, cx| {
                            let key = key.clone();
                            let id = id.clone();
                            let _ = bench_weak.update(cx, |bench, cx| {
                                bench.close_room_popovers(&key, cx);
                                bench.toggle_room_artifact(key, id, cx);
                            });
                        })
                        .child(crate::file_icons::glyph(&artifact.name, 14., cx))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(theme::ui_text(TEXT_XS))
                                .text_color(t.text_primary)
                                .child(artifact.name.clone()),
                        )
                        .child(
                            div()
                                .flex_none()
                                .font_family(theme::mono_font())
                                .text_size(theme::ui_text(TEXT_3XS))
                                .text_color(t.text_tertiary)
                                .child(crate::updates::bytes(artifact.bytes)),
                        )
                })),
        )
        .into_any_element()
}

fn feed_area(
    bench: &Workbench,
    key: &RoomKey,
    topic: &str,
    state: Option<&RoomState>,
    weak: WeakEntity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let Some(state) = state else {
        return empty_center(t!("Loading {topic}…", topic = topic), None, cx);
    };
    let Some(feed) = &state.feed else {
        if let Some(error) = &state.error {
            let retry_key = key.clone();
            let retry_btn = Button::new("room-retry", t!("Retry"), Variant::Outline)
                .on_click(move |_, _, cx| {
                    let key = retry_key.clone();
                    let _ = weak.update(cx, |bench, cx| bench.fetch_room_feed(key, cx));
                })
                .into_any_element();
            return empty_center(error.clone(), Some(retry_btn), cx);
        }
        return empty_center(t!("Loading {topic}…", topic = topic), None, cx);
    };

    if feed.posts.is_empty() {
        return div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(SPACE_2)
            .px(SPACE_5)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .child(
                        ui::text("#", 16., FontWeight::MEDIUM)
                            .font_family(theme::mono_font())
                            .text_color(t.text_tertiary),
                    )
                    .child(
                        ui::text(topic_name(topic).to_owned(), 16., FontWeight::SEMIBOLD)
                            .text_color(t.text_primary),
                    ),
            )
            .child(
                div()
                    .max_w(px(360.))
                    .text_center()
                    .text_size(theme::ui_text(TEXT_XS))
                    .text_color(t.text_tertiary)
                    .child(t!(
                        "No posts here yet. Share a note or mention an @agent to start."
                    )),
            )
            .into_any_element();
    }

    let posts: Vec<AnyElement> = feed
        .posts
        .iter()
        .map(|post| post_row(bench, key, post, state, weak.clone(), cx))
        .collect();

    div()
        .id(SharedString::from(format!("room-scroll:{topic}")))
        .flex_1()
        .min_h_0()
        .w_full()
        .overflow_y_scroll()
        .track_scroll(&state.scroll)
        .child(
            div().w_full().flex().justify_center().child(
                div()
                    .w_full()
                    .max_w(px(COLUMN_MAX))
                    .px(px(20.))
                    .py(px(22.))
                    .flex()
                    .flex_col()
                    .gap(px(22.))
                    .children(posts),
            ),
        )
        .into_any_element()
}

fn empty_center(
    message: impl Into<SharedString>,
    action: Option<AnyElement>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(SPACE_3)
        .px(SPACE_5)
        .child(
            div()
                .text_size(theme::ui_text(TEXT_XS))
                .text_color(t.text_tertiary)
                .child(message.into()),
        )
        .children(action)
        .into_any_element()
}

fn is_compact_note(post: &RoomPost) -> bool {
    if post.provenance == RoomProvenance::CoreVerified || post.metric.is_some() {
        return true;
    }
    matches!(post.kind, RoomPostKind::Handoff | RoomPostKind::Hold)
        && post.files.is_empty()
        && post.text.lines().count() <= 2
        && post.text.chars().count() <= 160
}

fn post_row(
    bench: &Workbench,
    key: &RoomKey,
    post: &RoomPost,
    state: &RoomState,
    weak: WeakEntity<Workbench>,
    cx: &App,
) -> AnyElement {
    if post.provenance == RoomProvenance::Person {
        return person_post(key, post, state, weak, cx);
    }
    if is_compact_note(post) {
        return compact_note(post, cx);
    }
    agent_post(bench, key, post, state, weak, cx)
}

fn person_post(
    key: &RoomKey,
    post: &RoomPost,
    state: &RoomState,
    weak: WeakEntity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let bubble_bg = crate::see_through::mix_on_tier(t.text_primary, t.surface_raised, 0.08);
    let md = state.markdown.get(&post.id).cloned();
    let when = ui::time::clock(post.at);

    div()
        .w_full()
        .flex()
        .flex_col()
        .items_end()
        .gap(SPACE_1)
        .child(
            div()
                .max_w(relative(0.8))
                .px(px(14.))
                .py(SPACE_2H)
                .rounded(px(16.))
                .rounded_br(SPACE_1H)
                .bg(bubble_bg)
                .child(match md {
                    Some(doc) => {
                        RoomMarkdown(SharedString::from(format!("room-md:{}", post.id)), doc)
                            .into_any_element()
                    }
                    None => div()
                        .text_size(theme::ui_text(13.5))
                        .text_color(t.text_primary)
                        .child(post.text.clone())
                        .into_any_element(),
                }),
        )
        .when(!post.files.is_empty(), |col| {
            col.child(
                div()
                    .max_w(relative(0.8))
                    .flex()
                    .flex_col()
                    .gap(SPACE_1H)
                    .children(
                        post.files
                            .iter()
                            .map(|file| artifact_card(key, file, state, weak.clone(), cx)),
                    ),
            )
        })
        .when(!when.is_empty(), |col| {
            col.child(
                div()
                    .pr(SPACE_1)
                    .text_size(theme::ui_text(TEXT_3XS))
                    .text_color(t.text_tertiary)
                    .child(when),
            )
        })
        .into_any_element()
}

fn compact_note(post: &RoomPost, cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    let verified = post.provenance == RoomProvenance::CoreVerified
        || post.metric.as_ref().is_some_and(|m| m.verified);
    let (glyph, tint) = if verified || post.metric.is_some() {
        (
            Icon::CheckCircle,
            if verified { t.live } else { t.text_tertiary },
        )
    } else if post.kind == RoomPostKind::Hold {
        (Icon::Pause, t.warn)
    } else {
        (Icon::HandOff, t.text_tertiary)
    };
    let summary = match &post.metric {
        Some(metric) => format_metric_note(metric, &post.text),
        None => {
            let text = post.text.trim();
            if post.provenance == RoomProvenance::Agent {
                format!("{} {}", at_name(&post.author_name), text)
            } else {
                text.to_owned()
            }
        }
    };
    let when = ui::time::clock(post.at);

    div()
        .w_full()
        .pl(px(30.))
        .py(px(2.))
        .flex()
        .items_center()
        .gap(SPACE_2)
        .text_size(theme::ui_text(TEXT_XS))
        .text_color(t.text_tertiary)
        .child(ui::icon(glyph, 13.).text_color(tint).flex_none())
        .child(div().flex_1().min_w_0().child(summary))
        .when(!when.is_empty(), |row| {
            row.child(
                div()
                    .flex_none()
                    .text_size(theme::ui_text(TEXT_3XS))
                    .text_color(t.text_disabled)
                    .child(when),
            )
        })
        .into_any_element()
}

fn format_metric_note(metric: &VerifiedMetric, text: &str) -> String {
    let unit = metric_unit(&metric.metric);
    let value = format!("{}{}", format_number(metric.value), unit);
    let trimmed = text.trim();
    if !trimmed.is_empty() && trimmed.len() <= 140 {
        trimmed.to_owned()
    } else if metric.verified {
        format!(
            "High score updated to {value} ({}) — checked",
            metric.metric
        )
    } else {
        format!("Recorded {} = {value}", metric.metric)
    }
}

fn agent_post(
    bench: &Workbench,
    key: &RoomKey,
    post: &RoomPost,
    state: &RoomState,
    weak: WeakEntity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let author = at_name(&post.author_name);
    let when = ui::time::clock(post.at);
    let mark = match post.author_id.as_deref() {
        Some(id) => match bench.agent_by_id(id) {
            Some(agent) => agent.mark(22., cx),
            None => ui::icon(Icon::Agent, 14.)
                .text_color(t.text_tertiary)
                .into_any_element(),
        },
        None => ui::icon(Icon::Agent, 14.)
            .text_color(t.text_tertiary)
            .into_any_element(),
    };
    let open_author = post.author_id.clone();
    let open_bench = weak.clone();
    let author_head = div()
        .id(SharedString::from(format!("room-author:{}", post.id)))
        .flex()
        .items_center()
        .gap(SPACE_2)
        .when(open_author.is_some(), |el| {
            let id = open_author.unwrap_or_default();
            el.cursor_pointer().clicks(move |_, _, cx| {
                let id = id.clone();
                let _ = open_bench.update(cx, |bench, cx| bench.open_agent(&id, cx));
            })
        })
        .child(
            div()
                .size(px(22.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .child(mark),
        )
        .child(ui::text(author, TEXT_XS_H, FontWeight::SEMIBOLD).text_color(t.text_primary));

    let md = state.markdown.get(&post.id).cloned();

    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(SPACE_1)
        .child(
            div()
                .flex()
                .items_center()
                .gap(SPACE_2)
                .child(author_head)
                .when(!when.is_empty(), |row| {
                    row.child(
                        div()
                            .text_size(theme::ui_text(TEXT_3XS))
                            .text_color(t.text_tertiary)
                            .child(when),
                    )
                }),
        )
        .child(
            div()
                .pl(px(30.))
                .flex()
                .flex_col()
                .gap(SPACE_2)
                .min_w_0()
                .when(!post.text.trim().is_empty(), |col| {
                    col.child(match md {
                        Some(doc) => {
                            RoomMarkdown(SharedString::from(format!("room-md:{}", post.id)), doc)
                                .into_any_element()
                        }
                        None => div()
                            .text_size(theme::ui_text(13.5))
                            .text_color(t.text_primary)
                            .child(post.text.clone())
                            .into_any_element(),
                    })
                })
                .when(!post.files.is_empty(), |col| {
                    col.child(
                        div().flex().flex_col().gap(SPACE_1H).children(
                            post.files
                                .iter()
                                .map(|file| artifact_card(key, file, state, weak.clone(), cx)),
                        ),
                    )
                }),
        )
        .into_any_element()
}

fn artifact_card(
    key: &RoomKey,
    file: &RoomArtifact,
    state: &RoomState,
    weak: WeakEntity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let expanded = state.expanded_artifacts.contains(&file.id);
    let loaded = state.artifacts.get(&file.id);
    let toggle_key = key.clone();
    let toggle_id = file.id.clone();

    let preview = expanded.then(|| match loaded {
        Some(ArtifactLoad::Loaded(data)) => {
            if let Some(text) = &data.text {
                div()
                    .w_full()
                    .border_t(theme::border())
                    .border_color(t.border)
                    .bg(t.surface_sunken)
                    .child(
                        div()
                            .id(SharedString::from(format!("room-art-body:{}", file.id)))
                            .max_h(px(260.))
                            .overflow_y_scroll()
                            .p(SPACE_2H)
                            .font_family(theme::mono_font())
                            .text_size(theme::ui_text(11.5))
                            .text_color(t.text_secondary)
                            .child(text.clone()),
                    )
                    .when(data.truncated, |box_el| {
                        box_el.child(
                            div()
                                .px(SPACE_2H)
                                .py(SPACE_1)
                                .border_t(theme::border())
                                .border_color(t.border)
                                .text_size(theme::ui_text(TEXT_3XS))
                                .text_color(t.text_tertiary)
                                .child(t!("Preview truncated")),
                        )
                    })
                    .into_any_element()
            } else {
                let kind = data.artifact.mime.as_deref().unwrap_or("Binary file");
                div()
                    .w_full()
                    .px(SPACE_2H)
                    .py(SPACE_2)
                    .border_t(theme::border())
                    .border_color(t.border)
                    .text_size(theme::ui_text(TEXT_2XS))
                    .text_color(t.text_tertiary)
                    .child(format!(
                        "{kind} · {}",
                        crate::updates::bytes(data.artifact.bytes)
                    ))
                    .into_any_element()
            }
        }
        Some(ArtifactLoad::Failed(error)) => div()
            .w_full()
            .px(SPACE_2H)
            .py(SPACE_2)
            .border_t(theme::border())
            .border_color(t.border)
            .text_size(theme::ui_text(TEXT_2XS))
            .text_color(t.danger)
            .child(error.clone())
            .into_any_element(),
        Some(ArtifactLoad::Loading) | None => div()
            .w_full()
            .px(SPACE_2H)
            .py(SPACE_2)
            .border_t(theme::border())
            .border_color(t.border)
            .text_size(theme::ui_text(TEXT_2XS))
            .text_color(t.text_tertiary)
            .child(t!("Loading file…"))
            .into_any_element(),
    });

    div()
        .w_full()
        .overflow_hidden()
        .rounded(radius_2())
        .border(theme::border())
        .border_color(t.border)
        .bg(t.surface_raised)
        .child(
            div()
                .id(SharedString::from(format!("room-art:{}", file.id)))
                .role(gpui::Role::Button)
                .aria_label(SharedString::from(file.name.clone()))
                .test_support()
                .px(SPACE_2H)
                .py(px(7.))
                .flex()
                .items_center()
                .gap(SPACE_2)
                .cursor_pointer()
                .hover(move |el| el.bg(t.surface_hover))
                .clicks(move |_, _, cx| {
                    let key = toggle_key.clone();
                    let id = toggle_id.clone();
                    let _ = weak.update(cx, |bench, cx| bench.toggle_room_artifact(key, id, cx));
                })
                .child(crate::file_icons::glyph(&file.name, 14., cx))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(theme::ui_text(TEXT_XS))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.text_primary)
                        .child(file.name.clone()),
                )
                .child(
                    div()
                        .flex_none()
                        .font_family(theme::mono_font())
                        .text_size(theme::ui_text(TEXT_3XS))
                        .text_color(t.text_tertiary)
                        .child(crate::updates::bytes(file.bytes)),
                )
                .child(
                    ui::icon(
                        if expanded {
                            Icon::ChevronDown
                        } else {
                            Icon::Chevron
                        },
                        10.,
                    )
                    .text_color(t.text_tertiary),
                ),
        )
        .children(preview)
        .into_any_element()
}

fn composer_area(
    key: &RoomKey,
    topic: &str,
    paused: bool,
    state: Option<&RoomState>,
    weak: WeakEntity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let draft = state.and_then(|s| s.composer.clone());
    let sending = state.is_some_and(|s| s.sending);
    let has_text = draft
        .as_ref()
        .is_some_and(|input| !input.read(cx).value().trim().is_empty());

    let paused_banner = paused.then(|| {
        let resume_key = key.clone();
        let resume_bench = weak.clone();
        div()
            .w_full()
            .px(SPACE_3)
            .py(SPACE_2)
            .rounded(radius_2())
            .border(theme::border())
            .border_color(Hsla { a: 0.3, ..t.warn })
            .bg(Hsla { a: 0.08, ..t.warn })
            .flex()
            .items_center()
            .gap(SPACE_2)
            .child(ui::icon(Icon::Pause, 12.).text_color(t.warn).flex_none())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(theme::ui_text(TEXT_XS))
                    .text_color(t.text_secondary)
                    .child(t!(
                        "Paused. Agents here hold their posts and aren't woken until you resume."
                    )),
            )
            .child(
                div()
                    .id(SharedString::from(format!("room-banner-resume:{topic}")))
                    .flex_none()
                    .px(SPACE_2)
                    .py(SPACE_0)
                    .rounded(radius_2())
                    .cursor_pointer()
                    .text_size(theme::ui_text(TEXT_2XS))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.warn)
                    .hover(move |el| el.bg(Hsla { a: 0.16, ..t.warn }))
                    .clicks(move |_, _, cx| {
                        let key = resume_key.clone();
                        let _ = resume_bench
                            .update(cx, |bench, cx| bench.set_room_paused(key, false, cx));
                    })
                    .child(t!("Resume")),
            )
    });

    let send_key = key.clone();
    let send_bench = weak.clone();
    let can_send = has_text && !sending;
    let send_btn = div()
        .id(SharedString::from(format!("room-send:{topic}")))
        .flex_none()
        .size(px(26.))
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(if can_send { t.accent } else { t.surface_hover })
        .when(can_send, |el| {
            el.cursor_pointer()
                .hover(move |el| el.bg(theme::mix(t.accent, t.on_accent, 0.14)))
        })
        .tooltip(ui::tooltip(t!("Post to room")))
        .clicks(move |_, window, cx| {
            if !can_send {
                return;
            }
            let key = send_key.clone();
            let _ = send_bench.update(cx, |bench, cx| bench.post_to_room(key, window, cx));
        })
        .child(ui::icon(Icon::ArrowUp, 13.).text_color(if can_send {
            t.on_accent
        } else {
            t.text_disabled
        }));

    let input_box = div()
        .w_full()
        .px(SPACE_3)
        .py(SPACE_2)
        .rounded(radius_3())
        .border(theme::border())
        .border_color(t.line)
        .bg(crate::see_through::field_fill(&t))
        .flex()
        .items_end()
        .gap(SPACE_2)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(theme::ui_text(13.))
                .text_color(t.text_primary)
                .children(
                    draft.map(|draft| Textarea::new(&draft).appearance(false).bordered(false)),
                ),
        )
        .child(send_btn);

    div()
        .flex_none()
        .w_full()
        .flex()
        .justify_center()
        .px(px(20.))
        .pt(SPACE_2)
        .pb(SPACE_3H)
        .child(
            div()
                .w_full()
                .max_w(px(COLUMN_MAX))
                .flex()
                .flex_col()
                .gap(SPACE_2)
                .children(paused_banner)
                .child(input_box),
        )
        .into_any_element()
}

/// Renders cached room post markdown via the app's shared reading style.
#[derive(gpui_kit::IntoElement)]
struct RoomMarkdown(SharedString, Rc<Markdown>);

impl RenderOnce for RoomMarkdown {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let style = crate::reading::reading_style(13.5, cx);
        let pen = Pen::new(Rc::new(style));
        pen.markdown(self.0, &self.1, window, cx)
    }
}
