//! Thoughts: one place to drop a thought and see where it went. The core picks who gets each
//! one; the page is the list of what was dropped, each with a line saying where it was sent,
//! over a composer. Nothing here asks for an approval: those stay with the chief that got it.

mod lines;
mod menus;

use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    actions, div, px, AnyElement, App, AppContext, Context, Entity, FocusHandle, Focusable,
    FontWeight, InteractiveElement, IntoElement, KeyBinding, MouseButton, MouseDownEvent,
    ParentElement, Render, ScrollHandle, SharedString, StatefulInteractiveElement, Styled,
    WeakEntity, Window,
};
use sikemux_calls::call;
use sikemux_view::intake::{
    ThoughtDumpRequest, ThoughtListRequest, ThoughtListView, ThoughtReceiptActionRequest,
    ThoughtReceiptView, ThoughtScopeLock, ThoughtSource,
};

use crate::chat::composer::Composer;
use crate::chat::Sent;
use crate::core::Target;
use crate::icons::Icon;
use crate::reads::Read;
use crate::stage_screen::Screen;
use crate::theme::{self, Tokens, TEXT_2XS_H, TEXT_SM, TEXT_XS_H};
use crate::toast;
use crate::ui;
use crate::workbench::Workbench;

actions!(thoughts_page, [Leave]);

const CONTEXT: &str = "ThoughtsPage";
/// What names the page's composer among the composers outside a chat.
pub(crate) const OWNER: &str = sikemux_view::intake::THOUGHTS_OWNER;
/// The column the time of each thought stands in.
const TIME: f32 = 52.;
/// How many thoughts the page reads, newest last.
const SHOWN: u32 = 100;

pub fn install(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", Leave, Some(CONTEXT))]);
}

/// What this window keeps of the Thoughts page.
pub struct Page {
    pub view: Option<ThoughtListView>,
    /// Holds the keys while the page is in front and its composer is not made yet.
    pub focus: FocusHandle,
    scroll: ScrollHandle,
    /// What the composer's pill keeps the core's choice within.
    scope: ThoughtScopeLock,
    foot: Option<Entity<Foot>>,
    /// Thoughts on their way to the core, by the number each left with.
    sending: Vec<Sending>,
    sent: u64,
    /// The composer's words were said rather than typed.
    pub(crate) dictated: bool,
    watching: bool,
}

struct Sending {
    number: u64,
    said: SharedString,
    attachments: Vec<String>,
}

impl Page {
    pub fn new(cx: &mut Context<Workbench>) -> Self {
        Self {
            view: None,
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            scope: ThoughtScopeLock::All,
            foot: None,
            sending: Vec::new(),
            sent: 0,
            dictated: false,
            watching: false,
        }
    }
}

/// The page's composer, a view of its own so a key typed in it draws only it again.
pub(crate) struct Foot {
    bench: WeakEntity<Workbench>,
}

impl Render for Foot {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = self.bench.update(cx, |bench, cx| {
            bench.reply_view(OWNER, t!("Dump a thought").into(), window, cx)
        });
        let Some(view) = view.ok().flatten() else {
            return div().into_any_element();
        };
        view.into_element().isolated().into_any_element()
    }
}

/// The side rail's way in, over the projects: lit while the page is in front, with a quiet dot
/// while a thought waits to be told where it goes.
pub(crate) fn rail_row(bench: &Workbench, cx: &mut Context<Workbench>) -> impl IntoElement {
    let t = Tokens::get(cx);
    let active = bench.thoughts_in_front();
    let ink = match active {
        true => t.text_primary,
        false => t.text_secondary,
    };
    let waiting = (bench.thoughts_waiting() > 0)
        .then(|| div().size(px(6.)).rounded_full().bg(t.text_tertiary));
    let row = ui::Row::new("rail-thoughts", t!("Thoughts"))
        .mark(16., ui::icon(Icon::Lightbulb, 15.).text_color(ink))
        .quiet()
        .compact(true)
        .bold(active)
        .chosen(active)
        .status(waiting)
        .on_click(cx.listener(|bench, _, _, cx| bench.open_thoughts(cx)));
    div()
        .flex_none()
        .px(theme::SPACE_2H)
        .pt(theme::SPACE_2H)
        .child(row)
}

