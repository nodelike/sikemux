use std::cell::Cell;
use std::ops::Range;
use std::panic::Location;
use std::rc::Rc;

use gpui::{
    canvas, combine_highlights, div, point, px, size, AnyElement, App, AvailableSpace, Bounds,
    Element, ElementId, FontStyle, FontWeight, GlobalElementId, HighlightStyle, InspectorElementId,
    InteractiveElement, InteractiveText, IntoElement, LayoutId, LetterSpacing, MouseButton,
    ParentElement, Pixels, Point, SharedString, StrikethroughStyle, Styled, StyledText, TextLayout,
    TextRun, TextStyle, UnderlineStyle, Window,
};

use crate::markdown::{CodeMetrics, Marks, Rich};
use crate::select::{Mark, Shown};

use super::code::Code;
use super::{
    Chip, CodeRuns, Draw, FileKind, FilePress, LinkChip, LinkTitle, Looks, OnLink, Style,
    FILE_ICON_EMS, FILE_ICON_SPACE_EMS,
};

impl Draw<'_> {
    pub(super) fn rich(&mut self, rich: &Rich, cx: &mut App) -> AnyElement {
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
        let own = highlights(rich, selected, &found, &on.style);
        let looks = match &on.style.tints {
            Some(tints) => combine_highlights(own, tints(&rich.text)).collect(),
            None => own,
        };
        (place, looks)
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
    pub(super) fn code(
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
    pub(super) fn wrapped(&mut self, rich: &Rich, colours: Option<CodeRuns>) -> AnyElement {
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
    pub(super) fn coloured(
        &mut self,
        rich: &Rich,
        colours: Option<CodeRuns>,
        cx: &mut App,
    ) -> AnyElement {
        let on = self.on;
        let style = &*on.style;
        let (place, own) = self.marked(rich);
        let mut chips = chips_in(rich, &style.chips, style.link_chip.as_ref());
        let text_size = style.text_size * self.text_scale;
        if let (Some(file_of), Some(file_chip)) = (&style.file_of, &style.file_chip) {
            let named: Vec<(Range<usize>, Chip)> = rich
                .paths
                .iter()
                .filter(|(range, _)| !chips.iter().any(|(chip, _)| overlap(chip, range)))
                .filter_map(|(range, name)| {
                    let kind = file_of(name, cx)?;
                    Some((range.clone(), file_chip(name, kind, text_size, cx)?))
                })
                .collect();
            chips.extend(named);
            chips.sort_by_key(|(range, _)| range.start);
        }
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
            titles: links
                .iter()
                .map(|(range, _)| {
                    let titled = rich.titles.iter().find(|(titled, _)| titled == range);
                    titled.map(|(_, title)| title.clone())
                })
                .collect(),
            on_link: style.on_link.clone(),
            link_title: style.link_title.clone(),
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
}

/// Each run's look: its marks, and the selection's ground over the part selected.
pub(super) fn highlights(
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
pub(super) fn chips_in(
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
                    '/' => {
                        bare_mention
                            && (mention_before_slash(before)
                                || before.strip_suffix('/').is_some_and(|head| {
                                    let head = head.trim_end_matches(|c: char| {
                                        matches!(c, ')' | ']' | '}' | '"' | '\'' | '_' | '*')
                                    });
                                    chips.iter().any(|other| {
                                        other.written.starts_with('@')
                                            && head.ends_with(other.written.as_ref())
                                    })
                                }))
                    }
                    '_' | '-' => before
                        .get(..before.len() - letter.len_utf8())
                        .and_then(|head| head.chars().next_back())
                        .is_none_or(|prev| !prev.is_alphanumeric()),
                    letter => !letter.is_alphanumeric(),
                })
                && after.chars().next().is_none_or(|letter| match letter {
                    '/' => bare_mention && after.get(1..).is_some_and(|rest| rest.starts_with('@')),
                    '_' | '-' | '.' => after
                        .get(letter.len_utf8()..)
                        .and_then(|tail| tail.chars().next())
                        .is_none_or(|next| !next.is_alphanumeric()),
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

pub(super) fn overlap(a: &Range<usize>, b: &Range<usize>) -> bool {
    a.start < b.end && b.start < a.end
}

struct ClickableLinks {
    id: ElementId,
    ranges: Vec<Range<usize>>,
    hrefs: Rc<[SharedString]>,
    titles: Vec<Option<SharedString>>,
    on_link: Option<OnLink>,
    link_title: Option<LinkTitle>,
}

fn wrap_links(text: StyledText, links: Option<ClickableLinks>) -> AnyElement {
    match links {
        None => text.into_any_element(),
        Some(links) => {
            let (hrefs, on_link) = (links.hrefs, links.on_link);
            let mut text = InteractiveText::new(links.id, text);
            let titled = links.titles.iter().any(Option::is_some);
            if let (Some(link_title), true) = (links.link_title, titled) {
                let (ranges, titles) = (links.ranges.clone(), links.titles);
                text = text.tooltip(move |at, window, cx| {
                    let link = ranges.iter().position(|range| range.contains(&at))?;
                    Some(link_title(titles.get(link)?.clone()?, window, cx))
                });
            }
            text.on_click(links.ranges, move |ix, window, cx| {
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
pub(super) fn literal_ranges(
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
pub(super) fn trailing_aside(rich: &Rich) -> Option<Range<usize>> {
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

pub(super) fn build_runs(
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
pub(super) fn hide_chip_words(looks: Looks, chips: &[(Range<usize>, Chip)]) -> Looks {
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

pub(super) fn highlight(marks: Marks, style: &Style) -> HighlightStyle {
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
