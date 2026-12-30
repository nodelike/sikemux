//! How the app looks: its theme, what shows behind the panes, the agents' faces, the size of its
//! text, and what makes it easier to read and follow.

use sikemux_calls::call;
use sikemux_calls::faces::FaceStyleChange;
use sikemux_view::prefs::PreferenceChange;
use std::sync::Arc;

use gpui_kit::component::color_picker::{ColorPicker, ColorPickerEvent, ColorPickerState};
use gpui_kit::component::searchable_list::{SearchableGroup, SearchableListItem, SearchableVec};
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::component::IndexPath;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, App, AppContext, Context, Entity, Image, IntoElement, ParentElement,
    SharedString, Styled, Subscription, WeakEntity, Window,
};
use sikemux_view::backdrop::BackdropKind;
use sikemux_view::device::FaceStyle;
use sikemux_view::prefs::{
    ChatDetail, ChatWidth, Contrast, Motion, PaneBackdrop, PaneColours, PaneCoverage, PanePattern,
    Preferences, RailDensity, ScreenReader,
};
use sikemux_view::theme::{ThemeSource, ThemeSummary};

use super::theme_file::{self, Picture};
use crate::core::Target;
use crate::icons::Icon;
use crate::reads::Read;
use crate::settings::index::Page::Appearance;
use crate::settings::index::{row, section, within, Entry, Sub};
use crate::settings::rows;
use crate::theme::{self, Tokens, SPACE_1, SPACE_1H, SPACE_2, SPACE_3, SPACE_4, TEXT_2XS};
use crate::ui;
use crate::workbench::Workbench;

/// What a search finds on this page.
pub(in crate::settings) const ENTRIES: &[Entry] = &[
    section(
        Appearance,
        "Theme",
        "colours colors palette dark light custom ghostty omarchy search list all themes delete theme remove imported",
    ),
    row(
        Appearance,
        "Theme",
        "Theme file",
        "import export theme editor ghostty json file load save share add own make edit copy customize fork wallpaper",
    ),
    section(
        Appearance,
        "Backdrop",
        "dither dithering shader grain noise background effect texture gradient stars grid picture none",
    ),
    row(
        Appearance,
        "Backdrop",
        "Backdrop strength",
        "dither grain picture opacity intensity strength texture image pane",
    ),
    row(
        Appearance,
        "Backdrop",
        "See-through chat boxes",
        "chat boxes see-through opacity transparency translucent bubbles messages message box composer notices solid",
    ),
    row(
        Appearance,
        "Backdrop",
        "See-through window",
        "window see-through opacity transparency translucent",
    ),
    row(
        Appearance,
        "Backdrop",
        "Blur behind the window",
        "blur behind background vibrancy frosted glass",
    ),
    within(
        Sub::Picture,
        section(
            Appearance,
            "Picture",
            "backdrop picture pane image wallpaper photo",
        ),
    ),
    within(
        Sub::Picture,
        row(
            Appearance,
            "Picture",
            "Backdrop picture",
            "pane image wallpaper photo background dithered custom change remove choose",
        ),
    ),
    within(
        Sub::Picture,
        row(
            Appearance,
            "Picture",
            "Covers",
            "top whole pane band full coverage",
        ),
    ),
    within(
        Sub::Picture,
        row(
            Appearance,
            "Picture",
            "Make a theme from this picture",
            "pane image theme from picture colours",
        ),
    ),
    within(
        Sub::Picture,
        row(
            Appearance,
            "Picture",
            "Follow Omarchy background",
            "omarchy linux follow background",
        ),
    ),
    within(
        Sub::Picture,
        section(Appearance, "Dots", "picture tuning dither inks pattern dot"),
    ),
    within(
        Sub::Picture,
        row(
            Appearance,
            "Dots",
            "Colours",
            "picture tuning dither inks palette theme accent custom",
        ),
    ),
    within(
        Sub::Picture,
        row(
            Appearance,
            "Dots",
            "Custom colours",
            "inks dither palette custom gradient map",
        ),
    ),
    within(
        Sub::Picture,
        row(
            Appearance,
            "Dots",
            "Pattern",
            "picture tuning dither bayer ordered noise grid matrix",
        ),
    ),
    within(
        Sub::Picture,
        row(
            Appearance,
            "Dots",
            "Dot size",
            "picture tuning dither dot pixel scale cell",
        ),
    ),
    within(
        Sub::Picture,
        section(Appearance, "Light", "picture tuning contrast brightness glow"),
    ),
    within(
        Sub::Picture,
        row(
            Appearance,
            "Light",
            "Contrast",
            "picture contrast tuning dither tone levels",
        ),
    ),
    within(
        Sub::Picture,
        row(
            Appearance,
            "Light",
            "Brightness",
            "picture tuning dither tone exposure midtones",
        ),
    ),
    within(
        Sub::Picture,
        row(
            Appearance,
            "Light",
            "Glow",
            "picture tuning dither bloom halation light",
        ),
    ),
    within(
        Sub::Picture,
        row(
            Appearance,
            "Light",
            "Glow size",
            "picture tuning dither bloom radius spread",
        ),
    ),
    section(
        Appearance,
        "Agent faces",
        "buddies agent icon character avatar mascot",
    ),
    row(
        Appearance,
        "Agent faces",
        "Show faces",
        "logo faces buddies agent icon character avatar mascot harness",
    ),
    row(
        Appearance,
        "Agent faces",
        "Face pack",
        "buddies glow googly soot peekers cyclops matrix screen pals japan chibi personas every pack default faces style",
    ),
    row(
        Appearance,
        "Agent faces",
        "Face shape",
        "mix shape mixed buddies agent icon character avatar",
    ),
    row(
        Appearance,
        "Agent faces",
        "Animate faces",
        "buddies motion blink animation",
    ),
    section(Appearance, "Text and layout", ""),
    row(
        Appearance,
        "Text and layout",
        "Text size",
        "font zoom scale larger smaller accessibility",
    ),
    row(
        Appearance,
        "Text and layout",
        "Chat width",
        "column comfortable wide full screen messages reading measure line length",
    ),
    row(
        Appearance,
        "Text and layout",
        "Chat detail",
        "quiet compact full thinking tools system messages fold transcript verbosity",
    ),
    row(
        Appearance,
        "Text and layout",
        "Agent list",
        "rail density compact comfortable regular sidebar",
    ),
    row(
        Appearance,
        "Text and layout",
        "Tabs in the top bar",
        "tab strip chats terminals files open across show hide",
    ),
    section(Appearance, "Accessibility", ""),
    row(
        Appearance,
        "Accessibility",
        "More contrast",
        "contrast increase greys borders more readable",
    ),
    row(
        Appearance,
        "Accessibility",
        "Motion",
        "reduce motion animation still",
    ),
    row(
        Appearance,
        "Accessibility",
        "VoiceOver reads",
        "screen reader voiceover announce read aloud blind a11y",
    ),
    section(
        Appearance,
        "Reset appearance",
        "reset all defaults default restore",
    ),
];

