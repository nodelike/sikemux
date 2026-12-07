//! Pictures of a page: what it shows now, or the whole of it, as JPEG.

use objc2::AnyThread;
use objc2_core_graphics::CGImage;

use super::*;

/// The visible page as a JPEG at 1x: plenty for a model to read at a fraction
/// of the bytes of a Retina PNG.
/// `area` is a part of the viewport in CSS pixels: left, top, width, height.
pub fn snapshot_jpeg(
    webview: &WKWebView,
    area: Option<(f64, f64, f64, f64)>,
    done: Box<dyn FnOnce(Result<Vec<u8>, String>) + Send>,
) {
    let webview = webview.retain();
    let Some(mtm) = MainThreadMarker::new() else {
        done(Err("the tab is gone".into()));
        return;
    };
    // SAFETY: main thread, as `mtm` proves.
    let configuration = unsafe { WKSnapshotConfiguration::new(mtm) };
    let scale = webview
        .window()
        .map(|window| window.backingScaleFactor())
        .unwrap_or(1.0)
        .max(1.0);
    // SAFETY: main thread, and `webview` is retained.
    let zoom = unsafe { webview.pageZoom() }.max(0.01);
    let width = match area {
        Some((_, _, width, _)) => (width / scale).max(1.0),
        None => (webview.bounds().size.width / zoom / scale).max(1.0),
    };
    // SAFETY: `configuration` is ours and not yet handed to WebKit.
    unsafe {
        configuration.setSnapshotWidth(Some(&NSNumber::numberWithDouble(width)));
        configuration.setAfterScreenUpdates(true);
        if let Some((left, top, width, height)) = area {
            configuration.setRect(NSRect::new(
                NSPoint::new(left * zoom, top * zoom),
                NSSize::new(width * zoom, height * zoom),
            ));
        }
    }
    let done = std::sync::Mutex::new(Some(done));
    let block = RcBlock::new(move |image: *mut NSImage, error: *mut NSError| {
        let Some(done) = done.locked().take() else {
            return;
        };
        // SAFETY: WebKit passes a live image or nil; `retain` takes our own reference.
        let image = unsafe { Retained::retain(image) };
        let Some(image) = image else {
            // SAFETY: WebKit passes a live error or nil; `retain` takes our own reference.
            done(Err(unsafe { Retained::retain(error) }
                .map(|error| error.localizedDescription().to_string())
                .unwrap_or_else(|| "the page could not be captured".into())));
            return;
        };
        let Some(pixels) = image.TIFFRepresentation().map(|tiff| tiff.to_vec()) else {
            done(Err("could not encode the page image".into()));
            return;
        };
        // Compressing the picture takes milliseconds, and this block runs on
        // the thread that draws every window.
        std::thread::spawn(move || {
            done(jpeg_bytes(&pixels).ok_or_else(|| "could not encode the page image".to_string()));
        });
    });
    // SAFETY: main thread; WebKit copies the block and holds `configuration` for the call.
    unsafe {
        webview.takeSnapshotWithConfiguration_completionHandler(Some(&configuration), &block)
    };
}

/// Where a script runs. The page world is the page's own, where scripts see
/// and can change each other's globals. The helper world shares the page's DOM
/// but none of its JavaScript, so the page cannot tamper with what runs there.
#[derive(Clone, Copy)]
pub enum World {
    Page,
    Helper,
}

