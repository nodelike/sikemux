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
    Align, Anchor, Deck, Form, Frame, Paint, Paragraph, Shape, Slide, Step, Table, TextBox, Unshown,
};
use crate::picture::Picture;

/// How many times its text's size a line is tall where the deck asks for single spacing.
const SINGLE_SPACING: f32 = 1.2;
/// Pictures are decoded for sizes this many points apart, so resizing a pane does not
/// decode one again at every width on the way.
const PICTURE_STEP: f32 = 256.;

/// The slide `width` wide, with every length on it scaled to match.
pub(super) fn draw(deck: &Deck, slide: &Slide, width: Pixels) -> Div {
    let scale = f32::from(width) / deck.size.0;
    let height = px(deck.size.1 * scale);
    let ground = div()
        .relative()
        .flex_none()
        .w(width)
        .h(height)
        .overflow_hidden();
    let ground = match &slide.ground {
        Paint::Picture(image) => ground.child(
            img(decoded(image, width.max(height)))
                .absolute()
                .size_full()
                .object_fit(ObjectFit::Fill),
        ),
        paint => ground.when_some(background(paint), |ground, paint| ground.bg(paint)),
    };
    ground.children(
        (slide.layers.iter())
            .flat_map(|layer| layer.iter())
            .map(|shape| drawn(shape, slide.ink, scale)),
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

/// The picture as it is drawn no longer than `longest`, from a copy decoded near that size.
fn decoded(image: &Arc<Image>, longest: Pixels) -> ImageSource {
    let stepped = (f32::from(longest) / PICTURE_STEP).ceil().max(1.) * PICTURE_STEP;
    Picture::Sent {
        name: SharedString::default(),
        image: image.clone(),
    }
    .source_at(px(stepped))
}

fn drawn(shape: &Shape, ink: Rgba, scale: f32) -> AnyElement {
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
                    img(decoded(image, at(w.max(h))))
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
                        img(decoded(image, at(w.max(h))))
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
                    img(decoded(image, at(whole_w.max(whole_h))))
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
    let marks = (paragraph.inks.iter())
        .map(|(range, ink)| {
            let mark = HighlightStyle {
                color: Some(ink.color.into()),
                font_weight: ink.bold.then_some(FontWeight::BOLD),
                font_style: ink.italic.then_some(FontStyle::Italic),
                underline: ink.underline.then(|| UnderlineStyle {
                    thickness: (size / 14.).max(px(0.5)),
                    ..UnderlineStyle::default()
                }),
                ..HighlightStyle::default()
            };
            (range.clone(), mark)
        })
        .collect::<Vec<_>>();
    let set = div()
        .flex_1()
        .min_w_0()
        .when(!wraps, |set| set.whitespace_nowrap())
        .child(StyledText::new(paragraph.text.clone()).with_highlights(marks));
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
