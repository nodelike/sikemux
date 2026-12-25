//! The sheet a person writes their own bug report in, from the Help menu, About, or something
//! that went wrong in a chat. It reads the host's scrubbed diagnostics, shows the issue as
//! GitHub will, and files it on Sikemux's public tracker once they press submit.

use std::rc::Rc;

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, ClipboardItem, Context, InteractiveElement, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, Window,
};
use sikemux_calls::bug_reports::{BugDiagnosticsSnapshot, BugReportArea, BugReportDiagnoseParams};
use sikemux_calls::call;

use crate::bug_ui::{self, At, Filed, Form};
use crate::icons::Icon;
use crate::theme::{self, Tokens, SPACE_1H, SPACE_2, SPACE_2H, SPACE_3, SPACE_5, TEXT_SM, TEXT_XS};
use crate::toast;
use crate::ui::{self, dialog, Clicks};
use crate::workbench::Workbench;

/// What the sheet opens holding.
#[derive(Clone, Default)]
pub(crate) struct Start {
    pub(crate) title: String,
    pub(crate) body: String,
    pub(crate) area: BugReportArea,
    /// The agent it is about, whose harness the diagnostics name.
    pub(crate) agent: Option<String>,
}

impl Start {
    /// A report about something that went wrong in `agent`'s chat, which the chat said as
    /// `said` and, at more length, `more`.
    pub(crate) fn about(agent: &str, said: &str, more: Option<String>) -> Self {
        let said = sikemux_base::text::one_line(said);
        let title: String = said.chars().take(bug_ui::TITLE_MAX).collect();
        let cut = (title.len() < said.len()).then_some(said);
        Self {
            title,
            body: (cut.into_iter().chain(more))
                .collect::<Vec<_>>()
                .join("\n\n"),
            area: BugReportArea::Chat,
            agent: Some(agent.to_owned()),
        }
    }
}

pub struct Reporting {
    form: Form,
    agent: Option<String>,
    diagnostics: Option<BugDiagnosticsSnapshot>,
    /// The issue, once it is filed; the sheet then says so in place of the form.
    filed: Option<Filed>,
}

fn redraw(_: &mut Workbench, cx: &mut Context<Workbench>) {
    cx.notify();
}

/// Opens the sheet, and reads the diagnostics that would go along.
pub(crate) fn open(
    bench: &mut Workbench,
    start: Start,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    let start = if start.title.is_empty() && start.body.is_empty() && start.agent.is_none() {
        bench.bug_report_draft.take().unwrap_or(start)
    } else {
        start
    };
    let form = Form::new(
        &start.title,
        &start.body,
        start.area,
        true,
        true,
        redraw,
        window,
        cx,
    );
    form.focus_title(window, cx);
    let target = match &start.agent {
        Some(agent) => bench.chat_target(agent),
        None => bench.target(),
    };
    let asked = target.request_typed::<call::BugReportDiagnose>(Some(BugReportDiagnoseParams {
        agent_id: start.agent.clone(),
        previous_log: false,
    }));
    bench.overlays.reporting_bug = Some(Reporting {
        form,
        agent: start.agent,
        diagnostics: None,
        filed: None,
    });
    cx.notify();
    cx.spawn(async move |bench, cx| {
        let Ok(found) = asked.await else {
            return;
        };
        let _ = bench.update(cx, |bench, cx| {
            if let Some(reporting) = bench.overlays.reporting_bug.as_mut() {
                reporting.diagnostics = Some(found);
                cx.notify();
            }
        });
    })
    .detach();
}

fn submit(bench: &mut Workbench, cx: &mut Context<Workbench>) {
    let Some(reporting) = bench.overlays.reporting_bug.as_mut() else {
        return;
    };
    if reporting.form.busy {
        return;
    }
    if let Some(problem) = reporting.form.problem(cx) {
        reporting.form.error = Some(problem);
        cx.notify();
        return;
    }
    reporting.form.busy = true;
    reporting.form.error = None;
    let params = (reporting.form).params(None, reporting.diagnostics.clone(), cx);
    let title: SharedString = reporting.form.title(cx).into();
    let target = match reporting.agent.clone() {
        Some(agent) => bench.chat_target(&agent),
        None => bench.target(),
    };
    let asked = target.request_typed::<call::BugReportSubmit>(params);
    cx.notify();
    cx.spawn(async move |bench, cx| {
        let answer = asked.await;
        let _ = bench.update(cx, |bench, cx| {
            let Some(reporting) = bench.overlays.reporting_bug.as_mut() else {
                return;
            };
            reporting.form.busy = false;
            match answer {
                Ok(filed) => {
                    bench.bug_report_draft = None;
                    reporting.filed = Some(Filed {
                        number: filed.issue_number,
                        url: filed.issue_url.into(),
                        title,
                    })
                }
                Err(error) => reporting.form.error = Some(bug_ui::plain(&error)),
            }
            cx.notify();
        });
    })
    .detach();
}