/// The whole page rather than the part on screen, as a JPEG at 1x. WebKit
/// lays it out as one tall PDF page, which is then drawn as a picture. A page
/// taller than `most` is cut at that height.
pub fn full_page_jpeg(
    webview: &WKWebView,
    height: f64,
    most: f64,
    done: Box<dyn FnOnce(Result<Vec<u8>, String>) + Send>,
) {
    let webview = webview.retain();
    let Some(mtm) = MainThreadMarker::new() else {
        done(Err("the tab is gone".into()));
        return;
    };
    // SAFETY: main thread, as `mtm` proves.
    let configuration = unsafe { WKPDFConfiguration::new(mtm) };
    if height > most {
        let width = webview.bounds().size.width;
        // SAFETY: `configuration` is ours and not yet handed to WebKit.
        unsafe {
            configuration.setRect(NSRect::new(
                NSPoint::new(0.0, 0.0),
                NSSize::new(width, most),
            ))
        };
    }
    let done = std::sync::Mutex::new(Some(done));
    let block = RcBlock::new(move |data: *mut NSData, error: *mut NSError| {
        let Some(done) = done.locked().take() else {
            return;
        };
        // SAFETY: WebKit passes live data or nil; `retain` takes our own reference.
        let Some(data) = (unsafe { Retained::retain(data) }) else {
            // SAFETY: WebKit passes a live error or nil; `retain` takes our own reference.
            done(Err(unsafe { Retained::retain(error) }
                .map(|error| error.localizedDescription().to_string())
                .unwrap_or_else(|| "the page could not be captured".into())));
            return;
        };
        let pixels = NSImage::initWithData(mtm.alloc::<NSImage>(), &data)
            .and_then(|image| image.TIFFRepresentation())
            .map(|tiff| tiff.to_vec());
        let Some(pixels) = pixels else {
            done(Err("could not draw the page".into()));
            return;
        };
        std::thread::spawn(move || {
            done(jpeg_bytes(&pixels).ok_or_else(|| "could not encode the page image".to_string()));
        });
    });
    // SAFETY: main thread; WebKit copies the block and holds `configuration` for the call.
    unsafe { webview.createPDFWithConfiguration_completionHandler(Some(&configuration), &block) };
}

pub(crate) fn jpeg_bytes(image: &[u8]) -> Option<Vec<u8>> {
    jpeg_bytes_quality(image, 0.82)
}

pub(crate) fn jpeg_bytes_quality(image: &[u8], quality: f64) -> Option<Vec<u8>> {
    let bitmap = NSBitmapImageRep::imageRepWithData(&NSData::with_bytes(image))?;
    jpeg_of_quality(&bitmap, quality)
}

/// `image` as a JPEG, made on whichever thread calls it.
pub(crate) fn picture_jpeg(image: &CGImage) -> Option<Vec<u8>> {
    jpeg_of_quality(
        &NSBitmapImageRep::initWithCGImage(NSBitmapImageRep::alloc(), image),
        0.82,
    )
}

fn jpeg_of_quality(bitmap: &NSBitmapImageRep, quality: f64) -> Option<Vec<u8>> {
    let quality = NSNumber::numberWithDouble(quality.clamp(0.35, 0.92));
    let properties: Retained<NSDictionary<NSString, AnyObject>> =
        // SAFETY: an immutable constant string AppKit sets up when it loads.
        NSDictionary::from_slices(&[unsafe { NSImageCompressionFactor }], &[&*quality]);
    // SAFETY: NSBitmapImageRep works off the main thread, and `properties` maps the
    // compression key to an NSNumber as AppKit expects.
    let jpeg = unsafe {
        bitmap.representationUsingType_properties(NSBitmapImageFileType::JPEG, &properties)
    }?;
    Some(jpeg.to_vec())
}

