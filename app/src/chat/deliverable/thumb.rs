//! A file's first page as a small picture, for its tile in a reply. macOS draws it with Quick
//! Look, which knows PDFs, office files and pictures; elsewhere only a picture has one.

use std::path::Path;
use std::sync::Arc;

use gpui_kit::{Image, ImageFormat};

/// How wide the picture a tile shows is kept, sharp on a Retina screen.
const KEPT_WIDTH: u32 = 408;
/// The tile's picture is as wide as this is to its height.
const KEPT_SHAPE: f32 = 2.4;

/// Which band of a file's first page its tile shows.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Band {
    /// The top, as of a document's page or a workbook's grid.
    Top,
    /// The middle, as of a slide or a picture.
    Middle,
}

/// The picture of the file at `path`, if its kind has one. It decodes and crops, so it is for
/// a background thread.
pub(super) async fn of(path: std::path::PathBuf, band: Band) -> Option<Arc<Image>> {
    let page = first_page(&path).await?;
    kept(&page, band)
}

/// The band of `page` a tile shows, no wider than a tile keeps.
fn kept(page: &[u8], band: Band) -> Option<Arc<Image>> {
    let decoded = image::load_from_memory(page).ok()?;
    let (width, height) = (decoded.width(), decoded.height());
    let tall = ((width as f32 / KEPT_SHAPE) as u32).clamp(1, height.max(1));
    let from = match band {
        Band::Top => 0,
        Band::Middle => (height - tall.min(height)) / 2,
    };
    let shown = decoded.crop_imm(0, from, width, tall);
    let small = if width > KEPT_WIDTH {
        shown.resize(KEPT_WIDTH, u32::MAX, image::imageops::FilterType::Triangle)
    } else {
        shown
    };
    let mut bytes = std::io::Cursor::new(Vec::new());
    small.write_to(&mut bytes, image::ImageFormat::Png).ok()?;
    Some(Arc::new(Image::from_bytes(
        ImageFormat::Png,
        bytes.into_inner(),
    )))
}

#[cfg(target_os = "macos")]
async fn first_page(path: &Path) -> Option<Vec<u8>> {
    quick_look::asked(path)?.await.ok().flatten()
}

/// A picture over this size is left as its icon rather than read whole for a tile.
#[cfg(not(target_os = "macos"))]
const LARGEST_PICTURE: u64 = 32 * 1024 * 1024;

#[cfg(not(target_os = "macos"))]
async fn first_page(path: &Path) -> Option<Vec<u8>> {
    image::ImageFormat::from_path(path).ok()?;
    let small = std::fs::metadata(path).ok()?.len() <= LARGEST_PICTURE;
    small.then(|| std::fs::read(path).ok()).flatten()
}

#[cfg(target_os = "macos")]
mod quick_look {
    use std::path::Path;
    use std::sync::Mutex;

    use block2::RcBlock;
    use objc2::rc::{autoreleasepool, Allocated, Retained};
    use objc2::runtime::{AnyClass, AnyObject};
    use objc2::{msg_send, AnyThread};
    use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep};
    use objc2_core_graphics::CGImage;
    use objc2_foundation::{NSDictionary, NSSize, NSString, NSURL};
    use tokio::sync::oneshot;

    #[link(name = "QuickLookThumbnailing", kind = "framework")]
    extern "C" {}

    /// The page itself, never the file's icon.
    const THUMBNAIL_ONLY: usize = 1 << 2;
    /// How many times its width a page may be tall, so a portrait page comes at full width.
    const TALLEST: f64 = 3.;

    /// Asks Quick Look for the first page of the file at `path` as a PNG. The answer comes on
    /// one of its own threads, or never when it holds no such file.
    pub(super) fn asked(path: &Path) -> Option<oneshot::Receiver<Option<Vec<u8>>>> {
        let request = AnyClass::get(c"QLThumbnailGenerationRequest")?;
        let generator = AnyClass::get(c"QLThumbnailGenerator")?;
        let url = NSURL::fileURLWithPath(&NSString::from_str(path.to_str()?));
        let width = f64::from(super::KEPT_WIDTH);
        let size = NSSize::new(width, width * TALLEST);
        // SAFETY: `request` is the QLThumbnailGenerationRequest class.
        let request: Allocated<AnyObject> = unsafe { msg_send![request, alloc] };
        // SAFETY: the initialiser takes a file URL, a size in points, pixels to a point and the
        // kinds of picture wanted.
        let request: Retained<AnyObject> = unsafe {
            msg_send![request, initWithFileAtURL: &*url, size: size, scale: 1.0f64, representationTypes: THUMBNAIL_ONLY]
        };
        // SAFETY: `generator` is the QLThumbnailGenerator class, whose shared one always is.
        let generator: Retained<AnyObject> = unsafe { msg_send![generator, sharedGenerator] };
        let (sent, got) = oneshot::channel();
        let sent = Mutex::new(Some(sent));
        let handler = RcBlock::new(move |drawn: *mut AnyObject, _error: *mut AnyObject| {
            let Some(sent) = sent.lock().ok().and_then(|mut sent| sent.take()) else {
                return;
            };
            let page = autoreleasepool(|_| {
                // SAFETY: Quick Look hands a QLThumbnailRepresentation or null.
                let drawn = unsafe { drawn.as_ref() }?;
                // SAFETY: `drawn` is a QLThumbnailRepresentation, which holds its picture.
                let image: *mut CGImage = unsafe { msg_send![drawn, CGImage] };
                // SAFETY: the picture lives as long as `drawn`, or is null.
                png(unsafe { image.as_ref() }?)
            });
            let _ = sent.send(page);
        });
        // SAFETY: the request and the handler are the live objects made above, and the handler
        // is called once.
        let _: () = unsafe {
            msg_send![&*generator, generateBestRepresentationForRequest: &*request, completionHandler: &*handler]
        };
        Some(got)
    }

    fn png(image: &CGImage) -> Option<Vec<u8>> {
        let rep = NSBitmapImageRep::initWithCGImage(NSBitmapImageRep::alloc(), image);
        let plain = NSDictionary::<NSString, AnyObject>::new();
        // SAFETY: a PNG takes no properties.
        unsafe { rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &plain) }
            .map(|data| data.to_vec())
    }
}