/// The sheet, while it is open.
pub fn view(bench: &Workbench, cx: &mut Context<Workbench>) -> Option<AnyElement> {
    let reporting = bench.overlays.reporting_bug.as_ref()?;
    let t = Tokens::get(cx).clone();
    let this = cx.entity();
    let close: dialog::Answer = {
        let this = this.clone();
        Rc::new(move |_, cx| {
            this.update(cx, |bench, cx| {
                if let Some(reporting) = bench.overlays.reporting_bug.take() {
                    if reporting.filed.is_some() {
                        bench.bug_report_draft = None;
                    } else {
                        let (title, body, area) = reporting.form.draft_fields(cx);
                        bench.bug_report_draft = (!title.trim().is_empty()
                            || !body.trim().is_empty())
                        .then_some(Start {
                            title,
                            body,
                            area,
                            agent: reporting.agent,
                        });
                    }
                }
                cx.notify();
            })
        })
    };
    if let Some(filed) = &reporting.filed {
        return Some(thanks(filed, close, cx));
    }
    let form = &reporting.form;
    let at = At::new(
        this.downgrade(),
        "sheet",
        |bench| (bench.overlays.reporting_bug.as_mut()).map(|reporting| &mut reporting.form),
        redraw,
    );
    let head = dialog::head(Some(Icon::Bug.into()), t!("Report a bug").into(), cx)
        .child(bug_ui::public_pill(cx))
        .child(div().flex_1())
        .children((reporting.diagnostics.as_ref()).map(|found| {
            bug_ui::scrub_pill(&at, found.redactions_count, &found.redaction_categories, cx)
        }));
    let note = div()
        .p(SPACE_2H)
        .rounded(theme::radius_2())
        .border(theme::border())
        .border_color(t.line)
        .flex()
        .items_start()
        .gap(SPACE_2)
        .text_size(theme::ui_text(TEXT_XS))
        .text_color(t.text_secondary)
        .child(
            div()
                .pt(px(2.))
                .child(ui::icon(Icon::InfoCircle, 13.).text_color(t.text_tertiary)),
        )
        .child(div().flex_1().min_w_0().child(t!(
            "Say what went wrong and what you expected. The diagnostics are scrubbed on this host, and your words are scrubbed once more as they are sent."
        )));
    let body = div()
        .px(SPACE_5)
        .pt(SPACE_3)
        .pb(SPACE_2)
        .flex()
        .flex_col()
        .gap(SPACE_3)
        .child(note)
        .child(
            div()
                .flex()
                .flex_col()
                .gap(SPACE_3)
                .when(form.busy, |words| words.opacity(0.55))
                .child(bug_ui::issue(form, reporting.diagnostics.as_ref(), &at, cx))
                .child(bug_ui::options(form, &at, cx)),
        )
        .children(bug_ui::failure(form, cx))
        .into_any_element();
    let send: dialog::Answer = Rc::new(move |_, cx| this.update(cx, submit));
    let foot = dialog::hinted_foot(bug_ui::trust(form.busy, cx), cx)
        .child(
            dialog::button("bug-cancel", t!("Cancel").into(), None, close.clone(), cx)
                .disabled(form.busy),
        )
        .child(
            dialog::button(
                "bug-submit",
                bug_ui::submit_words(form.busy).into(),
                Some(t.accent),
                send,
                cx,
            )
            .mark(Icon::Github)
            .busy(form.busy),
        );
    // Enter writes a line of the report, so only the button files it.
    let enter: dialog::Answer = Rc::new(|_, _| {});
    Some(dialog::framed(px(720.), head, body, foot, enter, close, cx).into_any_element())
}

/// The sheet once the report is filed: its issue, to open or copy.
fn thanks(filed: &Filed, close: dialog::Answer, cx: &mut Context<Workbench>) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let this = cx.entity().downgrade();
    let (open, copy) = (filed.url.clone(), filed.url.clone());
    let body = dialog::marked_body()
        .gap(SPACE_2)
        .child(
            div()
                .flex()
                .items_center()
                .gap(SPACE_1H)
                .child(ui::picture(Icon::Github, 14., t.text_secondary))
                .child(
                    div()
                        .id("bug-filed-link")
                        .text_size(theme::ui_text(TEXT_SM))
                        .text_color(t.text_primary)
                        .underline()
                        .tooltip(ui::tooltip(t!("Open the issue on GitHub")))
                        .clicks(move |_, _, cx| cx.open_url(&open))
                        .child(filed.name()),
                ),
        )
        .child(dialog::prose(
            t!("It is public now. Replies and the fix will show up on that issue."),
            &t,
        ))
        .into_any_element();
    let copy: dialog::Answer = Rc::new(move |_, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string(copy.to_string()));
        toast::show(&this, toast::success(t!("Link copied.")), cx);
    });
    let foot = dialog::hinted_foot(div(), cx)
        .child(dialog::button(
            "bug-copy",
            t!("Copy link").into(),
            None,
            copy,
            cx,
        ))
        .child(dialog::button(
            "bug-done",
            t!("Done").into(),
            Some(t.accent),
            close.clone(),
            cx,
        ));
    let tile = dialog::Tile {
        icon: Icon::CheckCircle,
        tint: Some(t.live),
    };
    let title = t!("Filed. Thank you.").into();
    dialog::marked_sheet(tile, title, body, foot, close.clone(), close, cx).into_any_element()
}