/// What the backdrop dropdown offers, in its order.
const BACKDROPS: [(PaneBackdrop, &str); 6] = [
    (PaneBackdrop::Theme, n!("The theme's")),
    (PaneBackdrop::Gradient, n!("Gradient")),
    (PaneBackdrop::Stars, n!("Stars")),
    (PaneBackdrop::Grid, n!("Grid")),
    (PaneBackdrop::Picture, n!("Picture")),
    (PaneBackdrop::None, n!("None")),
];

/// What the Backdrop section says is worn: the theme's own kind by the theme's name, or the choice.
fn backdrop_about(choice: PaneBackdrop, theme: &str, kind: BackdropKind) -> SharedString {
    let kind = match kind {
        BackdropKind::Grain => t!("grain"),
        BackdropKind::Gradient => t!("gradient"),
        BackdropKind::Stars => t!("stars"),
        BackdropKind::Grid => t!("grid"),
    };
    match choice {
        PaneBackdrop::Theme => {
            return t!("{theme}'s own {kind}.", theme = theme, kind = kind).into()
        }
        PaneBackdrop::Grain => t!("The grain, as every theme draws it unless it names another."),
        PaneBackdrop::Gradient => t!("Soft washes of the theme's colours."),
        PaneBackdrop::Stars => t!("A field of stars."),
        PaneBackdrop::Grid => t!("Even dots."),
        PaneBackdrop::Picture => t!("Your own picture, drawn in dots."),
        PaneBackdrop::None => t!("Nothing behind the panes."),
    }
    .into()
}

/// What VoiceOver reads, in the dropdown's order.
const READINGS: [ScreenReader; 3] = [
    ScreenReader::Status,
    ScreenReader::Messages,
    ScreenReader::Everything,
];

/// The worn theme's ground with three of its colours on it.
fn theme_chip(summary: &ThemeSummary) -> AnyElement {
    let dots = (summary.swatches.iter().take(3))
        .map(|swatch| div().size(px(6.)).rounded_full().bg(theme::color(swatch)));
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(2.))
        .h(px(14.))
        .px(px(3.))
        .rounded(px(4.))
        .border(crate::theme::border())
        .border_color(theme::color(&summary.line))
        .bg(theme::color(&summary.bg))
        .children(dots)
        .into_any_element()
}

/// One theme in the theme dropdown; one of the person's own can be deleted from its row.
#[derive(Clone)]
struct ThemeItem {
    summary: ThemeSummary,
    title: SharedString,
    bench: WeakEntity<Workbench>,
}

impl SearchableListItem for ThemeItem {
    type Value = String;

    fn title(&self) -> SharedString {
        self.title.clone()
    }

    fn display_title(&self) -> Option<AnyElement> {
        Some(
            div()
                .min_w_0()
                .flex()
                .items_center()
                .gap(SPACE_2)
                .child(theme_chip(&self.summary))
                .child(div().min_w_0().truncate().child(self.title.clone()))
                .into_any_element(),
        )
    }

    fn render(&self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = Tokens::get(cx);
        let delete = (self.summary.source == ThemeSource::Custom).then(|| {
            let (bench, id, name) = (
                self.bench.clone(),
                self.summary.id.clone(),
                self.summary.name.clone(),
            );
            ui::IconButton::new(
                SharedString::from(format!("theme-delete-{}", self.summary.id)),
                Icon::Trash,
                t!("Delete theme"),
            )
            .small()
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                let (id, name) = (id.clone(), name.clone());
                let _ = bench.update(cx, |bench, cx| theme_file::delete(bench, id, name, cx));
            })
        });
        div()
            .w_full()
            .min_w_0()
            .flex()
            .items_center()
            .gap(SPACE_2)
            .child(theme_chip(&self.summary))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(self.title.clone()),
            )
            .when(!self.summary.dark, |line| {
                line.child(
                    div()
                        .flex_none()
                        .px(SPACE_1)
                        .rounded(px(4.))
                        .border(crate::theme::border())
                        .border_color(t.border)
                        .text_size(crate::theme::ui_text(TEXT_2XS))
                        .text_color(t.text_tertiary)
                        .child(t!("Light")),
                )
            })
            .children(delete)
    }

    fn value(&self) -> &String {
        &self.summary.id
    }

    fn matches(&self, query: &str) -> bool {
        let query = query.to_lowercase();
        let tone = if self.summary.dark { "dark" } else { "light" };
        self.title.to_lowercase().contains(&query) || tone.contains(&query)
    }
}

type ThemeList = SearchableVec<SearchableGroup<ThemeItem>>;

/// The themes in their groups, and where the worn one sits among them.
fn theme_groups(
    themes: &[ThemeSummary],
    worn: &str,
    bench: &WeakEntity<Workbench>,
) -> (ThemeList, Option<IndexPath>) {
    let groups = [
        (t!("Imported"), &[ThemeSource::Custom][..]),
        (t!("Sikemux"), &[ThemeSource::Sikemux][..]),
        (
            t!("More"),
            &[ThemeSource::Omarchy, ThemeSource::Ghostty][..],
        ),
    ];
    let mut chosen = None;
    let groups: Vec<SearchableGroup<ThemeItem>> = groups
        .into_iter()
        .map(|(title, sources)| {
            let items: Vec<ThemeItem> = (themes.iter())
                .filter(|summary| sources.contains(&summary.source))
                .map(|summary| ThemeItem {
                    summary: summary.clone(),
                    title: summary.name.clone().into(),
                    bench: bench.clone(),
                })
                .collect();
            SearchableGroup::new(title).items(items)
        })
        .filter(|group| !group.items.is_empty())
        .collect();
    for (section, group) in groups.iter().enumerate() {
        if let Some(row) = group.items.iter().position(|item| item.summary.id == worn) {
            chosen = Some(IndexPath::new(row).section(section));
        }
    }
    (SearchableVec::new(groups), chosen)
}

