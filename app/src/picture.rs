//! A picture shown properly: over the whole window, as large as the window lets it
//! be, with a way to keep a copy in Downloads.

use crate::ui::Clicks;
use sikemux_calls::account::AccountPictureParams;
use sikemux_calls::remote_image::ImageParams;
use sikemux_calls::remote_image::PictureData;
use sikemux_calls::stash::StashItemParams;
use std::collections::HashMap;
use std::future::Future;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::panic::Location;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::rc::Rc;
use std::sync::Arc;

use base64::Engine;
use gpui_kit::component::WindowExt;
use gpui_kit::{
    div, img, px, size, AnyElement, App, Asset, AvailableSpace, Bounds, Context, Corners,
    DevicePixels, Div, Element, ElementId, FontWeight, Global, GlobalElementId, Hsla, Image,
    ImageCacheError, ImageFormat, ImageSource, ImgResourceLoader, InspectorElementId,
    InteractiveElement, IntoElement, LayoutId, ObjectFit, ParentElement, Pixels, RenderImage,
    Resource, SharedString, Size, Style as LayoutStyle, Styled, StyledImage, SvgSize, WeakEntity,
    Window,
};
use tokio::sync::mpsc;

use crate::core::{Ask, Target};
use crate::icons::Icon;
use crate::reads::Read;
use crate::theme;
use crate::theme::{SPACE_2, SPACE_3, SPACE_4, SPACE_6, TEXT_SM, TEXT_XS};
use crate::ui::{self, Button, Variant};
use crate::workbench::Workbench;
use sikemux_calls::call;
use sikemux_git::files::FileCopyIntoParams;
use sikemux_git::files::FileWriteBytesParams;

/// A picture from a file, one an agent sent as bytes, or one on the web.
#[derive(Clone)]
pub enum Picture {
    File(PathBuf),
    Sent {
        name: SharedString,
        image: Arc<Image>,
    },
    Remote(Remote),
}

/// A picture the core fetches: one on the web, since only it knows which addresses are safe
/// to reach, or one in the account's Stash.
#[derive(Clone)]
pub struct Remote {
    url: SharedString,
    stashed: bool,
    asks: mpsc::UnboundedSender<Ask>,
}

impl Remote {
    pub fn new(url: impl Into<SharedString>, asks: mpsc::UnboundedSender<Ask>) -> Self {
        Remote {
            url: url.into(),
            stashed: false,
            asks,
        }
    }

    /// The picture stash item `id` holds.
    pub fn stashed(id: impl Into<SharedString>, asks: mpsc::UnboundedSender<Ask>) -> Self {
        Remote {
            url: id.into(),
            stashed: true,
            asks,
        }
    }

    pub(crate) fn fetch(
        &self,
    ) -> Pin<Box<dyn Future<Output = Result<PictureData, String>> + Send>> {
        let here = Target::here(&self.asks);
        match self.stashed {
            true => Box::pin(here.request_typed::<call::StashPicture>(StashItemParams {
                id: self.url.to_string(),
            })),
            false => Box::pin(here.request_typed::<call::RemoteImage>(ImageParams {
                url: self.url.to_string(),
            })),
        }
    }

    fn image(&self) -> impl std::future::Future<Output = Result<Arc<Image>, ImageCacheError>> {
        let fetched = self.fetch();
        async move {
            let answer = fetched
                .await
                .map_err(|error| ImageCacheError::Asset(error.into()))?;
            decode(&answer.mime, &answer.data)
                .ok_or_else(|| ImageCacheError::Asset("Couldn't load the picture".into()))
        }
    }
}

impl Hash for Remote {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.url.hash(state);
        self.stashed.hash(state);
    }
}

/// GPUI's loader for a picture on the web: it asks the core, then draws what came back as
/// it draws any other picture.
enum Fetched {}

impl Asset for Fetched {
    type Source = Remote;
    type Output = Result<Arc<RenderImage>, ImageCacheError>;

    fn load(
        remote: Remote,
        cx: &mut App,
    ) -> impl std::future::Future<Output = Self::Output> + Send + 'static {
        let (renderer, image) = (cx.svg_renderer(), remote.image());
        async move {
            image
                .await?
                .to_image_data(renderer)
                .map_err(|error| ImageCacheError::Other(Arc::new(error)))
        }
    }
}

/// A picture decoded to no more than `longest` pixels along its longer side, for drawing it
/// small: a screenshot holds tens of megabytes decoded, and as much again as its texture.
#[derive(Clone, Hash)]
struct Thumb {
    picture: Shrunk,
    longest: u32,
}

#[derive(Clone, Hash)]
enum Shrunk {
    File(PathBuf),
    Sent(Arc<Image>),
    Remote(Remote),
}

#[derive(Clone)]
struct DecodedThumb {
    image: Arc<RenderImage>,
    scale: f32,
}

/// GPUI's loader for a thumbnail, which decodes the picture once and keeps only its
/// shrunk copy.
enum Thumbnail {}

/// How many thumbnails decode at once: each holds its whole picture until it is shrunk, so
/// twenty pasted together would otherwise hold twenty screenshots at their full size.
static DECODING: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

impl Asset for Thumbnail {
    type Source = Thumb;
    type Output = Result<DecodedThumb, ImageCacheError>;

    fn load(
        thumb: Thumb,
        cx: &mut App,
    ) -> impl std::future::Future<Output = Self::Output> + Send + 'static {
        let renderer = cx.svg_renderer();
        async move {
            let unreadable = |error: String| ImageCacheError::Asset(error.into());
            let image = match thumb.picture {
                Shrunk::File(path) => {
                    let _decoding = DECODING.acquire().await;
                    let read =
                        std::fs::read(path).map_err(|error| unreadable(error.to_string()))?;
                    return shrink(&read, thumb.longest)
                        .map(|image| DecodedThumb { image, scale: 1.0 })
                        .map_err(unreadable);
                }
                Shrunk::Sent(image) => image,
                Shrunk::Remote(remote) => {
                    let image = remote.image().await?;
                    if !shrinks(image.format) {
                        let scale = if image.format == ImageFormat::Svg {
                            2.0
                        } else {
                            1.0
                        };
                        let rendered = image
                            .to_image_data(renderer)
                            .map_err(|error| ImageCacheError::Other(Arc::new(error)))?;
                        return Ok(DecodedThumb {
                            image: rendered,
                            scale,
                        });
                    }
                    image
                }
            };
            let _decoding = DECODING.acquire().await;
            shrink(&image.bytes, thumb.longest)
                .map(|image| DecodedThumb { image, scale: 1.0 })
                .map_err(unreadable)
        }
    }
}

