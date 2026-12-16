//! Pictures of a page: what it shows now, or the whole of it, as JPEG or PNG.

use std::ptr::NonNull;

use objc2::AnyThread;
use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextCreateImage, CGBlendMode, CGColorSpace, CGContext,
    CGImage, CGImageAlphaInfo, CGImageByteOrderInfo,
};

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

/// The whole page rather than the part on screen, as a JPEG at 1x. Captured through
/// WebKit's compositor in viewport-sized tiles rather than PDF export so CSS masks and
/// other composited effects render accurately. A page taller than `most` is cut at that height.
pub fn full_page_jpeg(
    webview: &WKWebView,
    height: f64,
    most: f64,
    done: Box<dyn FnOnce(Result<Vec<u8>, String>) + Send>,
) {
    full_page_capture(webview, height, most, SnapshotFormat::Jpeg, done);
}

#[derive(Clone, Copy)]
enum SnapshotFormat {
    Jpeg,
    Png,
}

struct SendImage(CFRetained<CGImage>);

// SAFETY: a CGImage is immutable, and Core Graphics lets any thread read one.
unsafe impl Send for SendImage {}

struct FullPageState {
    webview: Retained<WKWebView>,
    format: SnapshotFormat,
    bounds_w: f64,
    bounds_h: f64,
    zoom: f64,
    snapshot_width: f64,
    viewport_h: f64,
    target_h: f64,
    next_y: f64,
    captured_tiles: usize,
    max_tiles: usize,
    tiles: Vec<SendImage>,
    done: Box<dyn FnOnce(Result<Vec<u8>, String>) + Send>,
}