pub(crate) fn snapshot_stream_jpeg(
    webview: &WKWebView,
    max_width: Option<f64>,
    quality: f64,
    last_hash: Option<u64>,
    done: Box<dyn FnOnce(Result<crate::native::StreamCapture, String>) + Send>,
) {
    let webview = webview.retain();
    let Some(mtm) = MainThreadMarker::new() else {
        done(Err("the tab is gone".into()));
        return;
    };
    // SAFETY: main thread, as `mtm` proves.
    let configuration = unsafe { WKSnapshotConfiguration::new(mtm) };
    let scale = webview
        .window()
        .map(|window| window.backingScaleFactor())
        .unwrap_or(1.0)
        .max(1.0);
    // SAFETY: main thread, and `webview` is retained.
    let zoom = unsafe { webview.pageZoom() }.max(0.01);
    let bounds = webview.bounds().size;
    let css_w = (bounds.width / zoom).max(1.0);
    let css_h = (bounds.height / zoom).max(1.0);
    let width = css_w.round().max(1.0) as u32;
    let height = css_h.round().max(1.0) as u32;
    let target_px = max_width.map_or(css_w, |cap| css_w.min(cap.max(160.0)));
    let snapshot_width = (target_px / scale).max(1.0);
    // SAFETY: `configuration` is ours and not yet handed to WebKit.
    unsafe {
        configuration.setSnapshotWidth(Some(&NSNumber::numberWithDouble(snapshot_width)));
        configuration.setAfterScreenUpdates(false);
    }
    let done = std::sync::Mutex::new(Some(done));
    let block = RcBlock::new(move |image: *mut NSImage, error: *mut NSError| {
        let Some(done) = done.locked().take() else {
            return;
        };
        // SAFETY: WebKit passes a live image or nil; `retain` takes our own reference.
        let image = unsafe { Retained::retain(image) };
        let Some(image) = image else {
            // SAFETY: WebKit passes a live error or nil; `retain` takes our own reference.
            done(Err(unsafe { Retained::retain(error) }
                .map(|error| error.localizedDescription().to_string())
                .unwrap_or_else(|| "the page could not be captured".into())));
            return;
        };
        let Some(pixels) = image.TIFFRepresentation().map(|tiff| tiff.to_vec()) else {
            done(Err("could not encode the page image".into()));
            return;
        };
        std::thread::spawn(move || {
            let hash = crate::native::frame_hash(&pixels);
            if last_hash == Some(hash) {
                done(Ok(crate::native::StreamCapture::Unchanged {
                    hash,
                    width,
                    height,
                }));
                return;
            }
            match jpeg_bytes_quality(&pixels, quality) {
                Some(jpeg) => done(Ok(crate::native::StreamCapture::Changed {
                    jpeg,
                    hash,
                    width,
                    height,
                })),
                None => done(Err("could not encode the page image".into())),
            }
        });
    });
    // SAFETY: main thread; WebKit copies the block and holds `configuration` for the call.
    unsafe {
        webview.takeSnapshotWithConfiguration_completionHandler(Some(&configuration), &block)
    };
}

pub(crate) fn png_bytes(image: &[u8]) -> Option<Vec<u8>> {
    let bitmap = NSBitmapImageRep::imageRepWithData(&NSData::with_bytes(image))?;
    let properties: Retained<NSDictionary<NSString, AnyObject>> = NSDictionary::new();
    // SAFETY: NSBitmapImageRep works off the main thread; an empty properties dictionary is valid for PNG.
    let png = unsafe {
        bitmap.representationUsingType_properties(NSBitmapImageFileType::PNG, &properties)
    }?;
    Some(png.to_vec())
}