#[derive(Clone, Hash)]
struct SvgSpec {
    path: PathBuf,
    width: u32,
    height: Option<u32>,
}

enum SvgThumb {}

impl Asset for SvgThumb {
    type Source = SvgSpec;
    type Output = Result<Arc<RenderImage>, ImageCacheError>;

    fn load(
        spec: SvgSpec,
        cx: &mut App,
    ) -> impl std::future::Future<Output = Self::Output> + Send + 'static {
        let renderer = cx.svg_renderer();
        async move {
            let bytes = std::fs::read(&spec.path)
                .map_err(|error| ImageCacheError::Asset(error.to_string().into()))?;
            let parsed = renderer.parse_svg(&bytes)?;
            let target = match spec.height {
                Some(height) => SvgSize::ExactSize(size(
                    DevicePixels(spec.width as i32),
                    DevicePixels(height as i32),
                )),
                None => SvgSize::Size(size(
                    DevicePixels(spec.width as i32),
                    DevicePixels(spec.width as i32),
                )),
            };
            Ok(renderer.render_parsed(&parsed, target)?)
        }
    }
}

/// The picture in `bytes` no larger than `longest` along its longer side.
fn shrink(bytes: &[u8], longest: u32) -> Result<Arc<RenderImage>, String> {
    let decoded = match jpeg_near(bytes, longest) {
        Some(decoded) => decoded,
        None => image::load_from_memory(bytes).map_err(|error| error.to_string())?,
    };
    let fitted = match decoded.width().max(decoded.height()) > longest {
        true => decoded.thumbnail(longest, longest),
        false => decoded,
    };
    let mut pixels = fitted.into_rgba8();
    for pixel in pixels.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Ok(Arc::new(RenderImage::new([image::Frame::new(pixels)])))
}

/// A JPEG decoded at an eighth, a quarter or half its size, the smallest still at least
/// `longest` along one side, so its whole picture is never held; none for other pictures.
fn jpeg_near(bytes: &[u8], longest: u32) -> Option<image::DynamicImage> {
    if image::guess_format(bytes).ok()? != image::ImageFormat::Jpeg {
        return None;
    }
    let mut decoder = jpeg_decoder::Decoder::new(bytes);
    let side = longest.min(u32::from(u16::MAX)) as u16;
    let (width, height) = decoder.scale(side, side).ok()?;
    let format = decoder.info()?.pixel_format;
    let pixels = decoder.decode().ok()?;
    let (width, height) = (u32::from(width), u32::from(height));
    match format {
        jpeg_decoder::PixelFormat::RGB24 => {
            image::RgbImage::from_raw(width, height, pixels).map(Into::into)
        }
        jpeg_decoder::PixelFormat::L8 => {
            image::GrayImage::from_raw(width, height, pixels).map(Into::into)
        }
        _ => None,
    }
}

/// Whether a picture of this kind is shown from a shrunk copy when drawn small. Animations and
/// drawings are not: a thumbnail would hold one still frame, and a drawing costs little.
fn shrinks(format: ImageFormat) -> bool {
    matches!(
        format,
        ImageFormat::Png
            | ImageFormat::Jpeg
            | ImageFormat::Webp
            | ImageFormat::Bmp
            | ImageFormat::Tiff
    )
}

impl From<PathBuf> for Picture {
    fn from(path: PathBuf) -> Self {
        Picture::File(path)
    }
}

/// The account's picture, and the hash the core named the one asked for by.
#[derive(Default)]
pub struct AccountPicture {
    image: Option<Arc<Image>>,
    hash: Option<String>,
}

impl AccountPicture {
    pub fn image(&self) -> Option<Arc<Image>> {
        self.image.clone()
    }

    /// Asks the core for the picture named `hash` when it is not the one held.
    pub fn follow(&mut self, hash: Option<String>, asks: &mpsc::UnboundedSender<Ask>) {
        if hash == self.hash {
            return;
        }
        self.image = None;
        if let Some(hash) = &hash {
            Target::here(asks).watch::<call::AccountPicture>(
                Read::Picture,
                AccountPictureParams { hash: hash.clone() },
            );
        }
        self.hash = hash;
    }

    /// Keeps the picture `accountPicture` answered with.
    pub fn read(&mut self, picture: Option<PictureData>) {
        self.image = picture.and_then(|picture| decode(&picture.mime, &picture.data));
    }
}

enum LogoState {
    Loading,
    Ready(Option<Arc<Image>>),
}

#[derive(Default)]
pub struct OrgLogos {
    wanted: HashMap<String, String>,
    logos: HashMap<String, LogoState>,
}

impl Global for OrgLogos {}

impl OrgLogos {
    pub fn image(&self, org_id: &str) -> Option<Arc<Image>> {
        let logo = self.wanted.get(org_id)?;
        match self.logos.get(logo) {
            Some(LogoState::Ready(image)) => image.clone(),
            _ => None,
        }
    }

    pub fn follow(&mut self, orgs: &[sikemux_view::device::AccountOrg]) -> Vec<String> {
        let wanted: HashMap<String, String> = orgs
            .iter()
            .filter_map(|org| Some((org.id.clone(), org.logo.clone()?)))
            .collect();
        if wanted == self.wanted {
            return Vec::new();
        }
        self.wanted = wanted;
        self.logos
            .retain(|logo, _| self.wanted.values().any(|wanted| wanted == logo));
        let mut fetch = Vec::new();
        for logo in self.wanted.values() {
            if !self.logos.contains_key(logo) {
                self.logos.insert(logo.clone(), LogoState::Loading);
                fetch.push(logo.clone());
            }
        }
        fetch
    }

    pub fn finish(&mut self, logo: &str, image: Option<Arc<Image>>) -> bool {
        if !self.wanted.values().any(|wanted| wanted == logo) {
            return false;
        }
        let loaded = image.is_some();
        self.logos.insert(logo.to_owned(), LogoState::Ready(image));
        loaded
    }
}

