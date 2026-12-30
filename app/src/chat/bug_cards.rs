//! Bug reports an agent drafted, each waiting over its chat's composer for the person to read
//! over, edit, and file on Sikemux's public tracker or discard. Nothing leaves the host before
//! they press submit.

use std::collections::{HashMap, HashSet};

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, App, ClipboardItem, Context, Div, Entity, FontWeight, InteractiveElement,
    IntoElement, ParentElement, SharedString, StatefulInteractiveElement, Styled, WeakEntity,
    Window,
};
use sikemux_calls::bug_reports::{
    BugDiagnosticsSnapshot, BugReportCancelParams, BugReportDiagnoseParams,
    BugReportPendingApproval,
};
use sikemux_calls::call;

use crate::bug_ui::{self, At, Filed, Form};
use crate::icons::Icon;
use crate::theme::{
    self, Tokens, SPACE_1H, SPACE_2, SPACE_2H, SPACE_3, SPACE_3H, TEXT_2XS_H, TEXT_SM, TEXT_XS,
};
use crate::toast;
use crate::ui::{self, Clicks};
use crate::workbench::Workbench;

pub struct BugCards {
    drafts: HashMap<String, Draft>,
    /// Reports filed from a card, each kept as a line until dismissed.
    receipts: Vec<Receipt>,
    /// The cards' redraw, which the chats' feet and the calls page already watch for the
    /// Vault's cards.
    signal: Entity<()>,
}

/// An agent's draft with the person's edits on it.
struct Draft {
    report: BugReportPendingApproval,
    form: Form,
    /// The diagnostics read for a draft that came without, for when the person adds them.
    read: Option<BugDiagnosticsSnapshot>,
    /// Kept though the core does not list it: it is being filed, or was not and is due back.
    held: bool,
}

impl Draft {
    fn diagnostics(&self) -> Option<&BugDiagnosticsSnapshot> {
        self.report.diagnostics.as_ref().or(self.read.as_ref())
    }
}

struct Receipt {
    /// The chats it shows in, as its draft did.
    agent: String,
    shown_in: Vec<String>,
    filed: Filed,
}

impl BugCards {
    pub fn new(signal: Entity<()>) -> Self {
        Self {
            drafts: HashMap::new(),
            receipts: Vec::new(),
            signal,
        }
    }

    pub(crate) fn notify(&self, cx: &mut App) {
        self.signal.update(cx, |_, cx| cx.notify());
    }
}

fn redraw(bench: &mut Workbench, cx: &mut Context<Workbench>) {
    bench.bug_cards.notify(cx);
}

/// Keeps a form for each draft waiting, and drops those answered elsewhere.
pub fn sync(bench: &mut Workbench, window: &mut Window, cx: &mut Context<Workbench>) {
    if bench.bug_cards.drafts.is_empty() && bench.feeds.bug_reports().next().is_none() {
        return;
    }
    let live: HashSet<&str> = (bench.feeds.bug_reports())
        .map(|report| report.id.as_str())
        .collect();
    let before = bench.bug_cards.drafts.len();
    // The core takes a draft out while it files it, and puts it back if that fails.
    (bench.bug_cards.drafts).retain(|id, draft| draft.held || live.contains(id.as_str()));
    let mut changed = bench.bug_cards.drafts.len() != before;
    let mut fresh = Vec::new();
    for report in bench.feeds.bug_reports() {
        match bench.bug_cards.drafts.get_mut(&report.id) {
            Some(draft) => {
                draft.held = draft.form.busy;
                if draft.report.shown_in != report.shown_in {
                    draft.report.shown_in.clone_from(&report.shown_in);
                    changed = true;
                }
            }
            None => fresh.push(report.clone()),
        }
    }
    for report in fresh {
        let form = Form::new(
            &report.title,
            &report.body,
            report.area,
            report.include_diagnostics,
            false,
            redraw,
            window,
            cx,
        );
        if report.diagnostics.is_none() {
            read_diagnostics(bench, &report, cx);
        }
        (bench.bug_cards.drafts).insert(
            report.id.clone(),
            Draft {
                report,
                form,
                read: None,
                held: false,
            },
        );
        changed = true;
    }
    if changed {
        bench.bug_cards.notify(cx);
    }
}

