//! Draws one slide of a deck at whatever width it is given: large on the stage, small in
//! the strip.

use std::sync::Arc;

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    canvas, div, img, linear_color_stop, linear_gradient, point, px, relative, AnyElement,
    Background, Bounds, Div, FontStyle, FontWeight, HighlightStyle, Image, ImageSource,
    IntoElement, ObjectFit, ParentElement, Path, PathBuilder, Pixels, Rgba, SharedString, Styled,
    StyledImage, StyledText, UnderlineStyle,
};

use super::pptx::{
    Align, Anchor, Deck, Form, Frame, Ink, Paint, Paragraph, Shape, Slide, Step, Table, TextBox,
    Unshown,
};
use crate::picture::Picture;

/// How many times its text's size a line is tall where the deck asks for single spacing.
const SINGLE_SPACING: f32 = 1.2;
/// How far a usual font reaches over and under its baseline, as shares of its size.
const BASELINE_ASCENT: f32 = 0.95;
const BASELINE_DESCENT: f32 = 0.21;
/// Pictures are decoded for sizes this many points apart, so resizing a pane does not
/// decode one again at every width on the way.
const PICTURE_STEP: f32 = 256.;

/// The slide `width` wide, with every length on it scaled to match.
pub(super) fn draw(deck: &Deck, slide: &Slide, width: Pixels) -> Div {
    let scale = f32::from(width) / deck.size.0;
    let pictures = Pictures {
        sharp: scale,
        fitted: scale,
    };
    drawn_slide(deck, slide, scale, pictures)
}

/// The slide `by` times as wide as `fitted`, its pictures decoded at a few sizes only so
/// a pinch does not decode them again at every step, and shown at `fitted` while they load.
pub(super) fn zoomed(deck: &Deck, slide: &Slide, fitted: Pixels, by: f32) -> Div {
    let fitted = f32::from(fitted) / deck.size.0;
    let scale = fitted * by;
    let pictures = Pictures {
        sharp: (fitted * by.max(1.).log2().ceil().exp2()).max(scale),
        fitted,
    };
    drawn_slide(deck, slide, scale, pictures)
}

/// The scales a slide's pictures are decoded at: `sharp` once loaded, `fitted` meanwhile.
#[derive(Clone, Copy)]
struct Pictures {
    sharp: f32,
    fitted: f32,
}

fn drawn_slide(deck: &Deck, slide: &Slide, scale: f32, pictures: Pictures) -> Div {
    let (width, height) = (px(deck.size.0 * scale), px(deck.size.1 * scale));
    let ground = div()
        .relative()
        .flex_none()
        .w(width)
        .h(height)
        .overflow_hidden();
    let ground = match &slide.ground {
        Paint::Picture(image) => ground.child(
            img(decoded(image, deck.size.0.max(deck.size.1), pictures))
                .absolute()
                .size_full()
                .object_fit(ObjectFit::Fill),
        ),
        paint => ground.when_some(background(paint), |ground, paint| ground.bg(paint)),
    };
    ground.children(
        (slide.layers.iter())
            .flat_map(|layer| layer.iter())
            .map(|shape| drawn(shape, slide.ink, scale, pictures)),
    )
}

fn background(paint: &Paint) -> Option<Background> {
    match paint {
        Paint::Solid(color) => Some((*color).into()),
        Paint::Fade { angle, from, to } => Some(linear_gradient(
            *angle,
            linear_color_stop(*from, 0.),
            linear_color_stop(*to, 1.),
        )),
        Paint::Picture(_) => None,
    }
}

/// The picture `points` long at its longest, from a copy decoded near that size.
fn decoded(image: &Arc<Image>, points: f32, pictures: Pictures) -> ImageSource {
    let at = |scale: f32| {
        let stepped = (points * scale / PICTURE_STEP).ceil().max(1.) * PICTURE_STEP;
        Picture::Sent {
            name: SharedString::default(),
            image: image.clone(),
        }
        .source_at(px(stepped))
    };
    match (at(pictures.sharp), at(pictures.fitted)) {
        (ImageSource::Custom(sharp), ImageSource::Custom(fitted))
            if pictures.sharp != pictures.fitted =>
        {
            #[expect(
                clippy::arc_with_non_send_sync,
                reason = "GPUI asks for an Arc and draws on one thread"
            )]
            let either = Arc::new(move |window: &mut _, cx: &mut _| {
                sharp(window, cx).or_else(|| fitted(window, cx))
            });
            ImageSource::Custom(either)
        }
        (sharp, _) => sharp,
    }
}