/// A picture as its type and its bytes in base64.
pub fn decode(mime: &str, base64: &str) -> Option<Arc<Image>> {
    let format = match mime {
        "image/x-icon" | "image/vnd.microsoft.icon" => ImageFormat::Ico,
        mime => ImageFormat::from_mime_type(mime)?,
    };
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(base64)
        .ok()?;
    Some(Arc::new(Image::from_bytes(format, bytes)))
}

impl Picture {
    /// A picture an agent sent, named by its type since nothing else names it.
    pub fn sent(mime: &str, base64: &str) -> Option<Self> {
        let kind: String = mime
            .rsplit('/')
            .next()
            .and_then(|kind| kind.split('+').next())
            .unwrap_or_default()
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .collect();
        let kind = if kind.is_empty() {
            "png".to_owned()
        } else {
            kind
        };
        Some(Picture::Sent {
            name: format!("attachment.{kind}").into(),
            image: decode(mime, base64)?,
        })
    }

    pub fn name(&self) -> SharedString {
        match self {
            Picture::File(path) => path
                .file_name()
                .map_or_else(|| path.to_string_lossy(), |name| name.to_string_lossy())
                .into_owned()
                .into(),
            Picture::Sent { name, .. } => name.clone(),
            Picture::Remote(remote) => remote
                .url
                .split(['?', '#'])
                .next()
                .and_then(|path| path.rsplit('/').next())
                .filter(|name| !name.is_empty())
                .unwrap_or("picture")
                .to_owned()
                .into(),
        }
    }

    /// The picture as `img` draws it no larger than `longest` points: from a copy decoded at
    /// twice that, for a sharp screen, where it would otherwise be decoded whole.
    pub fn source_at(&self, longest: Pixels) -> ImageSource {
        let Some(thumb) = self.thumb(longest) else {
            return self.source();
        };
        ImageSource::Custom(Arc::new(move |window, cx| {
            let image = window
                .use_asset::<Thumbnail>(&thumb, cx)
                .map(|result| result.map(|decoded| decoded.image));
            if let Some(Ok(image)) = &image {
                cx.decoded_image_drawn::<Thumbnail>(&thumb, image);
            }
            image
        }))
    }

    pub fn fitted_view(
        &self,
        max_width: Pixels,
        explicit: (Option<Pixels>, Option<Pixels>),
        fallback: impl Fn() -> AnyElement + 'static,
    ) -> AnyElement {
        let source = self.fitted_source(max_width, explicit);
        FittedPicture {
            key: source.cache_key(),
            source,
            max_width,
            explicit,
            fallback: Rc::new(fallback),
        }
        .into_any_element()
    }

    fn fitted_source(
        &self,
        max_width: Pixels,
        explicit: (Option<Pixels>, Option<Pixels>),
    ) -> FittedSource {
        let target_longest = match explicit {
            (Some(w), Some(h)) => w.max(h).min(max_width),
            (Some(w), None) => w.min(max_width),
            (None, Some(h)) => h.min(max_width),
            (None, None) => max_width,
        };
        if let Picture::File(path) = self {
            if format_of(path) == Some(ImageFormat::Svg) {
                if let Some(w) = explicit.0 {
                    let w = (f32::from(w.min(max_width)) * 2.).ceil().max(1.) as u32;
                    let h = explicit
                        .1
                        .map(|h| (f32::from(h) * 2.).ceil().max(1.) as u32);
                    return FittedSource::Svg(SvgSpec {
                        path: path.clone(),
                        width: w,
                        height: h,
                    });
                }
                return FittedSource::File {
                    resource: Resource::Path(Arc::from(path.as_path())),
                    scale: 2.0,
                };
            }
        }
        if let Some(thumb) = self.thumb(target_longest) {
            return FittedSource::Thumb(thumb);
        }
        match self {
            Picture::File(path) => FittedSource::File {
                resource: Resource::Path(Arc::from(path.as_path())),
                scale: 1.0,
            },
            Picture::Sent { image, .. } => FittedSource::Sent(image.clone()),
            Picture::Remote(remote) => FittedSource::Remote(remote.clone()),
        }
    }

    fn thumb(&self, longest: Pixels) -> Option<Thumb> {
        let picture = match self {
            Picture::File(path) if format_of(path).is_some_and(shrinks) => {
                Shrunk::File(path.clone())
            }
            Picture::Sent { image, .. } if shrinks(image.format) => Shrunk::Sent(image.clone()),
            Picture::Remote(remote) => Shrunk::Remote(remote.clone()),
            _ => return None,
        };
        Some(Thumb {
            picture,
            longest: (f32::from(longest) * 2.).ceil() as u32,
        })
    }

    /// The size its thumbnail draws at inside `room`: known before the thumbnail loads for a
    /// file or a sent picture, and after it loads for one on the web.
    fn fitted(&self, room: Size<Pixels>, cx: &mut App) -> Option<Size<Pixels>> {
        let thumb = self.thumb(room.width.max(room.height))?;
        let natural = natural_size(&thumb, cx)?;
        let scale = (room.width / natural.width)
            .min(room.height / natural.height)
            .min(1.);
        Some(size(natural.width * scale, natural.height * scale))
    }

    /// The picture's own size: read from its header for a file or a sent picture, and known
    /// once it has loaded for one on the web.
    pub fn natural(&self, cx: &mut App) -> Option<Size<Pixels>> {
        natural_size(&self.thumb(px(1.))?, cx)
    }

    /// The picture's own size, once it has loaded.
    fn size(&self, window: &mut Window, cx: &mut App) -> Option<Size<Pixels>> {
        let loaded = match self {
            Picture::File(path) => window
                .use_asset::<ImgResourceLoader>(&path.clone().into(), cx)?
                .ok(),
            Picture::Sent { image, .. } => image.clone().use_render_image(window, cx),
            Picture::Remote(remote) => window.use_asset::<Fetched>(remote, cx)?.ok(),
        }?;
        let pixels = loaded.size(0);
        Some(size(px(pixels.width.0 as f32), px(pixels.height.0 as f32)))
    }

    pub fn source(&self) -> ImageSource {
        match self {
            Picture::File(path) => path.clone().into(),
            Picture::Sent { image, .. } => image.clone().into(),
            Picture::Remote(remote) => {
                let remote = remote.clone();
                ImageSource::Custom(Arc::new(move |window, cx| {
                    let image = window.use_asset::<Fetched>(&remote, cx);
                    if let Some(Ok(image)) = &image {
                        cx.decoded_image_drawn::<Fetched>(&remote, image);
                    }
                    image
                }))
            }
        }
    }
}

