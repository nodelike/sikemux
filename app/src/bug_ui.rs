//! A bug report as GitHub will show it once it is filed on Sikemux's public tracker, which the
//! person reads over and can edit before anything leaves the host: an agent's draft in a card
//! over its chat's composer (`chat/bug_cards.rs`), their own in a sheet
//! (`screens/bug_report.rs`).

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

use gpui_kit::base::Selectable;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::switch::Switch;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    div, linear_color_stop, linear_gradient, px, Anchor, App, AppContext, Context, Div, Entity,
    FontWeight, HighlightStyle, InteractiveElement, IntoElement, ParentElement, RenderOnce,
    SharedString, Stateful, StatefulInteractiveElement, Styled, StyledText, Subscription,
    WeakEntity, Window,
};
use gpui_transcript::{Markdown, Pen, Style};
use sikemux_calls::bug_reports::{BugDiagnosticsSnapshot, BugReportArea, BugReportSubmitParams};
use sikemux_markdown::MarkdownOptions;

use crate::icons::Icon;
use crate::motion;
use crate::theme::{
    self, Tokens, SPACE_0, SPACE_1, SPACE_1H, SPACE_2, SPACE_2H, SPACE_3, SPACE_3H, TEXT_2XS,
    TEXT_2XS_H, TEXT_3XS, TEXT_3XS_H, TEXT_MD, TEXT_XS, TEXT_XS_H,
};
use crate::ui::{self, Clicks};
use crate::workbench::Workbench;

/// The tracker reports are filed on, which anyone can read.
pub(crate) const REPO: &str = "nodelike/sikemux";
/// The longest title and body the core sends.
pub(crate) const TITLE_MAX: usize = 120;
const BODY_MAX: usize = 4000;
/// How tall the body reads or is written before it scrolls.
const BODY_HEIGHT: f32 = 132.;

const AREAS: [BugReportArea; 8] = [
    BugReportArea::Chat,
    BugReportArea::Terminal,
    BugReportArea::Browser,
    BugReportArea::Mobile,
    BugReportArea::Updates,
    BugReportArea::Sync,
    BugReportArea::Plugins,
    BugReportArea::Other,
];

/// What the core's scrubber writes where it took a private value out.
const STAND_INS: [&str; 12] = [
    "<workspace>",
    "<home>",
    "<repo>",
    "<branch>",
    "<host>",
    "<user>",
    "<email>",
    "<phone>",
    "<token>",
    "<private-key>",
    "<redacted>",
    "<pii-redacted>",
];

/// GitHub's markdown with markup left as typed, since a stand-in is written like a tag.
const AS_FILED: MarkdownOptions = MarkdownOptions {
    html_as_text: true,
    file_links: false,
    html_images: false,
    html_layout: false,
    ..crate::reading::OPTIONS
};

/// Where `text` has a scrubbed value's stand-in, in order.
fn stand_ins(text: &str) -> Vec<Range<usize>> {
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(at) = text.get(from..).and_then(|rest| rest.find('<')) {
        let start = from + at;
        let rest = text.get(start..).unwrap_or_default();
        let word = (STAND_INS.iter()).find(|word| rest.starts_with(**word));
        from = start + word.map_or(1, |word| word.len());
        if word.is_some() {
            found.push(start..from);
        }
    }
    found
}

/// The green a stand-in is drawn in, so what the host took out shows at a glance.
fn stand_in_look(cx: &App) -> HighlightStyle {
    let live = Tokens::get(cx).live;
    HighlightStyle {
        color: Some(live),
        background_color: Some(live.opacity(0.1)),
        ..HighlightStyle::default()
    }
}

/// `text` with each stand-in in green.
fn scrubbed(text: impl Into<SharedString>, cx: &App) -> StyledText {
    let text = text.into();
    let look = stand_in_look(cx);
    let marks: Vec<_> = (stand_ins(&text).into_iter())
        .map(|range| (range, look))
        .collect();
    StyledText::new(text).with_highlights(marks)
}

