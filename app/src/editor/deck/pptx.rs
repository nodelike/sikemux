//! Reads a PowerPoint deck from its file: every slide's shapes, text and pictures, with what
//! its layout, master and theme leave unsaid filled in, and its speaker notes.

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, Read};
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;

use gpui_kit::{rgb, Hsla, Image, ImageFormat, Rgba, SharedString};
use quick_xml::escape::resolve_predefined_entity;
use quick_xml::events::{BytesStart, Event};
use quick_xml::{Reader, XmlVersion};

/// How many of the file's units of length make a point.
const POINT: f32 = 12700.;
const MOST_XML: u64 = 64 << 20;
const MOST_PICTURE: u64 = 48 << 20;
/// The text size a deck that names none is set in, in points.
const PLAIN_SIZE: f32 = 18.;
/// How far a text box keeps its text from its sides and from its top and bottom, in points,
/// unless it says.
const PLAIN_INSET: [f32; 4] = [7.2, 3.6, 7.2, 3.6];

pub(crate) struct Deck {
    /// How wide and tall every slide is, in points.
    pub size: (f32, f32),
    pub slides: Vec<Slide>,
}

pub(crate) struct Slide {
    pub title: Option<SharedString>,
    pub notes: Option<SharedString>,
    pub ground: Paint,
    /// The colour its text is in unless a shape says otherwise.
    pub ink: Rgba,
    /// What is drawn, from the back: the master's shapes, the layout's, then the slide's own.
    pub layers: Vec<Arc<[Shape]>>,
}

#[derive(Clone)]
pub(crate) enum Paint {
    Solid(Rgba),
    /// A fade from one colour to another, along an angle in degrees clockwise from up.
    Fade {
        angle: f32,
        from: Rgba,
        to: Rgba,
    },
    Picture(Arc<Image>),
}