/// A face pack or shape in its dropdown, drawn with a few of its faces.
#[derive(Clone)]
struct FaceItem {
    value: String,
    title: SharedString,
    faces: Vec<Arc<Image>>,
}

impl FaceItem {
    fn new(
        value: String,
        title: impl Into<SharedString>,
        faces: &[(usize, usize)],
        cx: &App,
    ) -> Self {
        let packs = crate::faces::packs();
        let faces = (faces.iter().enumerate())
            .filter_map(|(at, &(pack, shape))| {
                let pack = packs.get(pack)?;
                crate::faces::resting(pack, pack.shapes.get(shape)?, at as u32 * 2, cx)
            })
            .collect();
        Self {
            value,
            title: title.into(),
            faces,
        }
    }

    fn drawn(&self) -> gpui_kit::Div {
        div()
            .min_w_0()
            .flex()
            .items_center()
            .gap(SPACE_2)
            .when(!self.faces.is_empty(), |line| {
                line.child(
                    div().flex_none().flex().items_center().children(
                        self.faces
                            .iter()
                            .map(|face| gpui_kit::img(face.clone()).size(px(16.))),
                    ),
                )
            })
            .child(div().min_w_0().truncate().child(self.title.clone()))
    }
}

impl SearchableListItem for FaceItem {
    type Value = String;

    fn title(&self) -> SharedString {
        self.title.clone()
    }

    fn display_title(&self) -> Option<AnyElement> {
        Some(self.drawn().into_any_element())
    }

    fn render(&self, _: &mut Window, _: &mut App) -> impl IntoElement {
        self.drawn()
    }

    fn value(&self) -> &String {
        &self.value
    }
}

/// Every pack with three of its shapes, then every pack at once.
fn pack_items(cx: &App) -> Vec<FaceItem> {
    let packs = crate::faces::packs();
    let mut items: Vec<FaceItem> = (packs.iter().enumerate())
        .map(|(at, pack)| {
            let step = (pack.shapes.len() / 3).max(1);
            let faces: Vec<(usize, usize)> = (0..3.min(pack.shapes.len()))
                .map(|place| (at, (place * step) % pack.shapes.len()))
                .collect();
            FaceItem::new(pack.id.clone(), pack.name.clone(), &faces, cx)
        })
        .collect();
    let mixed: Vec<(usize, usize)> = [1, 7, 8]
        .into_iter()
        .filter(|at| packs.get(*at).is_some_and(|pack| !pack.shapes.is_empty()))
        .map(|at| (at, 0))
        .collect();
    items.push(FaceItem::new("all".into(), t!("Every pack"), &mixed, cx));
    items
}

/// Mix, then each shape of the chosen pack; only Mix while every pack is worn.
fn shape_items(pack: &str, cx: &App) -> Vec<FaceItem> {
    let packs = crate::faces::packs();
    let chosen = packs
        .iter()
        .enumerate()
        .find(|(_, offered)| offered.id == pack);
    let mix: Vec<(usize, usize)> = chosen
        .map(|(at, offered)| {
            (0..3.min(offered.shapes.len()))
                .map(|shape| (at, shape))
                .collect()
        })
        .unwrap_or_default();
    let mut items = vec![FaceItem::new("mixed".into(), t!("Mix"), &mix, cx)];
    if let Some((at, offered)) = chosen {
        items.extend(offered.shapes.iter().enumerate().map(|(shape, offered)| {
            FaceItem::new(offered.id.clone(), offered.name.clone(), &[(at, shape)], cx)
        }));
    }
    items
}

/// What the dropdowns were made from, so they are made again once any of it changes.
#[derive(PartialEq)]
struct Made {
    themes: Vec<(String, String)>,
    worn: String,
    backdrop: PaneBackdrop,
    reading: ScreenReader,
    pack: String,
    shape: String,
}

impl Made {
    fn of(bench: &Workbench) -> Self {
        let preferences = bench.preferences();
        let style = face_style(bench);
        Self {
            themes: (bench.reads.themes.iter())
                .map(|summary| (summary.id.clone(), summary.name.clone()))
                .collect(),
            worn: preferences.theme_id.clone(),
            backdrop: preferences.pane_backdrop,
            reading: preferences.screen_reader,
            pack: style.pack,
            shape: style.shape,
        }
    }

    fn matches(&self, bench: &Workbench) -> bool {
        let preferences = bench.preferences();
        let style = face_style(bench);
        let themes = &bench.reads.themes;
        self.worn == preferences.theme_id
            && self.backdrop == preferences.pane_backdrop
            && self.reading == preferences.screen_reader
            && self.pack == style.pack
            && self.shape == style.shape
            && self.themes.len() == themes.len()
            && (self.themes.iter().zip(themes))
                .all(|((id, name), summary)| *id == summary.id && *name == summary.name)
    }
}

fn face_style(bench: &Workbench) -> FaceStyle {
    bench
        .this_view()
        .map(|view| (*view.face_style).clone())
        .unwrap_or_default()
}

/// The dropdowns, made again whenever what they offer or show changes.
struct Choices {
    made: Made,
    theme: Entity<SelectState<ThemeList>>,
    backdrop: rows::Choice,
    reading: rows::Choice,
    pack: Entity<SelectState<Vec<FaceItem>>>,
    shape: Entity<SelectState<Vec<FaceItem>>>,
    _picked: Vec<Subscription>,
}