const PREPARE_FULL_PAGE_SCRIPT: &str = r##"
const restorePrior = (s) => {
  for (const [el, val, prio] of s.fixed) {
    if (val) el.style.setProperty("visibility", val, prio);
    else el.style.removeProperty("visibility");
  }
  for (const [el, val, prio] of s.sticky) {
    if (val) el.style.setProperty("position", val, prio);
    else el.style.removeProperty("position");
  }
  for (const [el, val, prio] of s.snap) {
    if (val) el.style.setProperty("scroll-snap-type", val, prio);
    else el.style.removeProperty("scroll-snap-type");
  }
  for (const [el, loading, decoding] of s.imgAttrs || []) {
    if (loading === null) el.removeAttribute("loading");
    else el.setAttribute("loading", loading);
    if (decoding === null) el.removeAttribute("decoding");
    else el.setAttribute("decoding", decoding);
  }
  window.scrollTo({ left: s.x, top: s.y, behavior: "instant" });
};
if (window.__sikemuxFullPageShot) {
  restorePrior(window.__sikemuxFullPageShot);
  delete window.__sikemuxFullPageShot;
}
const saved = {
  x: window.scrollX,
  y: window.scrollY,
  fixed: [],
  sticky: [],
  snap: [],
  imgAttrs: [],
  decodedImages: [],
};
for (const el of [document.documentElement, document.body]) {
  if (!el) continue;
  saved.snap.push([
    el,
    el.style.getPropertyValue("scroll-snap-type"),
    el.style.getPropertyPriority("scroll-snap-type"),
  ]);
  el.style.setProperty("scroll-snap-type", "none", "important");
}
const vw = window.innerWidth;
const vh = window.innerHeight;
const cssImageUrls = new Set();
const domImages = [];
const maxImages = 128;
const collectImageUrls = (val) => {
  if (!val || val === "none" || val.indexOf("url(") === -1 || cssImageUrls.size >= maxImages) {
    return;
  }
  const re = /url\(\s*(?:"([^"]*)"|'([^']*)'|([^)\s]+))\s*\)/g;
  let m;
  while ((m = re.exec(val)) !== null) {
    const u = (m[1] ?? m[2] ?? m[3] ?? "").trim();
    if (u && !u.startsWith("#")) {
      cssImageUrls.add(u);
      if (cssImageUrls.size >= maxImages) break;
    }
  }
};
const collectStyleImages = (cs) => {
  collectImageUrls(cs.backgroundImage);
  collectImageUrls(cs.maskImage);
  collectImageUrls(cs.webkitMaskImage);
  collectImageUrls(cs.borderImageSource);
  collectImageUrls(cs.listStyleImage);
};
if (document.documentElement) {
  const all = document.documentElement.getElementsByTagName("*");
  const inspectPseudos = all.length <= 2000;
  for (let i = 0; i < all.length; i++) {
    const el = all[i];
    if (!(el instanceof HTMLElement)) continue;
    if (
      domImages.length < maxImages &&
      el instanceof HTMLImageElement &&
      (el.currentSrc || el.getAttribute("src") || el.getAttribute("srcset"))
    ) {
      saved.imgAttrs.push([
        el,
        el.getAttribute("loading"),
        el.getAttribute("decoding"),
      ]);
      if (el.loading === "lazy") {
        el.loading = "eager";
      }
      el.decoding = "sync";
      domImages.push(el);
    }
    const cs = getComputedStyle(el);
    if (cssImageUrls.size < maxImages) {
      collectStyleImages(cs);
      if (inspectPseudos) {
        for (const pseudo of ["::before", "::after"]) {
          const pcs = getComputedStyle(el, pseudo);
          if (pcs.content && pcs.content !== "none" && pcs.content !== "normal") {
            collectStyleImages(pcs);
          }
        }
      }
    }
    if (cs.position === "fixed") {
      const r = el.getBoundingClientRect();
      const z = parseInt(cs.zIndex, 10);
      const isBg = (!Number.isNaN(z) && z < 0) || (r.width >= vw * 0.9 && r.height >= vh * 0.9);
      if (!isBg) {
        saved.fixed.push([
          el,
          el.style.getPropertyValue("visibility"),
          el.style.getPropertyPriority("visibility"),
        ]);
      }
    } else if (cs.position === "sticky") {
      saved.sticky.push([
        el,
        el.style.getPropertyValue("position"),
        el.style.getPropertyPriority("position"),
      ]);
      el.style.setProperty("position", "relative", "important");
    }
  }
}
window.__sikemuxFullPageShot = saved;
// WebKit decodes large off-viewport CSS background-image bitmaps asynchronously on first paint,
// and takeSnapshotWithConfiguration does not wait for pending ImageDecoder work. Pre-decode
// collected image URLs and pin the Image handles until restore so scrolled tiles paint complete.
if (cssImageUrls.size > 0 || domImages.length > 0) {
  const isJpegSrc = (src) =>
    /^data:image\/jpe?g[;,]/i.test(src) || /\.jpe?g(?:[?#]|$)/i.test(src);
  const tasks = [];
  const checkImages = [];
  for (const url of cssImageUrls) {
    const img = new Image();
    img.decoding = "sync";
    saved.decodedImages.push(img);
    checkImages.push([img, url]);
    tasks.push(
      new Promise((res) => {
        const afterLoad = () => {
          if (typeof img.decode === "function") {
            img.decode().then(res, res);
          } else {
            res();
          }
        };
        img.onload = afterLoad;
        img.onerror = res;
        img.src = url;
        if (img.complete) {
          img.onload = null;
          img.onerror = null;
          if (img.naturalWidth > 0) afterLoad();
          else res();
        }
      }),
    );
  }
  for (const img of domImages) {
    const src = img.currentSrc || img.getAttribute("src") || "";
    checkImages.push([img, src]);
    tasks.push(
      new Promise((res) => {
        const afterLoad = () => {
          if (img.complete && img.naturalWidth > 0 && typeof img.decode === "function") {
            img.decode().then(res, res);
          } else {
            res();
          }
        };
        if (img.complete) {
          afterLoad();
        } else {
          const onDone = () => {
            img.removeEventListener("load", onDone);
            img.removeEventListener("error", onDone);
            afterLoad();
          };
          img.addEventListener("load", onDone, { once: true });
          img.addEventListener("error", onDone, { once: true });
        }
      }),
    );
  }
  if (tasks.length > 0) {
    await Promise.race([
      Promise.all(tasks),
      new Promise((res) => setTimeout(res, 2500)),
    ]);
    // If WebKit already started an async tile decode for a near-viewport large image,
    // img.decode() can resolve while BitmapImage still draws transparent until the
    // background frame decode commits. Poll briefly on rAF until loaded JPEGs and large
    // same-origin images paint non-empty pixels.
    const pending = checkImages.filter(
      ([img, src]) =>
        img.complete &&
        img.naturalWidth > 0 &&
        (isJpegSrc(src) || img.naturalWidth * img.naturalHeight >= 16384),
    );
    if (pending.length > 0) {
      const makeCtx = () => {
        const canvas = document.createElement("canvas");
        canvas.width = 8;
        canvas.height = 8;
        return canvas.getContext("2d", { willReadFrequently: true });
      };
      let ctx = makeCtx();
      if (ctx) {
        const isDecoded = (img) => {
          if (!ctx) return true;
          try {
            ctx.clearRect(0, 0, 8, 8);
            ctx.drawImage(img, 0, 0, 8, 8);
            const data = ctx.getImageData(0, 0, 8, 8).data;
            for (let i = 3; i < data.length; i += 4) {
              if (data[i] !== 0) return true;
            }
            return false;
          } catch {
            // A cross-origin image taints the canvas; replace it so subsequent same-origin checks work.
            ctx = makeCtx();
            return true;
          }
        };
        let remaining = pending.filter(([img]) => !isDecoded(img));
        const deadline = performance.now() + 600;
        while (remaining.length > 0 && performance.now() < deadline) {
          await new Promise((resolve) => {
            let done = false;
            const finish = () => { if (!done) { done = true; resolve(); } };
            setTimeout(finish, 32);
            requestAnimationFrame(finish);
          });
          remaining = remaining.filter(([img]) => !isDecoded(img));
        }
      }
    }
    await new Promise((resolve) => {
      let done = false;
      const finish = () => { if (!done) { done = true; resolve(); } };
      setTimeout(finish, 32);
      requestAnimationFrame(finish);
    });
  }
}
window.scrollTo({ left: saved.x, top: 0, behavior: "instant" });
const scrollHeight = Math.max(
  document.documentElement ? document.documentElement.scrollHeight : 0,
  document.body ? document.body.scrollHeight : 0,
);
return JSON.stringify({ scrollHeight, vh, actualY: window.scrollY });
"##;

const RESTORE_FULL_PAGE_SCRIPT: &str = r#"(() => {
  const s = window.__sikemuxFullPageShot;
  if (!s) return;
  for (const [el, val, prio] of s.fixed) {
    if (val) el.style.setProperty("visibility", val, prio);
    else el.style.removeProperty("visibility");
  }
  for (const [el, val, prio] of s.sticky) {
    if (val) el.style.setProperty("position", val, prio);
    else el.style.removeProperty("position");
  }
  for (const [el, val, prio] of s.snap) {
    if (val) el.style.setProperty("scroll-snap-type", val, prio);
    else el.style.removeProperty("scroll-snap-type");
  }
  for (const [el, loading, decoding] of s.imgAttrs || []) {
    if (loading === null) el.removeAttribute("loading");
    else el.setAttribute("loading", loading);
    if (decoding === null) el.removeAttribute("decoding");
    else el.setAttribute("decoding", decoding);
  }
  window.scrollTo({ left: s.x, top: s.y, behavior: "instant" });
  delete window.__sikemuxFullPageShot;
})();"#;