/// Where a shape sits on its slide, in points from the slide's top left corner.
#[derive(Clone, Copy)]
pub(crate) struct Frame {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

#[derive(Clone, Copy)]
pub(crate) struct Stroke {
    pub color: Rgba,
    pub width: f32,
}

pub(crate) struct Shape {
    pub frame: Frame,
    pub form: Form,
    pub fill: Option<Paint>,
    pub line: Option<Stroke>,
    pub text: Option<TextBox>,
}

pub(crate) enum Form {
    /// A rectangle, its corners rounded by this share of its shorter side.
    Box(f32),
    /// A closed outline, each step placed in shares of the frame.
    Outline(Arc<[Step]>),
    /// A straight line between opposite corners: from the top left, or from the bottom left
    /// when it rises.
    Line {
        rises: bool,
    },
    /// A picture, with the share of it cut away at its left, top, right and bottom, and its
    /// corners rounded by a share of its shorter side.
    Picture {
        image: Arc<Image>,
        crop: [f32; 4],
        round: f32,
    },
    Table(Table),
    /// Something that is not drawn, named in its place.
    Unshown(Unshown),
}

#[derive(Clone, Copy)]
pub(crate) enum Unshown {
    Chart,
    Diagram,
    Picture,
    Object,
}

#[derive(Clone, Copy)]
pub(crate) enum Step {
    Move(f32, f32),
    Line(f32, f32),
    /// A curve to the last point, bent toward the two before it.
    Curve(f32, f32, f32, f32, f32, f32),
    Close,
}

pub(crate) struct TextBox {
    pub paragraphs: Vec<Paragraph>,
    pub anchor: Anchor,
    /// How far the text stays from the left, top, right and bottom, in points.
    pub inset: [f32; 4],
    pub wraps: bool,
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Anchor {
    Top,
    Middle,
    Bottom,
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Align {
    Left,
    Center,
    Right,
}

pub(crate) struct Paragraph {
    pub text: SharedString,
    /// How each stretch of the text is inked.
    pub inks: Vec<(Range<usize>, Ink)>,
    pub font: Option<SharedString>,
    /// The size of its first stretch in points, which sets its bullet and blank lines.
    pub size: f32,
    pub align: Align,
    pub bullet: Option<SharedString>,
    /// How far the text starts from the box's left, and how far before that its bullet
    /// hangs, in points.
    pub margin: f32,
    pub hang: f32,
    /// The line's height as a multiple of the usual one.
    pub leading: f32,
    /// The gap over the paragraph, in points.
    pub before: f32,
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) struct Ink {
    /// In points.
    pub size: f32,
    pub color: Rgba,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
}

pub(crate) struct Table {
    /// Each column's width in points.
    pub columns: Vec<f32>,
    pub rows: Vec<TableRow>,
    pub rule: Rgba,
}

pub(crate) struct TableRow {
    pub height: f32,
    pub cells: Vec<TableCell>,
}

pub(crate) struct TableCell {
    /// How many columns it lies over: none when the cell before it covers it.
    pub span: usize,
    pub fill: Option<Paint>,
    pub text: Option<TextBox>,
}

/// The font families this computer has. A deck names the ones its author had, and text set
/// in a family that is missing is drawn with neither its bold nor its italic.
pub(crate) struct Faces(Vec<String>);

impl Faces {
    pub(crate) fn new(mut here: Vec<String>) -> Faces {
        for family in &mut here {
            *family = family.to_lowercase();
        }
        here.sort_unstable();
        Faces(here)
    }

    fn has(&self, family: &str) -> bool {
        self.0.binary_search(&family.to_lowercase()).is_ok()
    }

    /// `family` when this computer has it, or else the family it has that is most like it.
    fn nearest(&self, family: &str) -> Option<SharedString> {
        if self.has(family) {
            return Some(family.to_owned().into());
        }
        let named = family.to_lowercase();
        let like = |kinds: &[&str]| kinds.iter().any(|kind| named.contains(kind));
        let stand_ins: &[&str] = if like(&["courier", "consolas", "mono", "menlo"]) {
            &["Menlo", "Consolas", "DejaVu Sans Mono"]
        } else if !named.contains("sans")
            && like(&[
                "times", "cambria", "georgia", "garamond", "palatino", "serif",
            ])
        {
            &["Times New Roman", "Georgia", "DejaVu Serif"]
        } else {
            &["Helvetica Neue", "Arial", "Segoe UI", "DejaVu Sans"]
        };
        (stand_ins.iter())
            .find(|stand_in| self.has(stand_in))
            .map(|stand_in| (*stand_in).into())
    }
}

impl Deck {
    pub(crate) fn read(path: &Path, faces: Faces) -> Option<Deck> {
        let zip = zip::ZipArchive::new(BufReader::new(File::open(path).ok()?)).ok()?;
        let mut reading = Reading {
            pack: Package {
                zip,
                pictures: HashMap::new(),
            },
            faces: Arc::new(faces),
            plain: None,
            layouts: HashMap::new(),
            masters: HashMap::new(),
        };
        let home = (reading.pack.links("").into_values())
            .find(|link| link.kind == "officeDocument")
            .map_or_else(|| "ppt/presentation.xml".to_owned(), |link| link.target);
        let root = reading.pack.xml(&home)?;
        let links = reading.pack.links(&home);
        let size = root.child("sldSz").map_or((960., 540.), |size| {
            (
                size.number("cx").unwrap_or(12_192_000.) / POINT,
                size.number("cy").unwrap_or(6_858_000.) / POINT,
            )
        });
        let parts: Vec<String> = (root.child("sldIdLst").into_iter())
            .flat_map(|list| list.all("sldId"))
            .filter_map(|slide| Some(links.get(slide.linked("id")?)?.target.clone()))
            .collect();
        reading.plain = root
            .children
            .into_iter()
            .find(|node| &*node.name == "defaultTextStyle");
        let slides: Vec<Slide> = (parts.iter())
            .map(|part| reading.slide(part).unwrap_or_else(Slide::blank))
            .collect();
        (!slides.is_empty() && size.0 > 0. && size.1 > 0.).then_some(Deck { size, slides })
    }

    /// Every slide's title, text and notes as Markdown, under `name` as its heading.
    pub(crate) fn markdown(&self, name: &str) -> String {
        let mut out = format!("# {name}\n");
        for (ix, slide) in self.slides.iter().enumerate() {
            let title = slide.title.as_deref().unwrap_or_default();
            out.push_str(&format!("\n## {}. {title}\n\n", ix + 1));
            for line in slide.lines() {
                if Some(line.as_str()) != slide.title.as_deref() {
                    out.push_str(&format!("- {line}\n"));
                }
            }
            if let Some(notes) = &slide.notes {
                out.push('\n');
                for line in notes.lines() {
                    out.push_str(&format!("> {line}\n"));
                }
            }
        }
        out
    }
}

impl Slide {
    fn blank() -> Slide {
        Slide {
            title: None,
            notes: None,
            ground: Paint::Solid(rgb(0xffffff)),
            ink: rgb(0x000000),
            layers: Vec::new(),
        }
    }

    /// Each paragraph of the slide's own text, in the order its shapes are stacked.
    pub(crate) fn lines(&self) -> Vec<String> {
        let own = self.layers.last().map(|own| &**own).unwrap_or_default();
        let mut lines = Vec::new();
        for shape in own {
            let cells = match &shape.form {
                Form::Table(table) => (table.rows.iter())
                    .flat_map(|row| row.cells.iter().filter_map(|cell| cell.text.as_ref()))
                    .collect(),
                _ => Vec::new(),
            };
            for text in shape.text.iter().chain(cells) {
                lines.extend(
                    (text.paragraphs.iter())
                        .map(|paragraph| paragraph.text.replace('\n', " "))
                        .filter(|line| !line.trim().is_empty()),
                );
            }
        }
        lines
    }
}

/// One element of a part, with its name stripped of its prefix.
#[derive(Default)]
struct Node {
    name: Box<str>,
    attributes: Vec<(Box<str>, Box<str>)>,
    children: Vec<Node>,
    text: String,
}

impl Node {
    fn parse(xml: &str) -> Option<Node> {
        let mut reader = Reader::from_str(xml);
        let mut open = vec![Node::default()];
        loop {
            match reader.read_event().ok()? {
                Event::Start(tag) => open.push(Node::opened(&tag)),
                Event::Empty(tag) => open.last_mut()?.children.push(Node::opened(&tag)),
                Event::End(_) => {
                    let closed = open.pop()?;
                    open.last_mut()?.children.push(closed);
                }
                Event::Text(text) => open.last_mut()?.text.push_str(&text.xml10_content()),
                Event::CData(text) => open.last_mut()?.text.push_str(&text.xml10_content()),
                Event::GeneralRef(entity) => {
                    let said = match entity.resolve_char_ref() {
                        Ok(Some(letter)) => letter.to_string(),
                        _ => resolve_predefined_entity(&entity)
                            .unwrap_or_default()
                            .to_owned(),
                    };
                    open.last_mut()?.text.push_str(&said);
                }
                Event::Eof => break,
                _ => {}
            }
        }
        open.into_iter().next()?.children.into_iter().next()
    }

    fn opened(tag: &BytesStart) -> Node {
        let attributes = (tag.attributes().flatten())
            .filter_map(|attribute| {
                let value = attribute.normalized_value(XmlVersion::Implicit1_0).ok()?;
                Some((attribute.key.0.into(), value.as_ref().into()))
            })
            .collect();
        Node {
            name: tag.local_name().as_ref().into(),
            attributes,
            ..Node::default()
        }
    }

    fn attr(&self, name: &str) -> Option<&str> {
        (self.attributes.iter())
            .find(|(key, _)| &**key == name)
            .map(|(_, value)| &**value)
    }

    /// An attribute naming another part, whatever prefix the file gives such names.
    fn linked(&self, name: &str) -> Option<&str> {
        (self.attributes.iter())
            .find(|(key, _)| key.split_once(':').is_some_and(|(_, local)| local == name))
            .map(|(_, value)| &**value)
    }

    fn number(&self, name: &str) -> Option<f32> {
        self.attr(name)?.parse().ok()
    }

    fn is(&self, name: &str) -> bool {
        matches!(self.attr(name), Some("1" | "true"))
    }

    fn child(&self, name: &str) -> Option<&Node> {
        self.children.iter().find(|child| &*child.name == name)
    }

    fn all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Node> {
        (self.children.iter()).filter(move |child| &*child.name == name)
    }

    fn at(&self, path: &[&str]) -> Option<&Node> {
        path.iter().try_fold(self, |node, name| node.child(name))
    }
}

/// What one part says of another: what kind of part it is and where it sits in the file.
struct Link {
    kind: String,
    target: String,
}

struct Package {
    zip: zip::ZipArchive<BufReader<File>>,
    /// The pictures read so far by their part, and none for one that cannot be drawn.
    pictures: HashMap<String, Option<Arc<Image>>>,
}

impl Package {
    fn bytes(&mut self, part: &str, most: u64) -> Option<Vec<u8>> {
        let file = self.zip.by_name(part).ok()?;
        let mut bytes = Vec::new();
        file.take(most).read_to_end(&mut bytes).ok()?;
        Some(bytes)
    }

    fn xml(&mut self, part: &str) -> Option<Node> {
        let bytes = self.bytes(part, MOST_XML)?;
        Node::parse(&String::from_utf8_lossy(&bytes))
    }

    /// The parts `part` names, by the name it gives each.
    fn links(&mut self, part: &str) -> HashMap<String, Link> {
        let (folder, file) = part.rsplit_once('/').unwrap_or(("", part));
        let listed = match folder {
            "" => format!("_rels/{file}.rels"),
            folder => format!("{folder}/_rels/{file}.rels"),
        };
        let Some(root) = self.xml(&listed) else {
            return HashMap::new();
        };
        (root.all("Relationship"))
            .filter(|link| link.attr("TargetMode") != Some("External"))
            .filter_map(|link| {
                let kind = link.attr("Type")?.rsplit('/').next()?.to_owned();
                let target = resolved(folder, link.attr("Target")?);
                Some((link.attr("Id")?.to_owned(), Link { kind, target }))
            })
            .collect()
    }

    fn picture(&mut self, part: &str) -> Option<Arc<Image>> {
        if let Some(read) = self.pictures.get(part) {
            return read.clone();
        }
        let format = match part.rsplit('.').next()?.to_ascii_lowercase().as_str() {
            "png" => Some(ImageFormat::Png),
            "jpg" | "jpeg" => Some(ImageFormat::Jpeg),
            "gif" => Some(ImageFormat::Gif),
            "bmp" => Some(ImageFormat::Bmp),
            "tif" | "tiff" => Some(ImageFormat::Tiff),
            "webp" => Some(ImageFormat::Webp),
            "svg" => Some(ImageFormat::Svg),
            _ => None,
        };
        let image = format.and_then(|format| {
            let bytes = self.bytes(part, MOST_PICTURE)?;
            Some(Arc::new(Image::from_bytes(format, bytes)))
        });
        self.pictures.insert(part.to_owned(), image.clone());
        image
    }
}

/// Where `target` is in the file, as a part in `folder` names it.
fn resolved(folder: &str, target: &str) -> String {
    if let Some(whole) = target.strip_prefix('/') {
        return whole.to_owned();
    }
    let mut parts: Vec<&str> = folder.split('/').filter(|part| !part.is_empty()).collect();
    for part in target.split('/') {
        match part {
            ".." => {
                parts.pop();
            }
            "." | "" => {}
            part => parts.push(part),
        }
    }
    parts.join("/")
}

/// A master's colours by the names shapes call them, and its two fonts.
struct Theme {
    colors: HashMap<Box<str>, Rgba>,
    major: SharedString,
    minor: SharedString,
    faces: Arc<Faces>,
}

impl Theme {
    fn read(theme: Option<&Node>, map: Option<&Node>, faces: &Arc<Faces>) -> Theme {
        let mut colors: HashMap<Box<str>, Rgba> = HashMap::new();
        let scheme = theme.and_then(|theme| theme.at(&["themeElements", "clrScheme"]));
        for slot in scheme.into_iter().flat_map(|scheme| &scheme.children) {
            let said = (slot.children.first())
                .and_then(|color| color.attr("lastClr").or_else(|| color.attr("val")))
                .and_then(hex);
            if let Some(color) = said {
                colors.insert(slot.name.clone(), color);
            }
        }
        let plain = [
            ("bg1", "lt1"),
            ("tx1", "dk1"),
            ("bg2", "lt2"),
            ("tx2", "dk2"),
        ];
        for (name, slot) in plain {
            let slot = map.and_then(|map| map.attr(name)).unwrap_or(slot);
            if let Some(color) = colors.get(slot).copied() {
                colors.insert(name.into(), color);
            }
        }
        let font = |which: &str| -> SharedString {
            theme
                .and_then(|theme| theme.at(&["themeElements", "fontScheme", which, "latin"]))
                .and_then(|latin| latin.attr("typeface"))
                .unwrap_or_default()
                .to_owned()
                .into()
        };
        Theme {
            colors,
            major: font("majorFont"),
            minor: font("minorFont"),
            faces: faces.clone(),
        }
    }

    fn named(&self, name: &str) -> Option<Rgba> {
        self.colors.get(name).copied()
    }

    fn ink(&self) -> Rgba {
        self.named("tx1").unwrap_or(rgb(0x000000))
    }

    /// The colour `holder` holds, with `stand_in` for the one a style leaves to its user.
    fn color(&self, holder: &Node, stand_in: Option<Rgba>) -> Option<Rgba> {
        (holder.children.iter()).find_map(|said| {
            let base = match &*said.name {
                "srgbClr" => hex(said.attr("val")?),
                "sysClr" => hex(said.attr("lastClr")?),
                "schemeClr" => match said.attr("val")? {
                    "phClr" => stand_in,
                    name => self.named(name),
                },
                "prstClr" => match said.attr("val")? {
                    "black" => Some(rgb(0x000000)),
                    "white" => Some(rgb(0xffffff)),
                    "red" => Some(rgb(0xff0000)),
                    "green" => Some(rgb(0x008000)),
                    "blue" => Some(rgb(0x0000ff)),
                    "yellow" => Some(rgb(0xffff00)),
                    "gray" | "grey" => Some(rgb(0x808080)),
                    _ => None,
                },
                "scrgbClr" => Some(Rgba {
                    r: said.number("r")? / 100_000.,
                    g: said.number("g")? / 100_000.,
                    b: said.number("b")? / 100_000.,
                    a: 1.,
                }),
                _ => None,
            }?;
            Some(adjusted(base, said))
        })
    }

    fn font(&self, named: &str) -> Option<SharedString> {
        let family = match named {
            "+mj-lt" | "+mj-ea" | "+mj-cs" => &self.major,
            "+mn-lt" | "+mn-ea" | "+mn-cs" => &self.minor,
            named => named,
        };
        self.faces.nearest(family).filter(|_| !family.is_empty())
    }

    /// What `holder` says it is filled with: nothing said, said to be empty, or a paint.
    fn paint(
        &self,
        holder: &Node,
        stand_in: Option<Rgba>,
        links: &HashMap<String, Link>,
        pack: &mut Package,
    ) -> Option<Option<Paint>> {
        (holder.children.iter()).find_map(|said| match &*said.name {
            "noFill" => Some(None),
            "solidFill" => Some(self.color(said, stand_in).map(Paint::Solid)),
            "pattFill" => Some(
                (said.child("fgClr"))
                    .and_then(|color| self.color(color, stand_in))
                    .map(Paint::Solid),
            ),
            "gradFill" => {
                let stops: Vec<Rgba> = (said.child("gsLst").into_iter())
                    .flat_map(|stops| stops.all("gs"))
                    .filter_map(|stop| self.color(stop, stand_in))
                    .collect();
                let turned = said.child("lin").and_then(|lin| lin.number("ang"));
                Some(match (stops.first(), stops.last()) {
                    (Some(&from), Some(&to)) => Some(Paint::Fade {
                        angle: turned.map_or(180., |turned| turned / 60_000. + 90.),
                        from,
                        to,
                    }),
                    _ => None,
                })
            }
            "blipFill" => Some(
                (said.child("blip"))
                    .and_then(|blip| links.get(blip.linked("embed")?))
                    .and_then(|link| pack.picture(&link.target))
                    .map(Paint::Picture),
            ),
            _ => None,
        })
    }
}

fn hex(said: &str) -> Option<Rgba> {
    (said.len() == 6)
        .then(|| u32::from_str_radix(said, 16).ok())
        .flatten()
        .map(rgb)
}

/// `color` as the changes inside `said` leave it: lighter, darker or more see-through.
fn adjusted(mut color: Rgba, said: &Node) -> Rgba {
    for change in &said.children {
        let share = change.number("val").unwrap_or(100_000.) / 100_000.;
        let toward = |color: Rgba, end: f32, share: f32| Rgba {
            r: color.r * share + end * (1. - share),
            g: color.g * share + end * (1. - share),
            b: color.b * share + end * (1. - share),
            a: color.a,
        };
        match &*change.name {
            "alpha" => color.a *= share,
            "tint" => color = toward(color, 1., share),
            "shade" => color = toward(color, 0., share),
            "lumMod" | "lumOff" => {
                let mut lit = Hsla::from(color);
                let light = match &*change.name {
                    "lumMod" => lit.l * share,
                    _ => lit.l + share,
                };
                lit.l = light.clamp(0., 1.);
                color = lit.into();
            }
            _ => {}
        }
    }
    color
}

#[derive(Clone, PartialEq)]
enum Bullet {
    None,
    Mark(SharedString),
    Number,
}

/// What is said of a paragraph and the text in it at one depth of a list; whatever is left
/// unsaid comes from the style under it.
#[derive(Clone, Default)]
struct Level {
    size: Option<f32>,
    bold: Option<bool>,
    italic: Option<bool>,
    underline: Option<bool>,
    capitals: Option<bool>,
    color: Option<Rgba>,
    font: Option<SharedString>,
    align: Option<Align>,
    margin: Option<f32>,
    hang: Option<f32>,
    bullet: Option<Bullet>,
    leading: Option<f32>,
    /// The gap over the paragraph: in points, or as a share of the text's size.
    before: Option<(f32, bool)>,
}

type Levels = [Level; 9];

impl Level {
    fn under(&self, over: &Level) -> Level {
        Level {
            size: over.size.or(self.size),
            bold: over.bold.or(self.bold),
            italic: over.italic.or(self.italic),
            underline: over.underline.or(self.underline),
            capitals: over.capitals.or(self.capitals),
            color: over.color.or(self.color),
            font: over.font.clone().or_else(|| self.font.clone()),
            align: over.align.or(self.align),
            margin: over.margin.or(self.margin),
            hang: over.hang.or(self.hang),
            bullet: over.bullet.clone().or_else(|| self.bullet.clone()),
            leading: over.leading.or(self.leading),
            before: over.before.or(self.before),
        }
    }

    /// What a paragraph's own properties, or a list style's for one depth, say.
    fn of_paragraph(said: &Node, theme: &Theme) -> Level {
        let mut level = Level {
            align: said.attr("algn").map(|align| match align {
                "ctr" => Align::Center,
                "r" => Align::Right,
                _ => Align::Left,
            }),
            margin: said.number("marL").map(|margin| margin / POINT),
            hang: said.number("indent").map(|indent| -indent / POINT),
            leading: (said.at(&["lnSpc", "spcPct"]))
                .and_then(|share| share.number("val"))
                .map(|share| share / 100_000.),
            before: (said.child("spcBef")).and_then(|before| {
                let points = before
                    .child("spcPts")
                    .and_then(|points| points.number("val"));
                let share = before.child("spcPct").and_then(|share| share.number("val"));
                (points.map(|points| (points / 100., false)))
                    .or(share.map(|share| (share / 100_000., true)))
            }),
            ..Level::default()
        };
        let symbols = (said.child("buFont"))
            .and_then(|font| font.attr("typeface"))
            .is_some_and(|font| font.starts_with("Wingdings") || font == "Symbol");
        level.bullet = (said.children.iter()).find_map(|said| match &*said.name {
            "buNone" => Some(Bullet::None),
            "buAutoNum" => Some(Bullet::Number),
            "buChar" => {
                let mark = said.attr("char").unwrap_or("•");
                let drawn = match mark.chars().next() {
                    Some('ü') if symbols => "✓",
                    Some('§') if symbols => "▪",
                    Some('Ø') if symbols => "➢",
                    Some(letter) if symbols || ('\u{e000}'..='\u{f8ff}').contains(&letter) => "•",
                    _ => mark,
                };
                Some(Bullet::Mark(drawn.to_owned().into()))
            }
            _ => None,
        });
        if let Some(run) = said.child("defRPr") {
            level = level.under(&Level::of_run(run, theme));
        }
        level
    }

    /// What a run's own properties say.
    fn of_run(said: &Node, theme: &Theme) -> Level {
        Level {
            size: said.number("sz").map(|size| size / 100.),
            bold: said.attr("b").map(|_| said.is("b")),
            italic: said.attr("i").map(|_| said.is("i")),
            underline: said.attr("u").map(|underline| underline != "none"),
            capitals: said.attr("cap").map(|capitals| capitals == "all"),
            color: (said.child("solidFill")).and_then(|fill| theme.color(fill, None)),
            font: (said.child("latin")).and_then(|latin| theme.font(latin.attr("typeface")?)),
            ..Level::default()
        }
    }

    /// What a list style says for each depth, over `under`.
    fn list(said: Option<&Node>, theme: &Theme, under: &Levels) -> Levels {
        let mut levels = under.clone();
        for depth in said.into_iter().flat_map(|said| &said.children) {
            let at = (depth.name.strip_prefix("lvl"))
                .and_then(|rest| rest.strip_suffix("pPr"))
                .and_then(|depth| depth.parse::<usize>().ok());
            if let Some(level) = at.and_then(|at| levels.get_mut(at.wrapping_sub(1))) {
                *level = level.under(&Level::of_paragraph(depth, theme));
            }
        }
        levels
    }
}

/// What a text box says of how its text sits in it.
#[derive(Clone, Copy, Default)]
struct Sits {
    anchor: Option<Anchor>,
    inset: [Option<f32>; 4],
    wraps: Option<bool>,
    /// The share of its size the text is shrunk to, to fit its box.
    shrunk: Option<f32>,
}

impl Sits {
    fn read(body: Option<&Node>) -> Sits {
        let Some(said) = body.and_then(|body| body.child("bodyPr")) else {
            return Sits::default();
        };
        let inset = |name: &str| said.number(name).map(|inset| inset / POINT);
        Sits {
            anchor: said.attr("anchor").map(|anchor| match anchor {
                "ctr" => Anchor::Middle,
                "b" => Anchor::Bottom,
                _ => Anchor::Top,
            }),
            inset: [inset("lIns"), inset("tIns"), inset("rIns"), inset("bIns")],
            wraps: said.attr("wrap").map(|wrap| wrap != "none"),
            shrunk: (said.child("normAutofit"))
                .map(|fit| fit.number("fontScale").unwrap_or(100_000.) / 100_000.),
        }
    }

    fn under(self, over: Sits) -> Sits {
        let mut inset = self.inset;
        for (inset, over) in inset.iter_mut().zip(over.inset) {
            *inset = over.or(*inset);
        }
        Sits {
            anchor: over.anchor.or(self.anchor),
            inset,
            wraps: over.wraps.or(self.wraps),
            shrunk: over.shrunk.or(self.shrunk),
        }
    }
}

/// A place a master or a layout keeps for a slide's shape to fill, and what it leaves it.
struct Holder {
    kind: Box<str>,
    idx: Option<u32>,
    frame: Option<Frame>,
    levels: Levels,
    sits: Sits,
}

/// What a shape says it fills: the kind of place and which one of them.
fn held(shape: &Node) -> Option<(Option<&str>, Option<u32>)> {
    let named = (shape.children.iter()).find(|child| child.name.starts_with("nv"))?;
    let holder = named.at(&["nvPr", "ph"])?;
    Some((
        holder.attr("type"),
        holder.attr("idx").and_then(|idx| idx.parse().ok()),
    ))
}

/// The kinds of place that share a master's place and text style.
fn family(kind: &str) -> &str {
    match kind {
        "title" | "ctrTitle" => "title",
        "dt" | "ftr" | "sldNum" | "hdr" => kind,
        _ => "body",
    }
}

struct Master {
    theme: Theme,
    ground: Option<Paint>,
    title: Levels,
    body: Levels,
    other: Levels,
    /// The style of text in a shape that fills no place.
    plain: Levels,
    holders: Vec<Holder>,
    shapes: Arc<[Shape]>,
}

struct Layout {
    master: Arc<Master>,
    ground: Option<Paint>,
    holders: Vec<Holder>,
    shapes: Arc<[Shape]>,
    shows_master: bool,
}

impl Layout {
    fn holder(&self, kind: Option<&str>, idx: Option<u32>) -> Option<&Holder> {
        idx.and_then(|idx| self.holders.iter().find(|holder| holder.idx == Some(idx)))
            .or_else(|| {
                let kind = kind?;
                (self.holders.iter()).find(|holder| &*holder.kind == kind)
            })
    }
}

impl Master {
    fn holder(&self, kind: &str) -> Option<&Holder> {
        (self.holders.iter()).find(|holder| family(&holder.kind) == family(kind))
    }

    fn style(&self, kind: &str) -> &Levels {
        match family(kind) {
            "title" => &self.title,
            "body" => &self.body,
            _ => &self.other,
        }
    }
}

/// Scales a group's own lengths to points on the slide.
#[derive(Clone, Copy)]
struct Scale {
    left: f32,
    top: f32,
    wide: f32,
    tall: f32,
}

const WHOLE_SLIDE: Scale = Scale {
    left: 0.,
    top: 0.,
    wide: 1. / POINT,
    tall: 1. / POINT,
};

/// Where a shape says it sits, and whether it is flipped sideways or upside down.
fn placed(said: Option<&Node>, scale: Scale) -> Option<(Frame, bool, bool)> {
    let said = said?;
    let (from, size) = (said.child("off")?, said.child("ext")?);
    let mut frame = Frame {
        x: scale.left + from.number("x")? * scale.wide,
        y: scale.top + from.number("y")? * scale.tall,
        w: size.number("cx")? * scale.wide,
        h: size.number("cy")? * scale.tall,
    };
    let turned = (said.number("rot").unwrap_or(0.) / 60_000.).rem_euclid(180.);
    if (45. ..135.).contains(&turned) {
        let (across, down) = (frame.x + frame.w / 2., frame.y + frame.h / 2.);
        frame = Frame {
            x: across - frame.h / 2.,
            y: down - frame.w / 2.,
            w: frame.h,
            h: frame.w,
        };
    }
    Some((frame, said.is("flipH"), said.is("flipV")))
}

/// The outline a shape is said to have by name, in shares of its frame.
fn outline(named: &str) -> Option<Vec<Step>> {
    use Step::{Close, Curve, Line, Move};
    let bend = 0.2239;
    let steps = match named {
        "ellipse" => vec![
            Move(0.5, 0.),
            Curve(1. - bend, 0., 1., bend, 1., 0.5),
            Curve(1., 1. - bend, 1. - bend, 1., 0.5, 1.),
            Curve(bend, 1., 0., 1. - bend, 0., 0.5),
            Curve(0., bend, bend, 0., 0.5, 0.),
        ],
        "triangle" => vec![Move(0.5, 0.), Line(1., 1.), Line(0., 1.)],
        "rtTriangle" => vec![Move(0., 0.), Line(1., 1.), Line(0., 1.)],
        "diamond" => vec![Move(0.5, 0.), Line(1., 0.5), Line(0.5, 1.), Line(0., 0.5)],
        "parallelogram" => vec![Move(0.25, 0.), Line(1., 0.), Line(0.75, 1.), Line(0., 1.)],
        "trapezoid" => vec![Move(0.25, 0.), Line(0.75, 0.), Line(1., 1.), Line(0., 1.)],
        "hexagon" => vec![
            Move(0.25, 0.),
            Line(0.75, 0.),
            Line(1., 0.5),
            Line(0.75, 1.),
            Line(0.25, 1.),
            Line(0., 0.5),
        ],
        "homePlate" => vec![
            Move(0., 0.),
            Line(0.75, 0.),
            Line(1., 0.5),
            Line(0.75, 1.),
            Line(0., 1.),
        ],
        "chevron" => vec![
            Move(0., 0.),
            Line(0.75, 0.),
            Line(1., 0.5),
            Line(0.75, 1.),
            Line(0., 1.),
            Line(0.25, 0.5),
        ],
        "rightArrow" => vec![
            Move(0., 0.25),
            Line(0.6, 0.25),
            Line(0.6, 0.),
            Line(1., 0.5),
            Line(0.6, 1.),
            Line(0.6, 0.75),
            Line(0., 0.75),
        ],
        "leftArrow" => vec![
            Move(1., 0.25),
            Line(0.4, 0.25),
            Line(0.4, 0.),
            Line(0., 0.5),
            Line(0.4, 1.),
            Line(0.4, 0.75),
            Line(1., 0.75),
        ],
        "downArrow" => vec![
            Move(0.25, 0.),
            Line(0.75, 0.),
            Line(0.75, 0.6),
            Line(1., 0.6),
            Line(0.5, 1.),
            Line(0., 0.6),
            Line(0.25, 0.6),
        ],
        "upArrow" => vec![
            Move(0.25, 1.),
            Line(0.75, 1.),
            Line(0.75, 0.4),
            Line(1., 0.4),
            Line(0.5, 0.),
            Line(0., 0.4),
            Line(0.25, 0.4),
        ],
        _ => return None,
    };
    Some(steps.into_iter().chain([Close]).collect())
}

/// The outline a shape draws for itself, in shares of a frame `wide` by `tall` in its units.
fn drawn_outline(said: &Node, wide: f32, tall: f32) -> Option<Vec<Step>> {
    let path = said.at(&["pathLst", "path"])?;
    let wide = path.number("w").filter(|wide| *wide > 0.).unwrap_or(wide);
    let tall = path.number("h").filter(|tall| *tall > 0.).unwrap_or(tall);
    if wide <= 0. || tall <= 0. {
        return None;
    }
    let points = |step: &Node| -> Vec<(f32, f32)> {
        (step.all("pt"))
            .filter_map(|point| Some((point.number("x")? / wide, point.number("y")? / tall)))
            .collect()
    };
    let mut steps = Vec::new();
    let mut last = (0., 0.);
    for step in &path.children {
        let points = points(step);
        match (&*step.name, points.as_slice()) {
            ("moveTo", [to]) => steps.push(Step::Move(to.0, to.1)),
            ("lnTo", [to]) => steps.push(Step::Line(to.0, to.1)),
            ("cubicBezTo", [a, b, to]) => steps.push(Step::Curve(a.0, a.1, b.0, b.1, to.0, to.1)),
            ("quadBezTo", [bend, to]) => {
                let toward = |from: f32, bend: f32| from + (bend - from) * 2. / 3.;
                steps.push(Step::Curve(
                    toward(last.0, bend.0),
                    toward(last.1, bend.1),
                    toward(to.0, bend.0),
                    toward(to.1, bend.1),
                    to.0,
                    to.1,
                ));
            }
            ("close", _) => steps.push(Step::Close),
            _ => return None,
        }
        if let Some(to) = points.last() {
            last = *to;
        }
    }
    (!steps.is_empty()).then_some(steps)
}

struct Reading {
    pack: Package,
    faces: Arc<Faces>,
    /// The deck's own style for text in a shape that fills no place.
    plain: Option<Node>,
    layouts: HashMap<String, Option<Arc<Layout>>>,
    masters: HashMap<String, Option<Arc<Master>>>,
}

/// What a part's shapes are read against.
struct Scene<'a> {
    pack: &'a mut Package,
    links: &'a HashMap<String, Link>,
    theme: &'a Theme,
    plain: &'a Levels,
    /// The layout whose places a slide's shapes fill.
    layout: Option<&'a Layout>,
    /// Whether these are a layout's or a master's own shapes, whose places are left out.
    backdrop: bool,
}

impl Reading {
    fn slide(&mut self, part: &str) -> Option<Slide> {
        let root = self.pack.xml(part)?;
        let links = self.pack.links(part);
        let layout = (links.values().find(|link| link.kind == "slideLayout"))
            .and_then(|link| self.layout(&link.target));
        let bare;
        let (theme, plain) = match &layout {
            Some(layout) => (&layout.master.theme, &layout.master.plain),
            None => {
                bare = (Theme::read(None, None, &self.faces), Levels::default());
                (&bare.0, &bare.1)
            }
        };
        let mut scene = Scene {
            pack: &mut self.pack,
            links: &links,
            theme,
            plain,
            layout: layout.as_deref(),
            backdrop: false,
        };
        let content = root.child("cSld")?;
        let mut shapes = Vec::new();
        let mut title = None;
        if let Some(tree) = content.child("spTree") {
            scene.shapes(tree, WHOLE_SLIDE, &mut shapes, &mut title);
        }
        let ground = (scene.ground(content))
            .or_else(|| layout.as_ref().and_then(|layout| layout.ground.clone()))
            .or_else(|| {
                layout
                    .as_ref()
                    .and_then(|layout| layout.master.ground.clone())
            })
            .unwrap_or_else(|| Paint::Solid(theme.named("bg1").unwrap_or(rgb(0xffffff))));
        let ink = theme.ink();
        let mut layers = Vec::new();
        if let Some(layout) = layout.as_ref().filter(|_| shows_backdrop(&root)) {
            if layout.shows_master {
                layers.push(layout.master.shapes.clone());
            }
            layers.push(layout.shapes.clone());
        }
        layers.push(shapes.into());
        let notes = (links.values().find(|link| link.kind == "notesSlide"))
            .and_then(|link| self.notes(&link.target));
        Some(Slide {
            title,
            notes,
            ground,
            ink,
            layers,
        })
    }

