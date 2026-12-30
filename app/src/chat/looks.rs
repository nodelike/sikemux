//! How a chat's rows look: its markdown styles at the chat's text size, and the theme's tints.

use std::collections::{HashMap, HashSet, VecDeque};

use super::*;

const MAX_CHAT_PICTURES: usize = 64;

#[derive(Default)]
pub(super) struct PictureCache {
    entries: HashMap<SharedString, Option<Picture>>,
    order: VecDeque<SharedString>,
    loading: HashSet<SharedString>,
}

impl PictureCache {
    pub(super) fn get(&mut self, id: &SharedString) -> Option<Option<Picture>> {
        let value = self.entries.get(id)?.clone();
        self.order.retain(|kept| kept != id);
        self.order.push_back(id.clone());
        Some(value)
    }

    pub(super) fn start_loading(&mut self, id: SharedString) -> bool {
        self.loading.insert(id)
    }

    pub(super) fn insert(&mut self, id: SharedString, value: Option<Picture>) {
        self.loading.remove(&id);
        self.order.retain(|kept| kept != &id);
        while self.entries.len() >= MAX_CHAT_PICTURES {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            self.entries.remove(&oldest);
        }
        self.order.push_back(id.clone());
        self.entries.insert(id, value);
    }

    pub(super) fn retain_rows(&mut self, held: &HashSet<&str>) {
        let keep = |id: &SharedString| id.split(':').next().is_some_and(|row| held.contains(row));
        self.entries.retain(|id, _| keep(id));
        self.order.retain(|id| keep(id));
        self.loading.retain(|id| keep(id));
    }
}

/// How the chat's markdown looks: an answer, a thought, and what the person wrote.
pub(super) struct Looks {
    /// The prose of replies, of thoughts and of the person's messages, at the size they
    /// were designed, and at the chat's text size.
    pub(super) designed: Styles,
    pub(super) styles: RefCell<Styles>,
    pub(super) scale: Rc<Cell<f32>>,
    pub(super) line: Hsla,
    pub(super) bubble: Hsla,
    /// The fill of the person's bubble, and its outline once it is see-through.
    pub(super) bubble_fill: Hsla,
    pub(super) bubble_outline: Option<Hsla>,
    /// The border of the box a sent message is edited in.
    pub(super) edit_border: Hsla,
    pub(super) quiet: Hsla,
    pub(super) faint: Hsla,
    pub(super) ink: Hsla,
    pub(super) hover: Hsla,
    pub(super) rule: Hsla,
    pub(super) accent: Hsla,
    pub(super) provider: String,
    pub(super) reader: Entity<Reading>,
    /// Whether a turn is running, as the reader holds it.
    pub(super) running: Rc<Cell<bool>>,
    pub(super) tints: Tints,
    pub(super) bench: WeakEntity<Workbench>,
    pub(super) agent: String,
    /// The pictures in the chat's replies, decoded once off the UI thread, bounded by LRU.
    pub(super) pictures: Rc<RefCell<PictureCache>>,
    /// What the chat's host holds of the names its messages write.
    pub(super) files: Rc<RefCell<files::Files>>,
}

#[derive(Clone)]
pub(super) struct Styles {
    pub(super) text: Rc<Style>,
    pub(super) thought: Rc<Style>,
    pub(super) user: Rc<Style>,
}

impl Looks {
    /// The agent's mark as the rail draws it, its face when it wears one, else its CLI's.
    pub(super) fn mark_of(&self, agent: &str, cli: &str, size: f32, cx: &App) -> AnyElement {
        match self.bench.upgrade() {
            Some(bench) => bench.read(cx).agent_mark(agent, cli, size, cx),
            None => ui::mark(cli, size, cx),
        }
    }

    /// Sets the prose to `scale` times its designed size, and answers the replies' style.
    pub(super) fn rescale(&self, scale: f32) -> Rc<Style> {
        let scaled = |style: &Rc<Style>| Rc::new(style.scaled(scale));
        let styles = Styles {
            text: scaled(&self.designed.text),
            thought: scaled(&self.designed.thought),
            user: scaled(&self.designed.user),
        };
        let text = styles.text.clone();
        *self.styles.borrow_mut() = styles;
        self.scale.set(scale);
        text
    }
}

