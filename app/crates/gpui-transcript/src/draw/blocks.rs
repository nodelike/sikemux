use std::ops::Range;

use gpui::prelude::FluentBuilder;
use gpui::{
    div, img, px, relative, AnyElement, App, Div, Font, FontWeight, ImageSource,
    InteractiveElement, IntoElement, ParentElement, Pixels, SharedString,
    StatefulInteractiveElement, Styled, TextAlign, TextRun, Window,
};
use gpui_clicks::Clicks;

use crate::markdown::{superscript, Kind, Node, Picture, Piece, Rich, Stretch};

use super::images::{LazyImage, Strip, UNSIZED_PICTURE};
use super::{Draw, Reply, Style};

impl Draw<'_> {
    pub(super) fn block(
        &mut self,
        node: &Node,
        ix: usize,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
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
                let place = format!("b{}.{}", self.block, self.images);
                self.images += 1;
                let image = match &style.image {
                    Some(image) => image(&picture, &place, window, cx),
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

    fn list(&mut self, node: &Node, window: &mut Window, cx: &mut App) -> AnyElement {
        let style = &*self.on.style;
        let visible: Vec<&Node> = node
            .children
            .iter()
            .filter(|item| item.has_visible_content())
            .collect();
        if visible.is_empty() {
            return div().into_any_element();
        }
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
        let marker_width = list_marker_width(node, visible.len(), style, window);
        self.depth += 1;
        let items: Vec<_> = visible
            .into_iter()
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
                        .whitespace_nowrap()
                        .child(format!("{:02}", start + ix as u64))
                        .into_any_element(),
                    (_, Kind::Numbers(start)) => div()
                        .text_right()
                        .pr(px(6.))
                        .whitespace_nowrap()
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
                    true => self.item(item, marker, marker_width, window, cx),
                    false => {
                        let content = self.flow(item, window, cx);
                        marked(Some(marker), content, marker_width)
                    }
                }
            })
            .collect();
        self.depth -= 1;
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
        marker_width: Pixels,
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
                        marked(marker, draw.pieces(item, pieces, window, cx), marker_width)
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
                    marked(marker.take(), content, marker_width)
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

/// The room one of a part's buttons takes in the gutter: a share of the column's height, the
/// button in its middle at the gutter's right.
fn button_slot() -> Div {
    div().flex_1().flex().items_center().justify_end()
}

fn list_marker_width(node: &Node, visible_count: usize, style: &Style, window: &Window) -> Pixels {
    let base = px(22.);
    let Kind::Numbers(start) = &node.kind else {
        return base;
    };
    let last = start + visible_count.saturating_sub(1) as u64;
    let (sample, size, font) = if style.editorial {
        let digits = format!("{last:02}").len();
        (
            "8".repeat(digits),
            style.code_size * 0.88,
            Font {
                weight: FontWeight::MEDIUM,
                ..style.mono.clone()
            },
        )
    } else {
        let digits = last.to_string().len();
        (
            format!("{}.", "8".repeat(digits)),
            style.text_size,
            window.text_style().font(),
        )
    };
    let run = TextRun {
        len: sample.len(),
        font,
        color: style.ink,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let measured = window
        .text_system()
        .layout_line(&sample, size, &[run], None)
        .width;
    base.max(measured.ceil() + px(8.))
}

/// A list item's content beside its marker, or set in under the marker of the stretch above.
fn marked(marker: Option<AnyElement>, content: AnyElement, marker_width: Pixels) -> AnyElement {
    div()
        .flex()
        .child(div().w(marker_width).flex_none().children(marker))
        .child(div().flex_1().min_w_0().child(content))
        .into_any_element()
}