    fn notes(&mut self, part: &str) -> Option<SharedString> {
        let root = self.pack.xml(part)?;
        let tree = root.at(&["cSld", "spTree"])?;
        let body = (tree.all("sp"))
            .find(|shape| matches!(held(shape), Some((Some("body"), _))))?
            .child("txBody")?;
        let said: Vec<String> = body.all("p").map(spoken).collect();
        let said = said.join("\n");
        let said = said.trim();
        (!said.is_empty()).then(|| said.to_owned().into())
    }

    fn layout(&mut self, part: &str) -> Option<Arc<Layout>> {
        if let Some(read) = self.layouts.get(part) {
            return read.clone();
        }
        let read = self.read_layout(part).map(Arc::new);
        self.layouts.insert(part.to_owned(), read.clone());
        read
    }

    fn read_layout(&mut self, part: &str) -> Option<Layout> {
        let root = self.pack.xml(part)?;
        let links = self.pack.links(part);
        let master = (links.values().find(|link| link.kind == "slideMaster"))
            .and_then(|link| self.master(&link.target))?;
        let content = root.child("cSld")?;
        let mut scene = Scene {
            pack: &mut self.pack,
            links: &links,
            theme: &master.theme,
            plain: &master.plain,
            layout: None,
            backdrop: true,
        };
        let mut shapes = Vec::new();
        let tree = content.child("spTree");
        if let Some(tree) = tree {
            scene.shapes(tree, WHOLE_SLIDE, &mut shapes, &mut None);
        }
        let ground = scene.ground(content);
        let holders = tree.map_or_else(Vec::new, |tree| holders(tree, &master.theme));
        Some(Layout {
            ground,
            holders,
            shapes: shapes.into(),
            shows_master: shows_backdrop(&root),
            master,
        })
    }