/// How the body reads: GitHub's issue text, a size down from the chat's.
fn filed_style(cx: &App) -> Style {
    let t = Tokens::get(cx);
    let look = stand_in_look(cx);
    Style {
        line_height: 1.52,
        gap: px(8.),
        code_ink: t.text_primary,
        mark_ground: t.surface_hover,
        tints: Some(Rc::new(move |text| {
            (stand_ins(text).into_iter())
                .map(|range| (range, look))
                .collect()
        })),
        ..crate::reading::reading_style(TEXT_XS_H, cx)
    }
}

/// A report filed: its issue on the tracker.
#[derive(Clone)]
pub(crate) struct Filed {
    pub(crate) number: i64,
    pub(crate) url: SharedString,
    pub(crate) title: SharedString,
}

impl Filed {
    /// The issue as GitHub names it.
    pub(crate) fn name(&self) -> SharedString {
        format!("{REPO}#{}", self.number).into()
    }
}

/// A report being read over or written, and how its box stands.
pub(crate) struct Form {
    title: Entity<InputState>,
    body: Entity<TextareaState>,
    handle: Entity<InputState>,
    area: BugReportArea,
    /// Whether the diagnostics go with it, and whether they are unfolded to read.
    attach: bool,
    unfolded: bool,
    editing: bool,
    credit: bool,
    pub(crate) busy: bool,
    pub(crate) error: Option<SharedString>,
    /// The body as it reads, parsed again only once it has changed.
    read: RefCell<Option<(String, Rc<Markdown>)>>,
    _typed: [Subscription; 3],
}

impl Form {
    /// A form holding `title` and `body`, open for writing when `editing`. `redraw` draws
    /// what shows it again once something is typed.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        title: &str,
        body: &str,
        area: BugReportArea,
        attach: bool,
        editing: bool,
        redraw: fn(&mut Workbench, &mut Context<Workbench>),
        window: &mut Window,
        cx: &mut Context<Workbench>,
    ) -> Self {
        let title = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t!("A short title"))
                .default_value(title.to_owned())
        });
        let body = cx.new(|cx| {
            let mut state = TextareaState::new(window, cx)
                .auto_grow(7, 7)
                .placeholder(t!("What happened, and what you expected instead."));
            state.set_value(body.to_owned(), window, cx);
            state
        });
        let handle = cx.new(|cx| InputState::new(window, cx).placeholder("octocat"));
        let typed =
            move |bench: &mut Workbench, event: &InputEvent, cx: &mut Context<Workbench>| {
                if matches!(event, InputEvent::Change) {
                    redraw(bench, cx);
                }
            };
        let _typed = [
            cx.subscribe(&title, move |bench, _, event: &InputEvent, cx| {
                typed(bench, event, cx)
            }),
            cx.subscribe(&body, move |bench, _, event: &InputEvent, cx| {
                typed(bench, event, cx)
            }),
            cx.subscribe(&handle, move |bench, _, event: &InputEvent, cx| {
                typed(bench, event, cx)
            }),
        ];
        Self {
            title,
            body,
            handle,
            area,
            attach,
            unfolded: false,
            editing,
            credit: false,
            busy: false,
            error: None,
            read: RefCell::new(None),
            _typed,
        }
    }

    pub(crate) fn title(&self, cx: &App) -> String {
        self.title.read(cx).value().trim().to_owned()
    }

    pub(crate) fn draft_fields(&self, cx: &App) -> (String, String, BugReportArea) {
        (
            self.title.read(cx).value().to_string(),
            self.body.read(cx).value().to_string(),
            self.area,
        )
    }

    fn body(&self, cx: &App) -> String {
        self.body.read(cx).value().trim().to_owned()
    }

    /// The GitHub name to thank on the issue, without its at sign, when the person asked for it.
    fn credited(&self, cx: &App) -> Option<String> {
        let handle = self.handle.read(cx).value();
        let handle = handle.trim().trim_start_matches('@');
        (self.credit && !handle.is_empty()).then(|| handle.to_owned())
    }

    /// Puts the keyboard in the title, as a form opened for writing starts.
    pub(crate) fn focus_title(&self, window: &mut Window, cx: &mut App) {
        self.title.update(cx, |title, cx| title.focus(window, cx));
    }

    /// Why it cannot be sent as it stands.
    pub(crate) fn problem(&self, cx: &App) -> Option<SharedString> {
        let (title, body) = (self.title(cx), self.body(cx));
        let handle = self.credited(cx);
        let named = handle.as_deref().is_none_or(|handle| {
            handle.len() <= 39
                && !handle.starts_with('-')
                && !handle.ends_with('-')
                && (handle.chars()).all(|letter| letter.is_ascii_alphanumeric() || letter == '-')
        });
        let problem = if title.is_empty() {
            t!("Give it a title first.").to_owned()
        } else if body.is_empty() {
            t!("Say what happened first.").to_owned()
        } else if title.chars().count() > TITLE_MAX {
            t!("The title is over {max} characters.", max = TITLE_MAX)
        } else if body.chars().count() > BODY_MAX {
            t!("The report is over {max} characters.", max = BODY_MAX)
        } else if !named {
            t!("A GitHub name is up to 39 letters, digits or hyphens.").to_owned()
        } else {
            return None;
        };
        Some(problem.into())
    }

    /// What the core is asked to file: the words as they stand now, for the draft `approval`
    /// or as a report of the person's own, with `diagnostics` when they go along.
    pub(crate) fn params(
        &self,
        approval: Option<String>,
        diagnostics: Option<BugDiagnosticsSnapshot>,
        cx: &App,
    ) -> BugReportSubmitParams {
        BugReportSubmitParams {
            approval_id: approval,
            title: Some(self.title(cx)),
            body: Some(self.body(cx)),
            area: Some(self.area),
            include_diagnostics: Some(self.attach),
            diagnostics: diagnostics.filter(|_| self.attach),
            credit_github_handle: self.credited(cx),
        }
    }

    fn read(&self, cx: &App) -> Rc<Markdown> {
        let body = self.body(cx);
        let mut kept = self.read.borrow_mut();
        match &*kept {
            Some((of, markdown)) if *of == body => markdown.clone(),
            _ => {
                let markdown = Rc::new(crate::reading::render_as(&body, AS_FILED));
                *kept = Some((body, markdown.clone()));
                markdown
            }
        }
    }
}

