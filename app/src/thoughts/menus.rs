//! The pills and menus of the Thoughts page. Every menu opens under a heading that says what
//! picking a row does, so a list of places is never left to explain itself.

use std::rc::Rc;

use gpui_kit::base::Selectable;
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, Anchor, AnyElement, App, ClipboardItem, Context, ElementId, FontWeight,
    InteractiveElement, IntoElement, ParentElement, RenderOnce, SharedString, Styled, WeakEntity,
    Window,
};
use sikemux_view::intake::{
    RoutedPartView, ThoughtReceiptActionKind, ThoughtReceiptActionRequest, ThoughtReceiptView,
    ThoughtScopeLock, ThoughtTargetKind, ThoughtTargetOption,
};

use super::lines::{chief_label, chief_mark, is_work};
use crate::icons::Icon;
use crate::theme::{self, Tokens, TEXT_XS_H};
use crate::toast;
use crate::ui;
use crate::workbench::Workbench;

/// How many places a menu lists before it would outgrow the window.
const MOST: usize = 12;

/// A chief a thought can be sent to.
#[derive(Clone)]
pub(super) struct Place {
    label: SharedString,
    cli: Option<String>,
    project: Option<String>,
    space: Option<String>,
}

impl Place {
    /// Whether `part` is going to, or went to, this chief.
    fn holds(&self, part: &RoutedPartView) -> bool {
        match &part.project {
            Some(_) => self.project == part.project,
            None => self.project.is_none() && self.space == part.space_id,
        }
    }
}

pub(super) type Places = Rc<[Place]>;

/// The chiefs among what the core says a thought can go to.
pub(super) fn places(targets: &[ThoughtTargetOption]) -> Places {
    (targets.iter())
        .filter(|target| target.kind != ThoughtTargetKind::Work)
        .take(MOST)
        .map(|target| Place {
            label: chief_label(target.chief_name.as_deref(), &target.label).into(),
            cli: target.agent_cli.clone(),
            project: target.project.clone(),
            space: (target.kind == ThoughtTargetKind::SpaceChief)
                .then(|| target.space_id.clone())
                .flatten(),
        })
        .collect()
}

/// What asks the core to do `action` to part `part` of thought `receipt`.
pub(super) fn request(
    receipt: &str,
    part: u16,
    action: ThoughtReceiptActionKind,
) -> ThoughtReceiptActionRequest {
    ThoughtReceiptActionRequest {
        receipt_id: receipt.to_owned(),
        part_idx: Some(part),
        action,
        chip_id: None,
        target_space_id: None,
        target_project: None,
        target_work_id: None,
        target_ask_id: None,
        target_action: None,
        confirm_production: false,
    }
}

/// A rounded chip: what a thought is going to, a place it might mean, or the composer's scope.
#[derive(IntoElement)]
pub(super) struct Pill {
    label: SharedString,
    lead: Option<AnyElement>,
    opens: bool,
    ghost: bool,
}

impl Pill {
    pub(super) fn new(label: impl Into<SharedString>) -> Self {
        Self {
            label: label.into(),
            lead: None,
            opens: false,
            ghost: false,
        }
    }

    pub(super) fn lead(mut self, lead: impl IntoElement) -> Self {
        self.lead = Some(lead.into_any_element());
        self
    }

    /// Ends in a chevron, as what opens a menu does.
    fn opens(mut self) -> Self {
        self.opens = true;
        self
    }

    /// Outlined rather than filled, for the choice beside the ones offered.
    pub(super) fn ghost(mut self) -> Self {
        self.ghost = true;
        self
    }
}

impl Selectable for Pill {
    fn selected(self, _: bool) -> Self {
        self
    }

    fn is_selected(&self) -> bool {
        false
    }
}

impl RenderOnce for Pill {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = Tokens::get(cx);
        let (rest, over) = (t.text_primary.opacity(0.07), t.text_primary.opacity(0.12));
        div()
            .h(px(24.))
            .px(px(9.))
            .flex()
            .items_center()
            .gap(theme::SPACE_1H)
            .rounded_full()
            .text_size(theme::ui_text(TEXT_XS_H))
            .font_weight(FontWeight::MEDIUM)
            .map(|pill| match self.ghost {
                true => pill
                    .border(theme::border())
                    .border_color(t.border_strong)
                    .text_color(t.text_secondary),
                false => pill.bg(rest).text_color(t.text_primary),
            })
            .hover(move |pill| pill.bg(over))
            .children(self.lead)
            .child(self.label)
            .when(self.opens, |pill| {
                pill.child(ui::icon(Icon::ChevronDown, 11.).text_color(t.text_tertiary))
            })
    }
}

fn menu_id(receipt: &ThoughtReceiptView, part: &RoutedPartView, what: &str) -> ElementId {
    ElementId::Name(format!("thought-{what}-{}-{}", receipt.receipt_id, part.part_idx).into())
}