/// Reads what would go along with a draft that came without diagnostics.
fn read_diagnostics(
    bench: &Workbench,
    report: &BugReportPendingApproval,
    cx: &mut Context<Workbench>,
) {
    let asked = (bench.chat_target(&report.agent_id)).request_typed::<call::BugReportDiagnose>(
        Some(BugReportDiagnoseParams {
            agent_id: Some(report.agent_id.clone()),
            previous_log: false,
        }),
    );
    let id = report.id.clone();
    cx.spawn(async move |bench, cx| {
        let Ok(found) = asked.await else {
            return;
        };
        let _ = bench.update(cx, |bench, cx| {
            if let Some(draft) = bench.bug_cards.drafts.get_mut(&id) {
                draft.read = Some(found);
                bench.bug_cards.notify(cx);
            }
        });
    })
    .detach();
}

fn shows_in(agent: &str, owner: &str, shown_in: &[String]) -> bool {
    owner == agent || shown_in.iter().any(|id| id == agent)
}

/// How many drafts wait on the person in `agent`'s chat.
pub(crate) fn pending_count_for(bench: &Workbench, agent: &str) -> usize {
    (bench.feeds.bug_reports())
        .filter(|report| shows_in(agent, &report.agent_id, &report.shown_in))
        .count()
}

/// The drafts waiting in `agent`'s chat, oldest first, then the reports filed from there.
pub(crate) fn cards_for(
    bench: &Workbench,
    agent: &str,
    handle: WeakEntity<Workbench>,
    cx: &App,
) -> Vec<AnyElement> {
    let mut drafts: Vec<&Draft> = (bench.bug_cards.drafts.values())
        .filter(|draft| shows_in(agent, &draft.report.agent_id, &draft.report.shown_in))
        .collect();
    sikemux_base::sort::by(&mut drafts, |a, b| {
        (a.report.created_at, &a.report.id).cmp(&(b.report.created_at, &b.report.id))
    });
    let drafts = (drafts.into_iter()).map(|draft| card(draft, agent, &handle, cx));
    let receipts = (bench.bug_cards.receipts.iter())
        .filter(|receipt| shows_in(agent, &receipt.agent, &receipt.shown_in))
        .map(|receipt| receipt_line(receipt, &handle, cx));
    drafts.chain(receipts).collect()
}

fn submit(bench: &mut Workbench, id: String, cx: &mut Context<Workbench>) {
    let Some(draft) = bench.bug_cards.drafts.get_mut(&id) else {
        return;
    };
    if draft.form.busy {
        return;
    }
    if let Some(problem) = draft.form.problem(cx) {
        draft.form.error = Some(problem);
        bench.bug_cards.notify(cx);
        return;
    }
    draft.form.busy = true;
    draft.held = true;
    draft.form.error = None;
    let params = (draft.form).params(Some(id.clone()), draft.diagnostics().cloned(), cx);
    let title: SharedString = draft.form.title(cx).into();
    let (agent, shown_in) = (draft.report.agent_id.clone(), draft.report.shown_in.clone());
    let asked = (bench.chat_target(&agent)).request_typed::<call::BugReportSubmit>(params);
    bench.bug_cards.notify(cx);
    cx.spawn(async move |bench, cx| {
        let answer = asked.await;
        let _ = bench.update(cx, |bench, cx| {
            match answer {
                Ok(filed) => {
                    bench.bug_cards.drafts.remove(&id);
                    bench.bug_cards.receipts.push(Receipt {
                        agent,
                        shown_in,
                        filed: Filed {
                            number: filed.issue_number,
                            url: filed.issue_url.into(),
                            title,
                        },
                    });
                }
                Err(error) => not_done(bench, &id, &error, bug_ui::plain(&error), cx),
            }
            bench.bug_cards.notify(cx);
        });
    })
    .detach();
}