fn restore_full_page(webview: &WKWebView) {
    super::scripts::run_in_helper(webview, RESTORE_FULL_PAGE_SCRIPT);
}

fn full_page_capture(
    webview: &WKWebView,
    height: f64,
    most: f64,
    format: SnapshotFormat,
    done: Box<dyn FnOnce(Result<Vec<u8>, String>) + Send>,
) {
    let webview = webview.retain();
    if MainThreadMarker::new().is_none() {
        done(Err("the tab is gone".into()));
        return;
    }
    let scale = webview
        .window()
        .map(|window| window.backingScaleFactor())
        .unwrap_or(1.0)
        .max(1.0);
    // SAFETY: main thread, and `webview` is retained.
    let zoom = unsafe { webview.pageZoom() }.max(0.01);
    let bounds = webview.bounds().size;
    let bounds_w = bounds.width.max(1.0);
    let bounds_h = bounds.height.max(1.0);
    let viewport_h = (bounds_h / zoom).max(1.0);
    let snapshot_width = match format {
        SnapshotFormat::Jpeg => (bounds_w / zoom / scale).max(1.0),
        SnapshotFormat::Png => bounds_w,
    };

    if height > 0.0 && height.min(most) <= viewport_h + 0.5 {
        let target_h = height.min(most);
        let rect = (target_h < viewport_h - 0.5).then(|| {
            NSRect::new(
                NSPoint::new(0.0, 0.0),
                NSSize::new(bounds_w, (target_h * zoom).min(bounds_h).max(1.0)),
            )
        });
        take_snapshot_cg(
            &webview,
            rect,
            snapshot_width,
            Box::new(move |result| match result {
                Ok(image) => {
                    let image = SendImage(image);
                    std::thread::spawn(move || {
                        done(encode_image(&image.0, format));
                    });
                }
                Err(error) => done(Err(error)),
            }),
        );
        return;
    }

    let prep_webview = webview.retain();
    super::scripts::call_helper_main(
        &webview,
        PREPARE_FULL_PAGE_SCRIPT,
        Box::new(move |result| {
            let raw = match result {
                Ok(raw) => raw,
                Err(error) => {
                    restore_full_page(&prep_webview);
                    done(Err(error));
                    return;
                }
            };
            let parsed = serde_json::from_str::<serde_json::Value>(&raw).ok();
            let scroll_height = parsed
                .as_ref()
                .and_then(|v| v.get("scrollHeight"))
                .and_then(serde_json::Value::as_f64)
                .unwrap_or(height);
            let reported_vh = parsed
                .as_ref()
                .and_then(|v| v.get("vh"))
                .and_then(serde_json::Value::as_f64)
                .filter(|v| *v > 0.0)
                .unwrap_or(viewport_h);
            let actual_y = parsed
                .as_ref()
                .and_then(|v| v.get("actualY"))
                .and_then(serde_json::Value::as_f64)
                .unwrap_or(0.0);
            let target_h = if height > 0.0 {
                height.min(most)
            } else {
                scroll_height.min(most)
            }
            .max(1.0);
            let max_tiles = ((target_h / reported_vh).ceil() as usize + 4).min(256);
            let state = FullPageState {
                webview: prep_webview,
                format,
                bounds_w,
                bounds_h,
                zoom,
                snapshot_width,
                viewport_h: reported_vh,
                target_h,
                next_y: 0.0,
                captured_tiles: 0,
                max_tiles,
                tiles: Vec::new(),
                done,
            };
            capture_tile(state, actual_y);
        }),
    );
}