/// Captures the visible viewport, an element `area` in CSS pixels, or the full document as a
/// lossless PNG at native/Retina pixel resolution.
pub fn snapshot_png(
    webview: &WKWebView,
    full_page: bool,
    height: f64,
    most: f64,
    area: Option<(f64, f64, f64, f64)>,
    done: Box<dyn FnOnce(Result<Vec<u8>, String>) + Send>,
) {
    let webview = webview.retain();
    let Some(mtm) = MainThreadMarker::new() else {
        done(Err("the tab is gone".into()));
        return;
    };
    if full_page {
        // SAFETY: main thread, as `mtm` proves.
        let configuration = unsafe { WKPDFConfiguration::new(mtm) };
        if height > most {
            let width = webview.bounds().size.width;
            // SAFETY: `configuration` is ours and not yet handed to WebKit.
            unsafe {
                configuration.setRect(NSRect::new(
                    NSPoint::new(0.0, 0.0),
                    NSSize::new(width, most),
                ))
            };
        }
        let done = std::sync::Mutex::new(Some(done));
        let block = RcBlock::new(move |data: *mut NSData, error: *mut NSError| {
            let Some(done) = done.locked().take() else {
                return;
            };
            // SAFETY: WebKit passes live data or nil; `retain` takes our own reference.
            let Some(data) = (unsafe { Retained::retain(data) }) else {
                // SAFETY: WebKit passes a live NSError or nil; `retain` takes our own reference.
                done(Err(unsafe { Retained::retain(error) }
                    .map(|error| error.localizedDescription().to_string())
                    .unwrap_or_else(|| "the page could not be captured".into())));
                return;
            };
            let pixels = NSImage::initWithData(mtm.alloc::<NSImage>(), &data)
                .and_then(|image| image.TIFFRepresentation())
                .map(|tiff| tiff.to_vec());
            let Some(pixels) = pixels else {
                done(Err("could not draw the page".into()));
                return;
            };
            std::thread::spawn(move || {
                done(png_bytes(&pixels).ok_or_else(|| "could not encode PNG".to_string()));
            });
        });
        // SAFETY: main thread; WebKit copies the block and holds `configuration` for the call.
        unsafe {
            webview.createPDFWithConfiguration_completionHandler(Some(&configuration), &block)
        };
        return;
    }
    // SAFETY: main thread, as `mtm` proves.
    let configuration = unsafe { WKSnapshotConfiguration::new(mtm) };
    // SAFETY: main thread, and `webview` is retained.
    let zoom = unsafe { webview.pageZoom() }.max(0.01);
    let width = match area {
        Some((_, _, width, _)) => (width * zoom).max(1.0),
        None => webview.bounds().size.width.max(1.0),
    };
    // SAFETY: `configuration` is ours and not yet handed to WebKit.
    unsafe {
        configuration.setSnapshotWidth(Some(&NSNumber::numberWithDouble(width)));
        configuration.setAfterScreenUpdates(true);
        if let Some((left, top, width, height)) = area {
            configuration.setRect(NSRect::new(
                NSPoint::new(left * zoom, top * zoom),
                NSSize::new(width * zoom, height * zoom),
            ));
        }
    }
    let done = std::sync::Mutex::new(Some(done));
    let block = RcBlock::new(move |image: *mut NSImage, error: *mut NSError| {
        let Some(done) = done.locked().take() else {
            return;
        };
        // SAFETY: WebKit passes a live image or nil; `retain` takes our own reference.
        let Some(image) = (unsafe { Retained::retain(image) }) else {
            // SAFETY: WebKit passes a live NSError or nil; `retain` takes our own reference.
            done(Err(unsafe { Retained::retain(error) }
                .map(|error| error.localizedDescription().to_string())
                .unwrap_or_else(|| "the page could not be captured".into())));
            return;
        };
        let Some(pixels) = image.TIFFRepresentation().map(|tiff| tiff.to_vec()) else {
            done(Err("could not encode the page image".into()));
            return;
        };
        std::thread::spawn(move || {
            done(png_bytes(&pixels).ok_or_else(|| "could not encode PNG".to_string()));
        });
    });
    // SAFETY: main thread; WebKit copies the block and holds `configuration` for the call.
    unsafe {
        webview.takeSnapshotWithConfiguration_completionHandler(Some(&configuration), &block)
    };
}

/// Exports the document as a paged vector PDF, or as one tall page when it cannot be printed.
pub fn export_pdf(
    webview: &WKWebView,
    height: f64,
    most: f64,
    done: Box<dyn FnOnce(Result<Vec<u8>, String>) + Send>,
) {
    let tall_page = webview.retain();
    super::print::print_pdf(
        webview,
        done,
        Box::new(move |done| export_tall_pdf(&tall_page, height, most, done)),
    );
}

fn export_tall_pdf(webview: &WKWebView, height: f64, most: f64, done: super::print::PdfDone) {
    let webview = webview.retain();
    let Some(mtm) = MainThreadMarker::new() else {
        done(Err("the tab is gone".into()));
        return;
    };
    // SAFETY: main thread, as `mtm` proves.
    let configuration = unsafe { WKPDFConfiguration::new(mtm) };
    if height > most {
        let width = webview.bounds().size.width;
        // SAFETY: `configuration` is ours and not yet handed to WebKit.
        unsafe {
            configuration.setRect(NSRect::new(
                NSPoint::new(0.0, 0.0),
                NSSize::new(width, most),
            ))
        };
    }
    let done = std::sync::Mutex::new(Some(done));
    let block = RcBlock::new(move |data: *mut NSData, error: *mut NSError| {
        let Some(done) = done.locked().take() else {
            return;
        };
        // SAFETY: WebKit passes live data or nil; `retain` takes our own reference.
        let Some(data) = (unsafe { Retained::retain(data) }) else {
            // SAFETY: WebKit passes a live NSError or nil; `retain` takes our own reference.
            done(Err(unsafe { Retained::retain(error) }
                .map(|error| error.localizedDescription().to_string())
                .unwrap_or_else(|| "could not export PDF".into())));
            return;
        };
        done(Ok(data.to_vec()));
    });
    // SAFETY: main thread; WebKit copies the block and holds `configuration` for the call.
    unsafe { webview.createPDFWithConfiguration_completionHandler(Some(&configuration), &block) };
}