/// Pictures' own sizes, kept after their pixels are dropped, so a picture in a transcript
/// has its height before it loads and a row never grows as it scrolls into view.
#[derive(Default)]
struct NaturalSizes(HashMap<u64, Size<Pixels>>);

impl Global for NaturalSizes {}

fn natural_size(thumb: &Thumb, cx: &mut App) -> Option<Size<Pixels>> {
    let mut hasher = DefaultHasher::new();
    thumb.picture.hash(&mut hasher);
    let key = hasher.finish();
    if let Some(known) = cx
        .try_global::<NaturalSizes>()
        .and_then(|sizes| sizes.0.get(&key))
    {
        return Some(*known);
    }
    let natural = match thumb.picture.header_size() {
        Some(natural) => natural,
        None => {
            let loaded = cx.fetch_asset::<Thumbnail>(thumb)?.ok()?;
            let pixels = loaded.image.size(0);
            size(
                px(pixels.width.0 as f32 / loaded.scale),
                px(pixels.height.0 as f32 / loaded.scale),
            )
        }
    };
    let sizes = cx.default_global::<NaturalSizes>();
    if sizes.0.len() >= 4096 {
        sizes.0.clear();
    }
    sizes.0.insert(key, natural);
    Some(natural)
}

impl Shrunk {
    /// The picture's size as its header gives it, read without decoding the picture.
    fn header_size(&self) -> Option<Size<Pixels>> {
        let (width, height) = match self {
            Shrunk::File(path) => image::ImageReader::open(path)
                .ok()?
                .with_guessed_format()
                .ok()?
                .into_dimensions()
                .ok()?,
            Shrunk::Sent(image) => image::ImageReader::new(std::io::Cursor::new(&image.bytes))
                .with_guessed_format()
                .ok()?
                .into_dimensions()
                .ok()?,
            Shrunk::Remote(_) => return None,
        };
        Some(size(px(width as f32), px(height as f32)))
    }
}

/// What kind of picture the file at `path` holds, by its name.
fn format_of(path: &Path) -> Option<ImageFormat> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    match extension.as_str() {
        "jpg" => Some(ImageFormat::Jpeg),
        "tif" => Some(ImageFormat::Tiff),
        other => ImageFormat::from_mime_type(&format!("image/{other}")),
    }
}

/// A picture in a transcript at its own size, no larger than `width` by `height`, which
/// opens over the window when clicked.
pub fn thumb(
    id: impl Into<ElementId>,
    picture: Picture,
    width: Pixels,
    height: Pixels,
    bench: WeakEntity<Workbench>,
    quiet: Hsla,
    cx: &mut App,
) -> Div {
    let source = picture.source_at(width.max(height));
    let shown = match picture.fitted(size(width, height), cx) {
        Some(fitted) => img(source).w(fitted.width).h(fitted.height),
        None => img(source).max_w(width).max_h(height),
    };
    let clickable = div()
        .id(id)
        .max_w(width)
        .rounded(theme::radius_2())
        .overflow_hidden()
        .clicks(move |_, window, cx| {
            bench
                .update(cx, |bench, cx| {
                    bench.show_picture(picture.clone(), window, cx)
                })
                .ok();
        })
        .child(shown.object_fit(ObjectFit::Contain).with_fallback(move || {
            ui::text(t!("Couldn't load the picture"), TEXT_XS, FontWeight::NORMAL)
                .text_color(quiet)
                .into_any_element()
        }));
    div().flex().child(clickable)
}