type Find = dyn for<'a> Fn(&'a mut Workbench) -> Option<&'a mut Form>;

/// Where a form is kept on the workbench, so the controls drawn for it can change it.
#[derive(Clone)]
pub(crate) struct At {
    bench: WeakEntity<Workbench>,
    /// Tells its controls from another report's.
    key: SharedString,
    find: Rc<Find>,
    redraw: fn(&mut Workbench, &mut Context<Workbench>),
}

impl At {
    pub(crate) fn new(
        bench: WeakEntity<Workbench>,
        key: impl Into<SharedString>,
        find: impl for<'a> Fn(&'a mut Workbench) -> Option<&'a mut Form> + 'static,
        redraw: fn(&mut Workbench, &mut Context<Workbench>),
    ) -> Self {
        Self {
            bench,
            key: key.into(),
            find: Rc::new(find),
            redraw,
        }
    }

    pub(crate) fn id(&self, part: &str) -> SharedString {
        format!("bug-{part}-{}", self.key).into()
    }

    fn change(
        &self,
        window: &mut Window,
        cx: &mut App,
        change: impl FnOnce(&mut Form, &mut Window, &mut Context<Workbench>),
    ) {
        let _ = self.bench.update(cx, |bench, cx| {
            if let Some(form) = (self.find)(bench) {
                change(form, window, cx);
            }
            (self.redraw)(bench, cx);
        });
    }
}

/// Says that what is filed can be read by anyone.
pub(crate) fn public_pill(cx: &App) -> Div {
    let t = Tokens::get(cx);
    div()
        .h(px(20.))
        .px(SPACE_1H)
        .flex_none()
        .flex()
        .items_center()
        .gap(SPACE_1)
        .rounded(theme::radius_1())
        .bg(t.warn.opacity(0.12))
        .text_size(theme::ui_text(TEXT_3XS_H))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(t.warn)
        .whitespace_nowrap()
        .child(ui::icon(Icon::Globe, 11.).text_color(t.warn))
        .child(t!("Public on {repo}", repo = REPO))
}

