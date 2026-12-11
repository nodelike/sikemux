use gpui_clicks::Clicks;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::panic::Location;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::prelude::FluentBuilder;
use gpui::{
    canvas, combine_highlights, div, img, point, px, relative, rgb, rgba, size, svg, AnyElement,
    App, AvailableSpace, Bounds, ClipboardItem, Corners, DispatchPhase, Div, Element, ElementId,
    Font, FontStyle, FontWeight, Global, GlobalElementId, HighlightStyle, HitboxBehavior, Hsla,
    ImageSource, ImgResourceLoader, InspectorElementId, InteractiveElement, InteractiveText,
    IntoElement, LayoutId, LetterSpacing, MouseButton, MouseDownEvent, MouseUpEvent, ObjectFit,
    ParentElement, Pixels, Point, RenderImage, Resource, ScrollEvent, ScrollHandle, SharedString,
    Size, Stateful, StatefulInteractiveElement, StrikethroughStyle, Styled, StyledText, TextAlign,
    TextLayout, TextRun, TextStyle, UnderlineStyle, Window,
};

use crate::markdown::{
    superscript, CodeMetrics, Kind, Markdown, Marks, Node, Picture, Piece, Prefixes, Rich, Stretch,
};
use crate::select::{edge_step, Key, Mark, Selecting, Shown};

/// Where a long code block is scrolled to, and whose the gesture under way is.
#[derive(Default)]
struct CodeScroll {
    handle: ScrollHandle,
    latch: crate::scroll_latch::ScrollLatch,
    /// A selection is being dragged from inside the block.
    selecting: Rc<Cell<bool>>,
}

/// A fenced code block, for a host that draws its own.
pub struct Fence {
    pub id: ElementId,
    pub lang: SharedString,
    pub icon: Option<AnyElement>,
    pub code: SharedString,
    /// The block's text as the transcript draws it, coloured, selectable and scrolling, for
    /// when the host shows the code itself.
    pub lines: AnyElement,
    pub copy: AnyElement,
}

/// Draws the fenced code blocks of some languages in a way of its own.
#[derive(Clone)]
pub struct Fences {
    /// The languages it draws, in lower case.
    pub langs: Rc<[&'static str]>,
    pub draw: DrawFence,
}

pub type OnLink = Rc<dyn Fn(&str, &mut Window, &mut App)>;
/// Ticks or clears a task: its place among the text's task boxes, its words, and whether it
/// is now done.
pub type OnTask = Rc<dyn Fn(usize, &str, bool, &mut Window, &mut App)>;
pub type DrawFence = Rc<dyn Fn(Fence, &mut Window, &mut App) -> AnyElement>;

/// Lets the reader reply to one paragraph, list item or table of a text. Each such part is
/// known by its place among them, in reading order.
#[derive(Clone)]
pub struct Reply {
    pub hovered: Option<usize>,
    /// The pointer is over the hovered part's button, which underlines the words it quotes.
    pub pointed: bool,
    /// The parts already in the reader's reply, which keep their button showing.
    pub chosen: Rc<[usize]>,
    /// The room reserved to the right of the text for the button.
    pub gutter: Pixels,
    /// How much of `gutter` hangs past the text column's right edge into the outer margin.
    pub outset: Pixels,
    pub on_hover: OnPartHover,
    pub on_point: OnButtonHover,
    pub button: PartButton,
    /// Draws the Copy button under the reply button of a quote's part, which copies the whole
    /// quote, and of a table, which copies it as markdown.
    pub copy: CopyButton,
}

/// Hears the pointer come onto a part, or leave it.
pub type OnPartHover = Rc<dyn Fn(usize, bool, &mut Window, &mut App)>;
/// Hears the pointer come onto a part's reply button, or leave it.
pub type OnButtonHover = Rc<dyn Fn(usize, bool, &mut Window, &mut App)>;
/// Draws a part's button from its place, its words as markdown, whether it is chosen, and
/// whether a Copy button stands under it, as in a quote and beside a table. On a part of one
/// line the two are only as far apart as they are tall.
pub type PartButton = Rc<dyn Fn(usize, String, bool, bool, &mut Window, &mut App) -> AnyElement>;
/// Draws a Copy button from its id and whether it has just copied; a click on it copies.
pub type CopyButton = Rc<dyn Fn(ElementId, bool, &mut Window, &mut App) -> AnyElement>;
/// Styled runs over a code block's text, in bytes from its start.
pub type CodeRuns = Rc<[(Range<usize>, HighlightStyle)]>;
/// A fenced code block's colours from its language and text, once the host has them.
pub type CodeColours =
    Rc<dyn Fn(Option<&SharedString>, &SharedString, &mut App) -> Option<CodeRuns>>;
/// The icon a code block heads itself with, by its language and its text, `size` square.
pub type CodeIcon = Rc<dyn Fn(Option<&str>, &str, Pixels, &mut App) -> Option<AnyElement>>;
/// What a code block without a file name is called, from its language and code, and whether
/// its lines are numbered.
pub type CodeTitle = Rc<dyn Fn(Option<&str>, &str) -> (SharedString, bool)>;
/// Draws a picture from its markdown node.
pub type DrawImage = Rc<dyn Fn(&Picture, &mut Window, &mut App) -> AnyElement>;
/// A picture's own size, when it is known before the picture is drawn. Given one, pictures
/// side by side share a strip and each `image` fills the room the strip gives it.
pub type PictureSize = Rc<dyn Fn(&Picture, &mut App) -> Option<Size<Pixels>>>;

/// What a name the message wrote turned out to be, once the host looked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileKind {
    File,
    Folder,
}

/// How the reader reached for a file the message names.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FilePress {
    /// One click.
    Open,
    /// Two clicks.
    OpenTwice,
    /// The menu, where the pointer is.
    Menu(Point<Pixels>),
}

/// Whether a name the message wrote is a file the host holds, none until the host has said.
pub type FileOf = Rc<dyn Fn(&str, &mut App) -> Option<FileKind>>;
/// What reaching for a file does, by its name as written.
pub type OnFile = Rc<dyn Fn(&str, FileKind, FilePress, &mut Window, &mut App)>;
/// The icon drawn inside the text before a file's name, by its name as written, `size` square.
pub type FileIcon = Rc<dyn Fn(&str, FileKind, Pixels, &mut Window, &mut App) -> Option<AnyElement>>;
/// The icon drawn inside the text before a link's words, by where it leads, `size` square.
pub type LinkIcon = Rc<dyn Fn(&str, Pixels, &mut App) -> Option<AnyElement>>;
/// Draws a chip in place of the words it stands for.
pub type DrawChip = Rc<dyn Fn(&mut Window, &mut App) -> AnyElement>;
/// The chip a link is drawn as instead of its words, by where it leads; none to draw the link.
pub type LinkChip = Rc<dyn Fn(&str) -> Option<Chip>>;

/// Words a message wrote for something it names, drawn in their place as a chip `width` wide.
#[derive(Clone)]
pub struct Chip {
    pub written: SharedString,
    pub width: Pixels,
    pub draw: DrawChip,
}

/// A file's icon beside its name, in ems of the text it sits in, and the space after it.
const FILE_ICON_EMS: f32 = 0.95;
const FILE_ICON_SPACE_EMS: f32 = 0.3;

/// How a fenced code block's card looks.
#[derive(Clone)]
pub struct CodeCard {
    pub ground: Hsla,
    pub edge: Hsla,
    pub radius: Pixels,
    /// The line numbers, and the ground and edge of the Copy pill.
    pub gutter: Hsla,
    pub pill: Hsla,
    pub pill_edge: Hsla,
    /// The buttons' icons at rest, and the ground under a button hovered or held on.
    pub button: Hsla,
    pub hover: Hsla,
    pub held: Hsla,
    /// The buttons' icons, as paths among the app's assets.
    pub copy: SharedString,
    pub copied: SharedString,
    pub wrap: SharedString,
    pub icon: Option<CodeIcon>,
    pub title: Option<CodeTitle>,
}

impl Default for CodeCard {
    fn default() -> Self {
        CodeCard {
            ground: rgb(0x060607).into(),
            edge: rgb(0x1e1e21).into(),
            radius: px(12.),
            gutter: rgb(0x3b3a44).into(),
            pill: rgb(0x1e1e25).into(),
            pill_edge: rgb(0x1e1e21).into(),
            button: rgb(0xb4b1c0).into(),
            hover: rgba(0xffffff0f).into(),
            held: rgba(0xffffff17).into(),
            copy: "icons/copy.svg".into(),
            copied: "icons/check.svg".into(),
            wrap: "icons/wrap.svg".into(),
            icon: None,
            title: None,
        }
    }
}

/// How markdown looks and what it does when clicked. The defaults are Sikemux's dark theme.
#[derive(Clone)]
pub struct Style {
    pub font: SharedString,
    pub mono: Font,
    pub text_size: Pixels,
    pub line_height: f32,
    pub code_size: Pixels,
    pub table_size: Pixels,
    pub gap: Pixels,
    pub ink: Hsla,
    pub strong_ink: Option<Hsla>,
    pub ink_dim: Hsla,
    pub ink_faint: Hsla,
    pub accent: Hsla,
    pub code_ink: Hsla,
    pub card: CodeCard,
    pub mark_ground: Hsla,
    pub selection: Hsla,
    /// The ground under each place a find found, and under the one the reader is on.
    pub found: Hsla,
    pub found_current: Hsla,
    pub line: Hsla,
    pub line_soft: Hsla,
    pub table_ground: Hsla,
    pub table_head: Hsla,
    pub radius: Pixels,
    /// The colour of a link's words, and of the line under them when they have one.
    pub link: Hsla,
    pub link_underline: Option<Hsla>,
    pub on_link: Option<OnLink>,
    /// Makes task boxes clickable.
    pub on_task: Option<OnTask>,
    pub reply: Option<Reply>,
    /// Draws the names that are files the host holds as files, and opens them.
    pub file_of: Option<FileOf>,
    pub on_file: Option<OnFile>,
    /// Draws each file's icon inside the text, just before its name.
    pub file_icon: Option<FileIcon>,
    /// Draws an icon before the words of each link it knows, such as a service's mark.
    pub link_icon: Option<LinkIcon>,
    pub fences: Option<Fences>,
    pub code: Option<CodeColours>,
    pub image: Option<DrawImage>,
    pub picture_size: Option<PictureSize>,
    pub chips: Rc<[Chip]>,
    /// Draws the links it knows as chips in place of their words.
    pub link_chip: Option<LinkChip>,
    /// Level-two headings lead with their number, `01` and on, in the accent's mono face.
    pub numbered_sections: bool,
    /// Level-one and level-two headings are larger and sit on a rule, as GitHub draws a README.
    pub ruled_headings: bool,
    /// Reads like an article: section headings larger with room above, a level-three heading's
    /// number in the list markers' column and its closing italic aside quiet, the lead
    /// paragraph larger, list markers and quotes in the accent.
    pub editorial: bool,
    pub italic: bool,
}

impl Style {
    /// The same look with its text, code, tables and the gaps between blocks `scale` times
    /// their size.
    pub fn scaled(&self, scale: f32) -> Style {
        Style {
            text_size: self.text_size * scale,
            code_size: self.code_size * scale,
            table_size: self.table_size * scale,
            gap: self.gap * scale,
            ..self.clone()
        }
    }
}

impl Default for Style {
    fn default() -> Self {
        Style {
            font: ".SystemUIFont".into(),
            mono: gpui::font("Menlo"),
            text_size: px(14.),
            line_height: 1.65,
            code_size: px(12.5),
            table_size: px(13.5),
            gap: px(10.),
            ink: rgb(0xe7e5ef).into(),
            strong_ink: None,
            ink_dim: rgb(0x8b8898).into(),
            ink_faint: rgb(0x736f80).into(),
            accent: rgb(0xa277ff).into(),
            code_ink: rgb(0xb494fb).into(),
            card: CodeCard::default(),
            mark_ground: rgba(0xa277ff1a).into(),
            selection: rgba(0xa277ff4d).into(),
            found: rgba(0xa277ff47).into(),
            found_current: rgba(0xa277ffff).into(),
            line: rgba(0x1e1e21cc).into(),
            line_soft: rgb(0x151517).into(),
            table_ground: rgba(0x151517b8).into(),
            table_head: rgba(0xe7e5ef0a).into(),
            radius: px(5.),
            link: rgb(0xa277ff).into(),
            link_underline: None,
            on_link: None,
            on_task: None,
            reply: None,
            file_of: None,
            on_file: None,
            file_icon: None,
            link_icon: None,
            fences: None,
            code: None,
            image: None,
            picture_size: None,
            chips: Rc::from(Vec::new()),
            link_chip: None,
            numbered_sections: false,
            ruled_headings: false,
            editorial: false,
            italic: false,
        }
    }
}

/// A message of this many blocks or more lays out only the blocks in view,
/// once each block's size is known.
const TALL: usize = 12;

/// What draws a row's markdown: the style, and in a transcript, the row's
/// selection and where its text is recorded so the pointer can select it.
pub struct Pen {
    style: Rc<Style>,
    selecting: Option<Rc<Selecting>>,
    width: Option<Pixels>,
}

impl Pen {
    pub fn new(style: Rc<Style>) -> Pen {
        Pen::selecting(style, None)
    }

    pub(crate) fn selecting(style: Rc<Style>, selecting: Option<Selecting>) -> Pen {
        Pen {
            style,
            selecting: selecting.map(Rc::new),
            width: None,
        }
    }

    pub(crate) fn within(mut self, width: Option<Pixels>) -> Pen {
        self.width = width;
        self
    }

    /// How wide the transcript was last drawn.
    pub fn width(&self) -> Option<Pixels> {
        self.width
    }

    pub fn style(&self) -> &Style {
        &self.style
    }

    /// Draws a message's markdown. `id` must be unique in the window. In a
    /// transcript, `doc` is one of those `Row::docs` lists, which is how a selection finds it.
    pub fn markdown(
        &self,
        id: impl Into<ElementId>,
        doc: &Markdown,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        self.markdown_with(&self.style.clone(), id, doc, window, cx)
    }

    /// Draws markdown in a look of its own, such as a thought's quieter one.
    pub fn markdown_with(
        &self,
        style: &Rc<Style>,
        id: impl Into<ElementId>,
        doc: &Markdown,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        self.draw_blocks(
            style,
            id.into(),
            doc,
            doc.blocks().to_vec(),
            doc.prefixes(),
            window,
            cx,
        )
    }