/// The colours a run of tool calls is drawn in, mixed once.
pub(super) struct Tints {
    pub(super) looked: Hsla,
    pub(super) changed: Hsla,
    pub(super) deleted: Hsla,
    pub(super) ran: Hsla,
    pub(super) called: Hsla,
    pub(super) failed: Hsla,
    pub(super) added: Hsla,
    pub(super) deleted_line: Hsla,
    pub(super) added_ground: Hsla,
    pub(super) deleted_ground: Hsla,
    pub(super) added_mark: Hsla,
    pub(super) deleted_mark: Hsla,
    /// The ground and border under a diff or what a command printed, and the printed text.
    pub(super) sunken: Hsla,
    pub(super) well_border: Hsla,
    pub(super) printed: Hsla,
    /// A diff's changed text and line numbers, and the numbers of the lines around them.
    pub(super) added_ink: Hsla,
    pub(super) deleted_ink: Hsla,
    pub(super) added_number: Hsla,
    pub(super) deleted_number: Hsla,
    pub(super) gutter: Hsla,
    /// A failed command's exit code, and the ground under it.
    pub(super) failed_ink: Hsla,
    pub(super) failed_ground: Hsla,
}

impl Tints {
    pub(super) fn new(t: &Tokens) -> Tints {
        let dim = t.text_tertiary;
        Tints {
            looked: theme::mix(t.git_renamed, dim, 0.76),
            changed: theme::mix(t.git_modified, dim, 0.76),
            deleted: theme::mix(t.git_deleted, dim, 0.76),
            ran: theme::mix(t.cmd, dim, 0.7),
            called: theme::mix(t.live, dim, 0.66),
            failed: t.danger,
            added: t.git_added,
            deleted_line: t.git_deleted,
            added_ground: Hsla {
                a: 0.09,
                ..t.git_added
            },
            deleted_ground: Hsla {
                a: 0.09,
                ..t.git_deleted
            },
            added_mark: Hsla {
                a: 0.26,
                ..t.git_added
            },
            deleted_mark: Hsla {
                a: 0.26,
                ..t.git_deleted
            },
            sunken: t.surface_sunken,
            well_border: t.border,
            printed: t.text_secondary,
            added_ink: theme::mix(t.git_added, t.text_primary, 0.22),
            deleted_ink: theme::mix(t.git_deleted, t.text_primary, 0.25),
            added_number: theme::mix(t.git_added, t.surface_sunken, 0.38),
            deleted_number: theme::mix(t.git_deleted, t.surface_sunken, 0.38),
            gutter: theme::mix(t.text_disabled, t.surface_sunken, 0.5),
            failed_ink: theme::mix(t.danger, t.text_primary, 0.7),
            failed_ground: Hsla {
                a: 0.12,
                ..t.danger
            },
        }
    }
}

/// Colours a code block once syntax.rs has worked it out: the first draw asks for it,
/// and the chat redraws when it arrives.
pub(super) fn code_colours(reader: Entity<Reading>) -> CodeColours {
    let reader = reader.downgrade();
    let coloured: syntax::BlockColoured = Rc::new(move |cx| {
        let _ = reader.update(cx, |_, cx| cx.notify());
    });
    Rc::new(move |lang, code, cx| syntax::block_runs(&lang?.to_lowercase(), code, &coloured, cx))
}

impl Looks {
    /// What reaching for a file the chat names does, once its host says the file is there.
    pub(super) fn file_pressed(&self) -> files::FilePressed {
        let (bench, agent, files) = (self.bench.clone(), self.agent.clone(), self.files.clone());
        Rc::new(move |name, press, window, cx| {
            if let Some(kind) = files::Files::kind_of(&files, name, cx) {
                files::pressed(&agent, &files, &bench, (name, kind, press), window, cx)
            }
        })
    }