/// How much the host took out of the report before showing it, and of which kinds.
pub(crate) fn scrub_pill(at: &At, count: u32, kinds: &[String], cx: &App) -> Stateful<Div> {
    let t = Tokens::get(cx);
    let label = match count {
        0 => t!("Scrubbed on this host").to_owned(),
        1 => t!("1 value scrubbed").to_owned(),
        count => t!("{count} values scrubbed", count = count),
    };
    let tip = match (count, kinds.is_empty()) {
        (0, _) => {
            t!("Nothing private was found. It is checked once more as it is sent.").to_owned()
        }
        (_, true) => t!("Taken out on this host before you saw it, and shown in green.").to_owned(),
        (_, false) => t!(
            "Taken out on this host before you saw it: {kinds}. Each shows in green.",
            kinds = kinds.join(", ")
        ),
    };
    div()
        .id(at.id("scrubbed"))
        .h(px(20.))
        .px(SPACE_1H)
        .flex_none()
        .flex()
        .items_center()
        .gap(SPACE_1)
        .rounded(theme::radius_1())
        .text_size(theme::ui_text(TEXT_2XS))
        .text_color(t.text_secondary)
        .whitespace_nowrap()
        .hover(|style| style.bg(t.surface_hover))
        .tooltip(ui::tooltip(tip))
        .child(ui::icon(Icon::ShieldCheck, 11.).text_color(t.live))
        .child(label)
}

/// A label as GitHub draws one on an issue.
fn label(name: impl Into<SharedString>, t: &Tokens) -> Div {
    div()
        .h(px(20.))
        .px(SPACE_1H)
        .flex_none()
        .flex()
        .items_center()
        .gap(SPACE_1)
        .rounded(theme::radius_1())
        .bg(t.surface_hover)
        .font_family(theme::mono_font())
        .text_size(theme::ui_text(TEXT_3XS_H))
        .text_color(t.text_secondary)
        .whitespace_nowrap()
        .child(name.into())
}

/// The area's label, which opens the areas to pick another.
#[derive(IntoElement)]
struct AreaLabel {
    area: BugReportArea,
    open: bool,
}

impl Selectable for AreaLabel {
    fn selected(mut self, open: bool) -> Self {
        self.open = open;
        self
    }

    fn is_selected(&self) -> bool {
        self.open
    }
}

impl RenderOnce for AreaLabel {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = Tokens::get(cx).clone();
        label(format!("area:{}", self.area.as_str()), &t)
            .border(theme::border())
            .border_color(t.border_strong)
            .text_color(t.text_primary)
            .when(self.open, |label| label.bg(t.surface_chosen))
            .hover(|style| style.bg(t.surface_chosen))
            .child(ui::icon(Icon::ChevronDown, 10.).text_color(t.text_tertiary))
    }
}

/// The system the host runs, as GitHub's label names it.
fn os_label(os: &str) -> Option<&'static str> {
    let os = os.trim().to_ascii_lowercase();
    let starts = |words: &[&str]| words.iter().any(|word| os.starts_with(word));
    if starts(&["macos", "darwin", "os x", "osx"]) {
        Some("os:macos")
    } else if starts(&["linux"]) || os.contains("ubuntu") || os.contains("fedora") {
        Some("os:linux")
    } else if starts(&["win"]) {
        Some("os:windows")
    } else {
        None
    }
}

/// The system's name as its maker writes it, ahead of its version.
fn os_name(os: &str) -> String {
    match os.trim().split_once(' ') {
        Some((name, version)) if name.eq_ignore_ascii_case("macos") => format!("macOS {version}"),
        _ if os.trim().eq_ignore_ascii_case("macos") => "macOS".to_owned(),
        _ => os.trim().to_owned(),
    }
}

/// The body as it will read, in the tracker's markdown.
#[derive(IntoElement)]
struct Read(SharedString, Rc<Markdown>);

impl RenderOnce for Read {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        Pen::new(Rc::new(filed_style(cx))).markdown(self.0, &self.1, window, cx)
    }
}

/// A count of letters against the most allowed, red once over.
fn counter(count: usize, max: usize, t: &Tokens) -> Div {
    div()
        .flex_none()
        .font_family(theme::mono_font())
        .text_size(theme::ui_text(TEXT_3XS))
        .text_color(if count > max {
            t.danger
        } else {
            t.text_tertiary
        })
        .whitespace_nowrap()
        .child(format!("{count} / {max}"))
}