    /// Draws only `blocks` of `doc`, such as the ones `Markdown::cut` keeps of a long text.
    pub fn blocks_with(
        &self,
        style: &Rc<Style>,
        id: impl Into<ElementId>,
        doc: &Markdown,
        blocks: Vec<Rc<Node>>,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let same_prefix = blocks.len() <= doc.blocks().len()
            && blocks
                .iter()
                .zip(doc.blocks())
                .all(|(a, b)| Rc::ptr_eq(a, b));
        let prefixes = if same_prefix {
            doc.prefixes()
        } else {
            Rc::new(Prefixes::from_blocks(&blocks))
        };
        self.draw_blocks(style, id.into(), doc, blocks, prefixes, window, cx)
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_blocks(
        &self,
        style: &Rc<Style>,
        id: ElementId,
        doc: &Markdown,
        blocks: Vec<Rc<Node>>,
        prefixes: Rc<Prefixes>,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let blocks = Blocks {
            scope: Arc::new(id.clone()),
            blocks,
            prefixes,
            style: style.clone(),
            selecting: self.selecting.clone(),
            doc: self
                .selecting
                .as_ref()
                .map_or(0, |selecting| selecting.place_of(doc)),
            width: doc.width.clone(),
            natural: doc.natural.clone(),
            turned: doc.turned.clone(),
            top: doc.top.clone(),
        };
        let root = div()
            .flex()
            .flex_col()
            .gap(style.gap)
            .min_w_0()
            .font_family(style.font.clone())
            .when(style.italic, |root| root.italic())
            .text_size(style.text_size)
            .line_height(relative(style.line_height))
            .text_color(style.ink);
        if blocks.blocks.len() >= TALL && blocks.width.get().is_some() {
            return root.child(Tall(blocks)).id(id).into_any_element();
        }
        let children: Vec<_> = blocks
            .blocks
            .iter()
            .enumerate()
            .map(|(ix, block)| blocks.draw(ix, block, window, cx))
            .collect();
        let inset = blocks.reply_inset();
        root.children(children)
            .on_children_prepainted(move |bounds, _, _| {
                for (block, bounds) in blocks.blocks.iter().zip(&bounds) {
                    block.size.set(Some(bounds.size));
                    block.inset.set(inset);
                }
                if let Some(first) = bounds.first() {
                    blocks.width.set(Some(first.size.width));
                    blocks.top.set(Some(first.top()));
                    blocks.natural.set(Some(first.size.width));
                }
            })
            .id(id)
            .into_any_element()
    }
}

/// One message's blocks and what drawing them needs.
struct Blocks {
    scope: Arc<ElementId>,
    blocks: Vec<Rc<Node>>,
    prefixes: Rc<Prefixes>,
    style: Rc<Style>,
    selecting: Option<Rc<Selecting>>,
    doc: usize,
    width: Rc<Cell<Option<Pixels>>>,
    natural: Rc<Cell<Option<Pixels>>>,
    turned: Rc<RefCell<HashSet<(usize, u32)>>>,
    top: Rc<Cell<Option<Pixels>>>,
}

impl Blocks {
    fn reply_inset(&self) -> Pixels {
        self.style.reply.as_ref().map_or(px(0.), |reply| {
            reply.gutter - reply.outset.clamp(px(0.), reply.gutter)
        })
    }

    fn draw(&self, ix: usize, block: &Node, window: &mut Window, cx: &mut App) -> AnyElement {
        let tasks = match self.style.on_task {
            Some(_) => self.prefixes.tasks_before.get(ix).copied().unwrap_or(0),
            None => 0,
        };
        let parts = match self.style.reply {
            Some(_) => self.prefixes.parts_before.get(ix).copied().unwrap_or(0),
            None => 0,
        };
        let mut draw = Draw {
            on: self,
            block: ix,
            next: 0,
            texts: 0,
            folds: 0,
            depth: 0,
            tasks,
            parts,
            underlined: false,
            quoting: false,
            to_copy: None,
            align: TextAlign::Left,
            aside: false,
            text_scale: 1.,
        };
        draw.block(block, ix, window, cx)
    }

    fn laid_out(
        &self,
        ix: usize,
        block: &Node,
        width: Pixels,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let mut element = div()
            .w(width)
            .flex()
            .flex_col()
            .child(self.draw(ix, block, window, cx))
            .into_any_element();
        let space = size(AvailableSpace::Definite(width), AvailableSpace::MinContent);
        let height = element.layout_as_root(space, window, cx).height;
        block.size.set(Some(size(width, height)));
        block.inset.set(self.reply_inset());
        element
    }
}

/// The blocks of a tall message: each laid out only when it changed or the
/// width did, and placed only when it shows.
struct Tall(Blocks);

impl IntoElement for Tall {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Tall {
    type RequestLayoutState = Vec<Option<AnyElement>>;
    type PrepaintState = Vec<AnyElement>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let blocks = &self.0;
        let width = blocks.width.get().unwrap_or_default();
        let inset = blocks.reply_inset();
        let laid: Vec<_> = blocks
            .blocks
            .iter()
            .enumerate()
            .map(|(ix, block)| {
                let fresh = block
                    .size
                    .get()
                    .is_some_and(|size| size.width == width && block.inset.get() == inset);
                (!fresh).then(|| blocks.laid_out(ix, block, width, window, cx))
            })
            .collect();
        let heights = blocks
            .blocks
            .iter()
            .map(|block| block.size.get().map_or(px(0.), |size| size.height));
        let gaps = blocks.style.gap * blocks.blocks.len().saturating_sub(1) as f32;
        let height = heights.fold(gaps, |sum, height| sum + height);
        // A parent that sizes itself to its content, as a sent message's bubble does, asks for
        // a width. Answering with the width it was last given would narrow it by the parent's
        // padding every frame, so it is the width the blocks first took, as far as there is room.
        let natural = blocks.natural.get().unwrap_or(width);
        let layout = window.request_measured_layout(
            gpui::Style::default(),
            move |known, available, _, _| {
                let room = match available.width {
                    AvailableSpace::Definite(room) => room.min(natural),
                    _ => natural,
                };
                size(known.width.unwrap_or(room), known.height.unwrap_or(height))
            },
        );
        (layout, laid)
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        laid: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let blocks = &self.0;
        let width = bounds.size.width;
        if blocks.width.replace(Some(width)) != Some(width) {
            window.refresh();
        }
        blocks.top.set(Some(bounds.top()));
        let view = window.content_mask().bounds;
        let mut top = bounds.top();
        let mut shown = Vec::new();
        let mut resized = false;
        for ((ix, block), laid) in blocks.blocks.iter().enumerate().zip(laid.iter_mut()) {
            let before = block.size.get().map_or(px(0.), |size| size.height);
            if top + before >= view.top() && top <= view.bottom() {
                let mut element = laid
                    .take()
                    .unwrap_or_else(|| blocks.laid_out(ix, block, width, window, cx));
                element.prepaint_at(point(bounds.left(), top), window, cx);
                shown.push(element);
                let after = block.size.get().map_or(before, |size| size.height);
                if after != before {
                    resized = true;
                }
                top += after + blocks.style.gap;
            } else {
                top += before + blocks.style.gap;
            }
        }
        if resized {
            let view = window.current_view();
            cx.defer(move |cx| cx.notify(view));
        }
        shown
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        shown: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        for element in shown {
            element.paint(window, cx);
        }
    }
}

/// How a text's bytes are drawn, by range.
type Looks = Vec<(Range<usize>, HighlightStyle)>;

/// How many lines of a code block are laid out together.
const CODE_CHUNK: usize = 8;
/// How long a frame may spend laying out parts of code blocks just past the view, ahead of their
/// scrolling in; parts in view are always laid out.
const CODE_LAYOUT_BUDGET: Duration = Duration::from_millis(4);

/// What a transcript's frame has spent so far laying out new parts of its code blocks.
#[derive(Default)]
pub(crate) struct LayoutBudget {
    spent: Cell<Duration>,
}

impl LayoutBudget {
    pub(crate) fn reset(&self) {
        self.spent.set(Duration::ZERO);
    }

    fn has_room(&self) -> bool {
        self.spent.get() < CODE_LAYOUT_BUDGET
    }

    fn spend(&self, time: Duration) {
        self.spent.set(self.spent.get() + time);
    }
}

/// A code block's text, which does not wrap, so each line's place is known before it is laid
/// out: only the lines in view are, a few at a time, as a long block shows only some in its box.
struct Code {
    id: ElementId,
    text: SharedString,
    metrics: Rc<CodeMetrics>,
    looks: CodeRuns,
    shown: Option<(Key, Rc<RefCell<Vec<Shown>>>)>,
    /// A transcript's frame budget for new parts; without one every part is laid out at once.
    budget: Option<Rc<LayoutBudget>>,
}

impl Code {
    /// Part `chunk` as text to lay out, with the lines it holds and where it starts in the block.
    fn part(&self, chunk: usize) -> Option<(StyledText, std::ops::Range<usize>, usize, usize)> {
        let starts = &self.metrics.starts;
        let lines = chunk * CODE_CHUNK..((chunk + 1) * CODE_CHUNK).min(starts.len());
        let start = *starts.get(lines.start)?;
        let end = starts
            .get(lines.end)
            .map_or(self.text.len(), |next| next - 1);
        let first = self.looks.partition_point(|(range, _)| range.end <= start);
        let looks = self
            .looks
            .get(first..)
            .unwrap_or_default()
            .iter()
            .take_while(|(range, _)| range.start < end)
            .filter_map(|(range, look)| {
                let (from, to) = (range.start.max(start), range.end.min(end));
                (from < to).then(|| (from - start..to - start, *look))
            });
        let text = StyledText::new(SharedString::from(self.text.get(start..end)?.to_owned()))
            .with_highlights(looks);
        Some((text, lines, start, end))
    }

    /// Lays out and places the parts in view, then, while the frame's budget allows, lays out
    /// those just past the view in either direction, nearest first, so they are ready when they
    /// scroll in.
    fn lay_out(
        &self,
        visible: std::ops::RangeInclusive<usize>,
        bounds: Bounds<Pixels>,
        line_height: Pixels,
        laid: &mut HashSet<usize>,
        window: &mut Window,
        cx: &mut App,
    ) -> Vec<AnyElement> {
        let space = size(AvailableSpace::MaxContent, AvailableSpace::MinContent);
        let mut drawn = Vec::new();
        for chunk in visible.clone() {
            let began = Instant::now();
            let Some((text, lines, start, end)) = self.part(chunk) else {
                break;
            };
            let layout = text.layout().clone();
            let mut element = text.into_any_element();
            element.layout_as_root(space, window, cx);
            let top = bounds.top() + line_height * lines.start as f32;
            element.prepaint_at(point(bounds.left(), top), window, cx);
            drawn.push(element);
            if laid.insert(chunk) {
                if let Some(budget) = &self.budget {
                    budget.spend(began.elapsed());
                }
                #[cfg(feature = "counts")]
                {
                    crate::counts::add(&crate::counts::NEW_CODE_LINES, lines.len() as u64);
                    let micros = began.elapsed().as_micros() as u64;
                    crate::counts::add(&crate::counts::NEW_CODE_US, micros);
                }
            }
            #[cfg(feature = "counts")]
            {
                crate::counts::add(&crate::counts::CODE_CHUNKS, 1);
                crate::counts::add(&crate::counts::CODE_LINES, lines.len() as u64);
                crate::counts::add(&crate::counts::CODE_US, began.elapsed().as_micros() as u64);
            }
            if let Some((key, shown)) = &self.shown {
                shown.borrow_mut().push(Shown {
                    key: key.clone(),
                    layout,
                    len: end - start,
                    offset: start,
                });
            }
        }
        let Some(budget) = &self.budget else {
            return drawn;
        };
        let (first, last) = (*visible.start(), *visible.end());
        let reach = last - first + 1;
        let parts = self.metrics.starts.len().div_ceil(CODE_CHUNK);
        laid.retain(|chunk| *chunk + reach >= first && *chunk <= last + reach);
        let near = (1..=reach).flat_map(|away| [last.checked_add(away), first.checked_sub(away)]);
        for chunk in near.flatten().filter(|chunk| *chunk < parts) {
            if !budget.has_room() {
                laid.remove(&chunk);
                continue;
            }
            let warm = laid.contains(&chunk);
            let began = Instant::now();
            let Some((text, _lines, ..)) = self.part(chunk) else {
                continue;
            };
            text.into_any_element().layout_as_root(space, window, cx);
            budget.spend(began.elapsed());
            if !warm {
                laid.insert(chunk);
                #[cfg(feature = "counts")]
                {
                    crate::counts::add(&crate::counts::NEW_CODE_LINES, _lines.len() as u64);
                    let micros = began.elapsed().as_micros() as u64;
                    crate::counts::add(&crate::counts::NEW_CODE_US, micros);
                }
            }
            #[cfg(feature = "counts")]
            crate::counts::add(&crate::counts::CODE_US, began.elapsed().as_micros() as u64);
        }
        drawn
    }
}

impl IntoElement for Code {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Code {
    type RequestLayoutState = Pixels;
    type PrepaintState = Vec<AnyElement>;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        _: &mut App,
    ) -> (LayoutId, Pixels) {
        let style = window.text_style();
        let font_size = style.font_size.to_pixels(window.rem_size());
        let line_height = window.pixel_snap(
            style
                .line_height
                .to_pixels(font_size.into(), window.rem_size()),
        );
        let font = window.text_system().resolve_font(&style.font());
        let advance = (window.text_system().advance(font, font_size, 'm'))
            .map_or(font_size * 0.6, |advance| advance.width);
        let width = advance * self.metrics.widest as f32;
        let height = line_height * self.metrics.starts.len() as f32;
        let layout =
            window.request_measured_layout(gpui::Style::default(), move |known, _, _, _| {
                size(known.width.unwrap_or(width), known.height.unwrap_or(height))
            });
        (layout, line_height)
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        line_height: &mut Pixels,
        window: &mut Window,
        cx: &mut App,
    ) -> Vec<AnyElement> {
        let line_height = *line_height;
        let starts = &self.metrics.starts;
        let view = window.content_mask().bounds;
        let line_at = |y: Pixels| {
            let line = ((y - bounds.top()) / line_height).max(0.) as usize;
            line.min(starts.len().saturating_sub(1))
        };
        let first = line_at(view.top()) / CODE_CHUNK;
        let last = line_at(view.bottom()) / CODE_CHUNK;
        if view.bottom() < bounds.top() || view.top() > bounds.bottom() {
            return Vec::new();
        }
        match id {
            Some(id) => window.with_element_state::<HashSet<usize>, _>(id, |laid, window| {
                let mut laid = laid.unwrap_or_default();
                let drawn = self.lay_out(first..=last, bounds, line_height, &mut laid, window, cx);
                (drawn, laid)
            }),
            None => self.lay_out(
                first..=last,
                bounds,
                line_height,
                &mut HashSet::new(),
                window,
                cx,
            ),
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Pixels,
        drawn: &mut Vec<AnyElement>,
        window: &mut Window,
        cx: &mut App,
    ) {
        for element in drawn {
            element.paint(window, cx);
        }
    }
}

/// Draws one block. The texts it draws and the folds it meets are counted in
/// the order `Node::walk` lists them, so a selection's places match the copy.
struct Draw<'a> {
    on: &'a Blocks,
    block: usize,
    next: u64,
    texts: u32,
    folds: u32,
    depth: usize,
    /// Task boxes drawn before the next, in the whole text.
    tasks: usize,
    /// Parts a reply can quote drawn before the next, in the whole text.
    parts: usize,
    /// The text being drawn is underlined, as the part whose reply button the pointer is on.
    underlined: bool,
    /// The text being drawn is inside a part a reply quotes, so nothing in it is a part of its own.
    quoting: bool,
    /// What the Copy button under a part's reply button copies: the words of the quote being
    /// drawn, or a table as markdown.
    to_copy: Option<SharedString>,
    /// The side the blocks being drawn line up to.
    align: TextAlign,
    /// The text is a heading whose code and closing italic words are drawn at regular weight,
    /// the italic words as a quiet aside.
    aside: bool,
    /// Current text size relative to `style.text_size`, so inline icons match heading and table text.
    text_scale: f32,
}

impl Draw<'_> {
    fn id(&mut self, name: &'static str) -> ElementId {
        self.next += 1;
        let name = format!("{}.{name}{}", self.block, self.next);
        ElementId::NamedChild(self.on.scope.clone(), name.into())
    }