/// A picture in a reply's text, filling the room its strip gives it, framed with a hairline
/// that brightens under the pointer, which opens over the window when clicked.
pub fn tile(
    id: impl Into<ElementId>,
    picture: Picture,
    bench: WeakEntity<Workbench>,
    cx: &mut App,
) -> AnyElement {
    let t = theme::Tokens::get(cx).clone();
    let id = id.into();
    let group = SharedString::from(format!("{id}"));
    let longest = match picture.natural(cx) {
        Some(natural) if natural.height > natural.width => px(440.),
        _ => px(sikemux_browser::REPLY_COLUMN_WIDTH),
    };
    let source = picture.source_at(longest);
    let corner = theme::radius_3();
    div()
        .id(id)
        .group(group.clone())
        .relative()
        .size_full()
        .rounded(corner)
        .overflow_hidden()
        .bg(t.surface_raised)
        .cursor_pointer()
        .clicks({
            let picture = picture.clone();
            move |_, window, cx| {
                bench
                    .update(cx, |bench, cx| {
                        bench.show_picture(picture.clone(), window, cx)
                    })
                    .ok();
            }
        })
        .child(
            img(source)
                .size_full()
                .rounded(corner)
                .object_fit(ObjectFit::Contain)
                .with_fallback({
                    let quiet = t.text_tertiary;
                    move || {
                        div()
                            .size_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                ui::text(
                                    t!("Couldn't load the picture"),
                                    TEXT_XS,
                                    FontWeight::NORMAL,
                                )
                                .text_color(quiet),
                            )
                            .into_any_element()
                    }
                }),
        )
        .child(
            div()
                .absolute()
                .inset_0()
                .rounded(corner)
                .border_1()
                .border_color(t.border)
                .group_hover(group.clone(), |frame| frame.border_color(t.border_strong)),
        )
        .child(
            div()
                .absolute()
                .top(px(8.))
                .right(px(8.))
                .size(px(26.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(theme::radius_2())
                .bg(t.surface_overlay.opacity(0.9))
                .border_1()
                .border_color(t.border_strong)
                .opacity(0.)
                .group_hover(group, |open| open.opacity(1.))
                .child(ui::icon(Icon::Resize, 13.).text_color(t.text_secondary)),
        )
        .into_any_element()
}

/// Room the picture viewer keeps beside the picture, and above and below it for its
/// name, its buttons and the gaps between.
const VIEWER_SIDES: Pixels = px(16.);
const VIEWER_CHROME: Pixels = px(8. + 24. + 12. + 12. + 32. + 16. + 2.);

impl Workbench {
    /// Shows `picture` over the window until Esc, a click outside it, or ✕.
    pub fn show_picture(
        &self,
        picture: impl Into<Picture>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let picture = picture.into();
        let name = picture.name();
        self.show_picture_titled(picture, name, window, cx);
    }

    /// Shows `picture` as `show_picture` does, under `name` rather than its file's.
    pub fn show_picture_titled(
        &self,
        picture: Picture,
        name: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let this = cx.weak_entity();
        let project = self
            .project()
            .map(|p| p.path.to_string_lossy().into_owned());
        window.open_dialog(cx, move |dialog, window, cx| {
            let room = window.viewport_size();
            let send = {
                let (this, picture, name, project) =
                    (this.clone(), picture.clone(), name.clone(), project.clone());
                Button::new("picture-send", t!("Send"), Variant::Outline)
                    .icon(Icon::Send)
                    .on_click(move |_, window, cx| {
                        window.close_dialog(cx);
                        this.update(cx, |bench, cx| {
                            bench.open_send_to_teammate(
                                crate::send_to::SendSubject::Screenshot {
                                    picture: picture.clone(),
                                    name: name.to_string(),
                                    project: project.clone(),
                                },
                                window,
                                cx,
                            );
                        })
                        .ok();
                    })
            };
            let save = {
                let (this, picture) = (this.clone(), picture.clone());
                Button::new("picture-save", t!("Save to Downloads"), Variant::Outline)
                    .icon(Icon::Download)
                    .on_click(move |_, window, cx| {
                        this.update(cx, |bench, cx| bench.keep_picture(&picture, window, cx))
                            .ok();
                    })
            };
            let most = size(
                room.width * 0.9 - VIEWER_SIDES * 2.,
                room.height * 0.9 - VIEWER_CHROME,
            );
            let shown = picture.size(window, cx).map_or(most, |natural| {
                let scale = (most.width / natural.width)
                    .min(most.height / natural.height)
                    .min(1.);
                size(natural.width * scale, natural.height * scale)
            });
            let height = shown.height + VIEWER_CHROME;
            dialog
                .w((shown.width + VIEWER_SIDES * 2.).max(px(360.)))
                .pt(SPACE_2)
                .pb(SPACE_4)
                .margin_top(((room.height - height) / 2.).max(px(0.)))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(SPACE_3)
                        .child(
                            div()
                                .h(px(24.))
                                .pr(SPACE_6)
                                .flex()
                                .items_center()
                                .child(ui::text(name.clone(), TEXT_SM, FontWeight::SEMIBOLD)),
                        )
                        .child(
                            div().flex().justify_center().child(
                                img(picture.source())
                                    .w(shown.width)
                                    .h(shown.height)
                                    .object_fit(ObjectFit::Contain),
                            ),
                        )
                        .child(
                            div()
                                .h(px(32.))
                                .flex()
                                .items_center()
                                .justify_end()
                                .gap(SPACE_2)
                                .child(send)
                                .child(save),
                        ),
                )
        });
    }

    /// Shows a screenshot received from a teammate with sender attribution, optional note,
    /// Save to Downloads, and 1-click Add to chat.
    pub(crate) fn show_received_picture(
        &self,
        picture: Picture,
        name: SharedString,
        sender: sikemux_calls::harness::PageSender,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let this = cx.weak_entity();
        let image_path = sender.image_path.clone();
        window.open_dialog(cx, move |dialog, window, cx| {
            let t = crate::theme::Tokens::get(cx).clone();
            let room = window.viewport_size();
            let save = {
                let (this, picture) = (this.clone(), picture.clone());
                Button::new("picture-save", t!("Save to Downloads"), Variant::Outline)
                    .icon(Icon::Download)
                    .on_click(move |_, window, cx| {
                        this.update(cx, |bench, cx| bench.keep_picture(&picture, window, cx))
                            .ok();
                    })
            };
            let add_to_chat = image_path.clone().map(|path| {
                let this = this.clone();
                Button::new("picture-add-chat", t!("Add to chat"), Variant::Primary)
                    .icon(Icon::Message)
                    .on_click(move |_, window, cx| {
                        window.close_dialog(cx);
                        this.update(cx, |bench, cx| {
                            bench.add_file_to_chat(
                                PathBuf::from(&path),
                                t!("Added screenshot to chat").into(),
                                window,
                                cx,
                            );
                        })
                        .ok();
                    })
            });
            let banner = {
                let face = this
                    .upgrade()
                    .map(|b| crate::task_list::face(&sender.person, 18., &b.read(cx).asks, cx))
                    .unwrap_or_else(|| {
                        ui::initials(&sender.person.name, &sender.person.member, 18., cx)
                            .into_any_element()
                    });
                let heading = match sender.project_name.as_deref().filter(|p| !p.is_empty()) {
                    Some(project) => t!(
                        "{who} sent this · {project}",
                        who = sender.person.name,
                        project = project
                    ),
                    None => t!("{who} sent this", who = sender.person.name),
                };
                div()
                    .w_full()
                    .px(SPACE_3)
                    .py(SPACE_2)
                    .rounded(theme::radius_2())
                    .bg(t.surface_raised)
                    .border(theme::border())
                    .border_color(t.border)
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(SPACE_2)
                            .child(
                                div()
                                    .size(px(18.))
                                    .rounded_full()
                                    .overflow_hidden()
                                    .flex_none()
                                    .child(face),
                            )
                            .child(
                                ui::text(heading, TEXT_XS, FontWeight::MEDIUM)
                                    .text_color(t.text_primary),
                            ),
                    )
                    .children(sender.note.as_deref().map(|note| {
                        div()
                            .pl(px(26.))
                            .text_size(theme::ui_text(TEXT_XS))
                            .text_color(t.text_secondary)
                            .child(note.to_owned())
                    }))
            };
            let most = size(
                room.width * 0.9 - VIEWER_SIDES * 2.,
                room.height * 0.85 - VIEWER_CHROME - px(52.),
            );
            let shown = picture.size(window, cx).map_or(most, |natural| {
                let scale = (most.width / natural.width)
                    .min(most.height / natural.height)
                    .min(1.);
                size(natural.width * scale, natural.height * scale)
            });
            let height = shown.height + VIEWER_CHROME + px(52.);
            dialog
                .w((shown.width + VIEWER_SIDES * 2.).max(px(420.)))
                .pt(SPACE_2)
                .pb(SPACE_4)
                .margin_top(((room.height - height) / 2.).max(px(0.)))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(SPACE_3)
                        .child(
                            div()
                                .h(px(24.))
                                .pr(SPACE_6)
                                .flex()
                                .items_center()
                                .child(ui::text(name.clone(), TEXT_SM, FontWeight::SEMIBOLD)),
                        )
                        .child(banner)
                        .child(
                            div().flex().justify_center().child(
                                img(picture.source())
                                    .w(shown.width)
                                    .h(shown.height)
                                    .object_fit(ObjectFit::Contain),
                            ),
                        )
                        .child(
                            div()
                                .h(px(32.))
                                .flex()
                                .items_center()
                                .justify_end()
                                .gap(SPACE_2)
                                .child(save)
                                .children(add_to_chat),
                        ),
                )
        });
    }

    /// Copies the picture into the Downloads folder of the host the core runs on.
    pub(crate) fn keep_picture(
        &self,
        picture: &Picture,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(downloads) =
            std::env::var_os("HOME").map(|home| PathBuf::from(home).join("Downloads"))
        else {
            return;
        };
        let (asks, name, picture) = (self.asks.clone(), picture.name(), picture.clone());
        cx.spawn_in(window, async move |_, cx| {
            let kept = match picture {
                Picture::File(path) => {
                    crate::core::Target::here(&asks)
                        .request_typed::<call::FilesCopyInto>(FileCopyIntoParams {
                            from: path.to_string_lossy().into_owned(),
                            dir: downloads.to_string_lossy().into_owned(),
                        })
                        .await
                }
                Picture::Sent { image, .. } => {
                    let base64 = base64::engine::general_purpose::STANDARD.encode(&image.bytes);
                    write(&asks, &downloads, &name, base64).await
                }
                Picture::Remote(remote) => match remote.fetch().await {
                    Ok(answer) => write(&asks, &downloads, &name, answer.data).await,
                    Err(error) => Err(error),
                },
            };
            let said = match kept {
                Ok(saved) => match saved.rsplit('/').next() {
                    Some(name) => t!("Saved {name} to Downloads", name = name),
                    None => t!("Saved the picture to Downloads").to_owned(),
                },
                Err(error) => t!("Could not save the picture: {error}", error = error),
            };
            cx.update(|window, cx| window.push_notification(said, cx))
                .ok();
        })
        .detach();
    }
}