/// The issue as GitHub will show it: who files it, its title and labels, its words as they
/// read or as they are written, and the diagnostics folded under them.
pub(crate) fn issue(
    form: &Form,
    diagnostics: Option<&BugDiagnosticsSnapshot>,
    at: &At,
    cx: &App,
) -> Div {
    let t = Tokens::get(cx).clone();
    let by = match form.credited(cx) {
        Some(handle) => t!(
            "· new issue by sikemux-bot, reported by @{handle}",
            handle = handle
        ),
        None => t!("· new issue by sikemux-bot").to_owned(),
    };
    let mode = at.clone();
    let filer = div()
        .min_h(px(30.))
        .pt(SPACE_2)
        .pl(SPACE_3)
        .pr(SPACE_2)
        .flex()
        .items_center()
        .gap(SPACE_1H)
        .text_size(theme::ui_text(TEXT_2XS_H))
        .text_color(t.text_tertiary)
        .child(ui::picture(Icon::Github, 13., t.text_secondary))
        .child(
            div()
                .flex_none()
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.text_secondary)
                .child(REPO),
        )
        .child(div().flex_1().min_w_0().truncate().child(by))
        .child(
            ui::Segmented::words(
                at.id("mode"),
                vec![
                    (SharedString::from(t!("Preview")), None),
                    (SharedString::from(t!("Edit")), None),
                ],
                usize::from(form.editing),
            )
            .on_select(move |picked, window, cx| {
                let editing = *picked == 1;
                mode.change(window, cx, |form, window, cx| {
                    form.editing = editing;
                    if editing {
                        form.body.update(cx, |body, cx| body.focus(window, cx));
                    }
                });
            }),
        );

    let title = form.title(cx);
    let heading = div()
        .flex_1()
        .min_w_0()
        .text_size(theme::ui_text(TEXT_MD))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(t.text_primary);
    let heading = match form.editing {
        true => heading.child(
            Input::new(&form.title)
                .appearance(false)
                .bordered(false)
                .p_0()
                .text_size(theme::ui_text(TEXT_MD))
                .text_color(t.text_primary),
        ),
        false if title.is_empty() => heading
            .text_color(t.text_disabled)
            .child(t!("No title yet")),
        false => heading.child(scrubbed(title.clone(), cx)),
    };
    let headline = div()
        .pt(SPACE_1H)
        .pb(SPACE_0)
        .px(SPACE_3)
        .flex()
        .items_center()
        .gap(SPACE_2)
        .child(heading)
        .child(counter(title.chars().count(), TITLE_MAX, &t));

    let pick = at.clone();
    let area = form.area;
    let labels = div()
        .pt(SPACE_1)
        .pb(SPACE_2H)
        .px(SPACE_3)
        .flex()
        .flex_wrap()
        .items_center()
        .gap(SPACE_1H)
        .child(label("from-app", &t))
        .child(ui::menu_button(
            at.id("area"),
            Anchor::TopLeft,
            AreaLabel { area, open: false },
            move |mut popup, _, cx| {
                for choice in AREAS {
                    let pick = pick.clone();
                    popup = popup.item(
                        ui::MenuRow::new(choice.as_str())
                            .chosen(choice == area)
                            .item(cx)
                            .on_click(move |_, window, cx| {
                                pick.change(window, cx, |form, _, _| form.area = choice)
                            }),
                    );
                }
                popup
            },
        ))
        .children(
            diagnostics
                .and_then(|found| os_label(&found.os))
                .map(|os| label(os, &t)),
        )
        .children(diagnostics.map(|found| label(format!("channel:{}", found.channel), &t)));

    let words = match form.editing {
        true => {
            let count = form.body(cx).chars().count();
            div()
                .border_t(theme::border())
                .border_color(t.line_soft)
                .flex()
                .flex_col()
                .child(
                    div()
                        .px(SPACE_0)
                        .font_family(theme::mono_font())
                        .text_size(theme::ui_text(TEXT_XS))
                        .text_color(t.text_primary)
                        .child(Textarea::new(&form.body).bordered(false)),
                )
                .when(count * 5 > BODY_MAX * 4, |words| {
                    words.child(
                        div()
                            .px(SPACE_3)
                            .pb(SPACE_1H)
                            .flex()
                            .justify_end()
                            .child(counter(count, BODY_MAX, &t)),
                    )
                })
                .into_any_element()
        }
        false => {
            let read = form.read(cx);
            let empty = form.body(cx).is_empty();
            div()
                .relative()
                .border_t(theme::border())
                .border_color(t.line_soft)
                .child(
                    div()
                        .id(at.id("read"))
                        .max_h(px(BODY_HEIGHT))
                        .overflow_y_scroll()
                        .px(SPACE_3)
                        .pt(SPACE_2H)
                        .pb(SPACE_3)
                        .map(|words| match empty {
                            true => words
                                .text_size(theme::ui_text(TEXT_XS_H))
                                .text_color(t.text_disabled)
                                .child(t!("Nothing written yet.")),
                            false => words.child(Read(at.id("words"), read)),
                        }),
                )
                // Words that run on below fade out, so a cut never reads as their end.
                .child(
                    div()
                        .absolute()
                        .bottom_0()
                        .left_0()
                        .right_0()
                        .h(SPACE_3H)
                        .bg(linear_gradient(
                            180.,
                            linear_color_stop(t.surface.opacity(0.), 0.),
                            linear_color_stop(t.surface, 1.),
                        )),
                )
                .into_any_element()
        }
    };

    div()
        .w_full()
        .rounded(theme::radius_2())
        .overflow_hidden()
        .border(theme::border())
        .border_color(t.border)
        .bg(t.surface)
        .flex()
        .flex_col()
        .child(filer)
        .child(headline)
        .child(labels)
        .child(words)
        .child(attached(form, diagnostics, at, cx))
}