    fn master(&mut self, part: &str) -> Option<Arc<Master>> {
        if let Some(read) = self.masters.get(part) {
            return read.clone();
        }
        let read = self.read_master(part).map(Arc::new);
        self.masters.insert(part.to_owned(), read.clone());
        read
    }

    fn read_master(&mut self, part: &str) -> Option<Master> {
        let root = self.pack.xml(part)?;
        let links = self.pack.links(part);
        let theme = (links.values().find(|link| link.kind == "theme"))
            .and_then(|link| self.pack.xml(&link.target));
        let theme = Theme::read(theme.as_ref(), root.child("clrMap"), &self.faces);
        let unsaid = Levels::default();
        let styles = root.child("txStyles");
        let style = |named: &str| {
            let said = styles.and_then(|styles| styles.child(named));
            Level::list(said, &theme, &unsaid)
        };
        let plain = Level::list(self.plain.as_ref(), &theme, &unsaid);
        let content = root.child("cSld")?;
        let mut scene = Scene {
            pack: &mut self.pack,
            links: &links,
            theme: &theme,
            plain: &plain,
            layout: None,
            backdrop: true,
        };
        let mut shapes = Vec::new();
        let tree = content.child("spTree");
        if let Some(tree) = tree {
            scene.shapes(tree, WHOLE_SLIDE, &mut shapes, &mut None);
        }
        let ground = scene.ground(content);
        Some(Master {
            ground,
            title: style("titleStyle"),
            body: style("bodyStyle"),
            other: style("otherStyle"),
            holders: tree.map_or_else(Vec::new, |tree| holders(tree, &theme)),
            shapes: shapes.into(),
            plain,
            theme,
        })
    }
}

/// Whether a slide or a layout shows the shapes of what it is built on.
fn shows_backdrop(root: &Node) -> bool {
    root.attr("showMasterSp") != Some("0")
}

/// The places the shapes of a master's or a layout's `tree` keep.
fn holders(tree: &Node, theme: &Theme) -> Vec<Holder> {
    (tree.children.iter())
        .filter_map(|shape| {
            let (kind, idx) = held(shape)?;
            let body = shape.child("txBody");
            let own = body.and_then(|body| body.child("lstStyle"));
            Some(Holder {
                kind: kind.unwrap_or("body").into(),
                idx,
                frame: placed(shape.at(&["spPr", "xfrm"]), WHOLE_SLIDE).map(|(frame, ..)| frame),
                levels: Level::list(own, theme, &Levels::default()),
                sits: Sits::read(body),
            })
        })
        .collect()
}

/// A paragraph's words alone.
fn spoken(paragraph: &Node) -> String {
    let mut said = String::new();
    for part in &paragraph.children {
        match &*part.name {
            "r" | "fld" => said.push_str(part.child("t").map_or("", |text| &text.text)),
            "br" => said.push('\n'),
            _ => {}
        }
    }
    said
}

impl<'a> Scene<'a> {
    fn ground(&mut self, content: &Node) -> Option<Paint> {
        let ground = content.child("bg")?;
        if let Some(said) = ground.child("bgPr") {
            return self.theme.paint(said, None, self.links, self.pack)?;
        }
        (ground.child("bgRef"))
            .and_then(|named| self.theme.color(named, None))
            .map(Paint::Solid)
    }