fn capture_tile(state: FullPageState, actual_y: f64) {
    let rect_top_css = (state.next_y - actual_y).max(0.0);
    let avail_h_css = (state.target_h - state.next_y).min(state.viewport_h - rect_top_css);
    if avail_h_css < 1.0 {
        finish_full_page(state);
        return;
    }
    let rect_top_view = (rect_top_css * state.zoom).min(state.bounds_h);
    let slice_h_view = (avail_h_css * state.zoom).min((state.bounds_h - rect_top_view).max(0.0));
    if slice_h_view < 1.0 {
        finish_full_page(state);
        return;
    }
    let rect = NSRect::new(
        NSPoint::new(0.0, rect_top_view),
        NSSize::new(state.bounds_w, slice_h_view),
    );
    let webview = state.webview.retain();
    let snapshot_width = state.snapshot_width;
    take_snapshot_cg(
        &webview,
        Some(rect),
        snapshot_width,
        Box::new(move |result| {
            let mut state = state;
            match result {
                Ok(image) => {
                    state.tiles.push(SendImage(image));
                    state.next_y += avail_h_css;
                    state.captured_tiles += 1;
                    if state.next_y >= state.target_h - 0.5
                        || state.captured_tiles >= state.max_tiles
                    {
                        finish_full_page(state);
                    } else {
                        scroll_next_tile(state);
                    }
                }
                Err(error) => {
                    restore_full_page(&state.webview);
                    (state.done)(Err(error));
                }
            }
        }),
    );
}