fn write(
    asks: &mpsc::UnboundedSender<Ask>,
    dir: &Path,
    name: &str,
    base64: String,
) -> impl std::future::Future<Output = Result<String, String>> {
    crate::core::Target::here(asks).request_typed::<call::FilesWriteBytes>(FileWriteBytesParams {
        dir: dir.to_string_lossy().into_owned(),
        name: name.to_owned(),
        base64,
    })
}

enum FittedSource {
    Thumb(Thumb),
    Svg(SvgSpec),
    File { resource: Resource, scale: f32 },
    Sent(Arc<Image>),
    Remote(Remote),
}

impl FittedSource {
    fn cache_key(&self) -> u64 {
        let mut hasher = DefaultHasher::new();
        match self {
            FittedSource::Thumb(thumb) => {
                0u8.hash(&mut hasher);
                thumb.hash(&mut hasher);
            }
            FittedSource::Svg(spec) => {
                1u8.hash(&mut hasher);
                spec.hash(&mut hasher);
            }
            FittedSource::File { resource, .. } => {
                2u8.hash(&mut hasher);
                resource.hash(&mut hasher);
            }
            FittedSource::Sent(image) => {
                3u8.hash(&mut hasher);
                image.hash(&mut hasher);
            }
            FittedSource::Remote(remote) => {
                4u8.hash(&mut hasher);
                remote.hash(&mut hasher);
            }
        }
        hasher.finish()
    }

    fn load(&self, window: &mut Window, cx: &mut App) -> Option<Result<DecodedThumb, ()>> {
        match self {
            FittedSource::Thumb(thumb) => window
                .use_asset::<Thumbnail>(thumb, cx)
                .map(|res| res.map_err(|_| ())),
            FittedSource::Svg(spec) => window.use_asset::<SvgThumb>(spec, cx).map(|res| {
                res.map(|image| DecodedThumb { image, scale: 2.0 })
                    .map_err(|_| ())
            }),
            FittedSource::File { resource, scale } => window
                .use_asset::<ImgResourceLoader>(resource, cx)
                .map(|res| {
                    res.map(|image| DecodedThumb {
                        image,
                        scale: *scale,
                    })
                    .map_err(|_| ())
                }),
            FittedSource::Sent(image) => image
                .clone()
                .use_render_image(window, cx)
                .map(|image| Ok(DecodedThumb { image, scale: 1.0 })),
            FittedSource::Remote(remote) => window.use_asset::<Fetched>(remote, cx).map(|res| {
                res.map(|image| DecodedThumb { image, scale: 1.0 })
                    .map_err(|_| ())
            }),
        }
    }