    /// Reads the shapes of `tree` into `shapes`, and the slide's title into `title`.
    fn shapes(
        &mut self,
        tree: &Node,
        scale: Scale,
        shapes: &mut Vec<Shape>,
        title: &mut Option<SharedString>,
    ) {
        for said in &tree.children {
            match &*said.name {
                "sp" | "cxnSp" => shapes.extend(self.shape(said, scale, title)),
                "pic" => shapes.extend(self.picture(said, scale)),
                "graphicFrame" => shapes.extend(self.framed(said, scale)),
                "grpSp" => {
                    let inner = said.at(&["grpSpPr", "xfrm"]).and_then(|said| {
                        let (frame, ..) = placed(Some(said), scale)?;
                        let (from, size) = (said.child("chOff")?, said.child("chExt")?);
                        let wide = frame.w / size.number("cx").filter(|wide| *wide > 0.)?;
                        let tall = frame.h / size.number("cy").filter(|tall| *tall > 0.)?;
                        Some(Scale {
                            left: frame.x - from.number("x")? * wide,
                            top: frame.y - from.number("y")? * tall,
                            wide,
                            tall,
                        })
                    });
                    self.shapes(said, inner.unwrap_or(scale), shapes, title);
                }
                "AlternateContent" => {
                    let known = said.child("Fallback").or_else(|| said.child("Choice"));
                    if let Some(known) = known {
                        self.shapes(known, scale, shapes, title);
                    }
                }
                _ => {}
            }
        }
    }