pub fn pane(bench: &Workbench, cx: &mut Context<Workbench>) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let page = &bench.thoughts;
    let entries = page.view.as_ref().map_or(&[][..], |view| &view.entries);
    let body = match entries.is_empty() && page.sending.is_empty() {
        true if page.view.is_none() => div().flex_1().min_h_0().into_any_element(),
        true => nothing_yet(&t),
        false => transcript(bench, entries, &t, cx),
    };
    let this = cx.weak_entity();
    let taking = crate::chat::takes_drops(div(), OWNER, this.clone());
    ui::pane(cx)
        .child(
            crate::stash::takes_drops(taking, OWNER, this)
                .relative()
                .key_context(CONTEXT)
                .track_focus(&page.focus)
                .on_action(cx.listener(|bench, _: &Leave, window, cx| {
                    bench.leave_screen(window, cx);
                }))
                .size_full()
                .flex()
                .flex_col()
                .child(ui::PaneHeader::new(t!("Thoughts")))
                .child(body)
                .children(page.foot.clone().map(|foot| {
                    // A click beside the words keeps the cursor in them instead of focusing the page.
                    let keep = |_: &MouseDownEvent, window: &mut Window, _: &mut App| {
                        window.prevent_default();
                    };
                    div()
                        .flex_none()
                        .on_mouse_down(MouseButton::Left, keep)
                        .child(foot)
                }))
                .when(cx.has_active_drag(), |pane| {
                    let words = t!("Drop files to send with your thought");
                    let hint = crate::chat::drop_hint(words, OWNER, bench, cx);
                    pane.child(gpui_kit::deferred(hint))
                }),
        )
        .into_any_element()
}

/// What the page says before the first thought.
fn nothing_yet(t: &Tokens) -> AnyElement {
    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(theme::SPACE_1)
        .child(
            ui::text(t!("Nothing dumped yet"), TEXT_SM, FontWeight::MEDIUM)
                .text_color(t.text_secondary),
        )
        .child(
            ui::text(
                t!("Type or say a thought. It goes to the right @Chief, and a line here says where."),
                TEXT_XS_H,
                FontWeight::NORMAL,
            )
            .text_color(t.text_tertiary),
        )
        .into_any_element()
}

/// Every thought, oldest first, under the day it was dropped on, with the newest at the foot.
fn transcript(
    bench: &Workbench,
    entries: &[ThoughtReceiptView],
    t: &Tokens,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    use chrono::TimeZone;
    let page = &bench.thoughts;
    let targets: menus::Places = (page.view.as_ref())
        .map(|view| menus::places(&view.targets))
        .unwrap_or_default();
    let today = chrono::Local::now().date_naive();
    let mut rows: Vec<AnyElement> = Vec::with_capacity(entries.len() + 4);
    let mut day = None;
    for receipt in entries {
        let Some(at) = (chrono::Local.timestamp_millis_opt(receipt.created_at as i64)).single()
        else {
            continue;
        };
        if day.replace(at.date_naive()) != Some(at.date_naive()) {
            rows.push(day_line(at, today, t, cx));
        }
        let body = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .child(words(&receipt.raw_text, t))
            .children(files(
                &receipt.receipt_id,
                &receipt.attachments,
                &receipt.raw_text,
                cx,
            ))
            .children(lines::of(receipt, &targets, t, cx));
        rows.push(entry(ui::time::time_of_day(at), body, t));
    }
    for sending in &page.sending {
        let body = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .child(words(&sending.said, t))
            .children(files(
                &format!("sending-{}", sending.number),
                &sending.attachments,
                &sending.said,
                cx,
            ))
            .child(lines::routing(sending.number, t, cx));
        rows.push(entry(String::new(), body, t));
    }
    div()
        .id("thoughts-log")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .track_scroll(&page.scroll)
        .child(
            div()
                .min_h_full()
                .flex()
                .flex_col()
                .justify_end()
                .w_full()
                .max_w(crate::chat::column::rows(cx))
                .mx_auto()
                .px(px(crate::chat::ROW_SIDE))
                .pb(theme::SPACE_2H)
                .children(rows),
        )
        .into_any_element()
}

/// One thought: when it was dropped, then its words over where they went.
fn entry(time: String, body: gpui_kit::Div, t: &Tokens) -> AnyElement {
    div()
        .group(lines::ENTRY)
        .flex()
        .items_start()
        .py(theme::SPACE_2)
        .child(
            div()
                .w(px(TIME))
                .flex_none()
                .pt(px(2.))
                .child(ui::text(time, TEXT_2XS_H, FontWeight::NORMAL).text_color(t.text_tertiary)),
        )
        .child(body)
        .into_any_element()
}

fn words(said: &str, t: &Tokens) -> gpui_kit::Div {
    div()
        .text_size(theme::ui_text(TEXT_SM))
        .line_height(gpui_kit::relative(1.45))
        .font_weight(FontWeight::MEDIUM)
        .text_color(t.text_primary)
        .child(SharedString::from(said.to_owned()))
}

