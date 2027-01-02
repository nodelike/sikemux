//! What a permission asks about, its command or path. Each shows as much as the chat has room for
//! and scrolls the rest, by pointer or key. When that is still too much the requests scroll
//! together, so the message box under them stays whole.

use super::*;

use gpui_kit::base::ScrollbarMode;
use gpui_kit::component::ThemeStyled;
use gpui_kit::{point, Bounds, FocusHandle, Font, FontFeatures, Pixels, RenderOnce, ScrollHandle};

use crate::theme::{SPACE_1H, SPACE_2, SPACE_2H, SPACE_4, TEXT_SM, TEXT_XS};

/// The least and most of a long text that shows before it scrolls.
const LEAST: Pixels = px(54.);
const MOST: Pixels = px(162.);
const LINE: Pixels = px(18.);
/// What the requests keep in the shortest pane, enough to read that one is waiting.
pub(super) const PEEK: Pixels = px(48.);

/// A sheet narrower than this gives its words some of the space around them.
const TIGHT: Pixels = px(160.);

/// A sheet narrower than this folds its one line down to icons and counts.
const NARROW: Pixels = px(420.);

const CONTEXT: &str = "PermissionAsked";

/// The mono face with no joined characters, so a command reads as typed. A line that wraps inside
/// a joined `://` would also start out of place.
pub(super) fn typed() -> Font {
    Font {
        features: FontFeatures::disable_ligatures(),
        ..theme::mono()
    }
}

/// How far a key scrolls a long text, down when positive.
#[derive(Clone, Copy, PartialEq)]
enum Step {
    Lines(f32),
    Pages(f32),
    Whole(f32),
}

#[derive(Clone, PartialEq, gpui::Action)]
#[action(name = "permission.scroll", no_json)]
struct Scroll(Step);

pub(super) fn install(cx: &mut App) {
    cx.bind_keys(
        [
            ("up", Step::Lines(-1.)),
            ("down", Step::Lines(1.)),
            ("pageup", Step::Pages(-1.)),
            ("pagedown", Step::Pages(1.)),
            ("home", Step::Whole(-1.)),
            ("end", Step::Whole(1.)),
        ]
        .map(|(key, step)| KeyBinding::new(key, Scroll(step), Some(CONTEXT))),
    );
}

/// The room a chat's permission requests share.
pub(super) struct CardRoom {
    scroll: ScrollHandle,
    /// How much of each asked text shows.
    each: Cell<Pixels>,
    /// Part of a request is out of sight, so the scrollbar stays.
    hides: Cell<bool>,
    tight: Cell<bool>,
    narrow: Cell<bool>,
    /// How much of each showed in this drawing, and how tall it is whole.
    drawn: RefCell<Vec<(Pixels, Pixels)>>,
}

impl Default for CardRoom {
    fn default() -> Self {
        Self {
            scroll: ScrollHandle::new(),
            each: Cell::new(MOST),
            hides: Cell::default(),
            tight: Cell::default(),
            narrow: Cell::default(),
            drawn: RefCell::default(),
        }
    }
}

impl CardRoom {
    /// The requests one under another, giving way before the message box does.
    /// The side space scrolls with them, so the scrollbar stands in it, clear of the answers.
    pub fn holds(&self, requests: impl IntoIterator<Item = impl IntoElement>) -> Div {
        let hides = self.hides.get();
        let bar =
            Scrollbar::vertical(&self.scroll).when(hides, |bar| bar.mode(ScrollbarMode::Always));
        let requests = div()
            .id("permission-requests")
            .min_h_0()
            .px(SPACE_1H)
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .children(requests);
        div()
            .relative()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .when(hides, |requests| requests.fade_edges(SPACE_2H, SPACE_2H))
                    .child(requests),
            )
            .child(div().absolute().top_0().right_0().bottom_0().child(bar))
    }

    pub fn tight(&self) -> bool {
        self.tight.get()
    }

    pub fn narrow(&self) -> bool {
        self.narrow.get()
    }

    /// Takes in how wide the sheet's column is.
    pub fn fits(&self, width: Pixels, window: &Window, cx: &mut App) {
        let (tight, narrow) = (width < TIGHT, width < NARROW);
        if self.tight.replace(tight) != tight || self.narrow.replace(narrow) != narrow {
            ui::redraw_after_paint(window, cx);
        }
    }

    /// Shares the height out again, once a drawing has left `rows` of it to the transcript. A
    /// short text leaves what it doesn't need to the longer ones.
    pub fn share(&self, rows: Pixels, window: &Window, cx: &mut App) {
        let drawn = self.drawn.take();
        if drawn.is_empty() {
            return;
        }
        let shown: Pixels = drawn.iter().map(|(shown, _)| *shown).sum();
        let left = rows - self.scroll.max_offset().y + shown;
        let mut wanted: Vec<Pixels> = drawn.iter().map(|(_, whole)| *whole.min(&MOST)).collect();
        sikemux_base::sort::ord(&mut wanted);
        // Heights round to the screen's pixels, so growing asks for a little to spare or two
        // drawings could take turns for ever.
        let was = self.each.get();
        let each = was.clamp(even(&wanted, left - px(2.)), even(&wanted, left));
        self.each.set(each);
        // Scrolling by no more than the gap under the last answers brings nothing into sight.
        let hides = each == was && self.scroll.max_offset().y > SPACE_2H;
        if self.hides.replace(hides) != hides || each != was {
            ui::redraw_after_paint(window, cx);
        }
    }

    /// Scrolls the requests to what the keys have just moved to, clear of their faded edges.
    pub fn reveal(&self, at: Bounds<Pixels>, window: &Window, cx: &mut App) {
        if ui::keyed::reveal(&self.scroll, at.dilate(SPACE_4)) {
            ui::redraw_after_paint(window, cx);
        }
    }
}