/// What picking a row of the menu does, in the spaced capitals of the app's other labels.
fn heading(label: &'static str) -> PopupMenuItem {
    PopupMenuItem::element(move |window, cx| ui::caps(label, cx).ml(-ui::icon_gutter(window)))
        .icon(gpui_kit::component::Icon::empty())
        .disabled(true)
}

/// What a menu of places says it does, and does, with the one picked.
struct Picking {
    heading: &'static str,
    action: ThoughtReceiptActionKind,
    done: fn(&str) -> String,
}

impl Picking {
    fn routes() -> Self {
        Self {
            heading: t!("Route to"),
            action: ThoughtReceiptActionKind::Move,
            done: sent_to,
        }
    }

    fn sends_note() -> Self {
        Self {
            heading: t!("Send note to"),
            ..Self::routes()
        }
    }

    fn forwards() -> Self {
        Self {
            heading: t!("Forward thought to"),
            action: ThoughtReceiptActionKind::Forward,
            done: forwarded_to,
        }
    }
}

/// The menu's heading, then every place, each doing what `picking` says to the part when picked.
fn place_rows(
    mut popup: PopupMenu,
    picking: Picking,
    places: &Places,
    bench: &WeakEntity<Workbench>,
    (receipt, part): (&str, u16),
    going_to: Option<&Place>,
) -> PopupMenu {
    let Picking {
        heading,
        action,
        done,
    } = picking;
    popup = popup.item(self::heading(heading));
    if places.is_empty() {
        return popup.item(PopupMenuItem::new(t!("No projects yet")).disabled(true));
    }
    for place in places.iter() {
        let mut asked = request(receipt, part, action);
        asked.target_project = place.project.clone();
        asked.target_space_id = place.space.clone();
        let said: SharedString = done(&place.label).into();
        let (cli, label, bench) = (place.cli.clone(), place.label.clone(), bench.clone());
        popup = popup.item(
            ui::marked_item(
                move |cx| chief_mark(cli.as_deref(), 14., cx),
                going_to.is_some_and(|now| std::ptr::eq(now, place)),
                move |_, _| div().child(label.clone()).into_any_element(),
            )
            .on_click(move |_, _, cx| {
                let _ = bench.update(cx, |bench, cx| {
                    bench.act_on_thought(asked.clone(), Some(said.clone()), cx);
                });
            }),
        );
    }
    popup
}

fn sent_to(place: &str) -> String {
    t!("Sent to {place}", place = place)
}

fn forwarded_to(place: &str) -> String {
    t!("Forwarded to {place}", place = place)
}

/// Who a held thought is going to, which opens the places it can go to instead.
pub(super) fn route_pill(
    receipt: &ThoughtReceiptView,
    part: &RoutedPartView,
    mark: AnyElement,
    name: String,
    places: &Places,
    cx: &mut Context<Workbench>,
) -> impl IntoElement {
    let (bench, places) = (cx.weak_entity(), places.clone());
    let (id, at) = (receipt.receipt_id.clone(), part.part_idx);
    let going_to = places.iter().position(|place| place.holds(part));
    ui::menu_button(
        menu_id(receipt, part, "route"),
        Anchor::TopLeft,
        Pill::new(name).lead(mark).opens(),
        move |popup, _, cx| {
            let note = request(&id, at, ThoughtReceiptActionKind::SaveNote);
            let keeper = bench.clone();
            place_rows(
                popup,
                Picking::routes(),
                &places,
                &bench,
                (&id, at),
                going_to.and_then(|at| places.get(at)),
            )
            .separator()
            .item(
                ui::MenuRow::new(t!("Save as note instead"))
                    .icon(Icon::Bookmark)
                    .item(cx)
                    .on_click(move |_, _, cx| {
                        let _ = keeper.update(cx, |bench, cx| {
                            let done = Some(t!("Saved as a note").into());
                            bench.act_on_thought(note.clone(), done, cx);
                        });
                    }),
            )
        },
    )
}

/// What a part the core offered no place for opens instead: every place it can go to.
pub(super) fn choose_pill(
    receipt: &ThoughtReceiptView,
    part: &RoutedPartView,
    places: &Places,
    cx: &mut Context<Workbench>,
) -> impl IntoElement {
    let (bench, places) = (cx.weak_entity(), places.clone());
    let (id, at) = (receipt.receipt_id.clone(), part.part_idx);
    ui::menu_button(
        menu_id(receipt, part, "choose"),
        Anchor::TopLeft,
        Pill::new(t!("Choose")).opens(),
        move |popup, _, _| place_rows(popup, Picking::routes(), &places, &bench, (&id, at), None),
    )
}