    fn record_drawn(&self, image: &Arc<RenderImage>, cx: &mut App) {
        match self {
            FittedSource::Thumb(thumb) => cx.decoded_image_drawn::<Thumbnail>(thumb, image),
            FittedSource::Svg(spec) => cx.decoded_image_drawn::<SvgThumb>(spec, image),
            FittedSource::File { resource, .. } => {
                cx.decoded_image_drawn::<ImgResourceLoader>(resource, image)
            }
            FittedSource::Remote(remote) => cx.decoded_image_drawn::<Fetched>(remote, image),
            FittedSource::Sent(_) => {}
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum PictureEntry {
    Size(Size<Pixels>),
    Failed,
}

#[derive(Default)]
struct PictureSizes(HashMap<u64, PictureEntry>);

impl Global for PictureSizes {}

struct FittedPicture {
    key: u64,
    source: FittedSource,
    max_width: Pixels,
    explicit: (Option<Pixels>, Option<Pixels>),
    fallback: Rc<dyn Fn() -> AnyElement>,
}

impl IntoElement for FittedPicture {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

fn fit_picture_size(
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

enum FittedLayout {
    Image,
    Fallback(AnyElement),
}

enum FittedPrepaint {
    Hidden,
    Ready(Arc<RenderImage>),
    Fallback,
}

impl Element for FittedPicture {
    type RequestLayoutState = FittedLayout;
    type PrepaintState = FittedPrepaint;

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
        let entry = cx
            .try_global::<PictureSizes>()
            .and_then(|sizes| sizes.0.get(&self.key).copied());
        if entry == Some(PictureEntry::Failed) {
            let mut fallback = (self.fallback)();
            let child_id = fallback.request_layout(window, cx);
            let layout = window.request_layout(LayoutStyle::default(), [child_id], cx);
            return (layout, FittedLayout::Fallback(fallback));
        }
        let natural = match entry {
            Some(PictureEntry::Size(nat)) => Some(nat),
            _ => None,
        };
        let (explicit, max_width) = (self.explicit, self.max_width);
        let layout = window.request_measured_layout(
            LayoutStyle::default(),
            move |known, available, _, _| {
                let avail_w = known.width.or(match available.width {
                    AvailableSpace::Definite(w) => Some(w.min(max_width)),
                    _ => Some(max_width),
                });
                let target = fit_picture_size(explicit, natural, avail_w);
                size(
                    known.width.unwrap_or(target.width),
                    known.height.unwrap_or(target.height),
                )
            },
        );
        (layout, FittedLayout::Image)
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        if let FittedLayout::Fallback(fallback) = layout {
            fallback.prepaint(window, cx);
            return FittedPrepaint::Fallback;
        }
        if !visible_in_mask(bounds, window) {
            return FittedPrepaint::Hidden;
        }
        let Some(result) = self.source.load(window, cx) else {
            return FittedPrepaint::Hidden;
        };
        match result {
            Ok(decoded) => {
                let pixels = decoded.image.size(0);
                let natural = size(
                    px(pixels.width.0 as f32 / decoded.scale),
                    px(pixels.height.0 as f32 / decoded.scale),
                );
                let entry = PictureEntry::Size(natural);
                let sizes = cx.default_global::<PictureSizes>();
                if sizes.0.len() >= 4096 && !sizes.0.contains_key(&self.key) {
                    sizes.0.clear();
                }
                if sizes.0.insert(self.key, entry) != Some(entry) {
                    let view = window.current_view();
                    cx.defer(move |cx| cx.notify(view));
                }
                if bounds.size.width > px(0.) && bounds.size.height > px(0.) {
                    FittedPrepaint::Ready(decoded.image)
                } else {
                    FittedPrepaint::Hidden
                }
            }
            Err(()) => {
                let sizes = cx.default_global::<PictureSizes>();
                if sizes.0.len() >= 4096 && !sizes.0.contains_key(&self.key) {
                    sizes.0.clear();
                }
                if sizes.0.insert(self.key, PictureEntry::Failed) != Some(PictureEntry::Failed) {
                    let view = window.current_view();
                    cx.defer(move |cx| cx.notify(view));
                }
                FittedPrepaint::Hidden
            }
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        match prepaint {
            FittedPrepaint::Hidden => {}
            FittedPrepaint::Fallback => {
                if let FittedLayout::Fallback(fallback) = layout {
                    fallback.paint(window, cx);
                }
            }
            FittedPrepaint::Ready(image) => {
                if image.frame_count() == 0 {
                    return;
                }
                let image_bounds = ObjectFit::Contain.get_bounds(bounds, image.size(0));
                if window
                    .paint_image(
                        bounds,
                        image_bounds,
                        Corners::default(),
                        image.clone(),
                        0,
                        false,
                    )
                    .is_ok()
                {
                    self.source.record_drawn(image, cx);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{point, Render, ScrollHandle, StatefulInteractiveElement, TestAppContext};
    use gpui_transcript::{DocSelect, Markdown, Picture as MdPicture, Style as TranscriptStyle};
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn fit_picture_size_preserves_aspect_ratio_and_explicit_dimensions() {
        let wide = Some(size(px(1720.), px(986.)));
        let fitted = fit_picture_size((None, None), wide, Some(px(804.)));
        assert_eq!(fitted.width, px(804.));
        assert!((f32::from(fitted.height) - 460.89767).abs() < 0.1);

        let icon = fit_picture_size((Some(px(32.)), Some(px(32.))), None, Some(px(804.)));
        assert_eq!(icon, size(px(32.), px(32.)));

        let wordmark = fit_picture_size(
            (Some(px(240.)), None),
            Some(size(px(758.), px(157.))),
            Some(px(804.)),
        );
        assert_eq!(wordmark.width, px(240.));
        assert!((f32::from(wordmark.height) - 49.70976).abs() < 0.1);
    }

    #[gpui::test]
    fn fitted_view_does_not_thrash_past_image_budget(cx: &mut TestAppContext) {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("sikemux-fitted-pic-{stamp}"));
        std::fs::create_dir_all(&dir).unwrap();
        let mut paths = Vec::new();
        for i in 0..6 {
            let path = dir.join(format!("big-{i}.svg"));
            let svg = format!(
                "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 1000 1000\"><rect width=\"1000\" height=\"1000\" fill=\"#{:02x}3070\"/></svg>",
                20 + i * 35
            );
            std::fs::write(&path, svg).unwrap();
            paths.push(path);
        }

        cx.update(|cx| cx.set_decoded_image_budget(40 * 1024 * 1024));

        let mut blocks = vec![
            json!({
                "t": "div",
                "align": "center",
                "c": [
                    { "t": "p", "c": [{ "t": "img", "src": "0", "alt": "lockup", "width": 240 }] },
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
                        { "t": "img", "src": "2", "alt": "a", "width": 32, "height": 32 },
                        { "t": "img", "src": "3", "alt": "b" }
                    ]
                }]
            }),
            json!({ "t": "p", "c": [{ "t": "img", "src": "4", "alt": "c" }] }),
            json!({ "t": "p", "c": [{ "t": "img", "src": "5", "alt": "d" }] }),
        ];
        for i in 0..8 {
            blocks.push(json!({ "t": "p", "c": [format!("Body {i}")] }));
        }
        let doc = Rc::new(Markdown::new(&json!(blocks), 0));
        let renders = Arc::new(AtomicUsize::new(0));

        struct Preview {
            doc: Rc<Markdown>,
            select: DocSelect,
            scroll: ScrollHandle,
            paths: Vec<PathBuf>,
            renders: Arc<AtomicUsize>,
        }

        impl Render for Preview {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let count = self.renders.fetch_add(1, Ordering::Relaxed);
                assert!(count < 40, "preview failed to settle (renders={count})");
                let paths = self.paths.clone();
                let style = Rc::new(TranscriptStyle {
                    image: Some(Rc::new(move |pic: &MdPicture, _, _| {
                        let ix: usize = pic.src.parse().unwrap();
                        let explicit = (
                            pic.width.map(|w| px(w as f32)),
                            pic.height.map(|h| px(h as f32)),
                        );
                        Picture::File(paths[ix].clone())
                            .fitted_view(px(860.), explicit, || div().into_any_element())
                    })),
                    gap: px(14.),
                    ..TranscriptStyle::default()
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
                select: DocSelect::default(),
                scroll: ScrollHandle::new(),
                paths,
                renders,
            }
        });
        cx.simulate_resize(size(px(1200.), px(900.)));
        cx.run_until_parked();

        let scroll = preview.read_with(cx, |p, _| p.scroll.clone());
        scroll.set_offset(point(px(0.), px(-700.)));
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();

        let settled = scroll.max_offset().y;
        assert!(settled > px(0.));
        for _ in 0..6 {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
            assert_eq!(scroll.max_offset().y, settled);
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    struct Shot {
        id: String,
        picture: Option<PathBuf>,
        pair: Option<Rc<Markdown>>,
    }

    impl gpui_transcript::Row for Shot {
        fn id(&self) -> &str {
            &self.id
        }
    }

    struct Reader(gpui_kit::Entity<gpui_transcript::Transcript<Shot>>);

    impl Render for Reader {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(self.0.clone())
        }
    }

    /// Scrolling up through a chat whose agent had put screenshots in its replies, alone or
    /// side by side in its text, jumped the view as each screenshot came in from the top.
    #[gpui::test]
    fn scrolling_up_past_screenshots_moves_the_view_by_the_swipe_alone(cx: &mut TestAppContext) {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        cx.update(|cx| {
            gpui_kit::init(cx);
            theme::install(cx);
        });
        let dir = std::env::temp_dir().join(format!("sikemux-scroll-shots-{stamp}"));
        std::fs::create_dir_all(&dir).unwrap();
        let count = 40;
        let shot = |name: String, width, height, ix: usize| {
            let shot = dir.join(name);
            image::RgbaImage::from_pixel(width, height, image::Rgba([ix as u8, 60, 90, 255]))
                .save(&shot)
                .unwrap();
            shot.to_string_lossy().into_owned()
        };
        let rows = (0..count)
            .map(|ix| Shot {
                id: format!("row {ix}"),
                picture: (ix % 4 == 1)
                    .then(|| PathBuf::from(shot(format!("screenshot {ix}.png"), 1440, 900, ix))),
                pair: (ix % 4 == 3).then(|| {
                    let desktop = shot(format!("desktop {ix}.png"), 1440, 900, ix);
                    let phone = shot(format!("phone {ix}.png"), 390, 844, ix);
                    Rc::new(Markdown::new(
                        &json!([{ "t": "p", "c": [
                            { "t": "img", "src": desktop, "alt": "desktop" },
                            { "t": "img", "src": phone, "alt": "phone" },
                        ] }]),
                        0,
                    ))
                }),
            })
            .collect();
        let strip = Rc::new(TranscriptStyle {
            image: Some(Rc::new(|pic: &MdPicture, _, cx| {
                tile(
                    pic.src.clone(),
                    Picture::File(PathBuf::from(pic.src.as_ref())),
                    WeakEntity::new_invalid(),
                    cx,
                )
            })),
            picture_size: Some(Rc::new(|pic: &MdPicture, cx| {
                Picture::File(PathBuf::from(pic.src.as_ref())).natural(cx)
            })),
            ..TranscriptStyle::default()
        });
        let draw = move |rows: &[Shot],
                         ix: usize,
                         pen: &gpui_transcript::Pen,
                         window: &mut Window,
                         cx: &mut App| {
            let Some(row) = rows.get(ix) else {
                return div().into_any_element();
            };
            div()
                .w_full()
                .debug_selector(|| row.id.clone())
                .child(div().h(px(60. + (ix % 3) as f32 * 25.)))
                .children(
                    row.pair
                        .as_ref()
                        .map(|pair| pen.markdown_with(&strip, row.id.clone(), pair, window, cx)),
                )
                .children(row.picture.clone().map(|path| {
                    thumb(
                        SharedString::from(row.id.clone()),
                        Picture::File(path),
                        px(620.),
                        px(440.),
                        WeakEntity::new_invalid(),
                        Hsla::default(),
                        cx,
                    )
                }))
                .into_any_element()
        };
        let transcript = gpui_kit::AppContext::new(cx, |cx| {
            gpui_transcript::Transcript::new(rows, Rc::new(TranscriptStyle::default()), draw, cx)
        });
        let (_, cx) = cx.add_window_view(|_, _| Reader(transcript));
        cx.simulate_resize(size(px(800.), px(600.)));
        cx.run_until_parked();

        let names: Vec<&'static str> = (0..count)
            .map(|ix| &*Box::leak(format!("row {ix}").into_boxed_str()))
            .collect();
        let tops = |cx: &mut gpui_kit::VisualTestContext| {
            names
                .iter()
                .enumerate()
                .filter_map(|(ix, name)| {
                    let bounds = cx.debug_bounds(name)?;
                    Some((ix, bounds.top(), bounds.bottom()))
                })
                .collect::<Vec<_>>()
        };
        let step = px(23.);
        let at_top = |tops: &[(usize, Pixels, Pixels)]| {
            tops.iter().any(|(ix, top, _)| *ix == 0 && *top > -step)
        };
        for swipe in 0..800 {
            let before = tops(cx);
            if at_top(&before) {
                break;
            }
            cx.simulate_event(gpui_kit::ScrollEvent {
                position: point(px(400.), px(300.)),
                delta: gpui_kit::ScrollDelta::Pixels(point(px(0.), step)),
                touch_phase: gpui_kit::TouchPhase::Moved,
                ..Default::default()
            });
            cx.run_until_parked();
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
            let after = tops(cx);
            let watched = before
                .iter()
                .filter(|(_, top, bottom)| *top >= px(0.) && *bottom <= px(600.))
                .find_map(|(ix, top, _)| {
                    let (_, now, _) = after.iter().find(|(shown, _, _)| shown == ix)?;
                    Some((*ix, *top, *now))
                });
            if let Some((ix, top, now)) = watched {
                assert_eq!(
                    now - top,
                    step,
                    "swipe {swipe} moved row {ix} from {top:?} to {now:?}"
                );
            }
        }
        assert!(at_top(&tops(cx)));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