/// The diagnostics' row under the words: what goes along in a line, a switch to leave them
/// out, and the whole of them unfolded to read.
fn attached(form: &Form, diagnostics: Option<&BugDiagnosticsSnapshot>, at: &At, cx: &App) -> Div {
    let t = Tokens::get(cx).clone();
    let open = form.unfolded && form.attach && diagnostics.is_some();
    let about = match (form.attach, diagnostics) {
        (false, _) => t!("Not attached. Words only.").to_owned(),
        (true, None) => t!("Read again as it is sent").to_owned(),
        (true, Some(found)) => {
            let lines = found.console_errors.len();
            let log = match lines {
                0 => t!("no log lines").to_owned(),
                1 => t!("last log line").to_owned(),
                lines => t!("last {count} log lines", count = lines),
            };
            format!(
                "Sikemux {} · {} · {log}",
                found.app_version,
                os_name(&found.os)
            )
        }
    };
    let (fold, attach) = (at.clone(), at.clone());
    let row = div()
        .min_h(px(36.))
        .pl(SPACE_1H)
        .pr(SPACE_2H)
        .flex()
        .items_center()
        .gap(SPACE_2)
        .border_t(theme::border())
        .border_color(t.line_soft)
        .child(
            div()
                .id(at.id("fold"))
                .aria_label(t!("Diagnostics"))
                .test_support()
                .h(px(24.))
                .px(SPACE_1H)
                .flex_none()
                .flex()
                .items_center()
                .gap(SPACE_1H)
                .rounded(theme::radius_1())
                .hover(|style| style.bg(t.surface_hover))
                .clicks(move |_, window, cx| {
                    fold.change(window, cx, |form, _, _| form.unfolded = !form.unfolded)
                })
                .child(motion::turn(
                    at.id("chevron"),
                    motion::fold_angle(open),
                    motion::DETAIL_FOLD,
                    ui::icon(Icon::Chevron, 12.).text_color(t.text_tertiary),
                ))
                .child(
                    ui::text(t!("Diagnostics"), TEXT_XS, FontWeight::MEDIUM)
                        .text_color(t.text_secondary),
                ),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(theme::ui_text(TEXT_2XS_H))
                .text_color(t.text_tertiary)
                .child(about),
        )
        .child(Switch::new(at.id("attach")).checked(form.attach).on_change(
            move |on: &bool, window: &mut Window, cx: &mut App| {
                let on = *on;
                attach.change(window, cx, |form, _, _| form.attach = on);
            },
        ));
    div().flex().flex_col().child(row).children(
        diagnostics
            .filter(|_| open)
            .map(|found| facts(found, at, cx)),
    )
}