/// Says on the draft why it was not filed or discarded, or drops it when it was answered
/// somewhere else meanwhile.
fn not_done(
    bench: &mut Workbench,
    id: &str,
    error: &str,
    said: SharedString,
    cx: &mut Context<Workbench>,
) {
    if error.contains("no longer open") {
        bench.bug_cards.drafts.remove(id);
        bench.notify(toast::info(t!("That report was already answered.")), cx);
    } else if let Some(draft) = bench.bug_cards.drafts.get_mut(id) {
        draft.form.busy = false;
        draft.form.error = Some(said);
    }
}

fn discard(bench: &mut Workbench, id: String, cx: &mut Context<Workbench>) {
    let Some(draft) = bench.bug_cards.drafts.get_mut(&id) else {
        return;
    };
    if draft.form.busy {
        return;
    }
    draft.form.busy = true;
    draft.held = true;
    draft.form.error = None;
    let agent = draft.report.agent_id.clone();
    let asked =
        (bench.chat_target(&agent)).request_typed::<call::BugReportCancel>(BugReportCancelParams {
            approval_id: id.clone(),
            reason: None,
        });
    bench.bug_cards.notify(cx);
    cx.spawn(async move |bench, cx| {
        let answer = asked.await;
        let _ = bench.update(cx, |bench, cx| {
            match answer {
                Ok(()) => {
                    bench.bug_cards.drafts.remove(&id);
                    bench.notify(
                        toast::info(t!("Report discarded. Nothing left this host.")),
                        cx,
                    );
                }
                Err(error) => {
                    let said = t!("Could not discard it: {error}", error = &error).into();
                    not_done(bench, &id, &error, said, cx)
                }
            }
            bench.bug_cards.notify(cx);
        });
    })
    .detach();
}

/// A card in the chat's column, no wider than the issue reads well.
fn frame(child: impl IntoElement, cx: &App) -> AnyElement {
    div()
        .w_full()
        .flex()
        .justify_center()
        .child(
            div()
                .w_full()
                .max_w(super::column::rows(cx).min(px(800.)))
                .px(px(22.))
                .child(child),
        )
        .into_any_element()
}

fn card(draft: &Draft, viewer: &str, handle: &WeakEntity<Workbench>, cx: &App) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let (report, form) = (&draft.report, &draft.form);
    let id = report.id.clone();
    let at = {
        let id = id.clone();
        At::new(
            handle.clone(),
            id.clone(),
            move |bench| (bench.bug_cards.drafts.get_mut(&id)).map(|draft| &mut draft.form),
            redraw,
        )
    };
    let drafter = bug_ui::named(&report.agent_name).filter(|_| report.agent_id != viewer);
    let head = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(SPACE_2)
        .child(ui::icon(Icon::Bug, 14.).text_color(t.text_secondary))
        .child(
            ui::text(t!("Report to Sikemux"), TEXT_SM, FontWeight::SEMIBOLD)
                .text_color(t.text_primary),
        )
        .child(bug_ui::public_tag(cx))
        .children(drafter.map(|name| {
            div()
                .text_size(theme::ui_text(TEXT_2XS_H))
                .text_color(t.text_tertiary)
                .child(t!("drafted by {agent}", agent = name))
        }))
        .child(div().flex_1())
        .child(bug_ui::scrub_pill(
            &at,
            report.redactions_count,
            &report.redaction_categories,
            cx,
        ));
    let body = div()
        .p(SPACE_3H)
        .flex()
        .flex_col()
        .gap(SPACE_3)
        .child(head)
        .child(
            div()
                .flex()
                .flex_col()
                .gap(SPACE_3)
                .when(form.busy, |words| words.opacity(0.55))
                .child(bug_ui::issue(form, draft.diagnostics(), &at, cx))
                .child(bug_ui::options(form, &at, cx)),
        )
        .children(bug_ui::failure(form, cx));

    let (discarding, submitting) = (handle.clone(), handle.clone());
    let (discard_id, submit_id) = (id.clone(), id);
    let foot = div()
        .py(SPACE_2H)
        .pl(SPACE_3H)
        .pr(SPACE_2H)
        .border_t(theme::border())
        .border_color(t.line)
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(SPACE_2)
        .child(bug_ui::trust(form.busy, cx))
        .child(
            div()
                .flex()
                .items_center()
                .gap(SPACE_1H)
                .child(
                    ui::Button::new(at.id("discard"), t!("Cancel"), ui::Variant::Ghost)
                        .disabled(form.busy)
                        .on_click(move |_, _, cx| {
                            let id = discard_id.clone();
                            let _ = discarding.update(cx, |bench, cx| discard(bench, id, cx));
                        }),
                )
                .child(
                    ui::Button::new(
                        at.id("submit"),
                        bug_ui::submit_words(form.busy),
                        ui::Variant::Primary,
                    )
                    .lead(match form.busy {
                        true => ui::working(12., t.on_accent),
                        false => ui::picture(Icon::Github, 13., t.on_accent),
                    })
                    .on_click(move |_, _, cx| {
                        let id = submit_id.clone();
                        let _ = submitting.update(cx, |bench, cx| submit(bench, id, cx));
                    }),
                ),
        );
    frame(
        div()
            .w_full()
            .rounded(theme::radius_3())
            .overflow_hidden()
            .border(theme::border())
            .border_color(t.border)
            .bg(t.surface_raised)
            .flex()
            .flex_col()
            .child(body)
            .child(foot),
        cx,
    )
}