fn drawn(shape: &Shape, ink: Rgba, scale: f32, pictures: Pictures) -> AnyElement {
    let Frame { x, y, w, h } = shape.frame;
    let at = |points: f32| px(points * scale);
    let placed = div().absolute().left(at(x)).top(at(y)).w(at(w));
    let stroke = (shape.line).map(|line| (line.color, at(line.width).max(px(0.5))));
    let fill = shape.fill.as_ref().and_then(background);
    let text = (shape.text.as_ref()).map(|text| words(text, scale).absolute().size_full());
    match &shape.form {
        Form::Box(round) => placed
            .h(at(h))
            .rounded(at(w.min(h) * round))
            .when_some(fill, |placed, fill| placed.bg(fill))
            .when_some(stroke, |placed, (color, width)| {
                placed.border(width).border_color(color)
            })
            .children(match &shape.fill {
                Some(Paint::Picture(image)) => Some(
                    img(decoded(image, w.max(h), pictures))
                        .absolute()
                        .size_full()
                        .object_fit(ObjectFit::Fill),
                ),
                _ => None,
            })
            .children(text)
            .into_any_element(),
        Form::Outline(steps) => {
            let steps = steps.clone();
            placed
                .h(at(h))
                .child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, (), window, _| {
                            let filled = fill.zip(traced(PathBuilder::fill(), &steps, bounds));
                            if let Some((fill, path)) = filled {
                                window.paint_path(path, fill);
                            }
                            let lined = stroke.and_then(|(color, width)| {
                                Some((color, traced(PathBuilder::stroke(width), &steps, bounds)?))
                            });
                            if let Some((color, path)) = lined {
                                window.paint_path(path, color);
                            }
                        },
                    )
                    .absolute()
                    .size_full(),
                )
                .children(text)
                .into_any_element()
        }
        Form::Line { rises } => {
            let rises = *rises;
            placed
                .h(at(h))
                .child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, (), window, _| {
                            let Some((color, width)) = stroke else {
                                return;
                            };
                            let (from, to) = match rises {
                                true => (bounds.bottom_left(), bounds.top_right()),
                                false => (bounds.origin, bounds.bottom_right()),
                            };
                            let mut path = PathBuilder::stroke(width);
                            path.move_to(from);
                            path.line_to(to);
                            if let Ok(path) = path.build() {
                                window.paint_path(path, color);
                            }
                        },
                    )
                    .absolute()
                    .size_full(),
                )
                .into_any_element()
        }
        Form::Picture { image, crop, round } => {
            let [left, top, right, bottom] = *crop;
            let cut =
                crop.iter().any(|cut| *cut > 0.001) && left + right < 0.95 && top + bottom < 0.95;
            if !cut {
                return placed
                    .h(at(h))
                    .child(
                        img(decoded(image, w.max(h), pictures))
                            .size_full()
                            .object_fit(ObjectFit::Fill)
                            .rounded(at(w.min(h) * round)),
                    )
                    .into_any_element();
            }
            let (whole_w, whole_h) = (w / (1. - left - right), h / (1. - top - bottom));
            placed
                .h(at(h))
                .overflow_hidden()
                .child(
                    img(decoded(image, whole_w.max(whole_h), pictures))
                        .absolute()
                        .left(at(-left * whole_w))
                        .top(at(-top * whole_h))
                        .w(at(whole_w))
                        .h(at(whole_h))
                        .object_fit(ObjectFit::Fill),
                )
                .into_any_element()
        }
        Form::Table(table) => placed
            .flex()
            .flex_col()
            .children(rows(table, scale))
            .into_any_element(),
        Form::Unshown(what) => placed
            .h(at(h))
            .flex()
            .items_center()
            .justify_center()
            .border(px(1.))
            .border_dashed()
            .border_color(Rgba { a: 0.25, ..ink })
            .text_color(Rgba { a: 0.6, ..ink })
            .text_size(at(14.))
            .child(match what {
                Unshown::Chart => t!("Chart"),
                Unshown::Diagram => t!("Diagram"),
                Unshown::Picture => t!("Picture"),
                Unshown::Object => t!("Object"),
            })
            .into_any_element(),
    }
}

/// The outline `steps` take through `bounds`.
fn traced(mut path: PathBuilder, steps: &[Step], bounds: Bounds<Pixels>) -> Option<Path<Pixels>> {
    let at = |x: f32, y: f32| {
        point(
            bounds.origin.x + bounds.size.width * x,
            bounds.origin.y + bounds.size.height * y,
        )
    };
    for step in steps {
        match *step {
            Step::Move(x, y) => path.move_to(at(x, y)),
            Step::Line(x, y) => path.line_to(at(x, y)),
            Step::Curve(ax, ay, bx, by, x, y) => {
                path.cubic_bezier_to(at(x, y), at(ax, ay), at(bx, by))
            }
            Step::Close => path.close(),
        }
    }
    path.build().ok()
}

fn rows(table: &Table, scale: f32) -> Vec<Div> {
    let at = |points: f32| px(points * scale);
    (table.rows.iter())
        .map(|row| {
            let mut column = 0;
            let cells = row.cells.iter().filter_map(|cell| {
                let from = column;
                column += cell.span;
                let wide: f32 = table.columns.get(from..column)?.iter().sum();
                (cell.span > 0).then(|| {
                    div()
                        .flex_none()
                        .w(at(wide))
                        .border(at(0.5).max(px(0.5)))
                        .border_color(table.rule)
                        .when_some(cell.fill.as_ref().and_then(background), |cell, fill| {
                            cell.bg(fill)
                        })
                        .children(cell.text.as_ref().map(|text| words(text, scale).w_full()))
                })
            });
            div()
                .flex()
                .flex_none()
                .min_h(at(row.height))
                .children(cells.collect::<Vec<_>>())
        })
        .collect()
}