    fn block(&mut self, node: &Node, ix: usize, window: &mut Window, cx: &mut App) -> AnyElement {
        let style = &*self.on.style;
        match &node.kind {
            Kind::Heading(level) => {
                let ruled = style.ruled_headings && *level <= 2;
                let aside = style.editorial && *level == 3;
                let scales = match (style.ruled_headings, style.editorial) {
                    (true, _) => [1.8, 1.4, 1.2, 1., 0.9, 0.85],
                    (_, true) => [1.52, 1.24, 1.1, 1., 1., 1.],
                    _ => [1.4, 1.2, 1.07, 1., 1., 1.],
                };
                let scale = scales
                    .get(usize::from(level.clamp(&1, &6) - 1))
                    .copied()
                    .unwrap_or(1.);
                let blocks = &self.on.blocks;
                let top_level = blocks
                    .get(ix)
                    .is_some_and(|block| std::ptr::eq(&**block, node));
                let number = (style.numbered_sections && *level == 2 && top_level).then(|| {
                    let before = self.on.prefixes.h2_before.get(ix).copied().unwrap_or(0);
                    format!("{:02}", before + 1)
                });
                let section = node.section_number().map(|(number, _)| number);
                let leading = if aside { 1.4 } else { 1.3 };
                let room = match (style.editorial, *level) {
                    (true, 2) => style.text_size * 1.5,
                    (true, 3) => style.text_size,
                    _ => style.text_size * (scale * 0.4),
                };
                let outer_aside = std::mem::replace(&mut self.aside, aside);
                let outer_scale = std::mem::replace(&mut self.text_scale, scale);
                let words = self.flow(node, window, cx);
                self.text_scale = outer_scale;
                self.aside = outer_aside;
                div()
                    .when(ix > 0, |heading| heading.pt(room))
                    .text_size(style.text_size * scale)
                    .line_height(relative(leading))
                    .font_weight(FontWeight::SEMIBOLD)
                    .when(style.editorial && *level <= 3, |heading| {
                        heading.letter_spacing(match level {
                            1 => -0.015,
                            2 => -0.01,
                            _ => -0.006,
                        })
                    })
                    .when(*level >= 5, |heading| heading.text_color(style.ink_dim))
                    .when(ruled, |heading| {
                        heading.pb(px(6.)).border_b_1().border_color(style.line)
                    })
                    .when_some(number, |heading, number| {
                        heading.flex().items_baseline().gap(px(10.)).child(
                            div()
                                .flex_none()
                                .font(style.mono.clone())
                                .text_size(style.code_size * 0.88)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(style.accent)
                                .child(number),
                        )
                    })
                    .map(|heading| match section {
                        Some(section) => {
                            let number = match style.editorial {
                                true => div()
                                    .w(px(22.))
                                    .font(style.mono.clone())
                                    .text_size(style.code_size)
                                    .font_weight(FontWeight::NORMAL)
                                    .text_color(style.accent)
                                    .child(format!("{section:02}")),
                                false => div().pr(px(6.)).child(format!("{section}.")),
                            };
                            heading
                                .flex()
                                .items_start()
                                .child(
                                    number
                                        .flex_none()
                                        .line_height(style.text_size * scale * leading),
                                )
                                .child(div().flex_1().min_w_0().child(words))
                        }
                        None => heading.child(words),
                    })
                    .into_any_element()
            }
            Kind::Quote => {
                let reply = style.reply.as_ref().filter(|_| !self.quoting);
                let first_part = self.parts;
                let outer = self.to_copy.clone();
                if reply.is_some() {
                    self.to_copy = Some(node.plain().into());
                }
                let quote = div()
                    .pl(px(if style.editorial { 16. } else { 12. }))
                    .border_l_2()
                    .map(|quote| match style.editorial {
                        true => quote.border_color(style.accent).italic(),
                        false => quote.border_color(style.line).text_color(style.ink_dim),
                    })
                    .child(self.flow(node, window, cx));
                self.to_copy = outer;
                match reply {
                    Some(reply) => self.held(quote, first_part..self.parts, reply),
                    None => quote.into_any_element(),
                }
            }
            Kind::Bullets | Kind::Numbers(_) => self.list(node, window, cx),
            Kind::Code(lang, name) => self.fence(node, lang.clone(), name.clone(), window, cx),
            Kind::Rule => div().h(px(1.)).my(px(4.)).bg(style.line).into_any_element(),
            Kind::Table(_) => self.table(node, window, cx),
            Kind::Footnote(n) => div()
                .flex()
                .gap(px(4.))
                .text_color(style.ink_dim)
                .child(superscript(*n))
                .child(self.flow(node, window, cx))
                .into_any_element(),
            Kind::Details { summary, open } => self.details(node, summary, *open, window, cx),
            Kind::Image {
                src,
                alt,
                dark,
                light,
                width,
                height,
            } => self.pictures(
                vec![Picture {
                    src: src.clone(),
                    alt: alt.clone(),
                    dark: dark.clone(),
                    light: light.clone(),
                    width: *width,
                    height: *height,
                    link: None,
                }],
                window,
                cx,
            ),
            Kind::Aligned(align) => {
                let outer = std::mem::replace(&mut self.align, *align);
                let drawn = self.flow(node, window, cx);
                self.align = outer;
                div()
                    .w_full()
                    .text_align(*align)
                    .child(drawn)
                    .into_any_element()
            }
            Kind::Paragraph => match node.pictures() {
                Some(pictures) => self.pictures(pictures, window, cx),
                None if style.editorial && self.leads(node, ix) => {
                    let size = style.text_size * 1.07;
                    self.quotable(
                        || node.quoted(),
                        window,
                        cx,
                        move |draw, window, cx| {
                            let outer_scale = std::mem::replace(&mut draw.text_scale, 1.07);
                            let content = draw.flow(node, window, cx);
                            draw.text_scale = outer_scale;
                            div().text_size(size).child(content).into_any_element()
                        },
                    )
                }
                None => self.quotable(
                    || node.quoted(),
                    window,
                    cx,
                    |draw, window, cx| draw.flow(node, window, cx),
                ),
            },
            _ => self.flow(node, window, cx),
        }
    }

    /// A paragraph, a list item's own words or a table, with a reply button in the gutter while the
    /// pointer is over it or the reader chose it, and its words underlined, or its table edged,
    /// while the pointer is on that button. A quote's or a table's Copy button stands under the
    /// reply button: a line apart where the part has the lines, and about the part's one line
    /// where it has not.
    fn quotable(
        &mut self,
        quote: impl FnOnce() -> String,
        window: &mut Window,
        cx: &mut App,
        draw: impl FnOnce(&mut Self, &mut Window, &mut App) -> AnyElement,
    ) -> AnyElement {
        let reply = match &self.on.style.reply {
            Some(reply) if !self.quoting => reply.clone(),
            _ => return draw(self, window, cx),
        };
        let place = self.parts;
        self.parts += 1;
        let hovered = reply.hovered == Some(place);
        let chosen = reply.chosen.contains(&place);
        let outer = std::mem::replace(&mut self.underlined, hovered && reply.pointed);
        self.quoting = true;
        let drawn = draw(self, window, cx);
        self.quoting = false;
        self.underlined = outer;
        let words = self.to_copy.clone();
        let with_copy = words.is_some();
        let button = (hovered || chosen)
            .then(|| (reply.button)(place, quote(), chosen, with_copy, window, cx));
        let line = self.on.style.text_size * self.on.style.line_height;
        let on_hover = reply.on_hover.clone();
        let on_point = reply.on_point.clone();
        let outset = reply.outset.clamp(px(0.), reply.gutter);
        let part_id = self.id("part");
        let reply_id = self.id("reply");
        let copy_ids =
            with_copy.then(|| (self.id("copy"), self.id("copy-look"), self.id("on-copy")));
        let copy = (words.zip(copy_ids)).filter(|_| button.is_some()).map(
            |(words, (id, look_id, slot_id))| {
                let draw = reply.copy.clone();
                let copy = self.copy_as(id, words, window, cx, |_, id, copied, window, cx| {
                    div()
                        .id(id)
                        .when(!hovered, |copy| copy.invisible())
                        .child(draw(look_id, copied, window, cx))
                });
                let on_hover = on_hover.clone();
                button_slot()
                    .id(slot_id)
                    .on_hover(move |over, window, cx| {
                        if *over {
                            on_hover(place, true, window, cx)
                        }
                    })
                    .child(copy)
            },
        );
        let slots = if copy.is_some() { 2. } else { 1. };
        div()
            .id(part_id)
            .relative()
            .min_w_0()
            .mr(-outset)
            .pr(reply.gutter)
            .on_hover(move |over, window, cx| {
                if *over || !with_copy {
                    on_hover(place, *over, window, cx)
                }
            })
            .child(drawn)
            .children(button.map(|button| {
                div()
                    .absolute()
                    .top_0()
                    .right_0()
                    .h_full()
                    .max_h(line * slots)
                    .flex()
                    .flex_col()
                    .justify_center()
                    .child(
                        button_slot()
                            .id(reply_id)
                            .block_mouse_except_scroll()
                            .on_hover(move |over, window, cx| on_point(place, *over, window, cx))
                            .min_w(reply.gutter)
                            .child(button),
                    )
                    .children(copy)
            }))
            .into_any_element()
    }

    /// A quote or a table whose parts stay hovered until the pointer leaves it and the gaps above
    /// and below it. The pointer can then cross from a part's words to either of its buttons by
    /// any path, even where the two stand taller than a part of one line.
    fn held(&mut self, block: impl IntoElement, parts: Range<usize>, reply: &Reply) -> AnyElement {
        let outset = reply.outset.clamp(px(0.), reply.gutter);
        let reach = self.on.style.gap;
        let on_hover = reply.on_hover.clone();
        div()
            .relative()
            .min_w_0()
            .child(
                div()
                    .id(self.id("held"))
                    .absolute()
                    .top(-reach)
                    .bottom(-reach)
                    .left_0()
                    .right(-outset)
                    .on_hover(move |over, window, cx| {
                        if !*over {
                            for place in parts.clone() {
                                on_hover(place, false, window, cx)
                            }
                        }
                    }),
            )
            .child(block)
            .into_any_element()
    }

    /// An element's content: its inline runs as text, its blocks as blocks.
    /// Whether `node` is the paragraph straight under the text's title.
    fn leads(&self, node: &Node, ix: usize) -> bool {
        let blocks = &self.on.blocks;
        ix > 0
            && blocks
                .get(ix)
                .is_some_and(|block| std::ptr::eq(&**block, node))
            && blocks
                .get(ix - 1)
                .is_some_and(|block| matches!(block.kind, Kind::Heading(1)))
    }

    fn flow(&mut self, node: &Node, window: &mut Window, cx: &mut App) -> AnyElement {
        self.pieces(node, node.flow(), window, cx)
    }

    fn pieces(
        &mut self,
        node: &Node,
        pieces: &[Piece],
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        if let [Piece::Text(rich)] = pieces {
            return self.rich(rich, cx);
        }
        let children: Vec<_> = pieces
            .iter()
            .filter_map(|piece| match piece {
                Piece::Text(rich) => Some(self.rich(rich, cx)),
                Piece::Block(ix) => node
                    .children
                    .get(*ix)
                    .map(|child| self.block(child, *ix, window, cx)),
            })
            .collect();
        let gap = self.on.style.gap;
        div()
            .flex()
            .flex_col()
            .gap(gap)
            .min_w_0()
            .children(children)
            .into_any_element()
    }

    /// Pictures side by side, wrapping onto more rows as they need, each opening its link.
    fn pictures(
        &mut self,
        pictures: Vec<Picture>,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let style = self.on.style.clone();
        let naturals: Option<Vec<_>> = style.picture_size.as_ref().map(|natural| {
            pictures
                .iter()
                .map(|picture| natural(picture, cx).unwrap_or(UNSIZED_PICTURE))
                .collect()
        });
        let drawn: Vec<_> = pictures
            .into_iter()
            .map(|picture| {
                let image = match &style.image {
                    Some(image) => image(&picture, window, cx),
                    None => match ImageSource::from(picture.src.clone()) {
                        ImageSource::Resource(resource) => LazyImage {
                            resource,
                            explicit: (
                                picture.width.map(|w| px(w as f32)),
                                picture.height.map(|h| px(h as f32)),
                            ),
                        }
                        .into_any_element(),
                        source => img(source).max_w_full().into_any_element(),
                    },
                };
                let Some(href) = picture.link else {
                    return image;
                };
                let on_link = style.on_link.clone();
                div()
                    .id(self.id("picture"))
                    .max_w_full()
                    .when(naturals.is_some(), |linked| linked.size_full())
                    .clicks(move |_, window, cx| match &on_link {
                        Some(on_link) => on_link(&href, window, cx),
                        None => cx.open_url(&href),
                    })
                    .child(image)
                    .into_any_element()
            })
            .collect();
        if let Some(naturals) = naturals {
            return Strip {
                tiles: drawn,
                naturals,
            }
            .into_any_element();
        }
        div()
            .flex()
            .flex_wrap()
            .items_end()
            .gap(px(4.))
            .min_w_0()
            .map(|row| match self.align {
                TextAlign::Left => row,
                TextAlign::Center => row.justify_center(),
                TextAlign::Right => row.justify_end(),
            })
            .children(drawn)
            .into_any_element()
    }

