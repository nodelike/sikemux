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
use std::time::{Duration, Instant};

use base64::Engine;
use gpui_kit::component::WindowExt;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, img, px, size, AnyElement, App, Asset, AvailableSpace, Bounds, Context, Corners,
    DevicePixels, Div, Element, ElementId, FontWeight, Global, GlobalElementId, Hsla, Image,
    ImageCacheError, ImageFormat, ImageSource, ImgResourceLoader, InspectorElementId,
    InteractiveElement, IntoElement, LayoutId, MouseButton, ObjectFit, ParentElement, Pixels,
    RenderImage, Resource, SharedString, Size, StatefulInteractiveElement, Style as LayoutStyle,
    Styled, StyledImage, SvgSize, WeakEntity, Window,
};

use crate::core::{Asks, Target};
use crate::icons::Icon;
use crate::reads::Read;
use crate::theme;
use crate::theme::{SPACE_2, SPACE_3, SPACE_4, SPACE_6, TEXT_SM, TEXT_XS};
use crate::ui::{self, Button, Variant};
use crate::workbench::Workbench;
use sikemux_calls::call;
use sikemux_view::files::FileCopyIntoParams;
use sikemux_view::files::FileWriteBytesParams;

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
    asks: Asks,
}

impl Remote {
    pub fn new(url: impl Into<SharedString>, asks: Asks) -> Self {
        Remote {
            url: url.into(),
            stashed: false,
            asks,
        }
    }