    /// The kind of place a shape fills, and that place in the slide's layout and its master.
    fn fills(&self, shape: &Node) -> Option<Filled<'a>> {
        let (kind, idx) = held(shape)?;
        let in_layout = self.layout.and_then(|layout| layout.holder(kind, idx));
        let kind = kind
            .or(in_layout.map(|holder| &*holder.kind))
            .unwrap_or("body");
        Some(Filled {
            in_layout,
            in_master: self.layout.and_then(|layout| layout.master.holder(kind)),
            style: self.layout.map(|layout| layout.master.style(kind)),
            kind: kind.into(),
        })
    }

    /// Where a shape sits: where it says, or else where the place it fills is kept.
    fn sits_at(
        &self,
        said: Option<&Node>,
        filled: Option<&Filled<'a>>,
        scale: Scale,
    ) -> Option<(Frame, bool, bool)> {
        placed(said, scale).or_else(|| {
            let filled = filled?;
            let kept = (filled.in_layout.and_then(|holder| holder.frame))
                .or(filled.in_master.and_then(|holder| holder.frame))?;
            Some((kept, false, false))
        })
    }

    fn shape(
        &mut self,
        said: &Node,
        scale: Scale,
        title: &mut Option<SharedString>,
    ) -> Option<Shape> {
        let filled = self.fills(said);
        if filled.is_some() && self.backdrop {
            return None;
        }
        let look = said.child("spPr");
        let (frame, sideways, upside_down) = self.sits_at(
            look.and_then(|look| look.child("xfrm")),
            filled.as_ref(),
            scale,
        )?;
        let styled = said.child("style");
        let styled_as = |named: &str| -> Option<Rgba> {
            let styled = styled?.child(named)?;
            (styled.number("idx").unwrap_or(0.) > 0.)
                .then(|| self.theme.color(styled, None))
                .flatten()
        };
        let lettered = (styled.and_then(|styled| styled.child("fontRef")))
            .and_then(|font| self.theme.color(font, None));
        let fill_style = styled_as("fillRef");
        let fill = (look
            .and_then(|look| self.theme.paint(look, fill_style, self.links, self.pack)))
        .unwrap_or_else(|| fill_style.filter(|_| filled.is_none()).map(Paint::Solid));
        let line = match look.and_then(|look| look.child("ln")) {
            Some(said) if said.child("noFill").is_some() => None,
            Some(said) => (said.child("solidFill"))
                .and_then(|fill| self.theme.color(fill, styled_as("lnRef")))
                .or_else(|| styled_as("lnRef"))
                .map(|color| Stroke {
                    color,
                    width: said.number("w").map_or(0.75, |width| width / POINT),
                }),
            None => styled_as("lnRef").map(|color| Stroke { color, width: 0.75 }),
        };
        let preset = look.and_then(|look| look.child("prstGeom"));
        let named = preset
            .and_then(|preset| preset.attr("prst"))
            .unwrap_or("rect");
        let flipped = |steps: Vec<Step>| -> Arc<[Step]> {
            let across = |x: f32| if sideways { 1. - x } else { x };
            let down = |y: f32| if upside_down { 1. - y } else { y };
            (steps.into_iter())
                .map(|step| match step {
                    Step::Move(x, y) => Step::Move(across(x), down(y)),
                    Step::Line(x, y) => Step::Line(across(x), down(y)),
                    Step::Curve(ax, ay, bx, by, x, y) => Step::Curve(
                        across(ax),
                        down(ay),
                        across(bx),
                        down(by),
                        across(x),
                        down(y),
                    ),
                    Step::Close => Step::Close,
                })
                .collect()
        };
        let own_outline = look
            .and_then(|look| look.child("custGeom"))
            .and_then(|drawn| drawn_outline(drawn, frame.w / scale.wide, frame.h / scale.tall));
        let form = if let Some(steps) = own_outline {
            Form::Outline(flipped(steps))
        } else if &*said.name == "cxnSp" || named == "line" || named.contains("Connector") {
            Form::Line {
                rises: sideways != upside_down,
            }
        } else if let Some(steps) = outline(named) {
            Form::Outline(flipped(steps))
        } else if named.to_ascii_lowercase().contains("round") {
            let share = (preset.and_then(|preset| preset.at(&["avLst", "gd"])))
                .and_then(|guide| {
                    guide
                        .attr("fmla")?
                        .strip_prefix("val ")?
                        .parse::<f32>()
                        .ok()
                })
                .map_or(0.16667, |share| share / 100_000.);
            Form::Box(share.clamp(0., 0.5))
        } else {
            Form::Box(0.)
        };
        let body = said.child("txBody");
        let text = body.and_then(|body| {
            let own_list = body.child("lstStyle");
            let (levels, sits) = match &filled {
                Some(filled) => {
                    let mut levels = filled.style.unwrap_or(self.plain).clone();
                    let mut sits = Sits::default();
                    for holder in [filled.in_master, filled.in_layout].into_iter().flatten() {
                        for (level, held) in levels.iter_mut().zip(&holder.levels) {
                            *level = level.under(held);
                        }
                        sits = sits.under(holder.sits);
                    }
                    (levels, sits)
                }
                None => {
                    let mut levels = self.plain.clone();
                    for level in &mut levels {
                        level.color = lettered.or(level.color);
                    }
                    (levels, Sits::default())
                }
            };
            let levels = Level::list(own_list, self.theme, &levels);
            let sits = sits.under(Sits::read(Some(body)));
            self.text(body, &levels, sits, self.theme.ink())
        });
        if filled
            .as_ref()
            .is_some_and(|filled| family(&filled.kind) == "title")
            && title.is_none()
        {
            *title = text.as_ref().map(|text| {
                let lines: Vec<&str> = (text.paragraphs.iter())
                    .map(|paragraph| paragraph.text.trim())
                    .filter(|line| !line.is_empty())
                    .collect();
                lines.join(" ").replace('\n', " ").into()
            });
        }
        let drawn = fill.is_some() || line.is_some() || text.is_some();
        drawn.then_some(Shape {
            frame,
            form,
            fill,
            line,
            text,
        })
    }