    fn rich(&mut self, rich: &Rich, cx: &mut App) -> AnyElement {
        self.coloured(rich, None, cx)
    }

    /// The next text's place among those drawn, and its own marks with the selection and the
    /// places found over them.
    fn marked(&mut self, rich: &Rich) -> ((usize, usize, u32), Looks) {
        let on = self.on;
        self.texts += 1;
        let place = (on.doc, self.block, self.texts);
        let selected = on.selecting.as_ref().and_then(|selecting| {
            let span = selecting.span?;
            span.range((selecting.ix, place.0, place.1, place.2), rich.text.len())
        });
        let found: Vec<(Range<usize>, Mark)> = on
            .selecting
            .as_ref()
            .map(|selecting| {
                selecting
                    .hits
                    .iter()
                    .filter(|hit| hit.text == place)
                    .map(|hit| (hit.range.clone(), hit.mark))
                    .collect()
            })
            .unwrap_or_default();
        (place, highlights(rich, selected, &found, &on.style))
    }

    /// A code block's place among the texts drawn, and its looks: `colours` beneath the selection.
    fn code_looks(
        &mut self,
        rich: &Rich,
        colours: Option<CodeRuns>,
    ) -> ((usize, usize, u32), CodeRuns) {
        let (place, own) = self.marked(rich);
        let looks = match colours {
            Some(colours) if own.is_empty() => colours,
            Some(colours) => combine_highlights(colours.iter().cloned(), own)
                .collect::<Vec<_>>()
                .into(),
            None => own.into(),
        };
        (place, looks)
    }

    /// A code block's text, its lines drawn as they show.
    fn code(
        &mut self,
        rich: &Rich,
        metrics: Rc<CodeMetrics>,
        colours: Option<CodeRuns>,
    ) -> AnyElement {
        let (place, looks) = self.code_looks(rich, colours);
        let selecting = self.on.selecting.as_ref();
        let shown = selecting.map(|selecting| {
            let key = (selecting.row.clone(), place.0, place.1, place.2);
            (key, selecting.shown.clone())
        });
        Code {
            id: self.id("lines"),
            metrics,
            text: rich.text.clone(),
            looks,
            shown,
            budget: selecting.map(|selecting| selecting.budget.clone()),
        }
        .into_any_element()
    }

    /// A code block's text wrapped to the block's width, laid out whole.
    fn wrapped(&mut self, rich: &Rich, colours: Option<CodeRuns>) -> AnyElement {
        let (place, looks) = self.code_looks(rich, colours);
        let text = StyledText::new(rich.text.clone()).with_highlights(looks.iter().cloned());
        let layout = text.layout().clone();
        self.recorded(place, layout, rich.text.len(), text.into_any_element())
    }

    /// `inner`, recording where its text was laid out so the pointer can select it.
    fn recorded(
        &self,
        place: (usize, usize, u32),
        layout: TextLayout,
        len: usize,
        inner: AnyElement,
    ) -> AnyElement {
        let Some(selecting) = &self.on.selecting else {
            return inner;
        };
        let key = (selecting.row.clone(), place.0, place.1, place.2);
        let shown = Cell::new(Some(Shown {
            key,
            layout,
            len,
            offset: 0,
        }));
        let all = selecting.shown.clone();
        div()
            .child(inner)
            .on_children_prepainted(move |_, _, _| all.borrow_mut().extend(shown.take()))
            .into_any_element()
    }