/// The files that went with a thought, as a sent message shows its own.
fn files(
    id: &str,
    paths: &[String],
    said: &str,
    cx: &mut Context<Workbench>,
) -> Option<gpui_kit::Div> {
    let bench = cx.weak_entity();
    let open = move |path: PathBuf, window: &mut Window, cx: &mut App| {
        bench
            .update(cx, |bench, cx| bench.show_picture(path, window, cx))
            .ok();
    };
    crate::chat::carried_files(id, paths, said, open, cx).map(|files| files.pt(theme::SPACE_1H))
}

/// The day the thoughts under it were dropped on, in spaced capitals with a rule after it.
fn day_line(
    at: chrono::DateTime<chrono::Local>,
    today: chrono::NaiveDate,
    t: &Tokens,
    cx: &App,
) -> AnyElement {
    let day = at.date_naive();
    let name = match (today - day).num_days() {
        0 => t!("Today").to_owned(),
        1 => t!("Yesterday").to_owned(),
        _ => format!("{} {}", ui::time::weekday(at), ui::time::month_day(at)),
    };
    div()
        .flex()
        .items_center()
        .gap(theme::SPACE_2H)
        .pt(theme::SPACE_3H)
        .pb(theme::SPACE_1)
        .child(ui::caps(&name, cx))
        .child(div().flex_1().h(px(1.)).bg(t.border))
        .into_any_element()
}

/// The composer as the Thoughts page wears it: the scope pill on its bar, and the mic.
pub(crate) fn composer(
    bench: &Workbench,
    composer: Composer,
    cx: &mut Context<Workbench>,
) -> Composer {
    let this = cx.weak_entity();
    let act = |run: fn(&mut Workbench, &mut Context<Workbench>)| -> crate::voice::dictation::Act {
        let this = this.clone();
        Rc::new(move |_: &mut Window, cx: &mut App| {
            this.update(cx, run).ok();
        })
    };
    let inline = bench.voice.read(cx).inline_for(
        OWNER,
        act(|bench, cx| bench.discard_dictation(cx)),
        act(|bench, cx| bench.keep_dictation(cx)),
        act(|bench, cx| bench.send_dictation(OWNER, cx)),
    );
    let composer = composer
        .leading(menus::scope_pill(bench, cx))
        .inline_dictation(inline);
    match bench.composing(OWNER) {
        Some(composing) => composer.dictation(composing.mic.clone()),
        None => composer,
    }
}

impl Workbench {
    /// Shows the Thoughts page in the stage's place, without a tab.
    pub fn open_thoughts(&mut self, cx: &mut Context<Self>) {
        if self.thoughts.foot.is_none() {
            let bench = cx.weak_entity();
            self.thoughts.foot = Some(cx.new(|_| Foot { bench }));
        }
        self.show_screen(Screen::Thoughts, cx);
        self.thoughts.scroll.scroll_to_bottom();
    }

    pub fn thoughts_in_front(&self) -> bool {
        self.screen() == Some(Screen::Thoughts)
    }

    /// How many thoughts wait for the person to say where they go.
    pub(crate) fn thoughts_waiting(&self) -> u32 {
        self.this_view().map_or(0, |view| view.thoughts_need_you)
    }

    /// What takes the keys as the page opens: the composer, so a thought can be typed at once.
    pub(crate) fn thoughts_focus(&self, cx: &App) -> FocusHandle {
        match self.chats.replies.get(OWNER) {
            Some(composing) => composing.draft.read(cx).focus_handle(cx),
            None => self.thoughts.focus.clone(),
        }
    }

    /// Keeps the thoughts read while their page is in front, and lets go of them once it is not.
    pub fn watch_thoughts(&mut self, cx: &mut Context<Self>) {
        let wanted = self.thoughts_in_front();
        if wanted == self.thoughts.watching {
            return;
        }
        self.thoughts.watching = wanted;
        let here = Target::here(&self.asks);
        match wanted {
            true => {
                let all = ThoughtListRequest {
                    limit: Some(SHOWN),
                    ..ThoughtListRequest::default()
                };
                here.watch::<call::ThoughtList>(Read::Thoughts, Some(all));
            }
            false => {
                here.unwatch(Read::Thoughts);
                self.redraw_composer(OWNER, cx);
            }
        }
    }

    /// Takes in what the core said of the thoughts.
    pub(crate) fn thoughts_read(&mut self, view: ThoughtListView, cx: &mut Context<Self>) {
        if self.thoughts.view.as_ref() == Some(&view) {
            return;
        }
        let newest =
            |view: &ThoughtListView| view.entries.last().map(|last| last.receipt_id.clone());
        let grew = self.thoughts.view.as_ref().and_then(newest) != newest(&view);
        self.thoughts.view = Some(view);
        if grew {
            self.thoughts.scroll.scroll_to_bottom();
        }
        if self.thoughts_in_front() {
            self.parts.redraw_stage(cx);
            self.redraw_composer(OWNER, cx);
        }
    }