fn scroll_next_tile(state: FullPageState) {
    let hide_fixed = if state.captured_tiles == 1 {
        r#"for (const [el] of (window.__sikemuxFullPageShot?.fixed || [])) {
  el.style.setProperty("visibility", "hidden", "important");
}
"#
    } else {
        ""
    };
    let script = format!(
        r#"{hide_fixed}window.scrollTo({{ left: window.__sikemuxFullPageShot?.x || 0, top: {y}, behavior: "instant" }});
await new Promise((resolve) => {{
  let done = false;
  const finish = () => {{ if (!done) {{ done = true; resolve(); }} }};
  setTimeout(finish, 32);
  requestAnimationFrame(finish);
}});
return String(window.scrollY);"#,
        y = state.next_y,
    );
    let webview = state.webview.retain();
    super::scripts::call_helper_main(
        &webview,
        &script,
        Box::new(move |result| match result {
            Ok(raw) => {
                let actual_y = raw.trim().parse::<f64>().unwrap_or(state.next_y);
                capture_tile(state, actual_y);
            }
            Err(error) => {
                restore_full_page(&state.webview);
                (state.done)(Err(error));
            }
        }),
    );
}

fn finish_full_page(state: FullPageState) {
    restore_full_page(&state.webview);
    let FullPageState {
        format,
        tiles,
        done,
        ..
    } = state;
    if tiles.is_empty() {
        done(Err("could not capture the page".into()));
        return;
    }
    std::thread::spawn(move || {
        let Some(image) = stitch_tiles(&tiles) else {
            done(Err("could not stitch the page image".into()));
            return;
        };
        done(encode_image(&image, format));
    });
}