    /// Text with `colours` beneath its own marks and the selection.
    fn coloured(&mut self, rich: &Rich, colours: Option<CodeRuns>, cx: &mut App) -> AnyElement {
        let on = self.on;
        let style = &*on.style;
        let (place, own) = self.marked(rich);
        let chips = chips_in(rich, &style.chips, style.link_chip.as_ref());
        let mono: Vec<Range<usize>> = rich
            .marks
            .iter()
            .filter(|(range, marks)| {
                marks.has(Marks::CODE) && !chips.iter().any(|(chip, _)| overlap(chip, range))
            })
            .map(|(range, _)| range.clone())
            .collect();
        let files: Vec<(Range<usize>, SharedString, FileKind)> = match &style.file_of {
            Some(file_of) => rich
                .paths
                .iter()
                .chain(&rich.links)
                .filter(|(range, _)| !chips.iter().any(|(chip, _)| overlap(chip, range)))
                .filter_map(|(range, name)| Some((range.clone(), name.clone(), file_of(name, cx)?)))
                .collect(),
            None => Vec::new(),
        };
        let file_looks = files.iter().map(|(range, _, _)| {
            let look = HighlightStyle {
                color: Some(style.accent),
                ..HighlightStyle::default()
            };
            (range.clone(), look)
        });
        let mut own: Vec<_> = combine_highlights(file_looks, own).collect();
        for (range, look) in &mut own {
            if files.iter().any(|(file, _, _)| overlap(file, range)) {
                look.underline = None;
            }
        }
        let mut own = hide_chip_words(own, &chips);
        if self.aside {
            let aside = trailing_aside(rich);
            let inside = |outer: &Range<usize>, range: &Range<usize>| {
                outer.start <= range.start && range.end <= outer.end
            };
            for (range, look) in &mut own {
                if mono.iter().any(|code| inside(code, range)) {
                    look.font_weight = Some(FontWeight::NORMAL);
                }
                if aside.as_ref().is_some_and(|aside| inside(aside, range)) {
                    look.font_weight = Some(FontWeight::NORMAL);
                    look.color.get_or_insert(style.ink_dim);
                }
            }
        }
        let own = match self.underlined {
            true => {
                let line = HighlightStyle {
                    underline: Some(UnderlineStyle {
                        thickness: px(1.),
                        color: Some(style.accent),
                        wavy: false,
                    }),
                    ..HighlightStyle::default()
                };
                combine_highlights([(0..rich.text.len(), line)], own).collect()
            }
            false => own,
        };
        let looks = match colours {
            Some(colours) => combine_highlights(colours.iter().cloned(), own).collect(),
            None => own,
        };
        let text_size = style.text_size * self.text_scale;
        let icon_size = text_size * FILE_ICON_EMS;
        let mut gaps: Vec<(usize, Pixels)> = match &style.file_icon {
            Some(_) => files
                .iter()
                .map(|(range, _, _)| (range.start, icon_size + text_size * FILE_ICON_SPACE_EMS))
                .collect(),
            None => Vec::new(),
        };
        let link_icons: Vec<(usize, AnyElement)> = match &style.link_icon {
            Some(link_icon) => rich
                .links
                .iter()
                .filter(|(range, _)| !files.iter().any(|(file, _, _)| file == range))
                .filter(|(range, _)| !chips.iter().any(|(chip, _)| overlap(chip, range)))
                .filter_map(|(range, href)| Some((range.start, link_icon(href, icon_size, cx)?)))
                .collect(),
            None => Vec::new(),
        };
        gaps.extend(
            link_icons
                .iter()
                .map(|(at, _)| (*at, icon_size + text_size * FILE_ICON_SPACE_EMS)),
        );
        gaps.extend(chips.iter().map(|(range, chip)| (range.start, chip.width)));
        gaps.sort_by_key(|(at, _)| *at);
        gaps.dedup_by_key(|(at, _)| *at);
        #[cfg(feature = "counts")]
        crate::counts::add(&crate::counts::TEXTS, 1);
        let literal = literal_ranges(rich, &chips, &files);
        let words = rich.text.clone();
        let links: Vec<&(Range<usize>, SharedString)> = rich
            .links
            .iter()
            .filter(|(range, _)| !files.iter().any(|(file, _, _)| file == range))
            .filter(|(range, _)| !chips.iter().any(|(chip, _)| overlap(chip, range)))
            .collect();
        let clickable = (!links.is_empty()).then(|| ClickableLinks {
            id: self.id("text"),
            ranges: links.iter().map(|(range, _)| range.clone()).collect(),
            hrefs: links.iter().map(|(_, href)| href.clone()).collect(),
            on_link: style.on_link.clone(),
        });
        let (layout, inner) = if literal.is_empty() {
            let text = StyledText::new(words)
                .with_highlights(looks)
                .with_font_family_overrides(
                    mono.into_iter()
                        .map(|range| (range, style.mono.family.clone())),
                )
                .with_gaps(gaps);
            let layout = text.layout().clone();
            (layout, wrap_links(text, clickable))
        } else {
            let text = StyledText::new(words.clone()).with_gaps(gaps);
            let layout = text.layout().clone();
            let inner = StyledRuns {
                text: Some(text),
                words,
                looks,
                mono,
                mono_family: style.mono.family.clone(),
                plain_tracking: literal,
                links: clickable,
            }
            .into_any_element();
            (layout, inner)
        };
        let file_icon = style.file_icon.clone().filter(|_| !files.is_empty());
        let inner = if file_icon.is_none() && link_icons.is_empty() {
            inner
        } else {
            let (named, layout) = (files.clone(), layout.clone());
            div()
                .relative()
                .child(inner)
                .child(
                    canvas(
                        move |_, window, cx| {
                            let line = layout.line_height();
                            let mut icons: Vec<(usize, AnyElement)> = match &file_icon {
                                Some(file_icon) => named
                                    .iter()
                                    .filter_map(|(range, name, kind)| {
                                        Some((
                                            range.start,
                                            file_icon(name, *kind, icon_size, window, cx)?,
                                        ))
                                    })
                                    .collect(),
                                None => Vec::new(),
                            };
                            icons.extend(link_icons);
                            icons
                                .into_iter()
                                .filter_map(|(start, mut icon)| {
                                    let at = layout.gap_origin(start)?;
                                    let top = (line - icon_size) / 2.;
                                    icon.prepaint_as_root(
                                        point(at.x, at.y + top),
                                        size(
                                            AvailableSpace::Definite(icon_size),
                                            AvailableSpace::Definite(icon_size),
                                        ),
                                        window,
                                        cx,
                                    );
                                    Some(icon)
                                })
                                .collect::<Vec<_>>()
                        },
                        |_, mut icons, window, cx| {
                            for icon in &mut icons {
                                icon.paint(window, cx);
                            }
                        },
                    )
                    .absolute()
                    .inset_0(),
                )
                .into_any_element()
        };
        let inner = if chips.is_empty() {
            inner
        } else {
            let (chips, layout) = (chips.clone(), layout.clone());
            div()
                .relative()
                .child(inner)
                .child(
                    canvas(
                        move |bounds, window, cx| {
                            let line = layout.line_height();
                            chips
                                .iter()
                                .filter_map(|(range, chip)| {
                                    let at = layout.gap_origin(range.start)?;
                                    let available = (bounds.right() - at.x).max(px(0.));
                                    let width = if bounds.size.width > px(0.)
                                        && chip.width > available + px(1.)
                                    {
                                        available
                                    } else {
                                        chip.width
                                    };
                                    let mut drawn = div()
                                        .size_full()
                                        .font_weight(FontWeight::NORMAL)
                                        .not_italic()
                                        .letter_spacing(0.)
                                        .child((chip.draw)(window, cx))
                                        .into_any_element();
                                    drawn.prepaint_as_root(
                                        point(at.x, at.y),
                                        size(
                                            AvailableSpace::Definite(width),
                                            AvailableSpace::Definite(line),
                                        ),
                                        window,
                                        cx,
                                    );
                                    Some(drawn)
                                })
                                .collect::<Vec<_>>()
                        },
                        |_, mut drawn, window, cx| {
                            for chip in &mut drawn {
                                chip.paint(window, cx);
                            }
                        },
                    )
                    .absolute()
                    .inset_0(),
                )
                .into_any_element()
        };
        let inner = match (&style.on_file, files.is_empty()) {
            (Some(on_file), false) => {
                let (on_file, files, layout) = (on_file.clone(), Rc::new(files), layout.clone());
                let pressed = move |position: Point<Pixels>, press: FilePress| {
                    let at = layout.index_for_position(position).ok()?;
                    let (_, name, kind) = files.iter().find(|(range, _, _)| range.contains(&at))?;
                    Some((name.clone(), *kind, press))
                };
                let (press, menu) = (Rc::new(pressed), on_file.clone());
                let menu_press = press.clone();
                div()
                    .child(inner)
                    .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                        let twice = if event.click_count > 1 {
                            FilePress::OpenTwice
                        } else {
                            FilePress::Open
                        };
                        if let Some((name, kind, press)) = press(event.position, twice) {
                            cx.stop_propagation();
                            on_file(&name, kind, press, window, cx);
                        }
                    })
                    .on_mouse_down(MouseButton::Right, move |event, window, cx| {
                        let asked = menu_press(event.position, FilePress::Menu(event.position));
                        if let Some((name, kind, press)) = asked {
                            cx.stop_propagation();
                            menu(&name, kind, press, window, cx);
                        }
                    })
                    .into_any_element()
            }
            _ => inner,
        };
        self.recorded(place, layout, rich.text.len(), inner)
    }

    fn list(&mut self, node: &Node, window: &mut Window, cx: &mut App) -> AnyElement {
        let style = &*self.on.style;
        let bullet = match self.depth % 3 {
            0 => "•",
            1 => "◦",
            _ => "▪",
        };
        let editorial = style.editorial;
        let bullet_ink = match self.depth {
            0 => style.accent,
            _ => style.ink_dim,
        };
        self.depth += 1;
        let items: Vec<_> = node
            .children
            .iter()
            .filter(|item| item.has_visible_content())
            .enumerate()
            .map(|(ix, item)| {
                let marker = match (&item.kind, &node.kind) {
                    (Kind::Item(Some(checked)), _) => {
                        let place = self.tasks;
                        self.tasks += 1;
                        let tick = task_box(*checked, style);
                        match style.on_task.clone() {
                            Some(on_task) => {
                                let (done, words) = (!*checked, task_words(item));
                                tick.id(("task", place))
                                    .clicks(move |_, window, cx| {
                                        on_task(place, &words, done, window, cx)
                                    })
                                    .into_any_element()
                            }
                            None => tick.into_any_element(),
                        }
                    }
                    (_, Kind::Numbers(start)) if editorial => div()
                        .font(style.mono.clone())
                        .text_size(style.code_size * 0.88)
                        .line_height(style.text_size * style.line_height)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(style.accent)
                        .child(format!("{:02}", start + ix as u64))
                        .into_any_element(),
                    (_, Kind::Numbers(start)) => div()
                        .text_right()
                        .pr(px(6.))
                        .child(format!("{}.", start + ix as u64))
                        .into_any_element(),
                    _ if editorial => div()
                        .pl(px(6.))
                        .text_color(bullet_ink)
                        .child(bullet)
                        .into_any_element(),
                    _ => div().pl(px(6.)).child(bullet).into_any_element(),
                };
                match self.on.style.reply.is_some() && !self.quoting {
                    true => self.item(item, marker, window, cx),
                    false => {
                        let content = self.flow(item, window, cx);
                        marked(Some(marker), content)
                    }
                }
            })
            .collect();
        self.depth -= 1;
        if items.is_empty() {
            return div().into_any_element();
        }
        div()
            .flex()
            .flex_col()
            .gap(px(if editorial { 5. } else { 2. }))
            .children(items)
            .into_any_element()
    }

    /// A list item whose own words between nested lists are each one part a reply quotes, apart
    /// from the nested items, which are parts of their own.
    fn item(
        &mut self,
        item: &Node,
        marker: AnyElement,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let mut marker = Some(marker);
        let mut drawn = Vec::new();
        for stretch in item.stretches() {
            let element = match stretch {
                Stretch::Own {
                    pieces,
                    children,
                    part,
                } => {
                    let pieces = item.flow().get(pieces).unwrap_or_default();
                    let marker = marker.take();
                    let draw = move |draw: &mut Self, window: &mut Window, cx: &mut App| {
                        marked(marker, draw.pieces(item, pieces, window, cx))
                    };
                    match part {
                        true => {
                            let words = item.children.get(children).unwrap_or_default();
                            self.quotable(|| Node::quoted_all(words), window, cx, draw)
                        }
                        false => draw(self, window, cx),
                    }
                }
                Stretch::List(ix) => {
                    let Some(list) = item.children.get(ix) else {
                        continue;
                    };
                    let content = self.block(list, ix, window, cx);
                    marked(marker.take(), content)
                }
            };
            drawn.push(element);
        }
        if drawn.is_empty() {
            return div().into_any_element();
        }
        div()
            .flex()
            .flex_col()
            .gap(self.on.style.gap)
            .min_w_0()
            .children(drawn)
            .into_any_element()
    }

    fn fence(
        &mut self,
        node: &Node,
        lang: Option<SharedString>,
        name: Option<SharedString>,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let style = self.on.style.clone();
        let [Piece::Text(code)] = node.flow() else {
            return div().into_any_element();
        };
        let metrics = node.code_metrics();
        let id = self.id("code");
        let colours = style
            .code
            .clone()
            .and_then(|colour| colour(lang.as_ref(), &code.text, cx));
        let icon = (style.card.icon.as_ref())
            .and_then(|icon| icon(lang.as_deref(), &code.text, px(14.), cx));
        let fences = (style.fences.clone())
            .zip(lang.clone())
            .filter(|(fences, lang)| {
                fences
                    .langs
                    .iter()
                    .any(|known| lang.eq_ignore_ascii_case(known))
            });
        if let Some((fences, lang)) = fences {
            let lines = self.lines(
                id.clone(),
                code,
                metrics,
                colours,
                (false, false),
                window,
                cx,
            );
            let copy = self.copy_button(code.text.clone(), window, cx);
            return (fences.draw)(
                Fence {
                    id,
                    lang,
                    icon,
                    code: code.text.clone(),
                    lines,
                    copy,
                },
                window,
                cx,
            );
        }
        let key = ElementId::NamedChild(Arc::new(id.clone()), "wrap".into());
        let wrap = window.use_keyed_state(key, cx, |_, _| false);
        let wrapped = *wrap.read(cx);
        let block = self.on.blocks.get(self.block).cloned();
        let wrap_id = self.id("wrap");
        let toggle = self
            .button(wrap_id, style.card.wrap.clone(), wrapped)
            .clicks(move |_, window, cx| {
                wrap.update(cx, |wrapped, cx| {
                    *wrapped = !*wrapped;
                    cx.notify();
                });
                if let Some(block) = &block {
                    block.size.set(None);
                }
                window.refresh();
            });
        let (title, numbered) = match &name {
            Some(name) => (name.clone(), true),
            None => match &style.card.title {
                Some(title) => title(lang.as_deref(), &code.text),
                None => (lang.unwrap_or_default(), true),
            },
        };
        let (folder, file) = match title.rsplit_once('/') {
            Some((folder, file)) if name.is_some() => (Some(folder.to_owned()), file.to_owned()),
            _ => (None, title.to_string()),
        };
        let numbered = numbered && !wrapped && metrics.starts.len() > 1;
        let card = &style.card;
        let head = div()
            .h(px(38.))
            .pl(px(14.))
            .pr(px(8.))
            .flex()
            .items_center()
            .gap(px(8.))
            .text_size(style.code_size)
            .children(icon)
            .child(
                div()
                    .flex_none()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(style.ink)
                    .child(file),
            )
            .children(folder.map(|folder| {
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(style.code_size * 0.96)
                    .text_color(style.ink_faint)
                    .child(folder)
            }))
            .child(div().flex_1())
            .child(toggle)
            .child(self.copy_pill(code.text.clone(), window, cx));
        div()
            .rounded(card.radius)
            .bg(card.ground)
            .border_1()
            .border_color(card.edge)
            .overflow_hidden()
            .child(head)
            .child(self.lines(id, code, metrics, colours, (wrapped, numbered), window, cx))
            .into_any_element()
    }

    /// A code block's text in its colours, scrolling once it is long. It scrolls only by a
    /// gesture that starts over it, so a chat scrolled past it keeps moving.
    #[allow(clippy::too_many_arguments)]
    fn lines(
        &mut self,
        id: ElementId,
        code: &Rich,
        metrics: Rc<CodeMetrics>,
        colours: Option<CodeRuns>,
        (wrapped, numbered): (bool, bool),
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let style = self.on.style.clone();
        let gutter = numbered.then(|| {
            let count = if code.text.is_empty() {
                0
            } else {
                metrics.starts.len()
            };
            let key = ElementId::NamedChild(Arc::new(id.clone()), "gutter".into());
            let numbers = window.use_keyed_state(key, cx, |_, _| (0, SharedString::default()));
            if numbers.read(cx).0 != count {
                let written = (1..=count)
                    .map(|n| n.to_string())
                    .collect::<Vec<_>>()
                    .join("\n");
                numbers.update(cx, |numbers, _| *numbers = (count, written.into()));
            }
            div()
                .flex_none()
                .w(px(24.))
                .mr(px(16.))
                .text_right()
                .text_color(style.card.gutter)
                .child(numbers.read(cx).1.clone())
        });
        let key = ElementId::NamedChild(Arc::new(id.clone()), "scroll".into());
        let scroll = window.use_keyed_state(key, cx, |_, _| CodeScroll::default());
        let handle = scroll.read(cx).handle.clone();
        if wrapped && handle.offset().x != px(0.) {
            handle.set_offset(point(px(0.), handle.offset().y));
        }
        let text = match wrapped {
            true => self.wrapped(code, colours),
            false => self.code(code, metrics, colours),
        };
        let lines = div()
            .id(id)
            .max_h(px(420.))
            .overflow_hidden()
            .track_scroll(&handle)
            .pr(px(16.))
            .pb(px(14.))
            .pl(px(if gutter.is_some() { 0. } else { 16. }))
            .font(style.mono.clone())
            .text_size(style.code_size)
            .line_height(relative(1.7))
            .when(!wrapped, |lines| lines.whitespace_nowrap())
            .text_color(style.ink)
            .flex()
            .items_start()
            .children(gutter)
            .child(
                div()
                    .flex_1()
                    .when(wrapped, |text| text.min_w_0())
                    .debug_selector(|| "code text".into())
                    .child(text),
            );
        div()
            .relative()
            .child(lines)
            .child(
                canvas(
                    |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
                    move |_, hitbox, window, cx| {
                        let view = window.current_view();
                        let selecting = scroll.read(cx).selecting.clone();
                        let room = handle.max_offset().x;
                        if selecting.get() && room > px(0.) {
                            let bounds = hitbox.bounds;
                            let step =
                                edge_step(window.mouse_position().x, bounds.left(), bounds.right());
                            let was = handle.offset();
                            let x = (was.x - step).clamp(-room, px(0.));
                            if x != was.x {
                                handle.set_offset(point(x, was.y));
                                window.request_animation_frame();
                            }
                        }
                        let pressed = hitbox.clone();
                        window.on_mouse_event({
                            let selecting = selecting.clone();
                            move |event: &MouseDownEvent, phase, window, _| {
                                if phase == DispatchPhase::Capture
                                    && event.button == MouseButton::Left
                                {
                                    selecting.set(pressed.is_hovered(window));
                                }
                            }
                        });
                        window.on_mouse_event(move |event: &MouseUpEvent, phase, _, _| {
                            if phase == DispatchPhase::Capture && event.button == MouseButton::Left
                            {
                                selecting.set(false);
                            }
                        });
                        let handle = handle.clone();
                        window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                            if phase != DispatchPhase::Bubble {
                                return;
                            }
                            let room = handle.max_offset();
                            let over = hitbox.should_handle_scroll(window)
                                && (room.x > px(0.) || room.y > px(0.));
                            let moves = |delta: Point<Pixels>| match delta.y.abs() >= delta.x.abs()
                            {
                                true => room.y > px(0.),
                                false => room.x > px(0.),
                            };
                            let took = scroll
                                .update(cx, |scroll, _| scroll.latch.takes(event, over, moves));
                            if !took {
                                return;
                            }
                            cx.stop_propagation();
                            let delta = event.delta.pixel_delta(px(20.));
                            let was = handle.offset();
                            let to = point(
                                (was.x + delta.x).clamp(-room.x, px(0.)),
                                (was.y + delta.y).clamp(-room.y, px(0.)),
                            );
                            if to != was {
                                handle.set_offset(to);
                                cx.notify(view);
                            }
                        });
                    },
                )
                .absolute()
                .inset_0(),
            )
            .into_any_element()
    }

    /// A button drawn by `button` with whether it has just copied, that copies `text`.
    fn copy(
        &mut self,
        text: SharedString,
        window: &mut Window,
        cx: &mut App,
        button: impl FnOnce(&Self, ElementId, bool, &mut Window, &mut App) -> Stateful<Div>,
    ) -> Stateful<Div> {
        let id = self.id("copy");
        self.copy_as(id, text, window, cx, button)
    }

    /// The same under an id taken beforehand, for a button that is not drawn every time.
    fn copy_as(
        &self,
        id: ElementId,
        text: SharedString,
        window: &mut Window,
        cx: &mut App,
        button: impl FnOnce(&Self, ElementId, bool, &mut Window, &mut App) -> Stateful<Div>,
    ) -> Stateful<Div> {
        let copied = window.use_keyed_state(id.clone(), cx, |_, _| false);
        let shown = *copied.read(cx);
        button(self, id, shown, window, cx).clicks(move |_, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(text.to_string()));
            copied.update(cx, |shown, cx| {
                *shown = true;
                cx.notify();
            });
            let copied = copied.downgrade();
            cx.spawn(async move |cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(1500))
                    .await;
                copied
                    .update(cx, |shown, cx| {
                        *shown = false;
                        cx.notify();
                    })
                    .ok();
            })
            .detach();
        })
    }

    fn copy_button(&mut self, text: SharedString, window: &mut Window, cx: &mut App) -> AnyElement {
        self.copy(text, window, cx, |draw, id, copied, _, _| {
            let card = &draw.on.style.card;
            let icon = if copied { &card.copied } else { &card.copy };
            draw.button(id, icon.clone(), copied)
        })
        .into_any_element()
    }

    /// The Copy pill in a code block's head, its icon and word, ticking once it has copied.
    fn copy_pill(&mut self, text: SharedString, window: &mut Window, cx: &mut App) -> AnyElement {
        self.copy(text, window, cx, |draw, id, copied, _, _| {
            let style = &draw.on.style;
            let card = &style.card;
            let icon = if copied { &card.copied } else { &card.copy };
            let ink = style.ink;
            div()
                .id(id)
                .group("code-copy")
                .h(px(26.))
                .px(px(9.))
                .flex()
                .flex_none()
                .items_center()
                .gap(px(6.))
                .rounded(px(7.))
                .bg(card.pill)
                .border_1()
                .border_color(card.pill_edge)
                .cursor_pointer()
                .text_size(style.code_size * 0.92)
                .font_weight(FontWeight::MEDIUM)
                .text_color(if copied { ink } else { card.button })
                .hover(move |pill| pill.text_color(ink))
                .child(
                    svg()
                        .path(icon.clone())
                        .size(px(13.))
                        .flex_none()
                        .text_color(if copied { ink } else { card.button })
                        .group_hover("code-copy", move |icon| icon.text_color(ink)),
                )
                .child(if copied { "Copied" } else { "Copy" })
        })
        .into_any_element()
    }

    /// One of a code block's small square buttons, showing `icon`, on a ground while `held`.
    fn button(&self, id: ElementId, icon: SharedString, held: bool) -> Stateful<Div> {
        let style = &self.on.style;
        let card = &style.card;
        let (hover, ink) = (card.hover, style.ink);
        div()
            .id(id)
            .group("code-button")
            .size(px(22.))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .rounded(style.radius)
            .cursor_pointer()
            .hover(move |button| button.bg(hover))
            .when(held, |button| button.bg(card.held))
            .child(
                svg()
                    .path(icon)
                    .size(px(15.))
                    .flex_none()
                    .text_color(if held { ink } else { card.button })
                    .group_hover("code-button", move |icon| icon.text_color(ink)),
            )
    }

    /// A table, which a reply quotes whole: its reply button stands beside it with its Copy
    /// button under that. Where there is no replying it keeps a Copy of its own in its corner.
    fn table(&mut self, node: &Node, window: &mut Window, cx: &mut App) -> AnyElement {
        let source: SharedString = node.table_source().unwrap_or_default().into();
        let Some(reply) = (self.on.style.reply.clone()).filter(|_| !self.quoting) else {
            return self.rows(node, Some(source), window, cx);
        };
        let place = self.parts;
        let outer = self.to_copy.replace(source.clone());
        let part = self.quotable(
            || source.to_string(),
            window,
            cx,
            |draw, window, cx| draw.rows(node, None, window, cx),
        );
        self.to_copy = outer;
        self.held(part, place..place + 1, &reply)
    }

    /// A table's rows of cells. A column is as wide as its longest text, shared out when they
    /// do not all fit, so long cells wrap and every row lines up. A Copy of `source` shows in
    /// its corner under the pointer. Where its words would be underlined, as the part a reply
    /// button points at, its edge takes the accent instead.
    fn rows(
        &mut self,
        node: &Node,
        source: Option<SharedString>,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let style = &*self.on.style;
        let Kind::Table(table) = &node.kind else {
            return div().into_any_element();
        };
        let cell = |cell: &Node| match cell.flow() {
            [Piece::Text(rich)] => Some(rich.clone()),
            _ => None,
        };
        let head = table.head.iter().map(|row| (row, true));
        let rows: Vec<(Vec<Option<Rich>>, bool)> = head
            .chain(node.children.iter().map(|row| (&row.children, false)))
            .map(|(row, head)| (row.iter().map(cell).collect(), head))
            .collect();
        let columns = rows
            .iter()
            .map(|(row, _)| row.len())
            .chain([table.align.len()])
            .max();
        let text =
            |row: &[Option<Rich>], x: usize| row.get(x).cloned().flatten().map(|rich| rich.text);
        let longest: Vec<f32> = (0..columns.unwrap_or(0))
            .map(|x| {
                rows.iter()
                    .filter_map(|(row, _)| text(row, x))
                    .map(|text| text.chars().count())
                    .max()
                    .unwrap_or(0) as f32
            })
            .collect();
        let ink = style.ink;
        let copy = source.map(|source| {
            self.copy(source, window, cx, |_, id, copied, _, _| {
                div()
                    .id(id)
                    .cursor_pointer()
                    .hover(move |copy| copy.text_color(ink))
                    .when(copied, |copy| copy.text_color(ink))
                    .child(if copied { "Copied" } else { "Copy" })
            })
            .absolute()
            .top(px(4.))
            .right(px(8.))
            .text_size(px(10.))
            .text_color(style.ink_faint)
            .invisible()
            .group_hover("table", |copy| copy.visible())
        });
        let table_scale = if style.text_size > px(0.) {
            f32::from(style.table_size) / f32::from(style.text_size)
        } else {
            1.
        };
        let outer_scale = std::mem::replace(&mut self.text_scale, table_scale);
        let pointed = std::mem::take(&mut self.underlined);
        let rows: Vec<_> = rows
            .into_iter()
            .enumerate()
            .map(|(y, (row, head))| {
                let cells: Vec<_> = longest
                    .iter()
                    .enumerate()
                    .map(|(x, chars)| {
                        let content = match row.get(x).cloned().flatten() {
                            Some(rich) if head => rich.text.to_uppercase().into_any_element(),
                            Some(rich) => self.rich(&rich, cx),
                            None => div().into_any_element(),
                        };
                        div()
                            .flex_basis(style.table_size * (chars.min(8.) * 0.6) + px(20.))
                            .flex_grow(chars.max(1.))
                            .min_w_0()
                            .px(px(10.))
                            .py(px(5.))
                            .border_color(style.line)
                            .when(x + 1 < longest.len(), Div::border_r_1)
                            .text_align(table.align.get(x).copied().unwrap_or_default())
                            .when(head || x == 0, |cell| cell.font_weight(FontWeight::MEDIUM))
                            .child(content)
                    })
                    .collect();
                let row = div()
                    .flex()
                    .border_color(style.line)
                    .when(y > 0, Div::border_t_1);
                row.when(head, |row| {
                    let size = style.table_size - px(1.5);
                    spaced(row.bg(style.table_head))
                        .text_size(size)
                        .text_color(style.ink_dim)
                })
                .children(cells)
            })
            .collect();
        self.text_scale = outer_scale;
        self.underlined = pointed;
        div()
            .id(self.id("table"))
            .group("table")
            .relative()
            .rounded(style.radius)
            .border_1()
            .border_color(if pointed { style.accent } else { style.line })
            .bg(style.table_ground)
            .text_size(style.table_size)
            .children(rows)
            .children(copy)
            .into_any_element()
    }

    fn details(
        &mut self,
        node: &Node,
        summary: &SharedString,
        written_open: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        self.folds += 1;
        let key = (self.block, self.folds);
        let turned = self.on.turned.clone();
        let open = written_open != turned.borrow().contains(&key);
        let block = self.on.blocks.get(self.block).cloned();
        let summary = if summary.is_empty() {
            "Details".into()
        } else {
            summary.clone()
        };
        let toggle = div()
            .id(self.id("details"))
            .flex()
            .gap(px(6.))
            .text_color(self.on.style.ink_dim)
            .child(if open { "▾" } else { "▸" })
            .child(summary)
            .clicks(move |_, window, _| {
                let mut turned = turned.borrow_mut();
                if !turned.remove(&key) {
                    turned.insert(key);
                }
                if let Some(block) = &block {
                    block.size.set(None);
                }
                window.refresh();
            });
        let content = open.then(|| div().pl(px(16.)).child(self.flow(node, window, cx)));
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(toggle)
            .children(content)
            .into_any_element()
    }
}