    /// The picture stash item `id` holds.
    pub fn stashed(id: impl Into<SharedString>, asks: Asks) -> Self {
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

/// How many large pictures decode at once: each holds its whole decoded buffer until shrunk,
/// so twenty pasted screenshots do not all sit uncompressed in memory together.
static DECODING: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
/// Pre-sized thumbnails (such as Library cards) are small enough to decode more concurrently.
static SMALL_DECODING: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(6);
const SMALL_THUMB_BYTES: usize = 256 * 1024;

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
                    let read =
                        std::fs::read(path).map_err(|error| unreadable(error.to_string()))?;
                    let _decoding = if read.len() <= SMALL_THUMB_BYTES {
                        SMALL_DECODING.acquire().await
                    } else {
                        DECODING.acquire().await
                    };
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

#[derive(Clone, Copy, Hash, PartialEq, Eq)]
enum ScaleFit {
    Contain,
    Cover,
}

#[derive(Clone, Hash)]
struct ScaledSpec {
    image: Arc<Image>,
    side: u32,
    fit: ScaleFit,
}

/// Decodes and pre-filters an [`Image`] at its drawn device pixels so GPUI's unmipmapped
/// bilinear atlas sampler never drops thin strokes when downscaling logos, favicons, or avatars.
enum ScaledPicture {}

impl Asset for ScaledPicture {
    type Source = ScaledSpec;
    type Output = Result<Arc<RenderImage>, ImageCacheError>;

    fn load(
        spec: ScaledSpec,
        cx: &mut App,
    ) -> impl std::future::Future<Output = Self::Output> + Send + 'static {
        let renderer = cx.svg_renderer();
        async move {
            let side = spec.side.max(1);
            match spec.image.format {
                ImageFormat::Svg => {
                    let parsed = renderer.parse_svg(&spec.image.bytes)?;
                    let side = DevicePixels(side as i32);
                    Ok(renderer.render_parsed(&parsed, SvgSize::Size(size(side, side)))?)
                }
                ImageFormat::Gif => spec
                    .image
                    .to_image_data(renderer)
                    .map_err(|error| ImageCacheError::Other(Arc::new(error))),
                format => {
                    let format = image_format(format);
                    match render_raster_at(
                        &spec.image.bytes,
                        format,
                        side,
                        spec.fit == ScaleFit::Cover,
                    ) {
                        Ok(rendered) => Ok(rendered),
                        Err(_) => spec
                            .image
                            .to_image_data(renderer)
                            .map_err(|error| ImageCacheError::Other(Arc::new(error))),
                    }
                }
            }
        }
    }
}

fn image_format(format: ImageFormat) -> Option<image::ImageFormat> {
    match format {
        ImageFormat::Png => Some(image::ImageFormat::Png),
        ImageFormat::Jpeg => Some(image::ImageFormat::Jpeg),
        ImageFormat::Webp => Some(image::ImageFormat::WebP),
        ImageFormat::Bmp => Some(image::ImageFormat::Bmp),
        ImageFormat::Tiff => Some(image::ImageFormat::Tiff),
        ImageFormat::Ico => Some(image::ImageFormat::Ico),
        ImageFormat::Pnm => Some(image::ImageFormat::Pnm),
        ImageFormat::Gif | ImageFormat::Svg => None,
    }
}

fn target_size(w: u32, h: u32, side: u32, cover: bool) -> Option<(u32, u32)> {
    let side = side.max(1);
    let basis = if cover { w.min(h) } else { w.max(h) };
    if basis <= side || w == 0 || h == 0 {
        return None;
    }
    let scale = f64::from(side) / f64::from(basis);
    let dst_w = (f64::from(w) * scale).round().max(1.) as u32;
    let dst_h = (f64::from(h) * scale).round().max(1.) as u32;
    Some((dst_w, dst_h))
}

fn downsample_rgba(mut rgba: image::RgbaImage, dst_w: u32, dst_h: u32) -> image::RgbaImage {
    // Premultiply RGB by alpha before filtering so transparent pixels never bleed dark halos.
    for pixel in rgba.pixels_mut() {
        let a = u16::from(pixel.0[3]);
        if a < 255 {
            pixel.0[0] = ((u16::from(pixel.0[0]) * a + 127) / 255) as u8;
            pixel.0[1] = ((u16::from(pixel.0[1]) * a + 127) / 255) as u8;
            pixel.0[2] = ((u16::from(pixel.0[2]) * a + 127) / 255) as u8;
        }
    }
    let mut resized =
        image::imageops::resize(&rgba, dst_w, dst_h, image::imageops::FilterType::CatmullRom);
    for pixel in resized.pixels_mut() {
        let a = u16::from(pixel.0[3]);
        if a == 0 {
            pixel.0 = [0, 0, 0, 0];
        } else if a < 255 {
            let half = a / 2;
            pixel.0[0] = ((u16::from(pixel.0[0]) * 255 + half) / a).min(255) as u8;
            pixel.0[1] = ((u16::from(pixel.0[1]) * 255 + half) / a).min(255) as u8;
            pixel.0[2] = ((u16::from(pixel.0[2]) * 255 + half) / a).min(255) as u8;
        }
    }
    resized
}

/// Decodes an image through `Cursor<&Vec<u8>>` so `app` shares `gpui`'s decoder
/// monomorphizations instead of compiling a second full set for `Cursor<&[u8]>`.
#[allow(clippy::ptr_arg)]
pub(crate) fn decode_bytes(
    bytes: &Vec<u8>,
    format: Option<image::ImageFormat>,
) -> image::ImageResult<image::DynamicImage> {
    let reader = match format {
        Some(format) => image::ImageReader::with_format(std::io::Cursor::new(bytes), format),
        None => image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format()?,
    };
    reader.decode()
}

pub(crate) fn decode_slice(
    bytes: &[u8],
    format: Option<image::ImageFormat>,
) -> image::ImageResult<image::DynamicImage> {
    decode_bytes(&bytes.to_vec(), format)
}

/// Encodes directly with `PngEncoder` so `DynamicImage::write_to` does not pull in
/// unused BMP/TIFF/GIF/WebP encoders.
pub(crate) fn encode_png(image: &image::DynamicImage) -> image::ImageResult<Vec<u8>> {
    let mut png = Vec::new();
    image.write_with_encoder(image::codecs::png::PngEncoder::new(&mut png))?;
    Ok(png)
}

/// Decodes a static raster picture and downsamples it to `side` device pixels when larger.
pub(crate) fn render_raster_at(
    bytes: &[u8],
    format: Option<image::ImageFormat>,
    side: u32,
    cover: bool,
) -> Result<Arc<RenderImage>, String> {
    use image::ImageDecoder as _;

    let owned = bytes.to_vec();
    let reader = match format {
        Some(format) => image::ImageReader::with_format(std::io::Cursor::new(&owned), format),
        None => image::ImageReader::new(std::io::Cursor::new(&owned))
            .with_guessed_format()
            .map_err(|error| error.to_string())?,
    };
    let mut decoder = reader.into_decoder().map_err(|error| error.to_string())?;
    let orientation = decoder.orientation().ok();
    let mut decoded =
        image::DynamicImage::from_decoder(decoder).map_err(|error| error.to_string())?;
    if let Some(orientation) = orientation {
        decoded.apply_orientation(orientation);
    }
    let mut pixels = decoded.into_rgba8();
    if let Some((dst_w, dst_h)) = target_size(pixels.width(), pixels.height(), side, cover) {
        pixels = downsample_rgba(pixels, dst_w, dst_h);
    }
    for pixel in pixels.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Ok(Arc::new(RenderImage::new([image::Frame::new(pixels)])))
}

fn sharp_source(image: Arc<Image>, points: f32, fit: ScaleFit) -> ImageSource {
    ImageSource::Custom(Arc::new(move |window, cx| {
        let side = (points * window.scale_factor()).ceil().max(1.) as u32;
        window.use_asset::<ScaledPicture>(
            &ScaledSpec {
                image: image.clone(),
                side,
                fit,
            },
            cx,
        )
    }))
}

/// A small mark rendered at the device pixels it covers for `ObjectFit::Cover`.
pub fn sharp_cover(image: Arc<Image>, points: f32) -> ImageSource {
    sharp_source(image, points, ScaleFit::Cover)
}

/// A small mark rendered at the device pixels it covers for `ObjectFit::Contain`.
pub fn sharp_contain(image: Arc<Image>, points: f32) -> ImageSource {
    sharp_source(image, points, ScaleFit::Contain)
}

/// The picture in `bytes` no larger than `longest` along its longer side.
#[allow(clippy::ptr_arg)]
fn shrink(bytes: &Vec<u8>, longest: u32) -> Result<Arc<RenderImage>, String> {
    let decoded = match jpeg_near(bytes, longest) {
        Some(decoded) => decoded,
        None => decode_bytes(bytes, None).map_err(|error| error.to_string())?,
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
    pub fn follow(&mut self, hash: Option<String>, asks: &Asks) {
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

const LOGO_RETRY_DELAYS: [Duration; 4] = [
    Duration::from_secs(2),
    Duration::from_secs(8),
    Duration::from_secs(30),
    Duration::from_secs(60),
];

enum LogoState {
    Loading { attempts: u8 },
    Ready(Option<OrgLogo>),
    Retry { at: Instant, attempts: u8 },
}

/// An org's logo as it is drawn.
#[derive(Clone)]
pub struct OrgLogo {
    pub image: Arc<Image>,
    /// Mostly near-white over nothing, so a light theme's surface would swallow it.
    pub pale: bool,
}

impl OrgLogo {
    /// Reads every pixel, so a window makes one off its main thread.
    pub fn new(image: Arc<Image>) -> Self {
        let pale =
            decode_bytes(&image.bytes, None).is_ok_and(|decoded| is_pale(&decoded.into_rgba8()));
        Self { image, pale }
    }
}

fn is_pale(pixels: &image::RgbaImage) -> bool {
    let (mut seen, mut white, mut clear) = (0u64, 0u64, 0u64);
    for image::Rgba([r, g, b, alpha]) in pixels.pixels() {
        match alpha {
            0..=127 => clear += 1,
            _ => {
                seen += 1;
                white += u64::from(*r.min(g).min(b) >= 200);
            }
        }
    }
    clear * 20 > seen && white * 2 > seen
}

#[derive(Default)]
pub struct OrgLogos {
    wanted: HashMap<String, String>,
    logos: HashMap<String, LogoState>,
}

impl Global for OrgLogos {}

impl OrgLogos {
    pub fn logo(&self, org_id: &str) -> Option<OrgLogo> {
        let logo = self.wanted.get(org_id)?;
        match self.logos.get(logo) {
            Some(LogoState::Ready(logo)) => logo.clone(),
            _ => None,
        }
    }

    pub fn follow_with_links(
        &mut self,
        orgs: &[sikemux_view::device::AccountOrg],
        project_logos: &[(String, String)],
    ) -> Vec<String> {
        self.follow_at_with_links(orgs, project_logos, Instant::now())
    }

    #[cfg(test)]
    fn follow_at(
        &mut self,
        orgs: &[sikemux_view::device::AccountOrg],
        now: Instant,
    ) -> Vec<String> {
        self.follow_at_with_links(orgs, &[], now)
    }

    fn follow_at_with_links(
        &mut self,
        orgs: &[sikemux_view::device::AccountOrg],
        project_logos: &[(String, String)],
        now: Instant,
    ) -> Vec<String> {
        let mut wanted: HashMap<String, String> = orgs
            .iter()
            .filter_map(|org| Some((org.id.clone(), org.logo.clone()?)))
            .collect();
        for (org_id, logo_id) in project_logos {
            if !org_id.is_empty() && !logo_id.is_empty() {
                wanted
                    .entry(org_id.clone())
                    .or_insert_with(|| logo_id.clone());
            }
        }
        let has_due_retry = self
            .logos
            .values()
            .any(|state| matches!(state, LogoState::Retry { at, .. } if now >= *at));
        if wanted == self.wanted && !has_due_retry {
            return Vec::new();
        }
        self.wanted = wanted;
        self.logos
            .retain(|logo, _| self.wanted.values().any(|wanted| wanted == logo));
        let mut fetch = Vec::new();
        for logo in self.wanted.values() {
            match self.logos.get(logo) {
                None => {
                    self.logos
                        .insert(logo.clone(), LogoState::Loading { attempts: 0 });
                    fetch.push(logo.clone());
                }
                Some(LogoState::Retry { at, attempts }) if now >= *at => {
                    let attempts = *attempts;
                    self.logos
                        .insert(logo.clone(), LogoState::Loading { attempts });
                    fetch.push(logo.clone());
                }
                Some(_) => {}
            }
        }
        fetch
    }

    pub fn finish(&mut self, logo: &str, read: Option<OrgLogo>) -> bool {
        if !self.wanted.values().any(|wanted| wanted == logo) {
            return false;
        }
        let loaded = read.is_some();
        self.logos.insert(logo.to_owned(), LogoState::Ready(read));
        loaded
    }

    /// Marks a transient fetch miss (RPC error or core not yet ready) for bounded retry instead
    /// of permanently caching a missing logo, returning the delay until the next attempt.
    pub fn retry_later(&mut self, logo: &str) -> Option<Duration> {
        self.retry_later_at(logo, Instant::now())
    }

    fn retry_later_at(&mut self, logo: &str, now: Instant) -> Option<Duration> {
        if !self.wanted.values().any(|wanted| wanted == logo) {
            return None;
        }
        let attempts = match self.logos.get(logo) {
            Some(LogoState::Loading { attempts }) => *attempts,
            Some(LogoState::Retry { attempts, .. }) => *attempts,
            Some(LogoState::Ready(Some(_))) => return None,
            _ => 0,
        };
        if let Some(&delay) = LOGO_RETRY_DELAYS.get(usize::from(attempts)) {
            self.logos.insert(
                logo.to_owned(),
                LogoState::Retry {
                    at: now + delay,
                    attempts: attempts.saturating_add(1),
                },
            );
            Some(delay)
        } else {
            self.logos.insert(logo.to_owned(), LogoState::Ready(None));
            None
        }
    }

    /// Lets pending transient logo retries run immediately on the next `follow`, e.g. after an
    /// account or servers update arrives from the core.
    pub fn clear_retry_backoff(&mut self) {
        let now = Instant::now();
        for state in self.logos.values_mut() {
            if let LogoState::Retry { at, .. } = state {
                *at = now;
            }
        }
    }

    /// Puts a scene's own picture in for `logo`, which its throwaway core does not hold.
    #[cfg(feature = "drive")]
    pub fn stage(&mut self, logo: &str, png: &[u8]) -> bool {
        !matches!(self.logos.get(logo), Some(LogoState::Ready(Some(_))))
            && self.finish(
                logo,
                Some(OrgLogo::new(Arc::new(Image::from_bytes(
                    ImageFormat::Png,
                    png.to_vec(),
                )))),
            )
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

#[allow(clippy::ptr_arg)]
fn dimensions_from_bytes(bytes: &Vec<u8>) -> Option<(u32, u32)> {
    image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?
        .into_dimensions()
        .ok()
}

/// Reads an image's pixel dimensions via `Cursor<&Vec<u8>>` so callers share `gpui`'s
/// image codec instantiations instead of pulling in `BufReader<File>` or `Cursor<&[u8]>` decoders.
pub(crate) fn file_dimensions(path: &Path) -> Option<(u32, u32)> {
    use std::io::Read as _;

    let mut file = std::fs::File::open(path).ok()?;
    let mut bytes = Vec::new();
    file.by_ref().take(65_536).read_to_end(&mut bytes).ok()?;
    if let Some(dims) = dimensions_from_bytes(&bytes) {
        return Some(dims);
    }
    if bytes.len() < 65_536 {
        return None;
    }
    file.read_to_end(&mut bytes).ok()?;
    dimensions_from_bytes(&bytes)
}

impl Shrunk {
    /// The picture's size as its header gives it, read without decoding the picture.
    fn header_size(&self) -> Option<Size<Pixels>> {
        let (width, height) = match self {
            Shrunk::File(path) => file_dimensions(path)?,
            Shrunk::Sent(image) => dimensions_from_bytes(&image.bytes)?,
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

pub type OnMediaReply = Rc<dyn Fn(&mut Window, &mut App)>;

/// Reply action rendered in the top-right overlay pill of an inline media card.
pub struct MediaReply {
    pub id: SharedString,
    pub chosen: bool,
    pub on_click: OnMediaReply,
}

/// Top-right hover overlay pill on inline media cards: optional Reply button, subtle divider,
/// and optional Expand icon. Stays visible with an accent tint while already quoted in the draft.
pub fn overlay_actions(
    group: SharedString,
    reply: Option<MediaReply>,
    expand: bool,
    compact: bool,
    t: &theme::Tokens,
) -> AnyElement {
    let (inset, btn, glyph, divider_h) = match compact {
        true => (px(5.), px(22.), 11.5, px(12.)),
        false => (px(8.), px(26.), 13., px(14.)),
    };
    let chosen = reply.as_ref().is_some_and(|reply| reply.chosen);
    let has_reply = reply.is_some();
    let reply_button = reply.map(|reply| {
        let on_click = reply.on_click;
        let label = match reply.chosen {
            true => t!("Take out of the reply"),
            false => t!("Reply"),
        };
        let (hover_bg, chosen_bg, icon_color) = (
            t.surface_hover,
            t.surface_chosen,
            if reply.chosen {
                t.accent
            } else {
                t.text_secondary
            },
        );
        div()
            .id(reply.id)
            .size(btn)
            .flex()
            .items_center()
            .justify_center()
            .when(reply.chosen, |button| button.bg(chosen_bg))
            .hover(move |button| button.bg(hover_bg))
            .clicks(move |_, window, cx| {
                cx.stop_propagation();
                on_click(window, cx);
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .tooltip(ui::tooltip(label))
            .child(ui::icon(Icon::Reply, glyph).text_color(icon_color))
    });
    let divider = (has_reply && expand).then(|| div().w(px(1.)).h(divider_h).bg(t.border));
    let expand_button = expand.then(|| {
        let (hover_bg, icon_color) = (t.surface_hover, t.text_secondary);
        div()
            .size(btn)
            .flex()
            .items_center()
            .justify_center()
            .hover(move |button| button.bg(hover_bg))
            .child(ui::icon(Icon::Resize, glyph).text_color(icon_color))
    });
    div()
        .absolute()
        .top(inset)
        .right(inset)
        .flex()
        .items_center()
        .rounded(theme::radius_2())
        .bg(t.surface_overlay.opacity(0.9))
        .border_1()
        .border_color(if chosen {
            t.accent.opacity(0.55)
        } else {
            t.border_strong
        })
        .overflow_hidden()
        .when(!chosen, |pill| {
            pill.opacity(0.).group_hover(group, |pill| pill.opacity(1.))
        })
        .children(reply_button)
        .children(divider)
        .children(expand_button)
        .into_any_element()
}

/// A picture in a transcript at its own size, no larger than `width` by `height`, which
/// opens over the window when clicked.
#[allow(clippy::too_many_arguments)]
pub fn thumb(
    id: impl Into<ElementId>,
    picture: Picture,
    width: Pixels,
    height: Pixels,
    bench: WeakEntity<Workbench>,
    quiet: Hsla,
    reply: Option<MediaReply>,
    cx: &mut App,
) -> Div {
    let t = theme::Tokens::get(cx).clone();
    let id = id.into();
    let group = SharedString::from(format!("thumb:{id}"));
    let source = picture.source_at(width.max(height));
    let shown = match picture.fitted(size(width, height), cx) {
        Some(fitted) => img(source).w(fitted.width).h(fitted.height),
        None => img(source).max_w(width).max_h(height),
    };
    let clickable = div()
        .id(id)
        .group(group.clone())
        .relative()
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
        }))
        .child(overlay_actions(group, reply, true, false, &t));
    div().flex().child(clickable)
}

/// A picture in a reply's text, filling the room its strip gives it, framed with a hairline
/// that brightens under the pointer, which opens over the window when clicked.
pub fn tile(
    id: impl Into<ElementId>,
    picture: Picture,
    bench: WeakEntity<Workbench>,
    reply: Option<MediaReply>,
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
        .child(overlay_actions(group, reply, true, false, &t))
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
    asks: &Asks,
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
#[path = "picture_tests.rs"]
mod tests;