/// A text box's paragraphs, set where the box anchors them.
fn words(text: &TextBox, scale: f32) -> Div {
    let at = |points: f32| px(points * scale);
    let [left, top, right, bottom] = text.inset;
    let set = div()
        .flex()
        .flex_col()
        .pl(at(left))
        .pt(at(top))
        .pr(at(right))
        .pb(at(bottom))
        .children((text.paragraphs.iter()).map(|paragraph| written(paragraph, text.wraps, scale)));
    match text.anchor {
        Anchor::Top => set.justify_start(),
        Anchor::Middle => set.justify_center(),
        Anchor::Bottom => set.justify_end(),
    }
}

fn written(paragraph: &Paragraph, wraps: bool, scale: f32) -> Div {
    let at = |points: f32| px(points * scale);
    let size = at(paragraph.size);
    let line = relative(SINGLE_SPACING * paragraph.leading);
    let row = div()
        .flex()
        .flex_none()
        .w_full()
        .mt(at(paragraph.before))
        .text_size(size)
        .line_height(line)
        .when_some(paragraph.font.clone(), |row, font| row.font_family(font));
    if paragraph.text.trim().is_empty() {
        return row.h(size * SINGLE_SPACING * paragraph.leading);
    }
    let first = paragraph.inks.first().map(|(_, ink)| *ink);
    let even = (paragraph.inks.iter()).all(|(_, ink)| ink.size == paragraph.size);
    let set = if even {
        let marks = (paragraph.inks.iter())
            .map(|(range, ink)| (range.clone(), mark(ink, scale)))
            .collect::<Vec<_>>();
        div()
            .flex_1()
            .min_w_0()
            .when(!wraps, |set| set.whitespace_nowrap())
            .child(StyledText::new(paragraph.text.clone()).with_highlights(marks))
    } else {
        mixed(paragraph, wraps, scale)
    };
    let set = match paragraph.align {
        Align::Left => set.text_left(),
        Align::Center => set.text_center(),
        Align::Right => set.text_right(),
    };
    match &paragraph.bullet {
        Some(bullet) => row
            .pl(at((paragraph.margin - paragraph.hang).max(0.)))
            .child(
                div()
                    .flex_none()
                    .min_w(at(paragraph.hang))
                    .pr(at(if paragraph.hang > 0. { 0. } else { 6. }))
                    .when_some(first, |mark, ink| mark.text_color(ink.color))
                    .child(bullet.clone()),
            )
            .child(set),
        None => row.pl(at(paragraph.margin)).child(set),
    }
}

fn mark(ink: &Ink, scale: f32) -> HighlightStyle {
    HighlightStyle {
        color: Some(ink.color.into()),
        font_weight: ink.bold.then_some(FontWeight::BOLD),
        font_style: ink.italic.then_some(FontStyle::Italic),
        underline: ink.underline.then(|| UnderlineStyle {
            thickness: px(ink.size * scale / 14.).max(px(0.5)),
            ..UnderlineStyle::default()
        }),
        ..HighlightStyle::default()
    }
}

/// A paragraph whose stretches differ in size, set word by word since one run of text has
/// one size. Each word sits on the line's baseline, as near as the usual font's metrics put it.
fn mixed(paragraph: &Paragraph, wraps: bool, scale: f32) -> Div {
    let line = SINGLE_SPACING * paragraph.leading;
    let largest = (paragraph.inks.iter()).fold(0f32, |largest, (_, ink)| largest.max(ink.size));
    // How far under the baseline a line's box ends, as a share of its text's size.
    let under = (line - BASELINE_ASCENT + BASELINE_DESCENT) / 2.;
    let mut pieces = Vec::new();
    let mut broken = true;
    for (range, ink) in &paragraph.inks {
        let words = paragraph.text.get(range.clone()).unwrap_or_default();
        for (at, part) in words.split('\n').enumerate() {
            if at > 0 {
                let blank = broken.then(|| px(ink.size * line * scale));
                pieces.push(div().w_full().h(blank.unwrap_or(px(0.))));
                broken = true;
            }
            for word in part.split_inclusive(char::is_whitespace) {
                let size = px(ink.size * scale);
                pieces.push(
                    div()
                        .flex_none()
                        .whitespace_nowrap()
                        .text_size(size)
                        .line_height(relative(line))
                        .mb(px((largest - ink.size) * under * scale))
                        .child(
                            StyledText::new(SharedString::from(word.to_owned()))
                                .with_highlights([(0..word.len(), mark(ink, scale))]),
                        ),
                );
                broken = false;
            }
        }
    }
    let set = div()
        .flex_1()
        .min_w_0()
        .flex()
        .items_end()
        .when(wraps, |set| set.flex_wrap())
        .children(pieces);
    match paragraph.align {
        Align::Left => set.justify_start(),
        Align::Center => set.justify_center(),
        Align::Right => set.justify_end(),
    }
}
