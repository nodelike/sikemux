mod blocks;
mod code;
mod images;
mod inline;

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::ops::Range;
use std::panic::Location;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::prelude::FluentBuilder;
use gpui::{
    div, point, px, relative, rgb, rgba, size, AnyElement, AnyView, App, AvailableSpace, Bounds,
    Element, ElementId, Font, GlobalElementId, HighlightStyle, Hsla, InspectorElementId,
    InteractiveElement, IntoElement, LayoutId, ParentElement, Pixels, Point, SharedString, Size,
    Styled, TextAlign, Window,
};

use crate::markdown::{Markdown, Node, Picture, Prefixes};
use crate::select::Selecting;
use code::CODE_LAYOUT_BUDGET;
#[cfg(test)]
use {
    crate::markdown::{Marks, Piece, Rich},
    gpui::{
        canvas, FontStyle, FontWeight, LetterSpacing, Resource, ScrollHandle,
        StatefulInteractiveElement, TextStyle,
    },
    images::LazyImage,
    inline::{
        build_runs, chips_in, hide_chip_words, highlights, literal_ranges, overlap, trailing_aside,
    },
};

/// A fenced code block, for a host that draws its own.
pub struct Fence {
    pub id: ElementId,
    pub lang: SharedString,
    /// What follows the language after a colon, as a file's name.
    pub name: Option<SharedString>,
    pub icon: Option<AnyElement>,
    pub code: SharedString,
    /// The block's text as the transcript draws it, coloured, selectable and scrolling, for
    /// when the host shows the code itself.
    pub lines: AnyElement,
    pub copy: AnyElement,
    /// Optional reply button for this diagram/math fence, when the host enables inline media reply.
    pub reply: Option<AnyElement>,
    /// Whether this fence is currently quoted in the draft reply.
    pub reply_chosen: bool,
}

/// Draws the fenced code blocks of some languages in a way of its own.
#[derive(Clone)]
pub struct Fences {
    /// The languages it draws, in lower case.
    pub langs: Rc<[&'static str]>,
    /// The one of them whose lines wrap instead of scrolling sideways.
    pub wraps: Option<&'static str>,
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
/// The words of a text drawn in a look of their own, prose and code alike: where each is, in
/// bytes and in order, and its look.
pub type Tints = Rc<dyn Fn(&str) -> Vec<(Range<usize>, HighlightStyle)>>;
/// The icon a code block heads itself with, by its language and its text, `size` square.
pub type CodeIcon = Rc<dyn Fn(Option<&str>, &str, Pixels, &mut App) -> Option<AnyElement>>;
/// What a code block without a file name is called, from its language and code, and whether
/// its lines are numbered.
pub type CodeTitle = Rc<dyn Fn(Option<&str>, &str) -> (SharedString, bool)>;
/// Draws a picture from its markdown node and its stable place within the markdown (e.g. `b2.0`).
pub type DrawImage = Rc<dyn Fn(&Picture, &str, &mut Window, &mut App) -> AnyElement>;
/// Draws a reply button for a custom-drawn fence (`fences`), returning the button and whether it
/// is currently chosen in the draft reply.
pub type FenceReply = Rc<dyn Fn(&str, &str, &str, &mut Window, &mut App) -> (AnyElement, bool)>;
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
/// The tooltip that shows a link's title while the pointer rests on it.
pub type LinkTitle = Rc<dyn Fn(SharedString, &mut Window, &mut App) -> AnyView>;
/// The chip a file's name is drawn as in place of its words, by the name as written and the
/// size of the text around it; none to draw the name as text behind its icon.
pub type FileChip = Rc<dyn Fn(&str, FileKind, Pixels, &mut App) -> Option<Chip>>;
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
    /// Draws a name the text wrote bare as one chip, so it wraps whole.
    pub file_chip: Option<FileChip>,
    /// Draws an icon before the words of each link it knows, such as a service's mark.
    pub link_icon: Option<LinkIcon>,
    pub link_title: Option<LinkTitle>,
    pub fences: Option<Fences>,
    pub fence_reply: Option<FenceReply>,
    pub code: Option<CodeColours>,
    /// Gives the words it knows their own look over every other, as a scrubbed value's stand-in.
    pub tints: Option<Tints>,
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
            file_chip: None,
            link_icon: None,
            link_title: None,
            fences: None,
            fence_reply: None,
            code: None,
            tints: None,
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
            images: 0,
            fences: 0,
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
    /// Pictures drawn so far within this block.
    images: usize,
    /// Custom fences drawn so far within this block.
    fences: usize,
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
}

#[cfg(test)]
#[path = "../draw_tests.rs"]
mod tests;