/// A report filed: its issue to open or copy, until the line is dismissed.
fn receipt_line(receipt: &Receipt, handle: &WeakEntity<Workbench>, cx: &App) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let filed = receipt.filed.clone();
    let key = filed.number;
    let (open, copy, copied) = (filed.url.clone(), filed.url.clone(), handle.clone());
    let dismissed = handle.clone();
    let thin = crate::see_through::chat_boxes_thin(&t);
    let quiet = if thin {
        t.text_primary
    } else {
        t.text_secondary
    };
    let line: Div = div()
        .w_full()
        .min_h(px(44.))
        .py(SPACE_1H)
        .pl(SPACE_3H)
        .pr(SPACE_2)
        .rounded(theme::radius_3())
        .border(theme::border())
        .border_color(crate::see_through::chat_box_border(t.border, &t))
        .bg(crate::see_through::chat_box(t.surface_raised, &t))
        .flex()
        .items_center()
        .gap(SPACE_2)
        .child(ui::icon(Icon::CheckCircle, 15.).text_color(t.live))
        .child(ui::text(t!("Filed"), TEXT_SM, FontWeight::SEMIBOLD).text_color(t.text_primary))
        .child(ui::picture(Icon::Github, 14., quiet))
        .child(
            div()
                .id(SharedString::from(format!("bug-filed-{key}")))
                .flex_none()
                .text_size(theme::ui_text(TEXT_XS))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.text_primary)
                .underline()
                .tooltip(ui::tooltip(t!("Open the issue on GitHub")))
                .clicks(move |_, _, cx| cx.open_url(&open))
                .child(filed.name()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(theme::ui_text(TEXT_XS))
                .text_color(quiet)
                .child(filed.title.clone()),
        )
        .child(
            ui::Button::new(
                SharedString::from(format!("bug-copy-{key}")),
                t!("Copy link"),
                ui::Variant::Ghost,
            )
            .icon(Icon::Copy)
            .when(thin, |button| button.ink(quiet))
            .on_click(move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(copy.to_string()));
                toast::show(&copied, toast::success(t!("Link copied.")), cx);
            }),
        )
        .child(
            ui::IconButton::new(
                SharedString::from(format!("bug-dismiss-{key}")),
                Icon::Close,
                t!("Dismiss"),
            )
            .compact()
            .when(thin, |button| button.tint(quiet))
            .on_click(move |_, _, cx| {
                let _ = dismissed.update(cx, |bench, cx| {
                    (bench.bug_cards.receipts).retain(|receipt| receipt.filed.number != key);
                    bench.bug_cards.notify(cx);
                });
            }),
        );
    frame(line, cx)
}