    /// Puts `receipt` in the list as the core just answered it, ahead of the list being read again.
    fn thought_heard(&mut self, receipt: ThoughtReceiptView, cx: &mut Context<Self>) {
        let Some(view) = self.thoughts.view.as_mut() else {
            return;
        };
        match (view.entries.iter_mut()).find(|held| held.receipt_id == receipt.receipt_id) {
            Some(held) => *held = receipt,
            None => {
                view.entries.push(receipt);
                self.thoughts.scroll.scroll_to_bottom();
            }
        }
        self.parts.redraw_stage(cx);
    }

    /// Sends what the composer holds to the core, which picks who gets it.
    pub(crate) fn dump_thought(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let waits = self
            .voice
            .update(cx, |voice, cx| voice.send_after_words(OWNER, false, cx));
        if waits {
            return;
        }
        let Some(composing) = self.chats.replies.get(OWNER) else {
            return;
        };
        let said = composing.content(cx).text().trim().to_owned();
        if said.is_empty() {
            return;
        }
        let held = composing.held(cx);
        let (attachments, _) = composing.outgoing(cx);
        let source = match std::mem::take(&mut self.thoughts.dictated) {
            true => ThoughtSource::Dictation,
            false => ThoughtSource::Typed,
        };
        let asked = Target::here(&self.asks).thought_dump(ThoughtDumpRequest {
            raw_text: said.clone(),
            source,
            attachments: attachments.clone(),
            scope_lock: self.thoughts.scope.clone(),
            ..ThoughtDumpRequest::default()
        });
        self.thoughts.sent += 1;
        let number = self.thoughts.sent;
        self.thoughts.sending.push(Sending {
            number,
            said: said.into(),
            attachments,
        });
        self.thoughts.scroll.scroll_to_bottom();
        self.emptied(OWNER, window, cx);
        self.parts.redraw_stage(cx);
        cx.spawn_in(window, async move |bench, cx| {
            let answer = asked.await;
            let _ = bench.update_in(cx, |bench, window, cx| {
                bench
                    .thoughts
                    .sending
                    .retain(|sending| sending.number != number);
                match answer {
                    Ok(receipt) => bench.thought_heard(receipt, cx),
                    Err(error) => {
                        bench.take_back_thought(held, window, cx);
                        let note = t!("That thought was not kept: {error}", error = error);
                        bench.notify(toast::error(note), cx);
                    }
                }
                bench.parts.redraw_stage(cx);
            });
        })
        .detach();
    }

    /// Puts a thought the core did not take back in the composer, unless more was written since.
    fn take_back_thought(&mut self, held: Sent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(composing) = self.chats.replies.get_mut(OWNER) else {
            return;
        };
        if composing.is_empty(cx) {
            composing.put(held, window, cx);
            self.redraw_composer(OWNER, cx);
        }
    }

    /// Asks the core to do `request` to a thought, and says `done` once it has.
    pub(crate) fn act_on_thought(
        &mut self,
        request: ThoughtReceiptActionRequest,
        done: Option<SharedString>,
        cx: &mut Context<Self>,
    ) {
        let asked = Target::here(&self.asks).thought_receipt_action(request);
        cx.spawn(async move |bench, cx| {
            let answer = asked.await;
            let _ = bench.update(cx, |bench, cx| match answer {
                Ok(receipt) => {
                    bench.thought_heard(receipt, cx);
                    if let Some(done) = done {
                        bench.notify(toast::success(done), cx);
                    }
                }
                Err(error) => bench.notify(toast::error(error), cx),
            });
        })
        .detach();
    }

    /// Keeps routing within `scope` from the next thought on.
    pub(crate) fn scope_thoughts(&mut self, scope: ThoughtScopeLock, cx: &mut Context<Self>) {
        self.thoughts.scope = scope;
        self.redraw_composer(OWNER, cx);
    }

    /// Opens where part `part` of thought `receipt` went: the chat of the chief that got it.
    pub(crate) fn open_thought_target(&mut self, receipt: &str, part: u16, cx: &mut Context<Self>) {
        let found = (self.thoughts.view.as_ref())
            .and_then(|view| view.entries.iter().find(|held| held.receipt_id == receipt))
            .and_then(|held| held.parts.iter().find(|held| held.part_idx == part))
            .cloned();
        let Some(part) = found else {
            return;
        };
        self.close_screen(cx);
        if let Some(agent) = &part.target_agent_id {
            self.open_agent(agent, cx);
        } else if let Some(project) = (part.project.as_deref())
            .and_then(|folder| self.project_at(folder))
            .map(|project| project.id.clone())
        {
            Workbench::open_chief_on(self, Target::here(&self.asks), &project, cx);
        } else if let Some(space) = &part.space_id {
            self.open_space_chief(space, cx);
        }
    }
}