    fn text(&self, body: &Node, levels: &Levels, sits: Sits, ink: Rgba) -> Option<TextBox> {
        let shrunk = sits.shrunk.unwrap_or(1.);
        let mut counted = [0u32; 9];
        let mut paragraphs = Vec::new();
        for said in body.all("p") {
            let own = said.child("pPr");
            let depth = (own.and_then(|own| own.attr("lvl")))
                .and_then(|depth| depth.parse::<usize>().ok())
                .unwrap_or(0)
                .min(8);
            let mut level = levels.get(depth).cloned().unwrap_or_default();
            if let Some(own) = own {
                level = level.under(&Level::of_paragraph(own, self.theme));
            }
            let mut text = String::new();
            let mut inks: Vec<(Range<usize>, Ink)> = Vec::new();
            let mut first: Option<Level> = None;
            for part in &said.children {
                match &*part.name {
                    "r" | "fld" => {
                        let words = part.child("t").map_or("", |text| &text.text);
                        if words.is_empty() {
                            continue;
                        }
                        let run = match part.child("rPr") {
                            Some(own) => level.under(&Level::of_run(own, self.theme)),
                            None => level.clone(),
                        };
                        let run_ink = Ink {
                            size: run.size.unwrap_or(PLAIN_SIZE) * shrunk,
                            color: run.color.unwrap_or(ink),
                            bold: run.bold.unwrap_or(false),
                            italic: run.italic.unwrap_or(false),
                            underline: run.underline.unwrap_or(false),
                        };
                        let from = text.len();
                        match run.capitals {
                            Some(true) => text.push_str(&words.to_uppercase()),
                            _ => text.push_str(words),
                        }
                        match inks.last_mut() {
                            Some((range, last)) if *last == run_ink => range.end = text.len(),
                            _ => inks.push((from..text.len(), run_ink)),
                        }
                        first.get_or_insert(run);
                    }
                    "br" => text.push('\n'),
                    _ => {}
                }
            }
            let ended = (said.child("endParaRPr"))
                .map(|ended| level.under(&Level::of_run(ended, self.theme)));
            let set = first.or(ended).unwrap_or_else(|| level.clone());
            let size = set.size.unwrap_or(PLAIN_SIZE) * shrunk;
            let empty = text.trim().is_empty();
            let bullet = match level.bullet.as_ref().filter(|_| !empty) {
                Some(Bullet::Mark(mark)) => Some(mark.clone()),
                Some(Bullet::Number) => {
                    let mut deeper = counted.iter_mut().skip(depth);
                    let count = deeper.next().map_or(1, |count| {
                        *count += 1;
                        *count
                    });
                    deeper.for_each(|count| *count = 0);
                    Some(format!("{count}.").into())
                }
                Some(Bullet::None) | None => None,
            };
            if !matches!(level.bullet, Some(Bullet::Number)) && !empty {
                counted.iter_mut().skip(depth).for_each(|count| *count = 0);
            }
            paragraphs.push(Paragraph {
                text: text.into(),
                inks,
                font: set.font,
                size,
                align: level.align.unwrap_or(Align::Left),
                hang: bullet
                    .as_ref()
                    .map_or(0., |_| level.hang.unwrap_or(0.).max(0.)),
                bullet,
                margin: level.margin.unwrap_or(0.).max(0.),
                leading: level.leading.unwrap_or(1.),
                before: match level.before {
                    Some((share, true)) => share * size,
                    Some((points, false)) => points,
                    None => 0.,
                },
            });
        }
        while paragraphs
            .last()
            .is_some_and(|last| last.text.trim().is_empty())
        {
            paragraphs.pop();
        }
        let mut inset = PLAIN_INSET;
        for (inset, said) in inset.iter_mut().zip(sits.inset) {
            *inset = said.unwrap_or(*inset);
        }
        (paragraphs
            .iter()
            .any(|paragraph| !paragraph.text.trim().is_empty()))
        .then(|| TextBox {
            paragraphs,
            anchor: sits.anchor.unwrap_or(Anchor::Top),
            inset,
            wraps: sits.wraps.unwrap_or(true),
        })
    }