/// Everything the diagnostics hold, as the lines that go along.
fn facts(found: &BugDiagnosticsSnapshot, at: &At, cx: &App) -> Stateful<Div> {
    let t = Tokens::get(cx).clone();
    let fact = |name: &'static str, value: String| {
        div()
            .flex()
            .gap(SPACE_2)
            .child(
                div()
                    .w(px(64.))
                    .flex_none()
                    .text_color(t.text_tertiary)
                    .child(name),
            )
            .child(div().flex_1().min_w_0().child(scrubbed(value, cx)))
    };
    let counts = &found.runtime_counts;
    let open = format!(
        "{} · {}",
        match counts.open_panes {
            1 => t!("1 pane").to_owned(),
            panes => t!("{count} panes", count = panes),
        },
        match counts.active_agents {
            1 => t!("1 agent at work").to_owned(),
            agents => t!("{count} agents at work", count = agents),
        }
    );
    let failed: Vec<String> = (counts.recent_failed_tools.iter())
        .map(|tool| format!("{} ({})", tool.method, tool.error_kind))
        .collect();
    let lines = found.console_errors.len();
    div()
        .id(at.id("facts"))
        .mx(SPACE_2H)
        .mb(SPACE_2H)
        .max_h(px(BODY_HEIGHT))
        .overflow_y_scroll()
        .p(SPACE_2H)
        .rounded(theme::radius_2())
        .border(theme::border())
        .border_color(t.border)
        .bg(t.surface_sunken)
        .flex()
        .flex_col()
        .gap(SPACE_0)
        .font_family(theme::mono_font())
        .text_size(theme::ui_text(TEXT_2XS))
        .text_color(t.text_secondary)
        .child(fact(
            "Sikemux",
            format!("{} · {}", found.app_version, found.channel),
        ))
        .child(fact(
            t!("System"),
            format!("{} · {}", os_name(&found.os), found.arch),
        ))
        .children(
            found
                .harness
                .clone()
                .map(|harness| fact(t!("Agent"), harness)),
        )
        .child(fact(t!("Open"), open))
        .when(!failed.is_empty(), |facts| {
            facts.child(fact(t!("Failed"), failed.join(", ")))
        })
        .children(
            found
                .crash_summary
                .clone()
                .map(|crash| fact(t!("Crash"), crash)),
        )
        .when(lines > 0, |facts| {
            facts
                .child(
                    div()
                        .pt(SPACE_1H)
                        .text_color(t.text_tertiary)
                        .child(match lines {
                            1 => t!("Console · last line").to_owned(),
                            lines => t!("Console · last {count} lines", count = lines),
                        }),
                )
                .children(
                    (found.console_errors.iter())
                        .map(|line| div().child(scrubbed(line.clone(), cx))),
                )
        })
}

/// Under the issue: thanking the person by their GitHub name, and filing it under their own
/// account on GitHub in place of the bot's.
pub(crate) fn options(form: &Form, at: &At, cx: &App) -> Div {
    let t = Tokens::get(cx).clone();
    let credit = at.clone();
    let (title, body) = (form.title(cx), form.body(cx));
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(SPACE_2)
        .child(Switch::new(at.id("credit")).checked(form.credit).on_change(
            move |on: &bool, window: &mut Window, cx: &mut App| {
                let on = *on;
                credit.change(window, cx, |form, window, cx| {
                    form.credit = on;
                    if on {
                        form.handle
                            .update(cx, |handle, cx| handle.focus(window, cx));
                    }
                });
            },
        ))
        .child(
            div()
                .text_size(theme::ui_text(TEXT_2XS_H))
                .text_color(t.text_secondary)
                .child(t!("Credit my GitHub name")),
        )
        .when(form.credit, |row| {
            row.child(
                div()
                    .w(px(132.))
                    .child(ui::Field::new(&form.handle).small().mono()),
            )
        })
        .child(div().flex_1())
        .child(
            div()
                .id(at.id("github"))
                .flex_none()
                .flex()
                .items_center()
                .gap(SPACE_1)
                .text_size(theme::ui_text(TEXT_2XS_H))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.text_secondary)
                .hover(|style| style.text_color(t.text_primary))
                .tooltip(ui::tooltip(t!(
                    "Opens a new issue with these words on GitHub, to file under your own account"
                )))
                .clicks(move |_, _, cx| cx.open_url(&own_issue(&title, &body)))
                .child(t!("Open in GitHub instead"))
                .child(ui::icon(Icon::ExternalLink, 11.)),
        )
}