/// A note's `Send to…`, which opens the places it can be sent to.
pub(super) fn send_to(
    receipt: &ThoughtReceiptView,
    part: &RoutedPartView,
    places: &Places,
    cx: &mut Context<Workbench>,
) -> impl IntoElement {
    let (bench, places) = (cx.weak_entity(), places.clone());
    let (id, at) = (receipt.receipt_id.clone(), part.part_idx);
    ui::menu_button(
        menu_id(receipt, part, "send"),
        Anchor::TopLeft,
        ui::Button::new(
            menu_id(receipt, part, "send-button"),
            t!("Send to…"),
            ui::Variant::Ghost,
        )
        .sized(22., 7., TEXT_XS_H),
        move |popup, _, _| {
            place_rows(
                popup,
                Picking::sends_note(),
                &places,
                &bench,
                (&id, at),
                None,
            )
        },
    )
}

/// What a sent part's menu holds: open where it went, forward it elsewhere, copy its words.
pub(super) fn more_items(
    receipt: &ThoughtReceiptView,
    part: &RoutedPartView,
    places: &Places,
    cx: &mut Context<Workbench>,
) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
    let bench = cx.weak_entity();
    let elsewhere = places.iter().filter(|place| !place.holds(part)).cloned();
    let places: Places = elsewhere.collect();
    let (id, at) = (receipt.receipt_id.clone(), part.part_idx);
    let open = match is_work(part) {
        true => t!("Open Work"),
        false => t!("Open chat"),
    };
    let said: SharedString = part.cleaned_segment.clone().into();
    move |popup, window, cx| {
        let (opener, copier) = (bench.clone(), bench.clone());
        let (opened, said) = (id.clone(), said.clone());
        let (forwarder, forwarded, places) = (bench.clone(), id.clone(), places.clone());
        popup
            .item(
                ui::MenuRow::new(open)
                    .icon(Icon::ExternalLink)
                    .item(cx)
                    .on_click(move |_, _, cx| {
                        let _ = opener.update(cx, |bench, cx| {
                            bench.open_thought_target(&opened, at, cx);
                        });
                    }),
            )
            .submenu_with_icon(
                Some(Icon::Forward.into()),
                t!("Forward to another project"),
                window,
                cx,
                ui::menu(move |menu, _, _| {
                    place_rows(
                        menu,
                        Picking::forwards(),
                        &places,
                        &forwarder,
                        (&forwarded, at),
                        None,
                    )
                }),
            )
            .item(
                ui::MenuRow::new(t!("Copy text"))
                    .icon(Icon::Copy)
                    .item(cx)
                    .on_click(move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(said.to_string()));
                        toast::show(&copier, toast::success(t!("Copied")), cx);
                    }),
            )
    }
}

/// The `⋯` of a sent part.
pub(super) fn more(
    receipt: &ThoughtReceiptView,
    part: &RoutedPartView,
    places: &Places,
    cx: &mut Context<Workbench>,
) -> impl IntoElement {
    ui::menu_button(
        menu_id(receipt, part, "more"),
        Anchor::TopLeft,
        ui::IconButton::new(
            menu_id(receipt, part, "more-button"),
            Icon::More,
            t!("More"),
        )
        .small(),
        more_items(receipt, part, places, cx),
    )
}

/// The composer's pill: what the core's choice is kept within, and the menu that changes it.
pub(super) fn scope_pill(bench: &Workbench, cx: &mut Context<Workbench>) -> AnyElement {
    let t = Tokens::get(cx);
    let now = bench.thoughts.scope.clone();
    let scopes: Rc<[(ThoughtScopeLock, SharedString)]> = (bench.thoughts.view.as_ref())
        .map(|view| {
            (view.scopes.iter())
                .map(|option| (option.scope.clone(), option.label.clone().into()))
                .collect()
        })
        .unwrap_or_default();
    let (glyph, tint, label): (Icon, _, SharedString) = match &now {
        ThoughtScopeLock::All => (Icon::Sparkle, t.accent, t!("Auto-route").into()),
        ThoughtScopeLock::PersonalOnly => {
            (Icon::User, t.text_secondary, t!("Personal only").into())
        }
        ThoughtScopeLock::Org { .. } => {
            let label = (scopes.iter())
                .find(|(scope, _)| *scope == now)
                .map_or_else(|| t!("One organization").into(), |(_, label)| label.clone());
            (Icon::Building, t.text_secondary, label)
        }
    };
    let this = cx.weak_entity();
    ui::menu_button(
        "thoughts-scope",
        Anchor::TopLeft,
        Pill::new(label)
            .lead(ui::icon(glyph, 13.).text_color(tint))
            .opens(),
        move |mut popup, _, cx| {
            popup = popup.item(heading(t!("Auto-route within")));
            for (scope, label) in scopes.iter() {
                let (this, picked) = (this.clone(), scope.clone());
                popup = popup.item(
                    ui::MenuRow::new(label.clone())
                        .chosen(*scope == now)
                        .item(cx)
                        .on_click(move |_, _, cx| {
                            let _ = this.update(cx, |bench, cx| {
                                bench.scope_thoughts(picked.clone(), cx);
                            });
                        }),
                );
            }
            popup
        },
    )
    .into_any_element()
}