    pub(super) fn new(
        t: &Tokens,
        provider: &str,
        (reader, running): (Entity<Reading>, Rc<Cell<bool>>),
        (bench, asks): (WeakEntity<Workbench>, crate::core::Asks),
        agent: String,
        files: Rc<RefCell<files::Files>>,
    ) -> Looks {
        let scale = Rc::new(Cell::new(1.));
        let mono = theme::mono();
        let text = Style {
            font: theme::ui_font(),
            mono,
            ink: t.text_primary,
            ink_dim: t.text_tertiary,
            ink_faint: t.text_disabled,
            accent: t.accent,
            line: Hsla { a: 0.8, ..t.line },
            line_soft: t.line_soft,
            selection: Hsla { a: 0.3, ..t.accent },
            mark_ground: Hsla { a: 0.1, ..t.accent },
            code_ink: t.accent,
            link: theme::mix(t.accent, t.text_primary, 0.5),
            link_underline: Some(Hsla {
                a: 0.4,
                ..theme::mix(t.accent, t.text_primary, 0.5)
            }),
            found: Hsla {
                a: 0.28,
                ..t.accent
            },
            found_current: t.accent,
            table_head: t.surface_hover,
            table_ground: crate::see_through::table_ground(t),
            card: crate::reading::code_card(t),
            code: Some(code_colours(reader.clone())),
            fences: Some(schema::fences(
                bench.clone(),
                agent.clone(),
                asks.clone(),
                running.clone(),
                scale.clone(),
            )),
            on_link: Some(Rc::new({
                let (bench, agent) = (bench.clone(), agent.clone());
                move |href: &str, window: &mut Window, cx: &mut App| {
                    link::open(href, &agent, &bench, window, cx)
                }
            })),
            file_of: Some(Rc::new({
                let files = files.clone();
                move |name: &str, cx: &mut App| files::Files::kind_of(&files, name, cx)
            })),
            file_icon: Some(Rc::new(
                |name: &str, kind, size, _: &mut Window, cx: &mut App| {
                    let (icon, glyph) = match kind {
                        gpui_transcript::FileKind::Folder => (None, crate::icons::Icon::Folder),
                        gpui_transcript::FileKind::File => {
                            (crate::file_icons::icon(name, cx), crate::icons::Icon::File)
                        }
                    };
                    Some(match icon {
                        Some(icon) => gpui_kit::img(icon).size(size).into_any_element(),
                        None => crate::ui::icon(glyph, f32::from(size))
                            .text_color(Tokens::get(cx).text_tertiary)
                            .into_any_element(),
                    })
                },
            )),
            file_chip: Some(Rc::new({
                let (bench, agent, files) = (bench.clone(), agent.clone(), files.clone());
                move |name: &str, kind, size, cx: &mut App| {
                    let (bench, agent, files) = (bench.clone(), agent.clone(), files.clone());
                    let pressed: gpui_transcript::OnFile =
                        Rc::new(move |name, kind, press, window, cx| {
                            files::pressed(&agent, &files, &bench, (name, kind, press), window, cx)
                        });
                    Some(super::path_chip::chip(name, kind, size, pressed, cx))
                }
            })),
            link_title: Some(Rc::new(|title, window, cx| {
                crate::ui::tooltip(title)(window, cx)
            })),
            link_icon: Some(Rc::new(|href: &str, size, cx: &mut App| {
                let mark = link::service_mark(href)?;
                Some(crate::ui::picture(
                    mark,
                    f32::from(size),
                    Tokens::get(cx).text_primary,
                ))
            })),
            on_file: Some(Rc::new({
                let (bench, agent, files) = (bench.clone(), agent.clone(), files.clone());
                move |name: &str, kind, press, window: &mut Window, cx: &mut App| {
                    files::pressed(&agent, &files, &bench, (name, kind, press), window, cx)
                }
            })),
            image: Some(Rc::new({
                let (bench, dark, files, asks) =
                    (bench.clone(), t.dark, files.clone(), asks.clone());
                move |pic: &gpui_transcript::Picture, _: &str, _: &mut Window, cx: &mut App| {
                    content::image(pic.themed(dark), &files, &bench, &asks, None, cx)
                }
            })),
            picture_size: Some(Rc::new({
                let (dark, files) = (t.dark, files.clone());
                move |pic: &gpui_transcript::Picture, cx: &mut App| {
                    content::natural(pic.themed(dark), &files, &asks, cx)
                }
            })),
            ..Style::default()
        };
        let thought = Style {
            text_size: px(13.5),
            ink: t.text_secondary,
            ..text.clone()
        };
        let thin = crate::see_through::chat_boxes_thin(t);
        let user = Style {
            text_size: px(crate::theme::TEXT_MD),
            fences: text.fences.clone().map(terminal_card::quoted),
            ink_dim: if thin { t.text_secondary } else { text.ink_dim },
            ink_faint: if thin {
                t.text_tertiary
            } else {
                text.ink_faint
            },
            ..text.clone()
        };
        let text = Style {
            text_size: px(14.5),
            line_height: 1.7,
            gap: px(12.),
            editorial: true,
            ..text
        };
        let designed = Styles {
            text: Rc::new(text),
            thought: Rc::new(thought),
            user: Rc::new(user),
        };
        let line = Hsla { a: 0.8, ..t.line };
        let bubble = Hsla {
            a: t.surface_composer.a,
            ..theme::over(
                Hsla {
                    a: 0.1,
                    ..theme::mix(t.accent, t.text_primary, 0.25)
                },
                t.surface,
            )
        };
        Looks {
            styles: RefCell::new(designed.clone()),
            designed,
            scale,
            line,
            bubble,
            bubble_fill: crate::see_through::chat_box(bubble, t),
            bubble_outline: thin.then(|| crate::see_through::chat_box_outline(t)),
            edit_border: crate::see_through::chat_box_border(line, t),
            quiet: t.text_tertiary,
            faint: t.text_disabled,
            ink: t.text_primary,
            hover: t.surface_hover,
            rule: Hsla {
                a: 0.14,
                ..t.text_primary
            },
            accent: t.accent,
            provider: provider.to_owned(),
            reader,
            running,
            tints: Tints::new(t),
            bench,
            agent,
            pictures: Rc::default(),
            files,
        }
    }
}