    fn picture(&mut self, said: &Node, scale: Scale) -> Option<Shape> {
        let filled = self.fills(said);
        if filled.is_some() && self.backdrop {
            return None;
        }
        let look = said.child("spPr");
        let (frame, ..) = self.sits_at(
            look.and_then(|look| look.child("xfrm")),
            filled.as_ref(),
            scale,
        )?;
        let fill = said.child("blipFill")?;
        let image = (fill.child("blip"))
            .and_then(|blip| self.links.get(blip.linked("embed")?))
            .map(|link| link.target.clone())
            .and_then(|part| self.pack.picture(&part));
        let crop = fill.child("srcRect").map_or([0.; 4], |cut| {
            ["l", "t", "r", "b"].map(|side| cut.number(side).unwrap_or(0.) / 100_000.)
        });
        let round = (look.and_then(|look| look.child("prstGeom")))
            .and_then(|preset| preset.attr("prst"))
            .map_or(0., |named| match named {
                "ellipse" => 0.5,
                named if named.contains("ound") => 0.16667,
                _ => 0.,
            });
        Some(Shape {
            frame,
            form: match image {
                Some(image) => Form::Picture { image, crop, round },
                None => Form::Unshown(Unshown::Picture),
            },
            fill: None,
            line: None,
            text: None,
        })
    }

    /// A table, or the name of whatever else the frame holds.
    fn framed(&mut self, said: &Node, scale: Scale) -> Option<Shape> {
        let (frame, ..) = placed(said.child("xfrm"), scale)?;
        let inside = said.at(&["graphic", "graphicData"])?;
        let form = match inside.child("tbl") {
            Some(table) => Form::Table(self.table(table)),
            None => Form::Unshown(match inside.attr("uri").unwrap_or_default() {
                kind if kind.ends_with("/chart") => Unshown::Chart,
                kind if kind.ends_with("/diagram") => Unshown::Diagram,
                _ => Unshown::Object,
            }),
        };
        Some(Shape {
            frame,
            form,
            fill: None,
            line: None,
            text: None,
        })
    }

    /// A table in the look PowerPoint gives one unless told otherwise: a heading row in the
    /// first accent, and its rows banded in tints of it.
    fn table(&mut self, said: &Node) -> Table {
        let look = said.child("tblPr");
        let accent = self.theme.named("accent1").unwrap_or(rgb(0x4472c4));
        let ground = self.theme.named("bg1").unwrap_or(rgb(0xffffff));
        let tint = |share: f32| Rgba {
            r: accent.r * share + ground.r * (1. - share),
            g: accent.g * share + ground.g * (1. - share),
            b: accent.b * share + ground.b * (1. - share),
            a: 1.,
        };
        let heads = look.is_some_and(|look| look.is("firstRow"));
        let bands = look.is_some_and(|look| look.is("bandRow"));
        let columns: Vec<f32> = (said.child("tblGrid").into_iter())
            .flat_map(|grid| grid.all("gridCol"))
            .map(|column| column.number("w").unwrap_or(0.) / POINT)
            .collect();
        let mut rows = Vec::new();
        for (at, row) in said.all("tr").enumerate() {
            let head = heads && at == 0;
            let banded = bands && (at + usize::from(!heads)) % 2 == 1;
            let mut plain = self.plain.clone();
            for level in &mut plain {
                level.size = Some(PLAIN_SIZE);
                level.bold = Some(head);
                level.color = None;
            }
            let mut cells = Vec::new();
            for cell in row.all("tc") {
                let own = cell.child("tcPr");
                let said_fill =
                    own.and_then(|own| self.theme.paint(own, None, self.links, self.pack));
                let fill = said_fill.unwrap_or_else(|| {
                    Some(Paint::Solid(tint(match (head, banded) {
                        (true, _) => 1.,
                        (false, true) => 0.2,
                        (false, false) => 0.1,
                    })))
                });
                let inset = |name: &str, plain: f32| {
                    Some(
                        own.and_then(|own| own.number(name))
                            .map_or(plain, |inset| inset / POINT),
                    )
                };
                let sits = Sits {
                    anchor: own
                        .and_then(|own| own.attr("anchor"))
                        .map(|anchor| match anchor {
                            "ctr" => Anchor::Middle,
                            "b" => Anchor::Bottom,
                            _ => Anchor::Top,
                        }),
                    inset: [
                        inset("marL", PLAIN_INSET[0]),
                        inset("marT", PLAIN_INSET[1]),
                        inset("marR", PLAIN_INSET[2]),
                        inset("marB", PLAIN_INSET[3]),
                    ],
                    ..Sits::default()
                };
                let ink = if head { ground } else { self.theme.ink() };
                cells.push(TableCell {
                    span: match cell.is("hMerge") {
                        true => 0,
                        false => (cell.attr("gridSpan"))
                            .and_then(|span| span.parse().ok())
                            .unwrap_or(1),
                    },
                    fill,
                    text: (cell.child("txBody"))
                        .filter(|_| !cell.is("vMerge"))
                        .and_then(|body| self.text(body, &plain, sits, ink)),
                });
            }
            rows.push(TableRow {
                height: row.number("h").unwrap_or(0.) / POINT,
                cells,
            });
        }
        Table {
            columns,
            rows,
            rule: ground,
        }
    }
}

/// The places a slide's shape fills, and the style its master gives text in such a place.
struct Filled<'a> {
    kind: Box<str>,
    in_layout: Option<&'a Holder>,
    in_master: Option<&'a Holder>,
    style: Option<&'a Levels>,
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::{Deck, Faces};

    /// A paragraph that mixes a large run with a small one keeps each run's own size, so the
    /// small words are not set large and pushed onto lines of their own.
    #[test]
    fn mixed_runs_keep_their_sizes() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let mut zip = zip::ZipWriter::new(file.reopen().unwrap());
        let parts = [
            (
                "ppt/presentation.xml",
                r#"<p:presentation xmlns:p="p" xmlns:r="r"><p:sldIdLst><p:sldId r:id="s1"/></p:sldIdLst><p:sldSz cx="12192000" cy="6858000"/></p:presentation>"#,
            ),
            (
                "ppt/_rels/presentation.xml.rels",
                r#"<Relationships><Relationship Id="s1" Type="x/slide" Target="slides/slide1.xml"/></Relationships>"#,
            ),
            (
                "ppt/slides/slide1.xml",
                r#"<p:sld xmlns:p="p" xmlns:a="a"><p:cSld><p:spTree><p:sp><p:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="2024786" cy="548640"/></a:xfrm></p:spPr><p:txBody><a:bodyPr anchor="ctr"/><a:p><a:r><a:rPr sz="2600" b="1"/><a:t>1 or N repos</a:t></a:r><a:r><a:rPr sz="1400"/><a:t> attached</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#,
            ),
        ];
        for (name, xml) in parts {
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(xml.as_bytes()).unwrap();
        }
        zip.finish().unwrap();

        let deck = Deck::read(file.path(), Faces::new(Vec::new())).unwrap();
        let shape = &deck.slides[0].layers.last().unwrap()[0];
        let paragraph = &shape.text.as_ref().unwrap().paragraphs[0];
        let sizes: Vec<(Option<&str>, f32)> = (paragraph.inks.iter())
            .map(|(range, ink)| (paragraph.text.get(range.clone()), ink.size))
            .collect();
        assert_eq!(
            sizes,
            [(Some("1 or N repos"), 26.), (Some(" attached"), 14.)]
        );
        assert_eq!(paragraph.size, 26.);
    }
}