impl Choices {
    fn new(bench: &Workbench, window: &mut Window, cx: &mut Context<Workbench>) -> Self {
        let made = Made::of(bench);
        let (themes, worn) = theme_groups(&bench.reads.themes, &made.worn, &cx.weak_entity());
        let theme = cx.new(|cx| SelectState::new(themes, worn, window, cx).searchable(true));
        let worn_picked = cx.subscribe(&theme, |bench, _, event: &SelectEvent<ThemeList>, _| {
            if let SelectEvent::Confirm(Some(id)) = event {
                crate::settings::set(bench, PreferenceChange::ThemeId(id.clone()));
            }
        });
        let backdrop = rows::Choice::new(
            BACKDROPS
                .iter()
                .map(|(_, label)| crate::i18n::tr(label))
                .collect(),
            (BACKDROPS.iter())
                .position(|(backdrop, _)| *backdrop == made.backdrop)
                .unwrap_or(0),
            |bench, at, _| {
                if let Some(&(backdrop, _)) = BACKDROPS.get(at) {
                    crate::settings::set(bench, PreferenceChange::PaneBackdrop(backdrop));
                }
            },
            window,
            cx,
        );
        let reading = rows::Choice::new(
            vec![
                t!("Status only"),
                t!("Status and messages"),
                t!("Everything"),
            ],
            (READINGS.iter())
                .position(|reading| *reading == made.reading)
                .unwrap_or(0),
            |bench, at, _| {
                if let Some(&reading) = READINGS.get(at) {
                    crate::settings::set(bench, PreferenceChange::ScreenReader(reading));
                }
            },
            window,
            cx,
        );
        let (pack, pack_picked) = face_select(
            pack_items(cx),
            &made.pack,
            |pack| FaceStyleChange {
                pack: Some(pack),
                shape: Some("mixed".into()),
                ..FaceStyleChange::default()
            },
            window,
            cx,
        );
        let (shape, shape_picked) = face_select(
            shape_items(&made.pack, cx),
            &made.shape,
            |shape| FaceStyleChange {
                shape: Some(shape),
                ..FaceStyleChange::default()
            },
            window,
            cx,
        );
        Self {
            made,
            theme,
            backdrop,
            reading,
            pack,
            shape,
            _picked: vec![worn_picked, pack_picked, shape_picked],
        }
    }
}