/// How much of each text shows when they share `left`, shortest first. It goes up a line at a time
/// from the least, which cuts through the middle of a line, so a cut never reads as the end.
fn even(wanted: &[Pixels], mut left: Pixels) -> Pixels {
    for (at, whole) in wanted.iter().enumerate() {
        let even = left / (wanted.len() - at) as f32;
        if *whole > even {
            return LEAST + LINE * ((even - LEAST) / LINE).floor().max(0.);
        }
        left -= *whole;
    }
    MOST
}

/// One request's command, in a well of its own, or its path, in the title's face.
#[derive(IntoElement)]
pub(super) struct Asked {
    pub request: SharedString,
    pub text: SharedString,
    pub command: bool,
    pub room: Rc<CardRoom>,
}

/// What an asked text keeps from one drawing to the next.
struct Kept {
    focus: FocusHandle,
    /// The keys were on it.
    keyed: Cell<bool>,
    scroll: ScrollHandle,
    /// Where it was scrolled to.
    at: Cell<Pixels>,
    /// How tall it would be with nothing to scroll.
    whole: Cell<Pixels>,
}

impl Kept {
    fn step(&self, step: Step) {
        let (offset, end) = (self.scroll.offset(), self.scroll.max_offset().y);
        let by = match step {
            Step::Lines(way) => LINE * way,
            Step::Pages(way) => (self.scroll.bounds().size.height - LINE).max(LINE) * way,
            Step::Whole(way) => end * way,
        };
        let to = (offset.y - by).clamp(-end, px(0.));
        self.scroll.set_offset(point(offset.x, to));
    }

    /// Whether the pointer has scrolled it since it was last drawn.
    fn moved(&self) -> bool {
        let end = self.scroll.max_offset().y;
        self.scroll.offset().y.clamp(-end, px(0.)) != self.at.get()
    }
}

impl RenderOnce for Asked {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            request,
            text,
            command,
            room,
        } = self;
        let id = SharedString::from(format!("permission-asked-{request}"));
        let kept = window
            .use_keyed_state(id.clone(), cx, |_, cx| {
                Rc::new(Kept {
                    focus: cx.focus_handle(),
                    keyed: Cell::default(),
                    scroll: ScrollHandle::new(),
                    at: Cell::default(),
                    whole: Cell::default(),
                })
            })
            .read(cx)
            .clone();
        let t = Tokens::get(cx).clone();
        let tight = room.tight();
        // A title has no space over it as a command has, so less of it shows and its cut falls
        // mid-line too.
        let over = if command { px(0.) } else { SPACE_2 };
        let each = room.each.get() - over;
        let long = kept.whole.get() > each;
        // Room for a long title's last line to scroll clear of the fade.
        let foot = if long && !command { SPACE_2 } else { px(0.) };
        let focused = kept.focus.is_focused(window);
        let keyed = focused && window.last_input_was_keyboard();
        let words = div()
            .on_children_prepainted({
                let (kept, room) = (kept.clone(), room.clone());
                move |_, window, cx| {
                    let shown = kept.scroll.bounds().size.height;
                    let whole = shown + kept.scroll.max_offset().y - foot;
                    kept.whole.set(whole);
                    kept.at.set(kept.scroll.offset().y);
                    room.drawn.borrow_mut().push((shown + over, whole + over));
                    if (whole > each) != long {
                        ui::redraw_after_paint(window, cx);
                    }
                }
            })
            .id(id.clone())
            .max_h(each)
            .overflow_y_scroll()
            .track_scroll(&kept.scroll)
            // The requests around it scroll only once it has no further to go.
            .on_scroll({
                let kept = kept.clone();
                move |_, _, cx| {
                    if kept.moved() {
                        cx.stop_propagation();
                    }
                }
            })
            .line_height(LINE)
            .text_color(t.text_primary)
            .map(|words| match command {
                true => words
                    .px(if tight { SPACE_1H } else { SPACE_2H })
                    .py(SPACE_2)
                    .font(typed())
                    .text_size(theme::ui_text(TEXT_XS)),
                false => words
                    .pb(foot)
                    .font_weight(FontWeight::MEDIUM)
                    .text_size(theme::ui_text(TEXT_SM)),
            })
            .child(text.clone());
        div()
            .on_children_prepainted({
                let kept = kept.clone();
                move |at, window, cx| {
                    let came = keyed && !kept.keyed.get();
                    kept.keyed.set(keyed);
                    if let Some(at) = at.first().filter(|_| came) {
                        room.reveal(*at, window, cx);
                    }
                }
            })
            .id(SharedString::from(format!("{id}-box")))
            .rounded(theme::radius_2())
            .when(command, |asked| {
                asked
                    .mt(SPACE_2)
                    .border(crate::theme::border())
                    .border_color(t.border)
                    .bg(t.surface_sunken)
            })
            .when(long || focused, |asked| {
                asked
                    .role(gpui::Role::ScrollView)
                    .aria_label(text)
                    .track_focus(&kept.focus.clone().tab_index(0).tab_stop(long))
                    .key_context(CONTEXT)
                    .on_action(move |scroll: &Scroll, window, _| {
                        kept.step(scroll.0);
                        window.refresh();
                    })
            })
            .when(keyed, |asked| asked.focus_ring_style(window, cx))
            .child(
                div()
                    // A text that runs on below fades out, so a cut never reads as its end.
                    .when(long, |words| words.fade_edges(px(0.), SPACE_2))
                    .child(words),
            )
    }
}