/// Each run's look: its marks, and the selection's ground over the part selected.
fn highlights(
    rich: &Rich,
    selected: Option<Range<usize>>,
    found: &[(Range<usize>, Mark)],
    style: &Style,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let ranges = rich
        .marks
        .iter()
        .map(|(range, _)| range.clone())
        .chain(selected.clone())
        .chain(found.iter().map(|(range, _)| range.clone()));
    // A selection or find hit keeps its offsets while a streaming reply rewrites the text.
    let mut edges: Vec<usize> = ranges
        .flat_map(|range| [range.start, range.end])
        .map(|edge| rich.text.floor_char_boundary(edge))
        .collect();
    edges.sort_unstable();
    edges.dedup();
    let inside = |outer: &Range<usize>, inner: &Range<usize>| {
        outer.start <= inner.start && inner.end <= outer.end
    };
    edges
        .windows(2)
        .filter_map(|edge| {
            let &[start, end] = edge else {
                return None;
            };
            let run = start..end;
            let marks = rich
                .marks
                .iter()
                .find(|(range, _)| inside(range, &run))
                .map(|(_, marks)| *marks);
            let chosen = selected
                .as_ref()
                .is_some_and(|selected| inside(selected, &run));
            let hit = found.iter().find(|(range, _)| inside(range, &run));
            let mut look = match marks {
                Some(marks) => highlight(marks, style),
                None if chosen || hit.is_some() => HighlightStyle::default(),
                None => return None,
            };
            if let Some((_, mark)) = hit {
                look.background_color = Some(match mark {
                    Mark::Found => style.found,
                    Mark::Current => style.found_current,
                    Mark::Passage(strength) => style.found.opacity(*strength),
                });
            }
            if chosen {
                look.background_color = Some(style.selection);
            }
            Some((run, look))
        })
        .collect()
}

/// Where the text wrote each chip's words, outside code (except a bare `@` mention that fills an
/// inline-code span), longer words first where two would share letters.
fn chips_in(
    rich: &Rich,
    chips: &[Chip],
    link_chip: Option<&LinkChip>,
) -> Vec<(Range<usize>, Chip)> {
    let linked: Vec<(Range<usize>, Chip)> = match link_chip {
        Some(link_chip) => (rich.links.iter())
            .filter_map(|(range, href)| Some((range.clone(), link_chip(href)?)))
            .collect(),
        None => Vec::new(),
    };
    if chips.is_empty() {
        return linked;
    }
    let code: Vec<(&Range<usize>, Marks)> = rich
        .marks
        .iter()
        .filter(|(_, marks)| marks.has(Marks::CODE))
        .map(|(range, marks)| (range, *marks))
        .collect();
    let mut longest: Vec<&Chip> = chips.iter().collect();
    longest.sort_by_key(|chip| std::cmp::Reverse(chip.written.len()));
    let mut found = linked;
    for chip in longest {
        let bare_mention = chip.written.starts_with('@');
        for (at, written) in rich.text.match_indices(chip.written.as_ref()) {
            let range = at..at + written.len();
            let Some((before, after)) = rich
                .text
                .split_at_checked(at)
                .and_then(|(before, rest)| Some((before, rest.strip_prefix(written)?)))
            else {
                continue;
            };
            let apart = before
                .chars()
                .next_back()
                .is_none_or(|letter| match letter {
                    '/' => mention_before_slash(before),
                    letter => !letter.is_alphanumeric(),
                })
                && after.chars().next().is_none_or(|letter| match letter {
                    '/' => after.get(1..).is_some_and(|rest| rest.starts_with('@')),
                    letter => !letter.is_alphanumeric(),
                });
            let in_code = code.iter().any(|(code, marks)| {
                overlap(code, &range)
                    && !(bare_mention && **code == range && !marks.has(Marks::LINK))
            });
            let taken = in_code || found.iter().any(|(held, _)| overlap(held, &range));
            if apart && !taken {
                found.push((range, chip.clone()));
            }
        }
    }
    found.sort_by_key(|(range, _)| range.start);
    found
}

/// Whether the word `text` ends on, a slash, is a run of mentions such as `@Azuma/@Sweyn/`
/// rather than a path such as `node_modules/`.
fn mention_before_slash(text: &str) -> bool {
    let word = text.rsplit(char::is_whitespace).next().unwrap_or(text);
    word.trim_start_matches(|letter: char| !letter.is_alphanumeric() && letter != '@')
        .starts_with('@')
}

fn overlap(a: &Range<usize>, b: &Range<usize>) -> bool {
    a.start < b.end && b.start < a.end
}

struct ClickableLinks {
    id: ElementId,
    ranges: Vec<Range<usize>>,
    hrefs: Rc<[SharedString]>,
    on_link: Option<OnLink>,
}

fn wrap_links(text: StyledText, links: Option<ClickableLinks>) -> AnyElement {
    match links {
        None => text.into_any_element(),
        Some(links) => {
            let hrefs = links.hrefs;
            let on_link = links.on_link;
            InteractiveText::new(links.id, text)
                .on_click(links.ranges, move |ix, window, cx| {
                    match (&on_link, hrefs.get(ix)) {
                        (Some(on_link), Some(href)) => on_link(href, window, cx),
                        (None, Some(href)) => cx.open_url(href),
                        _ => {}
                    }
                })
                .into_any_element()
        }
    }
}

/// Defers `StyledText` run construction until layout so runs inside a tracked heading can keep
/// heading tracking on prose while clearing letter-spacing on chips, code, paths, and bare URLs.
struct StyledRuns {
    text: Option<StyledText>,
    words: SharedString,
    looks: Looks,
    mono: Vec<Range<usize>>,
    mono_family: SharedString,
    plain_tracking: Vec<Range<usize>>,
    links: Option<ClickableLinks>,
}

impl IntoElement for StyledRuns {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for StyledRuns {
    type RequestLayoutState = AnyElement;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, AnyElement) {
        let Some(text) = self.text.take() else {
            let mut empty = div().into_any_element();
            return (empty.request_layout(window, cx), empty);
        };
        let base = window.text_style();
        let text = if base.letter_spacing.0 != 0. && !self.plain_tracking.is_empty() {
            let runs = build_runs(
                &self.words,
                &base,
                &self.looks,
                &self.mono,
                &self.mono_family,
                &self.plain_tracking,
            );
            text.with_runs(runs)
        } else {
            let family = self.mono_family.clone();
            text.with_highlights(std::mem::take(&mut self.looks))
                .with_font_family_overrides(
                    std::mem::take(&mut self.mono)
                        .into_iter()
                        .map(move |range| (range, family.clone())),
                )
        };
        let mut element = wrap_links(text, self.links.take());
        (element.request_layout(window, cx), element)
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        element: &mut AnyElement,
        window: &mut Window,
        cx: &mut App,
    ) {
        element.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        element: &mut AnyElement,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        element.paint(window, cx);
    }
}

/// Ranges whose literal casing and unspaced tracking must not be altered by a parent heading:
/// chips, inline code, file/folder paths, and bare URLs.
fn literal_ranges(
    rich: &Rich,
    chips: &[(Range<usize>, Chip)],
    files: &[(Range<usize>, SharedString, FileKind)],
) -> Vec<Range<usize>> {
    let mut ranges: Vec<Range<usize>> = Vec::new();
    ranges.extend(chips.iter().map(|(range, _)| range.clone()));
    ranges.extend(
        rich.marks
            .iter()
            .filter(|(_, marks)| marks.has(Marks::CODE))
            .map(|(range, _)| range.clone()),
    );
    ranges.extend(rich.paths.iter().map(|(range, _)| range.clone()));
    ranges.extend(files.iter().map(|(range, _, _)| range.clone()));
    ranges.extend(rich.links.iter().filter_map(|(range, href)| {
        let shown = rich.text.get(range.clone())?;
        (shown == href.as_ref() || shown.starts_with("http://") || shown.starts_with("https://"))
            .then(|| range.clone())
    }));
    merge_ranges(ranges, rich.text.len())
}

fn merge_ranges(mut ranges: Vec<Range<usize>>, len: usize) -> Vec<Range<usize>> {
    ranges.retain_mut(|range| {
        range.start = range.start.min(len);
        range.end = range.end.min(len);
        range.start < range.end
    });
    ranges.sort_by_key(|range| (range.start, range.end));
    let mut merged: Vec<Range<usize>> = Vec::with_capacity(ranges.len());
    for range in ranges {
        match merged.last_mut() {
            Some(last) if range.start <= last.end => {
                last.end = last.end.max(range.end);
            }
            _ => merged.push(range),
        }
    }
    merged
}

/// The italic words a heading closes on, as `Setup *(start here)*` does, unless the whole
/// heading is italic.
fn trailing_aside(rich: &Rich) -> Option<Range<usize>> {
    let end = rich.text.trim_end().len();
    let mut aside: Option<Range<usize>> = None;
    for (range, marks) in rich.marks.iter().rev() {
        let reaches = match &aside {
            Some(aside) => range.end == aside.start,
            None => range.end >= end,
        };
        if !reaches || !marks.has(Marks::EMPHASIS) {
            break;
        }
        aside = Some(range.start..end);
    }
    let aside = aside?;
    let title = rich.text.get(..aside.start)?;
    (!title.trim().is_empty()).then_some(aside)
}

