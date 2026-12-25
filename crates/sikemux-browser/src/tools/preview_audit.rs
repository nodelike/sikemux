//! Preview page layout, viewport, prose, and mobile-width audit helpers.

use std::time::Duration;

use serde_json::{json, Value};

use super::put;

pub(super) const PAGE_PREVIEW_WIDTH: u64 = 1120;
pub(super) const PAGE_PREVIEW_HEIGHT: u64 = 800;
pub(super) const MOBILE_PREVIEW_WIDTH: u64 = 390;
pub(super) const MOBILE_PREVIEW_HEIGHT: u64 = 844;
pub(super) const MOBILE_CHECK_TIMEOUT: Duration = Duration::from_millis(800);
pub(super) const PREVIEW_READY_TIMEOUT: Duration = Duration::from_millis(4500);
pub(super) const PAGE_VIEWPORT_HEIGHT: u64 = 600;
pub(super) const PAGE_SCRIPT_LIMIT: Duration = Duration::from_secs(20);
pub(super) const PREVIEW_READY_SCRIPT: &str = r##"
    const nextFrame = (fallbackMs) => new Promise((resolve) => {
        let done = false;
        const finish = () => { if (!done) { done = true; resolve(); } };
        setTimeout(finish, fallbackMs);
        if (typeof requestAnimationFrame === "function") {
            requestAnimationFrame(finish);
        }
    });
    const fontsReady = (document.fonts && document.fonts.ready)
        ? Promise.race([
            document.fonts.ready.catch(() => {}),
            new Promise((r) => setTimeout(r, 300)),
        ])
        : Promise.resolve();

    const imageIssues = new WeakMap();
    const cssImageIssues = [];
    const pinnedImages = [];
    window.__sikemuxPreviewImages = pinnedImages;
    window.__sikemuxPreviewImageIssues = imageIssues;
    window.__sikemuxPreviewCssImageIssues = cssImageIssues;

    const isJpegSrc = (src) =>
        /^data:image\/jpe?g[;,]/i.test(src) || /\.jpe?g(?:[?#]|$)/i.test(src);
    const isSvgSrc = (src) =>
        /^data:image\/svg\+xml[;,]/i.test(src) || /\.svg(?:[?#]|$)/i.test(src);

    const imgTasks = [];
    const checkItems = [];
    const domImgs = document.querySelectorAll ? Array.from(document.querySelectorAll("img")).slice(0, 256) : [];
    for (const img of domImgs) {
        try {
            if (img.loading === "lazy" || (typeof img.getAttribute === "function" && String(img.getAttribute("loading") || "").toLowerCase() === "lazy")) {
                img.loading = "eager";
            }
            img.decoding = "sync";
        } catch {}
        const rawSrc = img.currentSrc
            || (typeof img.getAttribute === "function" && (img.getAttribute("src") || img.getAttribute("srcset")))
            || img.src
            || "";
        if (!String(rawSrc).trim()) continue;
        checkItems.push({ img, isDom: true, src: String(rawSrc) });
        imgTasks.push(new Promise((res) => {
            const afterLoad = () => {
                if (img.complete && img.naturalWidth > 0 && typeof img.decode === "function") {
                    img.decode().then(res, () => {
                        imageIssues.set(img, "decode failed");
                        res();
                    });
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
        }));
    }

    const cssImageUrls = new Set();
    const maxCssImages = 128;
    const collectImageUrls = (val) => {
        if (!val || val === "none" || val.indexOf("url(") === -1 || cssImageUrls.size >= maxCssImages) {
            return;
        }
        const re = /url\(\s*(?:"([^"]*)"|'([^']*)'|([^)\s]+))\s*\)/g;
        let m;
        while ((m = re.exec(val)) !== null) {
            const u = (m[1] ?? m[2] ?? m[3] ?? "").trim();
            if (u && !u.startsWith("#")) {
                cssImageUrls.add(u);
                if (cssImageUrls.size >= maxCssImages) break;
            }
        }
    };
    const collectStyleImages = (cs) => {
        if (!cs) return;
        collectImageUrls(cs.backgroundImage);
        collectImageUrls(cs.maskImage);
        collectImageUrls(cs.webkitMaskImage);
        collectImageUrls(cs.borderImageSource);
        collectImageUrls(cs.listStyleImage);
    };
    if (document.documentElement && typeof document.documentElement.getElementsByTagName === "function") {
        const all = document.documentElement.getElementsByTagName("*");
        const inspectPseudos = all.length <= 2000;
        for (let i = 0; i < all.length && cssImageUrls.size < maxCssImages; i++) {
            const el = all[i];
            if (!(el instanceof HTMLElement)) continue;
            collectStyleImages(getComputedStyle(el));
            if (inspectPseudos && cssImageUrls.size < maxCssImages) {
                for (const pseudo of ["::before", "::after"]) {
                    const pcs = getComputedStyle(el, pseudo);
                    if (pcs.content && pcs.content !== "none" && pcs.content !== "normal") {
                        collectStyleImages(pcs);
                    }
                }
            }
        }
    }
    for (const url of cssImageUrls) {
        const img = new Image();
        img.decoding = "sync";
        pinnedImages.push(img);
        checkItems.push({ img, isDom: false, src: url });
        imgTasks.push(new Promise((res) => {
            const afterLoad = () => {
                if (typeof img.decode === "function") {
                    img.decode().then(res, () => {
                        if (!isSvgSrc(url)) {
                            cssImageIssues.push({ src: url, reason: "decode failed" });
                        }
                        res();
                    });
                } else {
                    res();
                }
            };
            img.onload = afterLoad;
            img.onerror = () => {
                cssImageIssues.push({ src: url, reason: "failed to load" });
                res();
            };
            img.src = url;
            if (img.complete) {
                img.onload = null;
                img.onerror = null;
                if (img.naturalWidth > 0) afterLoad();
                else {
                    if (!isSvgSrc(url)) {
                        cssImageIssues.push({ src: url, reason: "failed to load" });
                    }
                    res();
                }
            }
        }));
    }

    const imagesReady = imgTasks.length > 0
        ? Promise.race([
            Promise.all(imgTasks),
            new Promise((r) => setTimeout(r, 2500)),
        ])
        : Promise.resolve();

    await Promise.all([fontsReady, imagesReady]);

    // WebKit can resolve img.decode() before an async BitmapImage frame finishes committing
    // pixels to the compositor. Probe loaded JPEGs and large raster images on an 8x8 canvas
    // until non-empty pixels draw, then settle two frames so snapshots never paint blank boxes.
    const pending = checkItems
        .filter((item) => {
            const img = item.img;
            if (!img.complete || !(img.naturalWidth > 0) || !(img.naturalHeight > 0)) return false;
            return isJpegSrc(item.src) || img.naturalWidth * img.naturalHeight >= 16384;
        })
        .slice(0, 64);

    if (pending.length > 0 && typeof document.createElement === "function") {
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
                    ctx = makeCtx();
                    return true;
                }
            };
            let remaining = pending.filter((item) => !isDecoded(item.img));
            const deadline = performance.now() + 600;
            while (remaining.length > 0 && performance.now() < deadline) {
                await nextFrame(32);
                remaining = remaining.filter((item) => !isDecoded(item.img));
            }
            for (const item of remaining) {
                if (isJpegSrc(item.src)) {
                    if (item.isDom) {
                        imageIssues.set(item.img, "frame did not decode before capture");
                    } else {
                        cssImageIssues.push({ src: item.src, reason: "frame did not decode before capture" });
                    }
                }
            }
        }
    }

    if (imgTasks.length > 0) {
        await nextFrame(50);
        await nextFrame(50);
    }
    return "ok";
"##;
pub(super) const PREVIEW_LINT_SCRIPT: &str = r#"
    const warnings = [];
    const viewportMeta = document.querySelector('meta[name="viewport" i]');
    if (!viewportMeta || viewportMeta.hasAttribute("data-sikemux-auto")) {
        warnings.push({
            kind: "missingViewport",
            message: 'Add <meta name="viewport" content="width=device-width, initial-scale=1"> in <head> so the artifact scales properly on phones.'
        });
    } else {
        const content = (viewportMeta.getAttribute("content") || "").toLowerCase();
        const widthMatch = content.match(/(?:^|[,\s;])width\s*=\s*([^,\s;]+)/);
        if (widthMatch) {
            const w = widthMatch[1];
            const px = parseFloat(w);
            if (w !== "device-width" && Number.isFinite(px) && px > 420) {
                warnings.push({
                    kind: "fixedViewport",
                    width: px,
                    message: `Viewport sets fixed width=${px}; use width=device-width, initial-scale=1 for mobile.`
                });
            }
        }
    }
    const doc = document.documentElement;
    const sw = doc ? doc.scrollWidth : 0;
    const cw = doc ? doc.clientWidth : 0;
    if (cw > 390 && sw > cw + 2) {
        warnings.push({ kind: "horizontalOverflow", scrollWidth: sw, clientWidth: cw, overflowPx: sw - cw });
    }
    const cleanFamily = (raw) => String(raw || "").trim().replace(/^["']+|["']+$/g, "").trim();
    const usedFontFamilies = new Set();
    const collectFontFamilies = (el) => {
        if (!el) return;
        const cs = getComputedStyle(el);
        const ff = cs && cs.fontFamily;
        if (typeof ff !== "string" || !ff) return;
        for (const part of ff.split(",")) {
            const name = cleanFamily(part).toLowerCase();
            if (name) usedFontFamilies.add(name);
        }
    };
    collectFontFamilies(doc);
    collectFontFamilies(document.body);
    const parseColor = (s) => {
        const m = String(s || "").match(/rgba?\(\s*([\d.]+)[,\s]+([\d.]+)[,\s]+([\d.]+)(?:[,/\s]+([\d.]+))?\s*\)/);
        if (!m) return null;
        return [+m[1], +m[2], +m[3], m[4] === undefined ? 1 : +m[4]];
    };
    const blend = (fg, bg) => {
        const a = fg[3];
        return [fg[0] * a + bg[0] * (1 - a), fg[1] * a + bg[1] * (1 - a), fg[2] * a + bg[2] * (1 - a), 1];
    };
    const lum = ([r, g, b]) => {
        const c = [r, g, b].map((v) => {
            const n = v / 255;
            return n <= 0.03928 ? n / 12.92 : Math.pow((n + 0.055) / 1.055, 2.4);
        });
        return 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
    };
    const contrast = (a, b) => {
        const l1 = lum(a), l2 = lum(b);
        return (Math.max(l1, l2) + 0.05) / (Math.min(l1, l2) + 0.05);
    };
    const effectiveBg = (el) => {
        const layers = [];
        for (let cur = el; cur && cur.nodeType === 1; cur = cur.parentElement) {
            const c = parseColor(getComputedStyle(cur).backgroundColor);
            if (c && c[3] > 0) {
                layers.push(c);
                if (c[3] >= 0.999) break;
            }
        }
        let bg = [255, 255, 255, 1];
        for (let i = layers.length - 1; i >= 0; i--) bg = blend(layers[i], bg);
        return bg;
    };
    const isHidden = (el) => {
        for (let cur = el; cur && cur.nodeType === 1; cur = cur.parentElement) {
            if (cur.hidden) return true;
            const cs = getComputedStyle(cur);
            if (cs.display === "none" || cs.visibility === "hidden" || parseFloat(cs.opacity) < 0.05) return true;
            const parent = cur.parentElement;
            if (parent && parent.tagName === "DETAILS" && !parent.open && cur.tagName !== "SUMMARY") return true;
        }
        return false;
    };
    let lowContrastCount = 0;
    const lowContrastSamples = [];
    const seen = new Set();
    let unfoldedWords = 0;
    const visibleChunks = [];
    const proseChunks = [];
    const MAX_AUDIT_CHARS = 200000;
    if (document.body) {
        const skip = new Set(["SCRIPT", "STYLE", "NOSCRIPT", "TEMPLATE", "SVG"]);
        const invisibleTags = new Set(["SCRIPT", "STYLE", "NOSCRIPT", "TEMPLATE"]);
        const inlineTags = new Set([
            "A", "ABBR", "B", "BDI", "BDO", "BIG", "CITE", "CODE", "DATA", "DFN",
            "EM", "I", "KBD", "MARK", "Q", "S", "SAMP", "SMALL", "SPAN", "STRONG",
            "SUB", "SUP", "TIME", "U", "VAR", "WBR",
        ]);
        const isInlineEl = (el) => {
            if (!el || el.nodeType !== 1 || el === document.body) return false;
            const d = String((getComputedStyle(el).display || "")).toLowerCase();
            if (d) {
                if (d !== "inline" && d !== "contents") return false;
            } else if (!inlineTags.has(el.tagName)) {
                return false;
            }
            const p = el.parentElement;
            if (p && p.nodeType === 1) {
                const pd = String((getComputedStyle(p).display || "")).toLowerCase();
                if (pd.includes("flex") || pd.includes("grid")) return false;
            }
            return true;
        };
        const blockOwner = (el) => {
            for (let cur = el; cur && cur.nodeType === 1; cur = cur.parentElement) {
                if (!isInlineEl(cur)) return cur;
            }
            return document.body;
        };
        const appendChunk = (chunks, state, block, txt, leadWs, trailWs) => {
            if (state.chars >= MAX_AUDIT_CHARS) return;
            if (state.block === block && chunks.length > 0) {
                const sep = (state.space || leadWs) ? " " : "";
                chunks[chunks.length - 1] += sep + txt;
                state.chars += sep.length + txt.length;
            } else {
                chunks.push(txt);
                state.chars += txt.length + 1;
                state.block = block;
            }
            state.space = trailWs;
        };
        const visibleState = { block: null, space: false, chars: 0 };
        const proseState = { block: null, space: false, chars: 0 };
        const showMask = NodeFilter.SHOW_TEXT | (NodeFilter.SHOW_ELEMENT || 1);
        const walker = document.createTreeWalker(document.body, showMask);
        let node;
        let checked = 0;
        while ((node = walker.nextNode())) {
            if (node.nodeType === 1) {
                if (invisibleTags.has(node.tagName) || isHidden(node)) continue;
                if (node.tagName === "BR" || node.tagName === "SVG" || !isInlineEl(node)) {
                    visibleState.block = null;
                    visibleState.space = false;
                    proseState.block = null;
                    proseState.space = false;
                }
                continue;
            }
            const raw = node.nodeValue || "";
            const el = node.parentElement;
            if (!el || skip.has(el.tagName) || el.closest("script,style,noscript,template,svg")) continue;
            if (isHidden(el)) continue;
            const txt = raw.trim();
            if (!txt) {
                if (raw.length > 0) {
                    const block = blockOwner(el);
                    if (visibleState.block === block) visibleState.space = true;
                    if (proseState.block === block && !el.closest("code,pre,kbd,samp")) {
                        proseState.space = true;
                    }
                }
                continue;
            }
            const leadWs = /^\s/.test(raw);
            const trailWs = /\s$/.test(raw);
            const block = blockOwner(el);
            unfoldedWords += txt.split(/\s+/).filter(Boolean).length;
            appendChunk(visibleChunks, visibleState, block, txt, leadWs, trailWs);
            if (!el.closest("code,pre,kbd,samp")) {
                appendChunk(proseChunks, proseState, block, txt, leadWs, trailWs);
            }
            if (checked < 400 && !seen.has(el)) {
                seen.add(el);
                checked++;
                const r = el.getBoundingClientRect();
                if (r.width >= 1 && r.height >= 1) {
                    const cs = getComputedStyle(el);
                    if (typeof cs.fontFamily === "string" && cs.fontFamily) {
                        for (const part of cs.fontFamily.split(",")) {
                            const name = cleanFamily(part).toLowerCase();
                            if (name) usedFontFamilies.add(name);
                        }
                    }
                    const fgRaw = parseColor(cs.color);
                    if (fgRaw) {
                        const bg = effectiveBg(el);
                        const fg = blend(fgRaw, bg);
                        const ratio = contrast(fg, bg);
                        if (ratio < 3.0) {
                            lowContrastCount++;
                            if (lowContrastSamples.length < 3) {
                                lowContrastSamples.push({
                                    text: txt.slice(0, 48),
                                    contrast: Math.round(ratio * 100) / 100,
                                    color: cs.color,
                                    background: `rgb(${Math.round(bg[0])}, ${Math.round(bg[1])}, ${Math.round(bg[2])})`
                                });
                            }
                        }
                    }
                }
            }
        }
        const unstyled = [];
        const controls = document.body.querySelectorAll('select, input:not([type="hidden"]):not([type="checkbox"]):not([type="radio"]):not([type="range"]):not([type="color"]), textarea, button');
        for (const el of controls) {
            if (isHidden(el)) continue;
            const r = el.getBoundingClientRect();
            if (r.width < 1 || r.height < 1) continue;
            const cs = getComputedStyle(el);
            const app = cs.appearance || cs.webkitAppearance || "";
            const rawSelect = el.tagName === "SELECT" && !el.multiple && !(el.size > 1) && app !== "none";
            const rawBevel = el.tagName !== "SELECT" && (cs.borderTopStyle === "inset" || cs.borderTopStyle === "outset");
            if (rawSelect || rawBevel) unstyled.push(el.tagName.toLowerCase());
        }
        if (unstyled.length) {
            warnings.push({ kind: "unstyledControls", count: unstyled.length, tags: Array.from(new Set(unstyled)) });
        }
    }
    const unloadedImages = [];
    const formatImageRef = (rawSrc, el) => {
        const cleaned = String(rawSrc || "")
            .trim()
            .replace(/^https?:\/\/(?:127\.0\.0\.1|localhost):\d+\/[0-9a-f]{32}\//i, "");
        if (!cleaned) {
            if (el && el.id) return `img#${el.id}`;
            return "<img> (empty src)";
        }
        if (cleaned.startsWith("data:")) {
            const comma = cleaned.indexOf(",");
            const header = comma === -1 ? cleaned.slice(0, 40) : cleaned.slice(0, comma);
            const mime = header.split(";")[0] || "data:image";
            const payloadLen = comma === -1 ? 0 : Math.max(0, cleaned.length - comma - 1);
            const approxKb = Math.max(1, Math.round((payloadLen * 3) / 4 / 1024));
            const sizeTag = `${mime} (~${approxKb} KB)`;
            const alt = el && typeof el.getAttribute === "function" ? String(el.getAttribute("alt") || "").trim() : "";
            if (el && el.id) return `img#${el.id} (${sizeTag})`;
            if (alt) return `img[alt="${alt.slice(0, 32)}"] (${sizeTag})`;
            return sizeTag;
        }
        return cleaned.length > 160 ? `${cleaned.slice(0, 157)}...` : cleaned;
    };
    const previewIssues = window.__sikemuxPreviewImageIssues;
    if (document.body && typeof document.body.querySelectorAll === "function") {
        const imgs = document.body.querySelectorAll("img");
        const limit = Math.min(imgs.length, 512);
        for (let i = 0; i < limit; i++) {
            const img = imgs[i];
            if (isHidden(img)) continue;
            const srcAttr = typeof img.getAttribute === "function" ? img.getAttribute("src") : (img.src ?? null);
            const srcsetAttr = typeof img.getAttribute === "function" ? img.getAttribute("srcset") : null;
            const currentSrc = img.currentSrc || "";
            if (srcAttr === null && srcsetAttr === null && !currentSrc) continue;
            const decodeIssue = previewIssues && typeof previewIssues.get === "function" ? previewIssues.get(img) : null;
            const notLoaded = !img.complete || !(img.naturalWidth > 0) || !(img.naturalHeight > 0);
            if (!notLoaded && !decodeIssue) continue;
            const reason = !img.complete
                ? "still loading"
                : (!(img.naturalWidth > 0) || !(img.naturalHeight > 0))
                    ? "failed to load"
                    : String(decodeIssue);
            const rawSrc = currentSrc || srcAttr || srcsetAttr || "";
            const isData = rawSrc.startsWith("data:");
            unloadedImages.push({
                label: formatImageRef(rawSrc, img),
                reason,
                dataPrefix: isData ? rawSrc.slice(0, 64) : null,
                dataLen: isData ? rawSrc.length : 0
            });
        }
    }
    const cssIssues = Array.isArray(window.__sikemuxPreviewCssImageIssues) ? window.__sikemuxPreviewCssImageIssues : [];
    const seenCss = new Set();
    for (const item of cssIssues) {
        if (!item || !item.src || seenCss.has(item.src)) continue;
        seenCss.add(item.src);
        const rawSrc = String(item.src);
        const isData = rawSrc.startsWith("data:");
        unloadedImages.push({
            label: formatImageRef(rawSrc, null),
            reason: String(item.reason || "failed to load"),
            dataPrefix: isData ? rawSrc.slice(0, 64) : null,
            dataLen: isData ? rawSrc.length : 0
        });
    }
    if (unloadedImages.length > 0) {
        const listed = unloadedImages.slice(0, 12);
        const shownNames = listed.slice(0, 5).map((item) => item.label);
        const suffix = unloadedImages.length > 5 ? ` (+${unloadedImages.length - 5} more)` : "";
        warnings.push({
            kind: "unloadedImages",
            count: unloadedImages.length,
            images: listed.map((item) => `${item.label} (${item.reason})`),
            message: `${unloadedImages.length} image(s) did not load or decode before capture (${shownNames.join(", ")}${suffix}) and may appear blank.`
        });
    }
    if (document.fonts) {
        const loadedFamilies = new Set();
        const declared = [];
        const failed = [];
        for (const f of document.fonts) {
            const name = cleanFamily(f.family);
            if (!name) continue;
            const key = name.toLowerCase();
            if (f.status === "loaded") {
                loadedFamilies.add(key);
            } else if (f.status === "error") {
                if (!failed.includes(name)) failed.push(name);
            } else {
                declared.push([name, key]);
            }
        }
        for (const [name, key] of declared) {
            if (!loadedFamilies.has(key) && usedFontFamilies.has(key) && !failed.includes(name)) {
                failed.push(name);
            }
        }
        if (failed.length) {
            warnings.push({
                kind: "failedFonts",
                fonts: failed,
                message: `Declared @font-face font(s) did not load (${failed.join(", ")}); WebKit fell back to a system font. Use a local path (inlined by page_preview/page_show) or data: URI.`
            });
        }
    }
    if (lowContrastCount > 0) {
        warnings.push({ kind: "lowContrast", count: lowContrastCount, samples: lowContrastSamples });
    }
    return JSON.stringify({
        unfoldedWords,
        visibleText: visibleChunks.join("\n"),
        proseText: proseChunks.join("\n"),
        unloadedImages: unloadedImages.slice(0, 12),
        warnings
    });
"#;

const PREVIEW_MOBILE_CHECK_FN: &str = r##"
    const checkMobile = () => {
        const warnings = [];
        const doc = document.documentElement;
        const vw = Math.round((doc && doc.clientWidth) || window.innerWidth || 0);
        const sw = Math.round(Math.max(doc ? doc.scrollWidth : 0, document.body ? document.body.scrollWidth : 0));
        const isHidden = (el) => {
            for (let cur = el; cur && cur.nodeType === 1; cur = cur.parentElement) {
                if (cur.hidden) return true;
                const cs = getComputedStyle(cur);
                if (cs.display === "none" || cs.visibility === "hidden" || parseFloat(cs.opacity) < 0.05) return true;
                const parent = cur.parentElement;
                if (parent && parent.tagName === "DETAILS" && !parent.open && cur.tagName !== "SUMMARY") return true;
            }
            return false;
        };
        const isScrollOrClipX = (cs) =>
            cs.overflowX === "auto" || cs.overflowX === "scroll" || cs.overflowX === "hidden" || cs.overflowX === "clip";
        const fitsInsideScrollOrClip = (el) => {
            for (let cur = el.parentElement; cur && cur !== document.body && cur !== doc; cur = cur.parentElement) {
                const cs = getComputedStyle(cur);
                if (isScrollOrClipX(cs)) {
                    const ar = cur.getBoundingClientRect();
                    if (ar.right <= vw + 2) return true;
                }
            }
            return false;
        };
        const describeEl = (el) => {
            let label = el.tagName ? el.tagName.toLowerCase() : "el";
            if (el.id) label += "#" + el.id;
            if (typeof el.className === "string" && el.className.trim()) {
                const cls = el.className.trim().split(/\s+/).slice(0, 2).join(".");
                if (cls) label += "." + cls;
            }
            return label.slice(0, 48);
        };
        const isDescendantOfAny = (el, list) => {
            for (const ancestor of list) {
                if (ancestor && typeof ancestor.contains === "function" && ancestor.contains(el)) return true;
            }
            return false;
        };
        const skipTags = new Set(["SCRIPT", "STYLE", "NOSCRIPT", "TEMPLATE", "SVG", "PATH", "G", "DEFS", "META", "LINK", "BR", "WBR"]);

        if (vw > 0 && sw > vw + 1) {
            const offenderEls = [];
            const offenders = [];
            if (document.body) {
                const all = document.body.querySelectorAll("*");
                const limit = Math.min(all.length, 600);
                for (let i = 0; i < limit && offenders.length < 3; i++) {
                    const el = all[i];
                    if (!el || skipTags.has(el.tagName)) continue;
                    if (isDescendantOfAny(el, offenderEls)) continue;
                    if (isHidden(el)) continue;
                    const r = el.getBoundingClientRect();
                    if (r.width < 1 || r.height < 1 || r.right <= vw + 2) continue;
                    if (fitsInsideScrollOrClip(el)) continue;
                    offenderEls.push(el);
                    offenders.push(`${describeEl(el)} (${Math.round(r.width)}px)`);
                }
            }
            const entry = {
                kind: "mobileHorizontalOverflow",
                viewportWidth: vw,
                scrollWidth: sw,
                overflowPx: sw - vw
            };
            if (offenders.length) entry.offenders = offenders;
            warnings.push(entry);
        } else if (vw > 0 && document.body) {
            const docCs = doc ? getComputedStyle(doc) : null;
            const bodyCs = getComputedStyle(document.body);
            const pageClipsX =
                (docCs && (docCs.overflowX === "hidden" || docCs.overflowX === "clip")) ||
                bodyCs.overflowX === "hidden" ||
                bodyCs.overflowX === "clip";
            if (pageClipsX) {
                const clippedEls = [];
                const offenders = [];
                let clippedCount = 0;
                const all = document.body.querySelectorAll("*");
                const limit = Math.min(all.length, 600);
                for (let i = 0; i < limit; i++) {
                    const el = all[i];
                    if (!el || skipTags.has(el.tagName)) continue;
                    if (el.getAttribute && el.getAttribute("aria-hidden") === "true") continue;
                    if (isDescendantOfAny(el, clippedEls)) continue;
                    if (isHidden(el)) continue;
                    const cs = getComputedStyle(el);
                    if (cs.pointerEvents === "none") continue;
                    const r = el.getBoundingClientRect();
                    if (r.width <= 24 || r.height < 8 || r.left >= vw - 8 || r.right <= vw + 8) continue;
                    if (fitsInsideScrollOrClip(el)) continue;
                    const hasContent =
                        (el.textContent || "").trim().length > 0 ||
                        el.tagName === "IMG" ||
                        el.tagName === "VIDEO" ||
                        el.tagName === "CANVAS" ||
                        el.tagName === "TABLE" ||
                        el.tagName === "INPUT" ||
                        el.tagName === "BUTTON" ||
                        el.tagName === "SELECT";
                    if (!hasContent) continue;
                    clippedCount++;
                    clippedEls.push(el);
                    if (offenders.length < 3) {
                        offenders.push(`${describeEl(el)} (right ${Math.round(r.right)}px)`);
                    }
                }
                if (clippedCount > 0) {
                    warnings.push({
                        kind: "mobileClippedContent",
                        viewportWidth: vw,
                        count: clippedCount,
                        offenders
                    });
                }
            }
        }

        if (vw > 0 && document.body) {
            const proseTags = new Set(["P", "LI", "DD", "BLOCKQUOTE", "TD"]);
            const skipInline = new Set(["SCRIPT", "STYLE", "NOSCRIPT", "TEMPLATE", "SVG", "SUB", "SUP", "SMALL", "CODE", "KBD", "TH", "FIGCAPTION", "TIME", "CAPTION", "BUTTON", "LABEL"]);
            let totalChars = 0;
            let smallChars = 0;
            let weightedSize = 0;
            const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
            let node;
            let checked = 0;
            while ((node = walker.nextNode()) && checked < 300) {
                const txt = (node.nodeValue || "").trim();
                if (txt.length < 16) continue;
                const el = node.parentElement;
                if (!el || skipInline.has(el.tagName) || el.closest("script,style,noscript,template,svg")) continue;
                const inProse = proseTags.has(el.tagName) || Boolean(el.closest("p,li,dd,blockquote,td"));
                if (!inProse && txt.length < 40) continue;
                if (isHidden(el)) continue;
                const r = el.getBoundingClientRect();
                if (r.width < 1 || r.height < 1) continue;
                const fs = parseFloat(getComputedStyle(el).fontSize);
                if (!Number.isFinite(fs) || fs <= 0) continue;
                checked++;
                const n = txt.length;
                totalChars += n;
                weightedSize += fs * n;
                if (fs < 12) smallChars += n;
            }
            if (totalChars >= 80 && smallChars / totalChars >= 0.5 && weightedSize / totalChars < 12) {
                warnings.push({
                    kind: "mobileSmallText",
                    viewportWidth: vw,
                    bodyFontPx: Math.round((weightedSize / totalChars) * 10) / 10
                });
            }
        }

        if (vw > 0 && document.body) {
            const skipColumnTags = new Set(["BUTTON", "A", "INPUT", "SELECT", "TEXTAREA", "LABEL", "NAV", "CODE", "PRE", "TIME"]);
            const crushedEls = [];
            const offenders = [];
            let crushedCount = 0;
            const all = document.body.querySelectorAll("*");
            const limit = Math.min(all.length, 600);
            for (let i = 0; i < limit; i++) {
                const el = all[i];
                if (!el || skipTags.has(el.tagName) || skipColumnTags.has(el.tagName)) continue;
                if (isDescendantOfAny(el, crushedEls)) continue;
                if (isHidden(el)) continue;
                const cs = getComputedStyle(el);
                const isTableCell = el.tagName === "TD" || el.tagName === "TH" || cs.display === "table-cell";
                let isColumn = isTableCell;
                if (!isColumn && el.parentElement) {
                    const pcs = getComputedStyle(el.parentElement);
                    const isHorizontalFlex =
                        (pcs.display === "flex" || pcs.display === "inline-flex") &&
                        pcs.flexDirection !== "column" &&
                        pcs.flexDirection !== "column-reverse";
                    const isGrid = pcs.display === "grid" || pcs.display === "inline-grid";
                    if (isHorizontalFlex || isGrid) {
                        const pr = el.parentElement.getBoundingClientRect();
                        const rCheck = el.getBoundingClientRect();
                        if (pr.width >= 200 && rCheck.width > 0 && pr.width >= rCheck.width * 1.6) {
                            isColumn = true;
                        }
                    }
                }
                if (!isColumn) continue;
                const r = el.getBoundingClientRect();
                if (r.width < 24 || r.width >= 140 || r.height < 72) continue;
                const txt = (el.textContent || "").replace(/\s+/g, " ").trim();
                if (txt.length < 36) continue;
                const words = txt.split(" ");
                if (words.length < 5) continue;
                const fs = parseFloat(cs.fontSize) || 14;
                const lhRaw = parseFloat(cs.lineHeight);
                const lh = Number.isFinite(lhRaw) && lhRaw > 0 ? lhRaw : fs * 1.35;
                const pt = parseFloat(cs.paddingTop) || 0;
                const pb = parseFloat(cs.paddingBottom) || 0;
                const contentHeight = Math.max(0, r.height - pt - pb);
                const lines = contentHeight / Math.max(lh, 10);
                if (lines < 4) continue;
                if (txt.length / lines > 22) continue;
                crushedCount++;
                crushedEls.push(el);
                if (offenders.length < 3) {
                    offenders.push(`${describeEl(el)} (${Math.round(r.width)}px wide, ~${Math.round(lines)} lines)`);
                }
            }
            if (crushedCount > 0) {
                warnings.push({
                    kind: "mobileCrushedColumns",
                    viewportWidth: vw,
                    count: crushedCount,
                    offenders
                });
            }
        }

        return { width: vw, warnings };
    };
"##;

pub(super) fn preview_mobile_check_script(wait_for_resize: bool) -> String {
    if wait_for_resize {
        format!(
            "{PREVIEW_MOBILE_CHECK_FN}\n\
            const tick = () => new Promise((resolve) => {{\n\
                let done = false;\n\
                const finish = () => {{ if (!done) {{ done = true; resolve(); }} }};\n\
                requestAnimationFrame(finish);\n\
                setTimeout(finish, 16);\n\
            }});\n\
            const deadline = Date.now() + 400;\n\
            while (window.innerWidth > {} && Date.now() < deadline) {{\n\
                await tick();\n\
            }}\n\
            if (window.innerWidth > {}) {{\n\
                return JSON.stringify({{ skipped: true, width: Math.round(window.innerWidth) }});\n\
            }}\n\
            await tick();\n\
            return JSON.stringify(checkMobile());",
            MOBILE_PREVIEW_WIDTH + 2,
            MOBILE_PREVIEW_WIDTH + 2
        )
    } else {
        format!("{PREVIEW_MOBILE_CHECK_FN}\nreturn JSON.stringify(checkMobile());")
    }
}

const SAFE_EMAIL_DOMAINS: &[&str] = &[
    "example.com",
    "example.org",
    "example.net",
    "test.com",
    "test.org",
    "localhost",
    "invalid",
    "placeholder.com",
    "acme.com",
];

pub(super) fn audit_preview_text(
    visible_text: &str,
    prose_text: &str,
    roster_names: &[String],
) -> Vec<Value> {
    let mut warnings = Vec::new();

    let mut em_dash_count = 0usize;
    let mut em_dash_samples = Vec::new();
    for (idx, _) in prose_text.match_indices('\u{2014}') {
        em_dash_count += 1;
        if em_dash_samples.len() < 3 {
            let mut start = idx.saturating_sub(24);
            while start > 0 && !prose_text.is_char_boundary(start) {
                start -= 1;
            }
            let mut end = (idx + '\u{2014}'.len_utf8() + 24).min(prose_text.len());
            while end < prose_text.len() && !prose_text.is_char_boundary(end) {
                end += 1;
            }
            if let Some(snippet) = prose_text.get(start..end) {
                em_dash_samples.push(snippet.split_whitespace().collect::<Vec<_>>().join(" "));
            }
        }
    }
    if em_dash_count > 0 {
        warnings.push(json!({
            "kind": "emDash",
            "count": em_dash_count,
            "samples": em_dash_samples,
            "message": "Replace em dashes (U+2014) with commas, periods, parentheses, or colons.",
        }));
    }

    let mut unprefixed = Vec::new();
    for name in roster_names {
        if name.len() < 3 {
            continue;
        }
        let found = prose_text.match_indices(name.as_str()).any(|(idx, _)| {
            let before = prose_text
                .get(..idx)
                .and_then(|head| head.chars().next_back());
            let after = prose_text
                .get(idx + name.len()..)
                .and_then(|tail| tail.chars().next());
            let clean_before = before.is_none_or(|c| {
                c != '@' && !c.is_alphanumeric() && !matches!(c, '_' | '-' | '/' | '.')
            });
            let clean_after =
                after.is_none_or(|c| !c.is_alphanumeric() && !matches!(c, '_' | '-' | '/'));
            clean_before && clean_after
        });
        if found {
            unprefixed.push(name.clone());
        }
    }
    if !unprefixed.is_empty() {
        warnings.push(json!({
            "kind": "unprefixedAgentName",
            "names": unprefixed,
            "message": "Prefix agent names with @ everywhere they appear.",
        }));
    }

    let mut email_count = 0usize;
    let mut email_samples = Vec::new();
    for token in visible_text.split_whitespace() {
        if !token.contains('@') {
            continue;
        }
        for part in split_single_middot(token) {
            let cleaned = trim_email_wrappers(part);
            if let Some(masked) = real_email_masked(cleaned) {
                email_count += 1;
                if email_samples.len() < 3 && !email_samples.contains(&masked) {
                    email_samples.push(masked);
                }
            }
        }
    }
    if email_count > 0 {
        warnings.push(json!({
            "kind": "piiEmail",
            "count": email_count,
            "samples": email_samples,
            "message": "Remove real email addresses and PII from user-facing pages.",
        }));
    }

    warnings
}

fn split_single_middot(token: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0usize;
    for (idx, ch) in token.char_indices() {
        if ch != '·' {
            continue;
        }
        let prev_is_middot = token.get(..idx).is_some_and(|head| head.ends_with('·'));
        let next_start = idx + ch.len_utf8();
        let next_is_middot = token
            .get(next_start..)
            .is_some_and(|tail| tail.starts_with('·'));
        if !prev_is_middot && !next_is_middot {
            if let Some(piece) = token.get(start..idx).filter(|s| !s.is_empty()) {
                parts.push(piece);
            }
            start = next_start;
        }
    }
    if let Some(tail) = token.get(start..).filter(|s| !s.is_empty()) {
        parts.push(tail);
    }
    parts
}

fn trim_email_wrappers(token: &str) -> &str {
    token
        .trim_matches(|c: char| {
            matches!(
                c,
                '(' | ')' | '[' | ']' | '{' | '}' | '<' | '>' | ',' | ';' | ':' | '"' | '\''
            )
        })
        .trim_end_matches('.')
}

fn is_masked_email_local(local: &str) -> bool {
    if local
        .chars()
        .any(|c| matches!(c, '*' | '•' | '●' | '◦' | '▪' | '■' | '…' | '·' | '∙' | '‧'))
    {
        return true;
    }
    if local.starts_with('.')
        || local.ends_with('.')
        || local.contains("..")
        || local.contains("___")
        || local.contains("---")
    {
        return true;
    }
    local
        .as_bytes()
        .windows(3)
        .any(|w| w.iter().all(|b| b.eq_ignore_ascii_case(&b'x')))
}

pub(super) fn real_email_masked(candidate: &str) -> Option<String> {
    let (local, domain) = candidate.split_once('@')?;
    if local.is_empty()
        || local.len() > 64
        || domain.is_empty()
        || domain.len() > 253
        || domain.contains('@')
        || is_masked_email_local(local)
    {
        return None;
    }
    if !local
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"._%+-".contains(&b))
    {
        return None;
    }
    let domain_lower = domain.to_ascii_lowercase();
    if SAFE_EMAIL_DOMAINS
        .iter()
        .any(|safe| domain_lower == *safe || domain_lower.ends_with(&format!(".{safe}")))
    {
        return None;
    }
    let labels: Vec<&str> = domain_lower.split('.').collect();
    if labels.len() < 2 {
        return None;
    }
    let tld = labels.last().copied()?;
    if !(2..=16).contains(&tld.len()) || !tld.bytes().all(|b| b.is_ascii_alphabetic()) {
        return None;
    }
    for label in &labels {
        if label.is_empty()
            || label.starts_with('-')
            || label.ends_with('-')
            || !label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return None;
        }
    }
    let first = local.chars().next().unwrap_or('*');
    Some(format!("{first}***@{domain_lower}"))
}

pub(super) fn merge_mobile_check(
    result: &mut Value,
    mut warnings: Vec<Value>,
    mobile: Option<Value>,
) {
    let desktop_width = result
        .get("width")
        .and_then(Value::as_u64)
        .filter(|w| *w > MOBILE_PREVIEW_WIDTH);
    let desktop_issues: Vec<String> = warnings
        .iter()
        .filter_map(|w| w.get("kind").and_then(Value::as_str))
        .map(str::to_owned)
        .collect();
    let mut mobile_issues: Vec<String> = warnings
        .iter()
        .filter_map(|w| w.get("kind").and_then(Value::as_str))
        .filter(|kind| matches!(*kind, "missingViewport" | "fixedViewport"))
        .map(str::to_owned)
        .collect();

    let mut checked_width: Option<u64> = None;
    if let Some(obj) = mobile.as_ref().and_then(Value::as_object) {
        if obj.get("skipped").and_then(Value::as_bool) != Some(true) {
            checked_width = obj
                .get("width")
                .and_then(Value::as_u64)
                .filter(|w| *w > 0)
                .or(Some(MOBILE_PREVIEW_WIDTH));
            if let Some(extra) = obj.get("warnings").and_then(Value::as_array) {
                for warning in extra {
                    if let Some(kind) = warning.get("kind").and_then(Value::as_str) {
                        mobile_issues.push(kind.to_owned());
                    }
                    warnings.push(warning.clone());
                }
            }
        }
    }

    if !warnings.is_empty() {
        put(result, "warnings", Value::Array(warnings));
    }

    if let Some(width) = desktop_width {
        let summary = if desktop_issues.is_empty() {
            json!({ "width": width, "ok": true })
        } else {
            json!({ "width": width, "ok": false, "issues": desktop_issues })
        };
        put(result, "desktopCheck", summary);
    }

    if let Some(checked_width) = checked_width {
        let summary = if mobile_issues.is_empty() {
            json!({ "width": checked_width, "ok": true })
        } else {
            json!({ "width": checked_width, "ok": false, "issues": mobile_issues })
        };
        put(result, "mobileCheck", summary);
    } else if !mobile_issues.is_empty() {
        put(
            result,
            "mobileCheck",
            json!({ "width": MOBILE_PREVIEW_WIDTH, "ok": false, "issues": mobile_issues }),
        );
    }
}

/// Replaces generic `data:` URI labels in `unloadedImages` warnings with the original local file
/// paths that `sikemux_pages::build_report` inlined.
pub(super) fn resolve_unloaded_image_warnings(
    warnings: &mut [Value],
    entries: &[Value],
    inlined_assets: &[sikemux_pages::InlinedAsset],
) {
    if entries.is_empty() || inlined_assets.is_empty() {
        return;
    }
    let Some(warning) = warnings
        .iter_mut()
        .find(|w| w.get("kind").and_then(Value::as_str) == Some("unloadedImages"))
        .and_then(Value::as_object_mut)
    else {
        return;
    };
    let mut labels = Vec::with_capacity(entries.len());
    let mut formatted = Vec::with_capacity(entries.len());
    let mut changed = false;
    for entry in entries {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let fallback_label = obj.get("label").and_then(Value::as_str).unwrap_or("image");
        let reason = obj
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or("failed to load");
        let resolved = obj
            .get("dataPrefix")
            .and_then(Value::as_str)
            .zip(obj.get("dataLen").and_then(Value::as_u64))
            .and_then(|(prefix, len)| {
                inlined_assets
                    .iter()
                    .find(|asset| asset.data_len as u64 == len && asset.data_prefix == prefix)
                    .map(|asset| asset.reference.as_str())
            });
        let label = match resolved {
            Some(reference) => {
                changed = true;
                reference
            }
            None => fallback_label,
        };
        labels.push(label.to_owned());
        formatted.push(format!("{label} ({reason})"));
    }
    if !changed {
        return;
    }
    let count = warning
        .get("count")
        .and_then(Value::as_u64)
        .unwrap_or(formatted.len() as u64);
    let shown: Vec<&str> = labels.iter().take(5).map(String::as_str).collect();
    let suffix = if count > 5 {
        format!(" (+{} more)", count - 5)
    } else {
        String::new()
    };
    warning.insert("images".into(), json!(formatted));
    warning.insert(
        "message".into(),
        json!(format!(
            "{count} image(s) did not load or decode before capture ({}{suffix}) and may appear blank.",
            shown.join(", ")
        )),
    );
}