/// A dropdown of faces whose pick is handed to `change`.
fn face_select(
    items: Vec<FaceItem>,
    chosen: &str,
    change: fn(String) -> FaceStyleChange,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> (Entity<SelectState<Vec<FaceItem>>>, Subscription) {
    let at = items.iter().position(|item| item.value == chosen);
    let state = cx.new(|cx| SelectState::new(items, at.map(IndexPath::new), window, cx));
    let picked = cx.subscribe(
        &state,
        move |bench, _, event: &SelectEvent<Vec<FaceItem>>, _| {
            if let SelectEvent::Confirm(Some(value)) = event {
                Target::here(&bench.asks).call_typed::<call::SetFaceStyle>(change(value.clone()));
            }
        },
    );
    (state, picked)
}

/// What the page keeps: its dropdowns, the sliders and inks, each setting its preference as it
/// moves, and whether a picture is being read into a theme.
pub struct Fields {
    choices: Choices,
    strength: Entity<SliderState>,
    dot_size: Entity<SliderState>,
    contrast: Entity<SliderState>,
    brightness: Entity<SliderState>,
    glow: Entity<SliderState>,
    glow_size: Entity<SliderState>,
    inks: Vec<Entity<ColorPickerState>>,
    chat_boxes: Entity<SliderState>,
    opacity: Entity<SliderState>,
    blur: Entity<SliderState>,
    reading: bool,
    _watching: Vec<Subscription>,
}

/// A slider's value, rounded as the settings keep it.
fn hundredths(value: f32) -> f64 {
    (value as f64 * 100.).round() / 100.
}

fn slider(
    change: fn(f32) -> PreferenceChange,
    range: (f32, f32, f32),
    value: f32,
    cx: &mut Context<Workbench>,
) -> (Entity<SliderState>, Subscription) {
    let (min, max, step) = range;
    let state = cx.new(|_| {
        SliderState::new()
            .min(min)
            .max(max)
            .step(step)
            .default_value(value)
    });
    let moved = cx.subscribe(&state, move |bench, _, event: &SliderEvent, _| {
        let SliderEvent::Change(value) = event else {
            return;
        };
        crate::settings::set(bench, change(value.start()));
    });
    (state, moved)
}

pub(super) fn make(bench: &mut Workbench, window: &mut Window, cx: &mut Context<Workbench>) {
    Target::here(&bench.asks).watch_plain(Read::Themes);
    let preferences = bench.preferences();
    let (strength, moved_strength) = slider(
        |value| PreferenceChange::PaneStrength(hundredths(value)),
        (0., 2., 0.05),
        preferences.pane_strength as f32,
        cx,
    );
    let (dot_size, moved_dot_size) = slider(
        |value| PreferenceChange::PaneDotSize(hundredths(value)),
        (1., 6., 0.01),
        preferences.pane_dot_size as f32,
        cx,
    );
    let (contrast, moved_contrast) = slider(
        |value| PreferenceChange::PaneContrast(hundredths(value)),
        (-1., 1., 0.05),
        preferences.pane_contrast as f32,
        cx,
    );
    let (brightness, moved_brightness) = slider(
        |value| PreferenceChange::PaneBrightness(hundredths(value)),
        (-1., 1., 0.05),
        preferences.pane_brightness as f32,
        cx,
    );
    let (glow, moved_glow) = slider(
        |value| PreferenceChange::PaneGlow(hundredths(value)),
        (0., 1., 0.05),
        preferences.pane_glow as f32,
        cx,
    );
    let (glow_size, moved_glow_size) = slider(
        |value| PreferenceChange::PaneGlowSize(hundredths(value)),
        (0., 1., 0.05),
        preferences.pane_glow_size as f32,
        cx,
    );
    let mut watching = vec![
        moved_strength,
        moved_dot_size,
        moved_contrast,
        moved_brightness,
        moved_glow,
        moved_glow_size,
    ];
    let inks = preferences
        .pane_inks
        .iter()
        .enumerate()
        .map(|(at, ink)| {
            let picker =
                cx.new(|cx| ColorPickerState::new(window, cx).default_value(theme::color(ink)));
            watching.push(cx.subscribe_in(
                &picker,
                window,
                move |bench, _, event: &ColorPickerEvent, _, _| {
                    let ColorPickerEvent::Change(Some(color)) = event else {
                        return;
                    };
                    let mut inks = bench.preferences().pane_inks.clone();
                    if let Some(ink) = inks.get_mut(at) {
                        *ink = theme_file::hex(*color);
                    }
                    crate::settings::set(bench, PreferenceChange::PaneInks(inks));
                },
            ));
            picker
        })
        .collect();
    let (chat_boxes, moved_chat_boxes) = slider(
        |value| PreferenceChange::ChatBoxOpacity(hundredths(value)),
        (0.5, 1., 0.01),
        preferences.chat_box_opacity as f32,
        cx,
    );
    let (opacity, moved_opacity) = slider(
        |value| PreferenceChange::WindowOpacity(hundredths(value)),
        (0., 1., 0.01),
        preferences.window_opacity as f32,
        cx,
    );
    let (blur, moved_blur) = slider(
        |value| PreferenceChange::WindowBlur(value.round().into()),
        (0., 60., 1.),
        preferences.window_blur.min(60.) as f32,
        cx,
    );
    let fields = Fields {
        choices: Choices::new(bench, window, cx),
        strength,
        dot_size,
        contrast,
        brightness,
        glow,
        glow_size,
        inks,
        chat_boxes,
        opacity,
        blur,
        reading: false,
        _watching: {
            watching.extend([moved_chat_boxes, moved_opacity, moved_blur]);
            watching
        },
    };
    super::change_pages(bench, cx, |pages, _| pages.appearance = Some(fields));
}

pub(super) fn stale(fields: &Fields, bench: &Workbench) -> bool {
    !fields.choices.made.matches(bench)
}

pub(super) fn rebuild_choices(
    bench: &mut Workbench,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    let choices = Choices::new(bench, window, cx);
    super::change_pages(bench, cx, |pages, _| {
        if let Some(fields) = pages.appearance.as_mut() {
            fields.choices = choices;
        }
    });
}

/// Marks whether a picture is being read into a theme.
pub(super) fn reading(bench: &Workbench, reading: bool, cx: &mut App) {
    super::change_pages(bench, cx, |pages, _| {
        if let Some(fields) = pages.appearance.as_mut() {
            fields.reading = reading;
        }
    });
}

/// Puts the theme, backdrop, faces, text and motion back to their defaults, moving the sliders
/// and inks with them. Imported themes and the pane's picture are kept.
fn reset(bench: &mut Workbench, window: &mut Window, cx: &mut Context<Workbench>) {
    let defaults = Preferences::default();
    for change in [
        PreferenceChange::ThemeId(defaults.theme_id.clone()),
        PreferenceChange::PaneBackdrop(defaults.pane_backdrop),
        PreferenceChange::UiTextScale(defaults.ui_text_scale),
        PreferenceChange::ChatWidth(defaults.chat_width),
        PreferenceChange::ChatDetail(defaults.chat_detail),
        PreferenceChange::TopBarTabs(defaults.top_bar_tabs),
        PreferenceChange::Contrast(defaults.contrast),
        PreferenceChange::Motion(defaults.motion),
        PreferenceChange::PaneStrength(defaults.pane_strength),
        PreferenceChange::ChatBoxOpacity(defaults.chat_box_opacity),
        PreferenceChange::WindowOpacity(defaults.window_opacity),
        PreferenceChange::WindowBlur(defaults.window_blur),
        PreferenceChange::PaneColours(defaults.pane_colours),
        PreferenceChange::PaneInks(defaults.pane_inks.clone()),
        PreferenceChange::PanePattern(defaults.pane_pattern),
        PreferenceChange::PaneDotSize(defaults.pane_dot_size),
        PreferenceChange::PaneContrast(defaults.pane_contrast),
        PreferenceChange::PaneBrightness(defaults.pane_brightness),
        PreferenceChange::PaneGlow(defaults.pane_glow),
        PreferenceChange::PaneGlowSize(defaults.pane_glow_size),
        PreferenceChange::PaneCoverage(defaults.pane_coverage),
    ] {
        crate::settings::set(bench, change);
    }
    let faces = FaceStyle::default();
    Target::here(&bench.asks).call_typed::<call::SetFaceStyle>(FaceStyleChange {
        on: Some(faces.on),
        pack: Some(faces.pack),
        shape: Some(faces.shape),
        motion: Some(faces.motion),
    });
    bench.notify(crate::toast::success(t!("Appearance reset")), cx);
    let Some(fields) = super::state(bench, cx).and_then(|pages| pages.appearance.as_ref()) else {
        return;
    };
    let sliders = [
        (fields.strength.clone(), defaults.pane_strength as f32),
        (fields.chat_boxes.clone(), defaults.chat_box_opacity as f32),
        (fields.opacity.clone(), defaults.window_opacity as f32),
        (fields.blur.clone(), defaults.window_blur.min(60.) as f32),
        (fields.dot_size.clone(), defaults.pane_dot_size as f32),
        (fields.contrast.clone(), defaults.pane_contrast as f32),
        (fields.brightness.clone(), defaults.pane_brightness as f32),
        (fields.glow.clone(), defaults.pane_glow as f32),
        (fields.glow_size.clone(), defaults.pane_glow_size as f32),
    ];
    let inks = fields.inks.clone();
    for (slider, value) in sliders {
        slider.update(cx, |slider, cx| slider.set_value(value, window, cx));
    }
    for (picker, ink) in inks.iter().zip(&defaults.pane_inks) {
        picker.update(cx, |picker, cx| {
            picker.set_value(theme::color(ink), window, cx)
        });
    }
}

/// A button that runs `act` on the workbench.
fn act(
    id: &'static str,
    label: &'static str,
    this: &Entity<Workbench>,
    act: impl Fn(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
) -> ui::Button {
    let this = this.clone();
    ui::Button::new(id, label, ui::Variant::Outline)
        .on_click(move |_, window, cx| this.update(cx, |bench, cx| act(bench, window, cx)))
}

fn buttons(children: impl IntoIterator<Item = AnyElement>) -> gpui_kit::Div {
    div().flex().gap(SPACE_1H).children(children)
}

/// A row of choices in words, each setting its preference.
fn words(
    id: &'static str,
    labels: &[&'static str],
    chosen: usize,
    changes: Vec<PreferenceChange>,
    this: &Entity<Workbench>,
) -> ui::Segmented {
    let this = this.clone();
    ui::Segmented::words(
        id,
        labels
            .iter()
            .map(|label| (SharedString::from(*label), None))
            .collect(),
        chosen,
    )
    .on_select(move |at, _, cx| {
        let Some(change) = changes.get(*at).cloned() else {
            return;
        };
        this.update(cx, |bench, _| crate::settings::set(bench, change))
    })
}

fn knob(state: &Entity<SliderState>) -> gpui_kit::Div {
    div().w(px(220.)).child(Slider::new(state))
}

/// Whether this desktop is Omarchy, so the Picture view offers to follow its background.
pub(in crate::settings) fn on_omarchy(bench: &Workbench) -> bool {
    omarchy(bench).0
}

/// Whether this desktop is Omarchy, and whether the panes show its background.
fn omarchy(bench: &Workbench) -> (bool, bool) {
    let on = (bench.reads.themes.iter()).any(|summary| summary.source == ThemeSource::Omarchy);
    (on, on && bench.preferences().pane_image_follows_omarchy)
}

/// The pane picture's file name, or what stands in for it.
fn picture_name(preferences: &Preferences, following_omarchy: bool) -> SharedString {
    if following_omarchy {
        return t!("Omarchy's background").into();
    }
    match &preferences.pane_image {
        Some(path) => std::path::Path::new(path)
            .file_name()
            .map_or_else(|| path.clone(), |name| name.to_string_lossy().into_owned())
            .into(),
        None => t!("No picture yet").into(),
    }
}

pub fn render(
    bench: &Workbench,
    pages: &super::State,
    lit: &dyn Fn(&str) -> bool,
    this: &Entity<Workbench>,
    _window: &Window,
    cx: &App,
) -> Vec<AnyElement> {
    let Some(fields) = &pages.appearance else {
        return Vec::new();
    };
    let choices = &fields.choices;
    let preferences = bench.preferences();
    let themes = &bench.reads.themes;
    let worn = themes
        .iter()
        .find(|summary| summary.id == preferences.theme_id);
    let (_, following_omarchy) = omarchy(bench);

    let theme_select = Select::new(&choices.theme)
        .w(px(240.))
        .menu_width(px(300.))
        .menu_max_h(px(380.))
        .search_placeholder(t!("Search {count} themes…", count = themes.len()));
    let theme_file = buttons(
        [
            Some(
                act("theme-import", t!("Import…"), this, |_, window, cx| {
                    theme_file::pick_file(window, cx, theme_file::import)
                })
                .into_any_element(),
            ),
            Some(
                act("theme-export", t!("Export"), this, |bench, _, cx| {
                    theme_file::export(bench, cx)
                })
                .into_any_element(),
            ),
            Some(
                act("theme-editor", t!("Theme Editor"), this, |bench, _, cx| {
                    theme_file::open_editor(bench, cx)
                })
                .trail(ui::icon(Icon::ExternalLink, 11.))
                .into_any_element(),
            ),
        ]
        .into_iter()
        .flatten(),
    );
    let theme_rows = div()
        .child(rows::row(t!("Theme"), None, theme_select, cx))
        .child(rows::row(
            t!("Theme file"),
            Some(t!(
            "Import a Sikemux or Ghostty theme, export this one, or edit it in the Theme Editor."
        )),
            theme_file,
            cx,
        ));

    let backdrop = preferences.pane_backdrop;
    let theme_name = worn.map_or_else(String::new, |worn| worn.name.clone());
    let backdrop_rows = div()
        .child(rows::row_with(
            None,
            t!("Backdrop"),
            Some(backdrop_about(
                backdrop,
                &theme_name,
                crate::ui::grain::theme_kind(cx),
            )),
            choices.backdrop.view(),
            cx,
        ))
        .when(backdrop == PaneBackdrop::Picture, |rows_of| {
            rows_of.child(rows::nav(
                t!("Picture"),
                None,
                Some(picture_name(preferences, following_omarchy)),
                Sub::Picture,
                this,
                cx,
            ))
        })
        .when(backdrop != PaneBackdrop::None, |rows_of| {
            rows_of
                .child(rows::row(
                    t!("Backdrop strength"),
                    None,
                    knob(&fields.strength),
                    cx,
                ))
                .child(rows::row(
                    t!("See-through chat boxes"),
                    Some(t!(
                        "Your messages, the message box and notices. Solid at the far right."
                    )),
                    knob(&fields.chat_boxes),
                    cx,
                ))
        })
        .when(cfg!(target_os = "macos"), |rows_of| {
            rows_of
                .child(rows::row(
                    t!("See-through window"),
                    Some(t!("Solid at the far right.")),
                    knob(&fields.opacity),
                    cx,
                ))
                .when(preferences.window_opacity < 1., |rows_of| {
                    rows_of.child(rows::row(
                        t!("Blur behind the window"),
                        None,
                        knob(&fields.blur),
                        cx,
                    ))
                })
        });

    let style = face_style(bench);
    let face_switch = |id: &'static str, change: fn(bool) -> FaceStyleChange, on: bool| {
        let this = this.clone();
        gpui_kit::component::switch::Switch::new(id)
            .checked(on)
            .on_change(move |on: &bool, _, cx| {
                let change = change(*on);
                this.update(cx, |bench, _| {
                    Target::here(&bench.asks).call_typed::<call::SetFaceStyle>(change);
                })
            })
    };
    let every_pack = style.pack == "all";
    let faces = div()
        .child(rows::row(
            t!("Show faces"),
            Some(t!("A character in place of each agent's logo.")),
            face_switch(
                "buddies-on",
                |on| FaceStyleChange {
                    on: Some(on),
                    ..FaceStyleChange::default()
                },
                style.on,
            ),
            cx,
        ))
        .when(style.on, |rows_of| {
            rows_of
                .child(rows::row(
                    t!("Face pack"),
                    None,
                    Select::new(&choices.pack).w(px(220.)).menu_max_h(px(380.)),
                    cx,
                ))
                .child(rows::row(
                    t!("Face shape"),
                    every_pack.then_some(t!("Every pack mixes shapes too.")),
                    Select::new(&choices.shape)
                        .w(px(220.))
                        .menu_max_h(px(380.))
                        .disabled(every_pack),
                    cx,
                ))
                .child(rows::row(
                    t!("Animate faces"),
                    Some(t!("They move with what their agents are doing.")),
                    face_switch(
                        "buddies-motion",
                        |on| FaceStyleChange {
                            motion: Some(on),
                            ..FaceStyleChange::default()
                        },
                        style.motion,
                    ),
                    cx,
                ))
        });

    let scales = [1., 1.1, 1.25];
    let text_size = words(
        "text-size",
        &["100%", "110%", "125%"],
        match preferences.ui_text_scale {
            scale if scale >= 1.2 => 2,
            scale if scale >= 1.05 => 1,
            _ => 0,
        },
        scales.map(PreferenceChange::UiTextScale).into(),
        this,
    );
    let widths = [ChatWidth::Comfortable, ChatWidth::Wide, ChatWidth::Full];
    let chat_width = words(
        "chat-width",
        &[t!("Comfortable"), t!("Wide"), t!("Full")],
        (widths.iter())
            .position(|width| *width == preferences.chat_width)
            .unwrap_or(0),
        widths.map(PreferenceChange::ChatWidth).into(),
        this,
    );
    let details = [ChatDetail::Quiet, ChatDetail::Compact, ChatDetail::Full];
    let chat_detail = words(
        "chat-detail",
        &[t!("Quiet"), t!("Compact"), t!("Full")],
        (details.iter())
            .position(|detail| *detail == preferences.chat_detail)
            .unwrap_or(0),
        details.map(PreferenceChange::ChatDetail).into(),
        this,
    );
    let chat_detail_note = match preferences.chat_detail {
        ChatDetail::Quiet => t!("Replies and cards only. Work tucks into one quiet line."),
        ChatDetail::Compact => t!("Thinking, tools, and system notes each fold to one line."),
        ChatDetail::Full => t!("Show thinking, tool runs, and system messages open inline."),
    };
    let densities = [RailDensity::Comfortable, RailDensity::Compact];
    let agent_list = words(
        "rail-density",
        &[t!("Regular"), t!("Compact")],
        (densities.iter())
            .position(|density| *density == preferences.rail_density)
            .unwrap_or(0),
        densities.map(PreferenceChange::RailDensity).into(),
        this,
    );
    let text = div()
        .child(rows::row(t!("Text size"), None, text_size, cx))
        .child(rows::row(t!("Chat width"), None, chat_width, cx))
        .child(rows::row(
            t!("Chat detail"),
            Some(chat_detail_note),
            chat_detail,
            cx,
        ))
        .child(rows::row(
            t!("Agent list"),
            Some(t!("Compact fits more agents in the sidebar.")),
            agent_list,
            cx,
        ))
        .child(rows::row(
            t!("Tabs in the top bar"),
            Some(t!("Show open chats, terminals and files across the top.")),
            rows::switch(
                "top-bar-tabs",
                PreferenceChange::TopBarTabs,
                preferences.top_bar_tabs,
                this,
            ),
            cx,
        ));

    let motions = [Motion::System, Motion::Reduced, Motion::Off];
    let motion = words(
        "motion",
        &[t!("As macOS"), t!("Reduced"), t!("Off")],
        (motions.iter())
            .position(|motion| *motion == preferences.motion)
            .unwrap_or(0),
        motions.map(PreferenceChange::Motion).into(),
        this,
    );
    let access = div()
        .child(rows::row(
            t!("More contrast"),
            None,
            rows::switch(
                "contrast",
                |on| PreferenceChange::Contrast(if on { Contrast::More } else { Contrast::Normal }),
                preferences.contrast == Contrast::More,
                this,
            ),
            cx,
        ))
        .child(rows::row(t!("Motion"), None, motion, cx))
        .child(rows::row(
            t!("VoiceOver reads"),
            Some(t!("What you hear of the front chat while its agent works.")),
            choices.reading.view(),
            cx,
        ));

    let reset_row = rows::row(
        t!("Reset appearance"),
        Some(t!(
            "Theme, backdrop, faces and text go back to the defaults."
        )),
        act("appearance-reset", t!("Reset…"), this, |bench, _, cx| {
            bench.confirm(
                t!("Reset appearance?"),
                t!("Theme, backdrop, faces, text size and motion go back to the defaults. Themes you imported are kept."),
                t!("Reset"),
                true,
                |bench, yes, window, cx| {
                    if yes {
                        reset(bench, window, cx)
                    }
                },
                cx,
            )
        }),
        cx,
    );

    vec![
        rows::section(n!("Theme"), None, None, lit("Theme"), theme_rows, cx),
        rows::section(
            n!("Backdrop"),
            None,
            None,
            lit("Backdrop"),
            backdrop_rows,
            cx,
        ),
        rows::section(n!("Agent faces"), None, None, lit("Agent faces"), faces, cx),
        rows::section(
            n!("Text and layout"),
            None,
            None,
            lit("Text and layout"),
            text,
            cx,
        ),
        rows::section(
            n!("Accessibility"),
            None,
            None,
            lit("Accessibility"),
            access,
            cx,
        ),
        div()
            .relative()
            .child(rows::card(lit("Reset appearance"), reset_row, cx))
            .children(rows::reveal_mark("Reset appearance", cx))
            .into_any_element(),
    ]
}

/// The backdrop picture's own view: the picture and how it covers the pane, then how its dots
/// and light are drawn.
pub fn picture(
    bench: &Workbench,
    pages: &super::State,
    lit: &dyn Fn(&str) -> bool,
    this: &Entity<Workbench>,
    cx: &App,
) -> Vec<AnyElement> {
    let Some(fields) = &pages.appearance else {
        return Vec::new();
    };
    let t = Tokens::get(cx);
    let preferences = bench.preferences();
    let has_pane_image = preferences.pane_image.is_some();
    let (on_omarchy, following_omarchy) = omarchy(bench);

    let preview = crate::ui::grain::picture_preview(cx).map(|canvas| {
        div()
            .mx(SPACE_4)
            .mt(SPACE_3)
            .mb(SPACE_1)
            .h(px(190.))
            .rounded(theme::radius_3())
            .border(theme::border())
            .border_color(t.border)
            .bg(t.surface)
            .overflow_hidden()
            .child(canvas.size_full())
    });
    let choose = (!following_omarchy).then(|| {
        buttons([
            act(
                "pane-image-choose",
                if has_pane_image {
                    t!("Change…")
                } else {
                    t!("Choose…")
                },
                this,
                |_, window, cx| {
                    theme_file::pick_file(window, cx, |bench, path, _, _| {
                        let path = path.to_string_lossy().into_owned();
                        crate::settings::set(bench, PreferenceChange::PaneImage(Some(path)))
                    })
                },
            )
            .into_any_element(),
            ui::Button::new("pane-image-remove", t!("Remove"), ui::Variant::Ghost)
                .disabled(!has_pane_image)
                .on_click({
                    let this = this.clone();
                    move |_, _, cx| {
                        this.update(cx, |bench, _| {
                            crate::settings::set(bench, PreferenceChange::PaneImage(None))
                        })
                    }
                })
                .into_any_element(),
        ])
    });
    let make_theme = act(
        "theme-from-picture",
        if fields.reading {
            t!("Reading…")
        } else {
            t!("Make theme")
        },
        this,
        |bench, window, cx| theme_file::from_picture(bench, Picture::PaneImage, window, cx),
    )
    .disabled(fields.reading);
    let coverage = words(
        "pane-coverage",
        &[t!("Top"), t!("Whole pane")],
        match preferences.pane_coverage {
            PaneCoverage::Band => 0,
            PaneCoverage::Full => 1,
        },
        vec![
            PreferenceChange::PaneCoverage(PaneCoverage::Band),
            PreferenceChange::PaneCoverage(PaneCoverage::Full),
        ],
        this,
    );
    let picture_rows = div()
        .children(preview)
        .child(rows::row_with(
            Some(super::actions::tile(Icon::Image, cx)),
            picture_name(preferences, following_omarchy),
            Some(if following_omarchy {
                t!("Omarchy's background, dithered behind each pane.").into()
            } else {
                t!("One picture behind every pane, drawn in dots.").into()
            }),
            div().children(choose),
            cx,
        ))
        .when(on_omarchy, |rows_of| {
            rows_of.child(rows::row(
                t!("Follow Omarchy background"),
                Some(t!(
                    "Panes show the background Omarchy is showing, and change when it does."
                )),
                rows::switch(
                    "pane-image-follows-omarchy",
                    PreferenceChange::PaneImageFollowsOmarchy,
                    preferences.pane_image_follows_omarchy,
                    this,
                ),
                cx,
            ))
        })
        .when(has_pane_image, |rows_of| {
            rows_of
                .child(rows::row(t!("Covers"), None, coverage, cx))
                .child(rows::row(
                    t!("Make a theme from this picture"),
                    None,
                    make_theme,
                    cx,
                ))
        });
    let mut sections = vec![rows::card(lit("Picture"), picture_rows, cx)];
    if !has_pane_image {
        return sections;
    }

    let colours = words(
        "pane-colours",
        &[t!("Theme"), t!("Picture"), t!("Custom")],
        match preferences.pane_colours {
            PaneColours::Theme => 0,
            PaneColours::Picture => 1,
            PaneColours::Custom => 2,
        },
        vec![
            PreferenceChange::PaneColours(PaneColours::Theme),
            PreferenceChange::PaneColours(PaneColours::Picture),
            PreferenceChange::PaneColours(PaneColours::Custom),
        ],
        this,
    );
    let pattern = words(
        "pane-pattern",
        &["2×2", "4×4", "8×8", t!("Noise")],
        match preferences.pane_pattern {
            PanePattern::Bayer2 => 0,
            PanePattern::Bayer4 => 1,
            PanePattern::Bayer8 => 2,
            PanePattern::Noise => 3,
        },
        vec![
            PreferenceChange::PanePattern(PanePattern::Bayer2),
            PreferenceChange::PanePattern(PanePattern::Bayer4),
            PreferenceChange::PanePattern(PanePattern::Bayer8),
            PreferenceChange::PanePattern(PanePattern::Noise),
        ],
        this,
    );
    let dots = div()
        .child(rows::row(
            t!("Colours"),
            Some(match preferences.pane_colours {
                PaneColours::Theme => t!("Theme draws it in the theme's accent and text colour."),
                PaneColours::Picture => t!("Picture keeps its own colours."),
                PaneColours::Custom => t!("Your own dark, middle and light colour."),
            }),
            colours,
            cx,
        ))
        .when(preferences.pane_colours == PaneColours::Custom, |rows_of| {
            rows_of.child(rows::row(
                t!("Custom colours"),
                Some(t!("Dark, middle and light, in that order.")),
                div()
                    .flex()
                    .gap(SPACE_2)
                    .children(fields.inks.iter().map(ColorPicker::new)),
                cx,
            ))
        })
        .child(rows::row(t!("Pattern"), None, pattern, cx))
        .child(rows::row(t!("Dot size"), None, knob(&fields.dot_size), cx));
    let light = div()
        .child(rows::row(t!("Contrast"), None, knob(&fields.contrast), cx))
        .child(rows::row(
            t!("Brightness"),
            None,
            knob(&fields.brightness),
            cx,
        ))
        .child(rows::row(
            t!("Glow"),
            Some(t!("Light around the picture's bright parts.")),
            knob(&fields.glow),
            cx,
        ))
        .child(rows::row(
            t!("Glow size"),
            None,
            knob(&fields.glow_size),
            cx,
        ));
    sections.extend([
        rows::section(n!("Dots"), None, None, lit("Dots"), dots, cx),
        rows::section(n!("Light"), None, None, lit("Light"), light, cx),
    ]);
    sections
}