fn build_runs(
    text: &str,
    base: &TextStyle,
    highlights: &[(Range<usize>, HighlightStyle)],
    mono: &[Range<usize>],
    mono_family: &SharedString,
    plain_tracking: &[Range<usize>],
) -> Vec<TextRun> {
    let mut edges: Vec<usize> =
        Vec::with_capacity(2 + (highlights.len() + mono.len() + plain_tracking.len()) * 2);
    edges.push(0);
    edges.push(text.len());
    for (range, _) in highlights {
        edges.push(range.start);
        edges.push(range.end);
    }
    for range in mono.iter().chain(plain_tracking) {
        edges.push(range.start);
        edges.push(range.end);
    }
    for edge in &mut edges {
        *edge = text.floor_char_boundary((*edge).min(text.len()));
    }
    edges.sort_unstable();
    edges.dedup();

    let inside =
        |outer: &Range<usize>, start: usize, end: usize| outer.start <= start && end <= outer.end;

    edges
        .windows(2)
        .filter_map(|edge| {
            let &[start, end] = edge else {
                return None;
            };
            if start >= end {
                return None;
            }
            let mut style = base.clone();
            if let Some((_, look)) = highlights
                .iter()
                .find(|(range, _)| inside(range, start, end))
            {
                style = style.highlight(*look);
            }
            let mut run = style.to_run(end - start);
            if mono.iter().any(|range| inside(range, start, end)) {
                run.font.family = mono_family.clone();
            }
            if plain_tracking.iter().any(|range| inside(range, start, end)) {
                run.font.letter_spacing = LetterSpacing::default();
            }
            Some(run)
        })
        .collect()
}

/// The text's looks with the words under each chip shrunk to nothing and unseen.
fn hide_chip_words(looks: Looks, chips: &[(Range<usize>, Chip)]) -> Looks {
    if chips.is_empty() {
        return looks;
    }
    let under = chips
        .iter()
        .map(|(range, _)| (range.clone(), HighlightStyle::default()));
    combine_highlights(looks, under)
        .map(|(range, mut look)| {
            if chips
                .iter()
                .any(|(chip, _)| chip.start <= range.start && range.end <= chip.end)
            {
                look = HighlightStyle {
                    color: Some(gpui::transparent_black()),
                    ..HighlightStyle::default()
                };
                look.font_scale = Some(gpui::FontScale(0.01));
            }
            (range, look)
        })
        .collect()
}

fn highlight(marks: Marks, style: &Style) -> HighlightStyle {
    let mut highlight = HighlightStyle::default();
    if marks.has(Marks::STRONG) {
        highlight.font_weight = Some(FontWeight::SEMIBOLD);
        if let Some(ink) = style.strong_ink {
            highlight.color = Some(ink);
        }
    }
    if marks.has(Marks::EMPHASIS) {
        highlight.font_style = Some(FontStyle::Italic);
    }
    if marks.has(Marks::STRIKE) {
        highlight.strikethrough = Some(StrikethroughStyle {
            thickness: px(1.),
            color: None,
        });
    }
    if marks.has(Marks::CODE) {
        highlight.color = Some(style.code_ink);
        highlight.background_color = Some(style.mark_ground);
        highlight.font_scale = Some(gpui::FontScale(0.88));
    }
    if marks.has(Marks::FAINT) {
        highlight.color = Some(style.ink_faint);
    }
    if marks.has(Marks::SMALL) {
        highlight.font_scale = Some(gpui::FontScale(0.72));
    }
    if marks.has(Marks::LINK) {
        highlight.color = Some(style.link);
        highlight.underline = style.link_underline.map(|color| UnderlineStyle {
            thickness: px(1.),
            color: Some(color),
            wavy: false,
        });
    }
    highlight
}

fn spaced(row: Div) -> Div {
    row.letter_spacing(0.06)
}

/// A task's words, without those of any list under it.
fn task_words(item: &Node) -> String {
    fn gather(node: &Node, into: &mut String) {
        if matches!(node.kind, Kind::Bullets | Kind::Numbers(_)) {
            return;
        }
        into.push_str(&node.text);
        for child in &node.children {
            gather(child, into);
        }
    }
    let mut words = String::new();
    for child in &item.children {
        gather(child, &mut words);
    }
    words.trim().to_owned()
}

fn task_box(checked: bool, style: &Style) -> Div {
    let tick = div()
        .mt(px(5.))
        .size(px(13.))
        .rounded(px(3.))
        .border_1()
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(10.))
        .line_height(px(10.));
    if checked {
        tick.bg(style.accent)
            .border_color(style.accent)
            .text_color(gpui::white())
            .child("✓")
    } else {
        tick.border_color(style.ink_faint)
    }
}

#[derive(Default)]
struct LazyImageSizes(HashMap<Resource, Size<Pixels>>);

impl Global for LazyImageSizes {}

struct LazyImage {
    resource: Resource,
    explicit: (Option<Pixels>, Option<Pixels>),
}

impl IntoElement for LazyImage {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

fn is_svg_resource(resource: &Resource) -> bool {
    let raw = match resource {
        Resource::Uri(uri) => uri.as_ref(),
        Resource::Path(path) => path.to_str().unwrap_or_default(),
        Resource::Embedded(name) => name.as_ref(),
    };
    let clean = raw.split(['?', '#']).next().unwrap_or(raw);
    clean
        .rsplit('.')
        .next()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"))
}

fn fit_image_size(
    explicit: (Option<Pixels>, Option<Pixels>),
    natural: Option<Size<Pixels>>,
    avail_w: Option<Pixels>,
) -> Size<Pixels> {
    let clamp = |mut w: Pixels, mut h: Pixels| {
        if let Some(max) = avail_w {
            if w > max && w > px(0.) {
                h *= f32::from(max) / f32::from(w);
                w = max;
            }
        }
        size(w, h)
    };
    match (explicit, natural) {
        ((Some(w), Some(h)), _) => clamp(w, h),
        ((Some(w), None), Some(nat)) if nat.width > px(0.) => {
            let h = w * (f32::from(nat.height) / f32::from(nat.width));
            clamp(w, h)
        }
        ((None, Some(h)), Some(nat)) if nat.height > px(0.) => {
            let w = h * (f32::from(nat.width) / f32::from(nat.height));
            clamp(w, h)
        }
        ((None, None), Some(nat)) if nat.width > px(0.) && nat.height > px(0.) => {
            clamp(nat.width, nat.height)
        }
        _ => size(px(0.), px(0.)),
    }
}

fn visible_in_mask(bounds: Bounds<Pixels>, window: &Window) -> bool {
    let mask = window.content_mask().bounds;
    let scale = window.scale_factor();
    if bounds.size.width > px(0.) && bounds.size.height > px(0.) {
        let clipped = bounds.intersect(&mask);
        clipped.size.width * scale >= px(1.) && clipped.size.height * scale >= px(1.)
    } else {
        bounds.origin.y >= mask.top()
            && bounds.origin.y <= mask.bottom()
            && bounds.origin.x >= mask.left()
            && bounds.origin.x <= mask.right()
    }
}

impl Element for LazyImage {
    type RequestLayoutState = ();
    type PrepaintState = Option<Arc<RenderImage>>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let natural = cx
            .try_global::<LazyImageSizes>()
            .and_then(|sizes| sizes.0.get(&self.resource).copied());
        let explicit = self.explicit;
        let layout = window.request_measured_layout(
            gpui::Style::default(),
            move |known, available, _, _| {
                let avail_w = known.width.or(match available.width {
                    AvailableSpace::Definite(w) => Some(w),
                    _ => None,
                });
                let target = fit_image_size(explicit, natural, avail_w);
                size(
                    known.width.unwrap_or(target.width),
                    known.height.unwrap_or(target.height),
                )
            },
        );
        (layout, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        if !visible_in_mask(bounds, window) {
            return None;
        }
        let Some(Ok(data)) = window.use_asset::<ImgResourceLoader>(&self.resource, cx) else {
            return None;
        };
        let scale = if is_svg_resource(&self.resource) {
            2.0
        } else {
            1.0
        };
        let pixels = data.size(0);
        let natural = size(
            px(pixels.width.0 as f32 / scale),
            px(pixels.height.0 as f32 / scale),
        );
        let sizes = cx.default_global::<LazyImageSizes>();
        if sizes.0.len() >= 4096 && !sizes.0.contains_key(&self.resource) {
            sizes.0.clear();
        }
        if sizes.0.insert(self.resource.clone(), natural) != Some(natural) {
            let view = window.current_view();
            cx.defer(move |cx| cx.notify(view));
        }
        (bounds.size.width > px(0.) && bounds.size.height > px(0.)).then_some(data)
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        image: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(data) = image.as_ref() else {
            return;
        };
        if data.frame_count() == 0 {
            return;
        }
        let image_bounds = ObjectFit::Contain.get_bounds(bounds, data.size(0));
        if window
            .paint_image(
                bounds,
                image_bounds,
                Corners::default(),
                data.clone(),
                0,
                false,
            )
            .is_ok()
        {
            cx.decoded_image_drawn::<ImgResourceLoader>(&self.resource, data);
        }
    }
}

const UNSIZED_PICTURE: Size<Pixels> = size(px(320.), px(120.));
const STRIP_GAP: f32 = 8.;
const STRIP_TALLEST: f32 = 440.;
const STRIP_SHORTEST: f32 = 140.;
/// A picture at least this much wider than tall fills the column when it stands alone.
const WIDE_PICTURE: f32 = 4. / 3.;

/// Where each picture of a strip sits inside `width`, and how tall the strip is. A lone
/// wide picture fills the width and a lone narrow one is centred, no taller than
/// `STRIP_TALLEST`. Pictures together share rows of one height edge to edge, starting a new
/// row before one would fall under `STRIP_SHORTEST`. None is drawn larger than its own size.
fn strip_tiles(naturals: &[Size<Pixels>], width: Pixels) -> (Vec<Bounds<Pixels>>, Pixels) {
    let width = f32::from(width).max(0.);
    let shape = |natural: &Size<Pixels>| {
        f32::from(natural.width).max(1.) / f32::from(natural.height).max(1.)
    };
    let lone = |natural: &Size<Pixels>| {
        let (w, h) = (f32::from(natural.width), f32::from(natural.height));
        let tallest = if shape(natural) >= WIDE_PICTURE {
            f32::INFINITY
        } else {
            STRIP_TALLEST
        };
        let scale = (width / w.max(1.)).min(tallest / h.max(1.)).min(1.);
        (w * scale, h * scale)
    };
    let spanning = |row: &[Size<Pixels>]| {
        let gaps = STRIP_GAP * row.len().saturating_sub(1) as f32;
        let shapes: f32 = row.iter().map(shape).sum();
        (width - gaps).max(0.) / shapes
    };
    let row_height = |row: &[Size<Pixels>]| {
        let smallest = row
            .iter()
            .map(|natural| f32::from(natural.height))
            .fold(STRIP_TALLEST, f32::min);
        spanning(row).min(smallest)
    };
    let mut rows: Vec<Vec<Size<Pixels>>> = Vec::new();
    for natural in naturals {
        let joins = rows.last().is_some_and(|row| {
            let wider: Vec<_> = row.iter().chain([natural]).copied().collect();
            spanning(&wider) >= STRIP_SHORTEST
        });
        match rows.last_mut() {
            Some(row) if joins => row.push(*natural),
            _ => rows.push(vec![*natural]),
        }
    }
    let mut tiles = Vec::with_capacity(naturals.len());
    let mut top = 0.;
    for (ix, row) in rows.iter().enumerate() {
        if ix > 0 {
            top += STRIP_GAP;
        }
        let sizes: Vec<(f32, f32)> = match row.as_slice() {
            [one] => vec![lone(one)],
            many => {
                let height = row_height(many);
                many.iter()
                    .map(|natural| (height * shape(natural), height))
                    .collect()
            }
        };
        let used = sizes.iter().map(|(w, _)| w).sum::<f32>()
            + STRIP_GAP * sizes.len().saturating_sub(1) as f32;
        let mut left = ((width - used) / 2.).max(0.);
        let mut tallest: f32 = 0.;
        for (w, h) in sizes {
            tiles.push(Bounds::new(point(px(left), px(top)), size(px(w), px(h))));
            left += w + STRIP_GAP;
            tallest = tallest.max(h);
        }
        top += tallest;
    }
    (tiles, px(top))
}

/// Pictures laid out by `strip_tiles`, each drawn to fill its place.
struct Strip {
    tiles: Vec<AnyElement>,
    naturals: Vec<Size<Pixels>>,
}

impl IntoElement for Strip {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Strip {
    type RequestLayoutState = ();
    type PrepaintState = Vec<AnyElement>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        _: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let naturals = self.naturals.clone();
        let mut style = gpui::Style::default();
        style.size.width = relative(1.).into();
        style.min_size.width = px(0.).into();
        let layout = window.request_measured_layout(style, move |known, available, _, _| {
            let width = known.width.unwrap_or(match available.width {
                AvailableSpace::Definite(width) => width,
                AvailableSpace::MinContent => px(0.),
                AvailableSpace::MaxContent => naturals.iter().map(|natural| natural.width).sum(),
            });
            size(
                width,
                known.height.unwrap_or(strip_tiles(&naturals, width).1),
            )
        });
        (layout, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let (places, _) = strip_tiles(&self.naturals, bounds.size.width);
        std::mem::take(&mut self.tiles)
            .into_iter()
            .zip(places)
            .map(|(tile, place)| {
                let mut placed = div()
                    .w(place.size.width)
                    .h(place.size.height)
                    .child(tile)
                    .into_any_element();
                placed.prepaint_as_root(
                    bounds.origin + place.origin,
                    place.size.map(AvailableSpace::Definite),
                    window,
                    cx,
                );
                placed
            })
            .collect()
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        placed: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        for tile in placed {
            tile.paint(window, cx);
        }
    }
}

/// The room one of a part's buttons takes in the gutter: a share of the column's height, the
/// button in its middle at the gutter's right.
fn button_slot() -> Div {
    div().flex_1().flex().items_center().justify_end()
}

/// A list item's content beside its marker, or set in under the marker of the stretch above.
fn marked(marker: Option<AnyElement>, content: AnyElement) -> AnyElement {
    div()
        .flex()
        .child(div().w(px(22.)).flex_none().children(marker))
        .child(div().flex_1().min_w_0().child(content))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Markdown;
    use serde_json::json;

    fn chip(written: &str) -> Chip {
        Chip {
            written: SharedString::from(written.to_owned()),
            width: px(60.),
            draw: Rc::new(|_, _| div().into_any_element()),
        }
    }

    fn paragraph(inline: serde_json::Value) -> Rich {
        let doc = Markdown::new(&json!([{ "t": "p", "c": inline }]), 0);
        match doc.blocks()[0].flow() {
            [Piece::Text(rich)] => rich.clone(),
            other => panic!("expected a single text flow, got {} pieces", other.len()),
        }
    }

    #[test]
    fn bare_inline_code_agent_mention_renders_as_chip_without_code_background() {
        let rich = paragraph(json!([
            { "t": "code", "v": "@Netero" },
            " is centering the content column across the ",
            { "t": "code", "v": "app.sikemux.com" },
            " Rail screens."
        ]));
        let chips = vec![chip("@Netero")];
        let found = chips_in(&rich, &chips, None);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].0, 0..7);
        assert_eq!(found[0].1.written.as_ref(), "@Netero");