/// GitHub's new-issue page holding the report's words, as much of them as an address carries.
fn own_issue(title: &str, body: &str) -> String {
    let page = format!("https://github.com/{REPO}/issues/new");
    let mut body = body;
    loop {
        let address = url::Url::parse_with_params(&page, [("title", title), ("body", body)])
            .map(String::from)
            .unwrap_or_else(|_| page.clone());
        if address.len() <= 7000 || body.is_empty() {
            return address;
        }
        body = body
            .get(..body.floor_char_boundary(body.len() * 3 / 4))
            .unwrap_or_default();
    }
}

/// Why a report was not filed, in red under it.
pub(crate) fn failure(form: &Form, cx: &App) -> Option<Div> {
    let t = Tokens::get(cx);
    let error = form.error.clone()?;
    Some(
        div()
            .flex()
            .items_start()
            .gap(SPACE_1H)
            .text_size(theme::ui_text(TEXT_XS))
            .text_color(t.danger)
            .child(
                div()
                    .pt(px(2.))
                    .child(ui::icon(Icon::Warning, 12.).text_color(t.danger)),
            )
            .child(div().flex_1().min_w_0().child(error)),
    )
}

/// What the core said went wrong, in words that say what to do next.
pub(crate) fn plain(error: &str) -> SharedString {
    let said = error.to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|word| said.contains(word));
    if has(&["not configured", "(503", "unavailable"]) {
        t!("Sikemux is not taking reports right now, so nothing was sent. Try again later, or open it in GitHub instead.").into()
    } else if has(&["retry after", "(429", "too many", "rate limit"]) {
        t!("Too many reports from this host for now, so nothing was sent. Try again in a while.")
            .into()
    } else if has(&[
        "error sending request",
        "timed out",
        "connect",
        "dns",
        "offline",
    ]) {
        t!("Could not reach Sikemux, so nothing was sent. Check the connection and try again.")
            .into()
    } else {
        t!("Nothing was sent: {error}", error = error).into()
    }
}

/// The mark and words on the button that files a report, a spinner while it is on its way.
pub(crate) fn submit_words(busy: bool) -> &'static str {
    if busy {
        t!("Submitting")
    } else {
        t!("Submit to GitHub")
    }
}

/// What stands beside the buttons: who posts the issue, or that it is on its way.
pub(crate) fn trust(busy: bool, cx: &App) -> Div {
    let t = Tokens::get(cx);
    let (glyph, words) = match busy {
        true => (
            Icon::ShieldCheck,
            t!("Scrubbing once more, then posting as sikemux-bot"),
        ),
        false => (
            Icon::Lock,
            t!("Posts as sikemux-bot. No GitHub account needed."),
        ),
    };
    div()
        .flex()
        .items_center()
        .gap(SPACE_1H)
        .text_size(theme::ui_text(TEXT_2XS_H))
        .text_color(t.text_tertiary)
        .child(ui::icon(glyph, 11.5).text_color(t.text_tertiary))
        .child(words)
}

/// The agent's name when the core knows it, and never its id.
pub(crate) fn named(agent: &str) -> Option<&str> {
    agent.starts_with('@').then_some(agent)
}

/// Opens the sheet on a report about something that went wrong, for the person to finish.
pub(crate) fn report_button(
    id: impl Into<gpui_kit::ElementId>,
    start: crate::screens::bug_report::Start,
    bench: &WeakEntity<Workbench>,
) -> ui::Button {
    let bench = bench.clone();
    ui::Button::new(id, t!("Report this"), ui::Variant::Outline)
        .icon(Icon::Bug)
        .tooltip(t!(
            "Write a bug report about this, and read it over before it is filed"
        ))
        .on_click(move |_, window, cx| {
            let start = start.clone();
            let _ = bench.update(cx, |bench, cx| {
                crate::screens::bug_report::open(bench, start, window, cx)
            });
        })
}