fn take_snapshot_cg(
    webview: &WKWebView,
    rect: Option<NSRect>,
    snapshot_width: f64,
    done: Box<dyn FnOnce(Result<CFRetained<CGImage>, String>)>,
) {
    let Some(mtm) = MainThreadMarker::new() else {
        done(Err("the tab is gone".into()));
        return;
    };
    // SAFETY: main thread, as `mtm` proves.
    let configuration = unsafe { WKSnapshotConfiguration::new(mtm) };
    // SAFETY: `configuration` is ours and not yet handed to WebKit.
    unsafe {
        configuration.setSnapshotWidth(Some(&NSNumber::numberWithDouble(snapshot_width)));
        configuration.setAfterScreenUpdates(true);
        if let Some(rect) = rect {
            configuration.setRect(rect);
        }
    }
    let done = std::cell::RefCell::new(Some(done));
    let block = RcBlock::new(move |image: *mut NSImage, error: *mut NSError| {
        let Some(done) = done.borrow_mut().take() else {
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
        // SAFETY: a null rect and no context or hints ask for the image at its own size.
        let picture =
            unsafe { image.CGImageForProposedRect_context_hints(std::ptr::null_mut(), None, None) }
                // SAFETY: `picture` is a live CGImage; this takes our own reference to it.
                .map(|picture| unsafe { CFRetained::retain(NonNull::from(&*picture)) });
        match picture {
            Some(picture) => done(Ok(picture)),
            None => done(Err("could not decode the page snapshot".into())),
        }
    });
    // SAFETY: main thread; WebKit copies the block and holds `configuration` for the call.
    unsafe {
        webview.takeSnapshotWithConfiguration_completionHandler(Some(&configuration), &block)
    };
}

fn stitch_tiles(tiles: &[SendImage]) -> Option<CFRetained<CGImage>> {
    if let [only] = tiles {
        return Some(only.0.clone());
    }
    let first = tiles.first()?;
    let out_w = CGImage::width(Some(&first.0));
    let out_h: usize = tiles.iter().try_fold(0usize, |acc, tile| {
        acc.checked_add(CGImage::height(Some(&tile.0)))
    })?;
    if out_w == 0 || out_h == 0 {
        return None;
    }
    let bitmap_info =
        CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0;
    let create_context = |space: Option<&CGColorSpace>| {
        // SAFETY: passing null data lets Core Graphics allocate and own the RGBA backing buffer.
        unsafe {
            CGBitmapContextCreate(std::ptr::null_mut(), out_w, out_h, 8, 0, space, bitmap_info)
        }
    };
    let tile_space = CGImage::color_space(Some(&first.0));
    let context = create_context(tile_space.as_deref()).or_else(|| {
        let fallback = CGColorSpace::new_device_rgb();
        create_context(fallback.as_deref())
    })?;
    CGContext::set_blend_mode(Some(&context), CGBlendMode::Copy);
    let mut y_top = 0usize;
    for tile in tiles {
        let tile_h = CGImage::height(Some(&tile.0));
        if tile_h == 0 {
            continue;
        }
        let draw_y = out_h.saturating_sub(y_top + tile_h) as f64;
        CGContext::draw_image(
            Some(&context),
            CGRect::new(
                CGPoint::new(0.0, draw_y),
                CGSize::new(out_w as f64, tile_h as f64),
            ),
            Some(&tile.0),
        );
        y_top += tile_h;
    }
    CGBitmapContextCreateImage(Some(&context))
}

fn encode_image(image: &CGImage, format: SnapshotFormat) -> Result<Vec<u8>, String> {
    match format {
        SnapshotFormat::Jpeg => {
            picture_jpeg(image).ok_or_else(|| "could not encode the page image".to_owned())
        }
        SnapshotFormat::Png => picture_png(image).ok_or_else(|| "could not encode PNG".to_owned()),
    }
}

fn picture_png(image: &CGImage) -> Option<Vec<u8>> {
    let bitmap = NSBitmapImageRep::initWithCGImage(NSBitmapImageRep::alloc(), image);
    let properties: Retained<NSDictionary<NSString, AnyObject>> = NSDictionary::new();
    // SAFETY: NSBitmapImageRep works off the main thread; an empty properties dictionary is valid for PNG.
    let png = unsafe {
        bitmap.representationUsingType_properties(NSBitmapImageFileType::PNG, &properties)
    }?;
    Some(png.to_vec())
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
    picture_jpeg_quality(image, 0.82)
}

pub(crate) fn picture_jpeg_quality(image: &CGImage, quality: f64) -> Option<Vec<u8>> {
    jpeg_of_quality(
        &NSBitmapImageRep::initWithCGImage(NSBitmapImageRep::alloc(), image),
        quality,
    )
}

/// Captures the visible viewport scaled directly to `max_width` physical pixels as a JPEG,
/// avoiding a main-thread TIFF copy and lossless PNG encode/decode round-trip.
pub fn snapshot_jpeg_at(
    webview: &WKWebView,
    max_width: u32,
    quality: f64,
    done: Box<dyn FnOnce(Result<Vec<u8>, String>) + Send>,
) {
    let scale = webview
        .window()
        .map(|window| window.backingScaleFactor())
        .unwrap_or(1.0)
        .max(1.0);
    // SAFETY: main thread, and `webview` is live.
    let zoom = unsafe { webview.pageZoom() }.max(0.01);
    let css_w = (webview.bounds().size.width / zoom).max(1.0);
    let target_px = f64::from(max_width.max(1)).min(css_w * scale);
    let snapshot_width = (target_px / scale).max(1.0);
    take_snapshot_cg(
        webview,
        None,
        snapshot_width,
        Box::new(move |result| match result {
            Ok(image) => {
                let image = SendImage(image);
                std::thread::spawn(move || {
                    done(
                        picture_jpeg_quality(&image.0, quality)
                            .ok_or_else(|| "could not encode the page image".to_owned()),
                    );
                });
            }
            Err(error) => done(Err(error)),
        }),
    );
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
        full_page_capture(&webview, height, most, SnapshotFormat::Png, done);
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