        let style = Style::default();
        let looks = hide_chip_words(highlights(&rich, None, &[], &style), &found);
        let netero = looks.iter().find(|(range, _)| *range == (0..7)).unwrap();
        assert_eq!(netero.1.background_color, None);
        let host = looks
            .iter()
            .find(|(range, _)| rich.text.get(range.clone()) == Some("app.sikemux.com"))
            .unwrap();
        assert_eq!(host.1.background_color, Some(style.mark_ground));
    }

    #[test]
    fn styled_and_punctuated_inline_code_mentions_render_as_chips() {
        let rich = paragraph(json!([
            { "t": "strong", "c": [{ "t": "code", "v": "@Netero" }] },
            " and (",
            { "t": "code", "v": "@Setsuna" },
            ")/",
            { "t": "code", "v": "@Netero" },
            "'s change"
        ]));
        let chips = vec![chip("@Netero"), chip("@Setsuna")];
        let matched: Vec<&str> = chips_in(&rich, &chips, None)
            .into_iter()
            .filter_map(|(range, _)| rich.text.get(range))
            .collect();
        assert_eq!(matched, vec!["@Netero", "@Setsuna", "@Netero"]);
    }

    #[test]
    fn real_code_spans_links_and_non_mentions_stay_code() {
        let rich = paragraph(json!([
            { "t": "code", "v": "email@Netero.com" },
            " ",
            { "t": "code", "v": "@Netero/pkg" },
            " ",
            { "t": "code", "v": "@scope/pkg" },
            " ",
            { "t": "code", "v": "let x = @Netero" },
            " ",
            { "t": "code", "v": "@Unknown" },
            " ",
            { "t": "a", "href": "https://example.com", "c": [{ "t": "code", "v": "@Netero" }] },
            " ",
            { "t": "code", "v": "+foo.rs" },
        ]));
        let chips = vec![chip("@Netero"), chip("+foo.rs")];
        assert!(chips_in(&rich, &chips, None).is_empty());
    }

    #[gpui::test]
    fn clipped_images_past_budget_do_not_oscillate_tall_preview(cx: &mut gpui::TestAppContext) {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::{SystemTime, UNIX_EPOCH};

        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("sikemux-tall-img-{stamp}"));
        std::fs::create_dir_all(&dir).unwrap();
        let mut paths = Vec::new();
        for i in 0..8 {
            let path = dir.join(format!("pic-{i}.svg"));
            let svg = format!(
                "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 1000 1000\"><rect width=\"1000\" height=\"1000\" fill=\"#{:02x}4080\"/></svg>",
                20 + i * 25
            );
            std::fs::write(&path, svg).unwrap();
            paths.push(path);
        }

        // Each 1000x1000 SVG rasterizes at 2x (2000x2000 = 32 MB with texture), so 2+ exceed budget.
        cx.update(|cx| cx.set_decoded_image_budget(40 * 1024 * 1024));

        let mut blocks = vec![
            json!({
                "t": "div",
                "align": "center",
                "c": [
                    { "t": "p", "c": [{ "t": "img", "src": "0", "alt": "top" }] },
                    { "t": "p", "c": ["Hero subtitle"] },
                    { "t": "p", "c": [{ "t": "img", "src": "1", "alt": "hero" }] }
                ]
            }),
            json!({ "t": "h", "l": 2, "c": ["Every agent you already pay for"] }),
            json!({
                "t": "div",
                "align": "center",
                "c": [{
                    "t": "p",
                    "c": [
                        { "t": "img", "src": "2", "alt": "a" },
                        { "t": "img", "src": "3", "alt": "b" },
                        { "t": "img", "src": "4", "alt": "c" }
                    ]
                }]
            }),
        ];
        for i in 5..8 {
            blocks.push(json!({ "t": "h", "l": 3, "c": [format!("Feature {i}")] }));
            blocks.push(
                json!({ "t": "p", "c": [{ "t": "img", "src": format!("{i}"), "alt": "f" }] }),
            );
        }
        for i in 0..6 {
            blocks.push(json!({ "t": "p", "c": [format!("Trailing paragraph {i}")] }));
        }
        let doc = Rc::new(Markdown::new(&json!(blocks), 0));
        let renders = Arc::new(AtomicUsize::new(0));

        struct Preview {
            doc: Rc<Markdown>,
            select: crate::DocSelect,
            scroll: ScrollHandle,
            paths: Vec<std::path::PathBuf>,
            renders: Arc<AtomicUsize>,
        }

        impl gpui::Render for Preview {
            fn render(
                &mut self,
                window: &mut Window,
                cx: &mut gpui::Context<Self>,
            ) -> impl IntoElement {
                let count = self.renders.fetch_add(1, Ordering::Relaxed);
                assert!(count < 40, "render loop did not settle (renders={count})");
                let paths = self.paths.clone();
                let style = Rc::new(Style {
                    image: Some(Rc::new(move |pic: &Picture, _, _| {
                        let ix: usize = pic.src.parse().unwrap();
                        LazyImage {
                            resource: Resource::Path(Arc::from(paths[ix].as_path())),
                            explicit: (
                                pic.width.map(|w| px(w as f32)),
                                pic.height.map(|h| px(h as f32)),
                            ),
                        }
                        .into_any_element()
                    })),
                    gap: px(14.),
                    ..Style::default()
                });
                let pen = self.select.pen(style, &self.doc, None);
                div()
                    .id("pages")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .child(
                        div()
                            .mx_auto()
                            .max_w(px(860.))
                            .px(px(28.))
                            .py(px(24.))
                            .child(pen.markdown("doc", &self.doc, window, cx)),
                    )
            }
        }

        let (preview, cx) = cx.add_window_view({
            let (paths, renders) = (paths.clone(), renders.clone());
            move |_, _| Preview {
                doc,
                select: crate::DocSelect::default(),
                scroll: ScrollHandle::new(),
                paths,
                renders,
            }
        });
        cx.simulate_resize(size(px(1200.), px(900.)));
        cx.run_until_parked();

        let scroll = preview.read_with(cx, |p, _| p.scroll.clone());
        let initial_max = scroll.max_offset().y;
        assert!(initial_max > px(0.));

        // Scroll partway into Block 0 / Block 2 (clipped images both above and below the viewport).
        scroll.set_offset(point(px(0.), px(-900.)));
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();

        let settled = scroll.max_offset().y;
        for _ in 0..6 {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
            assert_eq!(
                scroll.max_offset().y,
                settled,
                "max scroll height oscillated across frames"
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn editorial_heading_keeps_exact_case_and_zero_tracking_on_chips_paths_and_code() {
        let doc = Markdown::new(
            &json!([{
                "t": "h",
                "l": 3,
                "c": [
                    "1. OpenCode Mobile (",
                    { "t": "code", "v": "@Chiaotzu" },
                    " checked both X posts + pulled ",
                    {
                        "t": "path",
                        "href": "~/proj/pers/harnesses/opencode",
                        "c": [{ "t": "code", "v": "~/proj/pers/harnesses/opencode" }]
                    },
                    " and ",
                    { "t": "path", "href": "src/MyFile.rs", "c": ["src/MyFile.rs"] },
                    " via ",
                    { "t": "code", "v": "camelCaseFn" },
                    " ",
                    { "t": "a", "href": "https://example.com/MyRepo", "c": ["https://example.com/MyRepo"] },
                    " ",
                    { "t": "a", "href": "https://example.com", "c": ["see docs"] },
                    ")"
                ]
            }]),
            0,
        );
        let rich = match doc.blocks()[0].flow() {
            [Piece::Text(rich)] => rich.clone(),
            other => panic!("expected a single text flow, got {} pieces", other.len()),
        };
        let chips = chips_in(&rich, &[chip("@Chiaotzu")], None);
        let files = vec![(
            rich.paths[0].0.clone(),
            rich.paths[0].1.clone(),
            FileKind::Folder,
        )];
        let literal = literal_ranges(&rich, &chips, &files);
        let words = rich.text.clone();
        assert_eq!(
            words.as_ref(),
            "OpenCode Mobile (@Chiaotzu checked both X posts + pulled ~/proj/pers/harnesses/opencode and src/MyFile.rs via camelCaseFn https://example.com/MyRepo see docs)"
        );

        let style = Style {
            editorial: true,
            ..Style::default()
        };
        let looks = hide_chip_words(highlights(&rich, None, &[], &style), &chips);
        let mono: Vec<Range<usize>> = rich
            .marks
            .iter()
            .filter(|(range, marks)| {
                marks.has(Marks::CODE) && !chips.iter().any(|(chip, _)| overlap(chip, range))
            })
            .map(|(range, _)| range.clone())
            .collect();

        for tracking in [-0.01, -0.015] {
            let base = TextStyle {
                font_weight: FontWeight::SEMIBOLD,
                letter_spacing: LetterSpacing(tracking),
                ..TextStyle::default()
            };
            let runs = build_runs(&words, &base, &looks, &mono, &style.mono.family, &literal);
            let mut offset = 0;
            for run in &runs {
                let slice = words.get(offset..offset + run.len).unwrap_or_default();
                offset += run.len;
                let expected = if matches!(
                    slice,
                    "@Chiaotzu"
                        | "~/proj/pers/harnesses/opencode"
                        | "src/MyFile.rs"
                        | "camelCaseFn"
                        | "https://example.com/MyRepo"
                ) {
                    0.
                } else {
                    tracking
                };
                assert_eq!(
                    run.font.letter_spacing.0, expected,
                    "unexpected letter_spacing on run {slice:?}"
                );
            }
            assert_eq!(offset, words.len());
        }
    }

    #[test]
    fn h3_section_number_and_trailing_aside() {
        let heading = |c: serde_json::Value| {
            let doc = Markdown::new(&json!([{ "t": "h", "l": 3, "c": c }]), 0);
            let block = doc.blocks()[0].clone();
            let rich = match block.flow() {
                [Piece::Text(rich)] => rich.clone(),
                other => panic!("expected one text, got {} pieces", other.len()),
            };
            (block.section_number().map(|(n, _)| n), rich)
        };
        let (number, rich) = heading(json!([
            "3. Run ",
            { "t": "code", "v": "oMLX" },
            " locally ",
            { "t": "em", "c": ["(Highest leverage, start first)"] }
        ]));
        assert_eq!(number, Some(3));
        assert_eq!(
            rich.text.as_ref(),
            "Run oMLX locally (Highest leverage, start first)"
        );
        let aside = trailing_aside(&rich).expect("aside");
        assert_eq!(
            rich.text.get(aside),
            Some("(Highest leverage, start first)")
        );

        assert_eq!(heading(json!(["12. Ship"])).0, Some(12));
        assert_eq!(heading(json!(["2.0 release"])).0, None);
        assert_eq!(heading(json!(["2026. A year"])).0, None);
        assert_eq!(heading(json!(["1.5x faster"])).0, None);
        let (number, rich) = heading(json!(["Plain title"]));
        assert_eq!((number, rich.text.as_ref()), (None, "Plain title"));
        assert!(trailing_aside(&rich).is_none());
        let (_, rich) = heading(json!([{ "t": "em", "c": ["All italic"] }]));
        assert!(trailing_aside(&rich).is_none());
    }

    #[gpui::test]
    fn h3_heading_chip_has_no_trailing_tracking_gap_and_isolated_text_style(
        cx: &mut gpui::TestAppContext,
    ) {
        let doc = Rc::new(Markdown::new(
            &json!([{
                "t": "h",
                "l": 3,
                "c": [
                    "1. OpenCode Mobile (",
                    { "t": "code", "v": "@Chiaotzu" },
                    " checked both X posts + pulled ",
                    {
                        "t": "path",
                        "href": "~/proj/pers/harnesses/opencode",
                        "c": [{ "t": "code", "v": "~/proj/pers/harnesses/opencode" }]
                    },
                    ")"
                ]
            }]),
            0,
        ));
        let chip_text_style: Rc<RefCell<Option<TextStyle>>> = Rc::new(RefCell::new(None));
        let chip_width = px(80.);

        struct HeadingView {
            doc: Rc<Markdown>,
            select: crate::DocSelect,
            chip_width: Pixels,
            chip_text_style: Rc<RefCell<Option<TextStyle>>>,
        }

        impl gpui::Render for HeadingView {
            fn render(
                &mut self,
                window: &mut Window,
                cx: &mut gpui::Context<Self>,
            ) -> impl IntoElement {
                let style_slot = self.chip_text_style.clone();
                let style = Rc::new(Style {
                    editorial: true,
                    chips: Rc::from([Chip {
                        written: "@Chiaotzu".into(),
                        width: self.chip_width,
                        draw: Rc::new(move |_, _| {
                            let style_slot = style_slot.clone();
                            canvas(
                                move |_, window, _| {
                                    *style_slot.borrow_mut() = Some(window.text_style());
                                },
                                |_, (), _, _| {},
                            )
                            .size_full()
                            .into_any_element()
                        }),
                    }]),
                    ..Style::default()
                });
                let pen = self.select.pen(style, &self.doc, None);
                div()
                    .w(px(900.))
                    .child(pen.markdown("doc", &self.doc, window, cx))
            }
        }

        let (view, cx) = cx.add_window_view({
            let chip_text_style = chip_text_style.clone();
            move |_, _| HeadingView {
                doc,
                select: crate::DocSelect::default(),
                chip_width,
                chip_text_style,
            }
        });
        cx.simulate_resize(size(px(900.), px(200.)));
        cx.run_until_parked();

        let captured = chip_text_style
            .borrow()
            .clone()
            .expect("chip should prepaint inside H3");
        assert_eq!(captured.letter_spacing.0, 0.);
        assert_eq!(captured.font_weight, FontWeight::NORMAL);
        assert_eq!(captured.font_style, FontStyle::Normal);

        let (gap_start, after_chip) = view.read_with(cx, |view, _| {
            let shown = view.select.shown.borrow();
            let heading = shown.first().expect("heading text layout recorded");
            let rich = match view.doc.blocks()[0].flow() {
                [Piece::Text(rich)] => rich,
                _ => panic!("expected heading text"),
            };
            let start = rich.text.find("@Chiaotzu").expect("chip start");
            let end = start + "@Chiaotzu".len();
            (
                heading.layout.gap_origin(start).expect("chip gap origin"),
                heading
                    .layout
                    .position_for_index(end)
                    .expect("position right after hidden chip"),
            )
        });
        let hidden_run_width = after_chip.x - (gap_start.x + chip_width);
        assert!(
            hidden_run_width < px(2.),
            "hidden chip run should not add spurious letter-spacing width, got {hidden_run_width:?}"
        );
    }
}
