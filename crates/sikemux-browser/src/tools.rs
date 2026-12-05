//! The agent's browser tools, answered over the harness socket. Every method
//! acts on the agent's own tabs, the same ones the person sees in the pane.

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::time::{Duration, Instant};

use base64::Engine;
use serde_json::{json, Map, Value};
use sikemux_process::sync::Locked;

mod drive;
mod target;
mod wait;

use target::*;
use wait::*;

use crate::manager::BrowserManager;
use crate::native::{self, Mouse};
use crate::viewport::Viewport;
use crate::{Tab, BLANK_URL};
use sikemux_base::cli::protocol::{HarnessRequest, BROWSER_PICTURE_METHOD, PAGE_REPLY_TIMEOUT};

use crate::native::EVAL_TIMEOUT;
use crate::{PAGE_SCRIPT, RECORDS_SCRIPT};
const LOAD_TIMEOUT: Duration = Duration::from_secs(20);
const SETTLE_FRAME_MS: u64 = 45;
const SETTLE_TIMEOUT: Duration = Duration::from_millis(150);
const NAV_START_WAIT: Duration = Duration::from_millis(80);
const NO_HELPER: &str = "__SIKEMUX_NO_HELPER__";
const DOWNLOAD_WAIT: Duration = Duration::from_secs(15);
const MAX_WAIT_MS: u64 = 30_000;
const SCRIPT_TIMEOUT_MS: u64 = 30_000;
const SCRIPT_RAN_OUT: &str = "the script did not finish within";
const WAIT_INSTEAD: &str = "to wait for something on the page, call browser_wait with text, selector, networkIdle, or script (a page expression it checks until truthy, for up to 180 s) instead of polling inside browser_evaluate";
/// Well inside the time the core waits for any reply.
const MAX_BLOCKING_MS: u64 = (PAGE_REPLY_TIMEOUT.as_secs() - 5) * 1000;
/// The longest one call waits on a condition, leaving time to read the page for its answer.
const MAX_CONDITION_WAIT_MS: u64 = MAX_BLOCKING_MS - EVAL_TIMEOUT.as_millis() as u64;
/// A whole page is drawn to a PDF first, which takes a long page far longer than the visible part.
pub(crate) const FULL_PAGE_SHOT_TIMEOUT: Duration = Duration::from_secs(30);
/// What a read of part of the text returns when it does not say how much.
const AROUND_CHARS: u64 = 2_000;
const MAX_READ_CHARS: u64 = 40_000;
const MAX_SCRIPT_RESULT: usize = 100_000;
/// A full-page capture goes through a PDF page, and PDF stops at 14,400 points.
const MAX_PAGE_HEIGHT: f64 = 14_400.0;
const UPLOAD_TIMEOUT: Duration = Duration::from_secs(3);
const UPLOAD_LANDING: Duration = Duration::from_secs(2);
const CROSS_ORIGIN_UPLOAD_SETTLE: Duration = Duration::from_millis(150);
/// How long a click waits for the element it names to show up.
const APPEAR_WAIT: Duration = Duration::from_secs(3);
const UPLOAD_POLL: Duration = Duration::from_millis(50);
const MAX_UPLOAD_FILES: usize = 20;
const DRAG_STEPS: u32 = 12;
const DRAG_STEP_DELAY: Duration = Duration::from_millis(16);
const NARROW_VIEWPORT: u64 = 700;
const PAGE_PREVIEW_WIDTH: u64 = 1120;
const PAGE_PREVIEW_HEIGHT: u64 = 800;
const MOBILE_PREVIEW_WIDTH: u64 = 390;
const MOBILE_PREVIEW_HEIGHT: u64 = 844;
const MOBILE_CHECK_TIMEOUT: Duration = Duration::from_millis(800);
const PAGE_VIEWPORT_HEIGHT: u64 = 600;
const PAGE_SCRIPT_LIMIT: Duration = Duration::from_secs(20);
const PREVIEW_LINT_SCRIPT: &str = r#"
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
    let visibleChars = 0;
    let proseChars = 0;
    const MAX_AUDIT_CHARS = 200000;
    const hasMockupAttr = (el) =>
        Boolean(el && typeof el.hasAttribute === "function" && el.hasAttribute("data-sikemux-mockup"));
    const isMockup = hasMockupAttr(document.body) || hasMockupAttr(document.documentElement);
    if (document.body) {
        const skip = new Set(["SCRIPT", "STYLE", "NOSCRIPT", "TEMPLATE", "SVG"]);
        const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
        let node;
        let checked = 0;
        while ((node = walker.nextNode())) {
            const txt = (node.nodeValue || "").trim();
            if (!txt) continue;
            const el = node.parentElement;
            if (!el || skip.has(el.tagName) || el.closest("script,style,noscript,template,svg")) continue;
            if (isHidden(el)) continue;
            unfoldedWords += txt.split(/\s+/).filter(Boolean).length;
            if (visibleChars < MAX_AUDIT_CHARS) {
                visibleChunks.push(txt);
                visibleChars += txt.length + 1;
            }
            if (proseChars < MAX_AUDIT_CHARS && !el.closest("code,pre,kbd,samp")) {
                proseChunks.push(txt);
                proseChars += txt.length + 1;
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
        isMockup,
        visibleText: visibleChunks.join("\n"),
        proseText: proseChunks.join("\n"),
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

fn preview_mobile_check_script(wait_for_resize: bool) -> String {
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

const MAX_WRITEUP_UNFOLDED_WORDS: u64 = 500;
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

fn audit_preview_text(
    visible_text: &str,
    prose_text: &str,
    unfolded_words: u64,
    roster_names: &[String],
    is_mockup: bool,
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
        let cleaned = token.trim_matches(|c: char| {
            matches!(
                c,
                '(' | ')' | '[' | ']' | '{' | '}' | '<' | '>' | ',' | ';' | ':' | '"' | '\'' | '.'
            )
        });
        if let Some(masked) = real_email_masked(cleaned) {
            email_count += 1;
            if email_samples.len() < 3 && !email_samples.contains(&masked) {
                email_samples.push(masked);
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

    if !is_mockup && unfolded_words > MAX_WRITEUP_UNFOLDED_WORDS {
        warnings.push(json!({
            "kind": "unfoldedTooLong",
            "unfoldedWords": unfolded_words,
            "limit": MAX_WRITEUP_UNFOLDED_WORDS,
            "message": "Write-ups should have at most 500 unfolded words; fold supporting detail inside <details>.",
        }));
    }

    warnings
}

fn real_email_masked(candidate: &str) -> Option<String> {
    let (local, domain) = candidate.split_once('@')?;
    if local.is_empty()
        || local.len() > 64
        || domain.is_empty()
        || domain.len() > 253
        || domain.contains('@')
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

fn merge_mobile_check(result: &mut Value, mut warnings: Vec<Value>, mobile: Option<Value>) {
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

/// Host-resolved Vault payload, strictly consumed inside the browser engine and never echoed
/// back to agents.
#[derive(Clone, Debug)]
pub enum VaultResolved {
    Text {
        value: String,
        masked_label: String,
        redaction_tokens: Vec<String>,
        sensitive: bool,
    },
    Credentials {
        username: String,
        password: String,
        masked_label: String,
        redaction_tokens: Vec<String>,
    },
    File {
        staged_path: PathBuf,
        display_name: String,
    },
}

/// Resolves a `vault:<id>.<field>` or `vault:<id>` reference inside the host for the given
/// `(reference, page_url_or_domain, tool, for_upload)`.
pub type ResolveVault = dyn Fn(
    String,
    String,
    String,
    bool,
) -> Pin<Box<dyn Future<Output = Result<VaultResolved, String>>>>;

#[derive(Clone, Debug)]
pub struct AgentProfileInfo {
    pub id: String,
    pub slug: String,
    pub name: String,
    pub description: String,
    pub access: &'static str,
    pub is_default: bool,
}

#[derive(Clone, Debug)]
pub struct ResolvedAgentProfile {
    pub tab_profile: crate::TabProfile,
    pub slug: String,
    pub profiles: Vec<AgentProfileInfo>,
}

/// Resolves a browser profile in the core for `(explicit_profile, target_url)` and checks access.
pub type ResolveProfile =
    dyn Fn(
        Option<String>,
        String,
    ) -> Pin<Box<dyn Future<Output = Result<ResolvedAgentProfile, String>>>>;

use crate::manager::{remove_staged_file, StagedFilesGuard};

pub fn is_vault_ref(raw: &str) -> bool {
    raw.trim().starts_with("vault:")
}

pub fn redact_text(text: &str, secrets: &[String]) -> String {
    if secrets.is_empty() || text.is_empty() {
        return text.to_owned();
    }
    let mut out = text.to_owned();
    for secret in secrets {
        if !secret.is_empty() && out.contains(secret.as_str()) {
            out = out.replace(secret.as_str(), "••••••••");
        }
    }
    out
}

pub fn redact_value(value: &mut Value, secrets: &[String]) {
    if secrets.is_empty() {
        return;
    }
    match value {
        Value::String(s) => {
            *s = redact_text(s, secrets);
        }
        Value::Array(items) => {
            for item in items {
                redact_value(item, secrets);
            }
        }
        Value::Object(map) => {
            for val in map.values_mut() {
                redact_value(val, secrets);
            }
        }
        _ => {}
    }
}

/// Runs on a CLI broker thread, so blocking on the async runtime is safe.
pub fn execute(manager: &BrowserManager, request: &HarnessRequest) -> Result<Value, String> {
    execute_with_vault(manager, request, None)
}

/// Runs a browser tool call with an optional host-side Vault blind-fill resolver.
pub fn execute_with_vault(
    manager: &BrowserManager,
    request: &HarnessRequest,
    vault: Option<&ResolveVault>,
) -> Result<Value, String> {
    execute_with_host(manager, request, vault, None, &[])
}

/// Runs a browser tool call with Vault blind-fill and core-resolved Browser Profiles.
pub fn execute_with_host(
    manager: &BrowserManager,
    request: &HarnessRequest,
    vault: Option<&ResolveVault>,
    resolve_profile: Option<&ResolveProfile>,
    profiles: &[AgentProfileInfo],
) -> Result<Value, String> {
    let agent_id = request
        .agent_id
        .as_deref()
        .ok_or("browser tools need the agent's id")?;
    let req_tab = requested_tab(&request.params);
    let has_target = manager.tab_view(agent_id, req_tab).is_ok();
    let acts_on_a_tab = brings_the_desk_out(&request.method, has_target);
    let bg = is_background_call(&request.method, &request.params, manager, agent_id);
    let mut marks = Vec::new();
    if acts_on_a_tab {
        if !bg {
            manager.announce_acting(agent_id);
        }
        let reloading = manager.reloading_tab(agent_id, req_tab);
        marks.extend(manager.mark_acting_tab(agent_id, req_tab));
        if reloading {
            wait_for_reload(manager, agent_id, req_tab);
        }
    }
    let before = tab_ids(manager, agent_id);
    let download_mark = manager.download_mark(agent_id);
    let mut result = sikemux_base::runtime::block_on(run(
        manager,
        agent_id,
        &request.project,
        vault,
        resolve_profile,
        profiles,
        &request.method,
        &request.params,
    ));
    if acts_on_a_tab {
        let acted_tab = result
            .as_ref()
            .ok()
            .and_then(|value| value.get("tabId").and_then(Value::as_str))
            .or(req_tab);
        marks.extend(manager.mark_acting_tab(agent_id, acted_tab));
        manager.release_acting(agent_id, marks);
    }
    if let Ok(Value::Object(map)) = &mut result {
        let after = tab_ids(manager, agent_id);
        if request.method != "browser.navigate" {
            let opened = opened_tabs(manager, agent_id, &before);
            if !opened.is_empty() {
                map.insert("openedTabs".into(), json!(opened));
            }
        }
        if after != before && !map.contains_key("tabs") {
            map.insert(
                "tabs".into(),
                tabs_with_profiles(manager, agent_id, profiles)
                    .get("tabs")
                    .cloned()
                    .unwrap_or_default(),
            );
        }
        let saved = saved_files(manager, agent_id, download_mark);
        if !saved.is_empty() {
            map.entry("downloads").or_insert(json!(saved));
        }
    }
    let secrets = manager.blind_secrets_for(agent_id, None);
    match &mut result {
        Ok(val) => redact_value(val, &secrets),
        Err(err) => *err = redact_text(err, &secrets),
    }
    result
}

fn requested_tab(params: &Value) -> Option<&str> {
    params
        .get("tabId")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
}

fn is_background_call(
    method: &str,
    params: &Value,
    manager: &BrowserManager,
    agent_id: &str,
) -> bool {
    if method == "browser.handoff" && params.get("focus").and_then(Value::as_bool) != Some(true) {
        return true;
    }
    if params.get("background").and_then(Value::as_bool) == Some(true) {
        return true;
    }
    if let Some(tab_id) = requested_tab(params) {
        if manager.active_tab_id(agent_id).as_deref() != Some(tab_id) {
            return true;
        }
    }
    method == "browser.navigate"
        && params.get("newTab").and_then(Value::as_bool) == Some(true)
        && params.get("background").and_then(Value::as_bool) != Some(false)
        && manager.active_is_yours(agent_id)
}

/// Files the action made the page download, given a moment to finish so the
/// agent gets a path it can use straight away.
fn saved_files(manager: &BrowserManager, agent_id: &str, mark: u64) -> Vec<Value> {
    manager
        .settled_downloads_since(agent_id, mark, DOWNLOAD_WAIT)
        .into_iter()
        .map(|file| json!(file))
        .collect()
}

/// An unloaded tab loads its page again before the agent's tools touch it.
fn wait_for_reload(manager: &BrowserManager, agent_id: &str, tab_id: Option<&str>) {
    if let Ok((tab_id, _)) = manager.tab_view(agent_id, tab_id) {
        sikemux_base::runtime::block_on(manager.wait_until_loaded(agent_id, &tab_id, LOAD_TIMEOUT));
    }
}

fn tab_ids(manager: &BrowserManager, agent_id: &str) -> Vec<String> {
    manager
        .snapshot(agent_id)
        .map(|snapshot| snapshot.tabs.into_iter().map(|tab| tab.id).collect())
        .unwrap_or_default()
}

/// Tabs the page opened during an action, such as a link with a new-window
/// target, which leave the agent on a tab it did not choose.
fn opened_tabs(manager: &BrowserManager, agent_id: &str, before: &[String]) -> Vec<Value> {
    manager
        .snapshot(agent_id)
        .map(|snapshot| {
            snapshot
                .tabs
                .iter()
                .filter(|tab| !before.contains(&tab.id))
                .map(|tab| json!({ "tabId": tab.id, "url": tab.url, "active": tab.active }))
                .collect()
        })
        .unwrap_or_default()
}

#[allow(clippy::too_many_arguments)]
async fn run(
    manager: &BrowserManager,
    agent_id: &str,
    project: &str,
    vault: Option<&ResolveVault>,
    resolve_profile: Option<&ResolveProfile>,
    profiles: &[AgentProfileInfo],
    method: &str,
    params: &Value,
) -> Result<Value, String> {
    let text = |key: &str| params.get(key).and_then(Value::as_str).map(str::to_owned);
    let index = |key: &str| {
        params
            .get(key)
            .and_then(Value::as_u64)
            .map(|value| value as usize)
    };
    let req_tab = requested_tab(params);
    match method {
        "browser.handoff" => {
            let focus = params
                .get("focus")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let release_lock = params
                .get("releasePersonLock")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let note = text("note").filter(|s| !s.trim().is_empty());
            let caller_label = text("_callerLabel");
            let to_agent_id = text("_resolvedToAgentId");
            let to_label = text("_resolvedToLabel");
            let from_agent_id = text("_resolvedFromAgentId");
            let from_label = text("_resolvedFromLabel");
            let now_ms = sikemux_process::clock::epoch_ms();

            if let Some(target_id) = to_agent_id {
                let id = match req_tab {
                    Some(id) => id.to_owned(),
                    None => resolve_tab(manager, agent_id, None)?.0,
                };
                if !release_lock {
                    crate::person::leave_be(&id)?;
                } else {
                    manager.release_person_lock(&id);
                }
                let handoff = crate::TabHandoff {
                    from_agent_id: agent_id.to_owned(),
                    from_label: caller_label.clone(),
                    note: note.clone(),
                    at_ms: now_ms,
                };
                let tab = manager
                    .transfer_tab(&id, &target_id, focus, Some(handoff.clone()))
                    .map_err(|error| error.to_string())?;
                return Ok(json!({
                    "ok": true,
                    "action": "transferred",
                    "tabId": tab.id,
                    "url": tab.url,
                    "title": tab.title,
                    "from": caller_label.unwrap_or_else(|| agent_id.to_owned()),
                    "to": to_label.unwrap_or(target_id),
                    "focus": focus,
                    "note": note,
                    "handoff": handoff,
                }));
            }

            if let Some(source_id) = from_agent_id {
                let id = match req_tab {
                    Some(id) => {
                        if manager.owner_of(id).as_deref() != Some(source_id.as_str()) {
                            return Err(format!(
                                "tab {id} is not open on {}'s desk",
                                from_label.as_deref().unwrap_or(&source_id)
                            ));
                        }
                        id.to_owned()
                    }
                    None => manager.active_tab_id(&source_id).ok_or_else(|| {
                        format!(
                            "{} has no open browser tabs to hand off",
                            from_label.as_deref().unwrap_or(&source_id)
                        )
                    })?,
                };
                if !release_lock {
                    crate::person::leave_be(&id)?;
                } else {
                    manager.release_person_lock(&id);
                }
                let handoff = crate::TabHandoff {
                    from_agent_id: source_id.clone(),
                    from_label: from_label.clone(),
                    note: note.clone(),
                    at_ms: now_ms,
                };
                let tab = manager
                    .transfer_tab(&id, agent_id, focus, Some(handoff.clone()))
                    .map_err(|error| error.to_string())?;
                return Ok(json!({
                    "ok": true,
                    "action": "claimed",
                    "tabId": tab.id,
                    "url": tab.url,
                    "title": tab.title,
                    "from": from_label.unwrap_or(source_id),
                    "to": caller_label.unwrap_or_else(|| agent_id.to_owned()),
                    "focus": focus,
                    "note": note,
                    "handoff": handoff,
                }));
            }

            if release_lock {
                let id = match req_tab {
                    Some(id) => id.to_owned(),
                    None => resolve_tab(manager, agent_id, None)?.0,
                };
                manager.release_person_lock(&id);
                let page = manager.page(agent_id, &id);
                return Ok(json!({
                    "ok": true,
                    "action": "unlocked",
                    "tabId": id,
                    "url": page.as_ref().map(|p| p.url.as_str()).unwrap_or_default(),
                    "title": page.as_ref().map(|p| p.title.as_str()).unwrap_or_default(),
                }));
            }

            let tabs = manager
                .snapshot(agent_id)
                .map(|s| s.tabs)
                .unwrap_or_default();
            let list: Vec<Value> = tabs
                .into_iter()
                .map(|tab| {
                    let pinned = manager.is_takeover_pinned(&tab.id);
                    json!({
                        "tabId": tab.id,
                        "url": tab.url,
                        "title": tab.title,
                        "active": tab.active,
                        "personLocked": tab.person_locked,
                        "takeoverPinned": pinned,
                        "handoff": tab.handoff,
                    })
                })
                .collect();
            Ok(json!({
                "ok": true,
                "action": "status",
                "tabs": list,
            }))
        }
        "browser.tab.close" => {
            let id = match req_tab {
                Some(id) => id.to_owned(),
                None => resolve_tab(manager, agent_id, None)?.0,
            };
            let closed = manager.close_tab(agent_id, &id).is_ok();
            let mut result = tabs(manager, agent_id);
            if !closed {
                put(
                    &mut result,
                    "note",
                    json!(format!("{id} {}", manager.why_gone(&id))),
                );
            }
            Ok(result)
        }
        "browser.navigate" => {
            let url = match (text("url"), text("go")) {
                (Some(_), Some(_)) => return Err("pass url or go, not both".into()),
                (None, Some(go)) => return step(manager, agent_id, req_tab, &go, params).await,
                (None, None) => return Err("url or go is required".into()),
                (Some(url), None) => url,
            };
            let roots = allowed_local_roots(project, true);
            let url = manager
                .page_url_within(&url, &roots)
                .map_err(|error| error.to_string())?;
            let wanted = url.clone();
            let explicit_profile = text("profile").filter(|value| !value.trim().is_empty());
            let explicit_bg = params.get("background").and_then(Value::as_bool);
            let mut new_tab = params.get("newTab").and_then(Value::as_bool) == Some(true);
            let started = Instant::now();
            let mut note = None;
            let mut target_id = if !new_tab {
                if let Some(id) = req_tab {
                    let (id, _) = resolve_tab(manager, agent_id, Some(id))?;
                    Some(id)
                } else {
                    manager
                        .active_view(agent_id)
                        .ok()
                        .filter(|(id, _)| {
                            manager
                                .page(agent_id, id)
                                .is_some_and(|page| !manager.shows_page(&page.url))
                        })
                        .map(|(id, _)| id)
                }
            } else {
                None
            };
            let resolved_profile = if new_tab || target_id.is_none() || explicit_profile.is_some() {
                match resolve_profile {
                    Some(resolver) => {
                        Some(resolver(explicit_profile.clone(), wanted.clone()).await?)
                    }
                    None => None,
                }
            } else {
                None
            };
            let active_profiles: &[AgentProfileInfo] = resolved_profile
                .as_ref()
                .map(|resolved| resolved.profiles.as_slice())
                .unwrap_or(profiles);
            if let (Some(existing_id), Some(resolved)) = (target_id.as_deref(), &resolved_profile) {
                if explicit_profile.is_some() {
                    let existing_profile = manager.tab_profile(agent_id, existing_id).profile_id;
                    if existing_profile != resolved.tab_profile.profile_id {
                        target_id = None;
                        new_tab = true;
                    }
                }
            }
            let non_stealing = explicit_bg == Some(true)
                || (explicit_bg.is_none() && manager.active_is_yours(agent_id));
            if new_tab {
                let wanted_profile_id = resolved_profile
                    .as_ref()
                    .and_then(|resolved| resolved.tab_profile.profile_id.as_deref());
                if let Some(tab_id) =
                    manager.same_site_tab_in_profile(agent_id, &url, wanted_profile_id)
                {
                    if !non_stealing {
                        manager
                            .switch_tab(agent_id, &tab_id)
                            .map_err(|error| error.to_string())?;
                    }
                    target_id = Some(tab_id);
                    new_tab = false;
                    note = Some("your tab on this site was used rather than opening another; close tabs you are done with");
                }
            }
            let mut closed = None;
            let mut tabs_changed = false;
            let tab_id = if new_tab || target_id.is_none() {
                closed = manager.make_room(agent_id);
                tabs_changed = true;
                let background = explicit_bg == Some(true);
                let activate = match explicit_bg {
                    Some(true) => false,
                    Some(false) => true,
                    None => !manager.active_is_yours(agent_id),
                };
                let tab_profile = resolved_profile
                    .as_ref()
                    .map(|resolved| resolved.tab_profile.clone())
                    .unwrap_or_default();
                manager
                    .open_tab_in_profile(
                        agent_id,
                        Some(&url),
                        Viewport::preset("desktop"),
                        activate,
                        background,
                        tab_profile,
                    )
                    .await
                    .map_err(|error| error.to_string())?
            } else {
                let tab_id = target_id.unwrap_or_default();
                if let Some(dialog) = manager.dialog(&tab_id) {
                    return Err(native::dialog_blocked_error(&dialog));
                }
                let current = manager
                    .page(agent_id, &tab_id)
                    .map(|page| page.url)
                    .unwrap_or_default();
                crate::person::leave_be(&tab_id)?;
                if !crate::address::same_site(&current, &wanted) {
                    manager.hand_back(agent_id, &tab_id);
                }
                if current == wanted {
                    let before_seq = manager.nav_seq(&tab_id);
                    manager
                        .reload_tab_by_id(agent_id, &tab_id)
                        .map_err(|error| error.to_string())?;
                    manager
                        .wait_for_nav_start(agent_id, &tab_id, before_seq, NAV_START_WAIT)
                        .await;
                    note = Some("the tab was already on this url, so it was reloaded");
                } else {
                    if crate::address::same_document(&current, &wanted) {
                        note = Some("only the #fragment changed, so the page moved within itself and did not load again; use browser_navigate with go reload to load it afresh");
                    }
                    manager
                        .navigate_tab(agent_id, &tab_id, &url)
                        .map_err(|error| error.to_string())?;
                }
                tab_id
            };
            let load_timeout = match (
                params.pointer("/waitFor/timeoutMs").and_then(Value::as_u64),
                params
                    .pointer("/waitFor/networkIdle")
                    .and_then(Value::as_bool)
                    == Some(true),
            ) {
                (Some(asked), true) => LOAD_TIMEOUT
                    .min(Duration::from_millis(asked))
                    .min(NAV_NETWORK_IDLE_LOAD_CAP),
                (Some(asked), false) => LOAD_TIMEOUT.min(Duration::from_millis(asked)),
                (None, true) => NAV_NETWORK_IDLE_LOAD_CAP,
                (None, false) => LOAD_TIMEOUT,
            };
            let _ = manager
                .wait_until_loaded(agent_id, &tab_id, load_timeout)
                .await;
            if let Ok((_, view)) = manager.tab_view(agent_id, Some(&tab_id)) {
                call_page_settle_tab(manager, &tab_id, &view).await;
            }
            if manager.viewport(agent_id, &tab_id).is_some() {
                let _ = manager.settle_viewport(agent_id, &tab_id).await;
            }
            let mut result = arrived(
                manager,
                agent_id,
                &tab_id,
                params,
                started,
                tabs_changed,
                Some(&wanted),
            )
            .await?;
            attach_profile_to_result(
                &mut result,
                manager,
                agent_id,
                &tab_id,
                active_profiles,
                false,
            );
            if let Some(note) = note {
                put(&mut result, "note", json!(note));
            }
            if let Some(closed) = closed {
                put(
                    &mut result,
                    "closedTab",
                    json!(format!(
                    "you had {} tabs of your own, so the one unused longest, {closed}, was closed",
                    crate::manager::AGENT_TAB_LIMIT
                )),
                );
            }
            Ok(result)
        }
        "browser.state" => {
            if req_tab.is_none() && resolve_tab(manager, agent_id, None).is_err() {
                let mut result = tabs_with_profiles(manager, agent_id, profiles);
                if profiles.len() > 1 {
                    put(&mut result, "profiles", profiles_json(profiles));
                }
                return Ok(result);
            }
            let part = text_part(params)?;
            if let Some(selector) = text("selector") {
                let (_, view) = target_tab(manager, agent_id, req_tab)?;
                return call(&view, "extract", &[json!(selector), part]).await;
            }
            let (tab_id, _) = target_tab(manager, agent_id, req_tab)?;
            let full_text = params.get("fullText").and_then(Value::as_bool) == Some(true);
            let mut result =
                read_state(manager, agent_id, &tab_id, "full", full_text, part, true).await?;
            attach_profile_to_result(&mut result, manager, agent_id, &tab_id, profiles, true);
            let downloads = manager.recent_downloads(agent_id);
            if !downloads.is_empty() {
                put(&mut result, "downloads", json!(downloads));
            }
            Ok(result)
        }
        "browser.find" => {
            let query = text("query").ok_or("query is required")?;
            let (_, view) = target_tab(manager, agent_id, req_tab)?;
            call(&view, "find", &[json!(query), json!(text("role"))]).await
        }
        "browser.click" => {
            let (tab_id, view) = target_tab(manager, agent_id, req_tab)?;
            let (x, y, mut result) = target(&view, params, "index", "x", "y").await?;
            let may_navigate = result
                .as_object_mut()
                .and_then(|map| map.remove("mayNavigate"))
                .and_then(|value| value.as_bool())
                .unwrap_or(false);
            let covered_tag = result
                .as_object_mut()
                .and_then(|map| map.remove("coveredTag"))
                .and_then(|value| value.as_str().map(str::to_owned));
            let hover = params.get("hover").and_then(Value::as_bool) == Some(true);
            if !hover {
                if let Some(covered_by) = result
                    .get("covered")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    let idx = result.get("index").and_then(Value::as_u64);
                    let lbl = result.get("label").and_then(Value::as_str).unwrap_or("");
                    let target_desc = match (idx, lbl.is_empty()) {
                        (Some(i), false) => format!("element [{i}] (\"{lbl}\")"),
                        (Some(i), true) => format!("element [{i}]"),
                        (None, false) => format!("\"{lbl}\""),
                        (None, true) => "the target element".to_owned(),
                    };
                    let cover_desc = match covered_tag.as_deref() {
                        Some(tag) => format!("<{tag}> \"{covered_by}\""),
                        None => format!("\"{covered_by}\""),
                    };
                    return Err(format!(
                        "{target_desc} is covered by {cover_desc}; nothing was clicked — dismiss or scroll past the covering element first"
                    ));
                }
            }
            let clicks = if params.get("double").and_then(Value::as_bool) == Some(true) {
                2
            } else {
                1
            };
            show_pointer(&view, x, y, !hover).await;
            native::mouse(&view, Mouse::Move, x, y, 0).await?;
            if hover {
                put(
                    &mut result,
                    "hover",
                    call(&view, "hover", &[json!(x), json!(y)]).await?,
                );
            }
            if !hover {
                let before_seq = manager.nav_seq(&tab_id);
                for count in 1..=clicks {
                    native::mouse(&view, Mouse::Down, x, y, count).await?;
                    native::mouse(&view, Mouse::Up, x, y, count).await?;
                }
                call_page_settle_tab(manager, &tab_id, &view).await;
                let _ = manager
                    .wait_until_loaded(agent_id, &tab_id, LOAD_TIMEOUT)
                    .await;
                wait_for_triggered_navigation(
                    manager,
                    agent_id,
                    &tab_id,
                    &view,
                    before_seq,
                    may_navigate,
                )
                .await;
            }
            put(
                &mut result,
                "action",
                json!(if hover {
                    "hovered"
                } else if clicks == 2 {
                    "double-clicked"
                } else {
                    "clicked"
                }),
            );
            if hover {
                settle(manager, agent_id, &tab_id, &view).await;
            }
            merge(
                result,
                report(manager, agent_id, &tab_id, params, false).await?,
            )
        }
        "browser.upload" => {
            let raw_paths = params
                .get("paths")
                .and_then(Value::as_array)
                .ok_or("paths is required")?;
            if raw_paths.is_empty() || raw_paths.len() > MAX_UPLOAD_FILES {
                return Err(format!("pass between 1 and {MAX_UPLOAD_FILES} files"));
            }
            let (tab_id, view) = target_tab(manager, agent_id, req_tab)?;
            let page_url = manager
                .page(agent_id, &tab_id)
                .map(|page| page.url)
                .unwrap_or_default();
            let mut paths = Vec::with_capacity(raw_paths.len());
            let mut names = Vec::with_capacity(raw_paths.len());
            let mut staged_guard = StagedFilesGuard::new();
            let mut had_vault = false;
            for item in raw_paths {
                let raw = item.as_str().ok_or("paths must be strings")?;
                if is_vault_ref(raw) {
                    let resolver = vault.ok_or("Vault blind-upload is unavailable on this host")?;
                    let resolved = resolver(
                        raw.trim().to_owned(),
                        page_url.clone(),
                        "browser.upload".to_owned(),
                        true,
                    )
                    .await?;
                    let VaultResolved::File {
                        staged_path,
                        display_name,
                    } = resolved
                    else {
                        return Err(format!("{raw} is not a Vault document"));
                    };
                    staged_guard.push(staged_path.clone());
                    paths.push(staged_path);
                    names.push(display_name);
                    had_vault = true;
                } else {
                    let path = std::path::PathBuf::from(raw);
                    if !path.is_absolute() {
                        return Err(format!("{} is not an absolute path", path.display()));
                    }
                    if !path.is_file() {
                        return Err(format!("{} is not a file", path.display()));
                    }
                    let checked = uploadable(manager, path, &params["uploadFrom"])?;
                    if let Some(name) = checked.file_name() {
                        names.push(name.to_string_lossy().into_owned());
                    }
                    paths.push(checked);
                }
            }
            let by_point = params.get("x").is_some() || params.get("y").is_some();
            let input = match by_point {
                true => Value::Null,
                false => {
                    call_when_shown(&view, "fileInput", &[element_target(params, "index")]).await?
                }
            };
            let placed = input.is_object();
            let (x, y, mut result) = match input.get("x").and_then(Value::as_f64) {
                Some(x) => (
                    x,
                    input.get("y").and_then(Value::as_f64).unwrap_or_default(),
                    input,
                ),
                None => target(&view, params, "index", "x", "y").await?,
            };
            let hit_cross_origin_frame = result
                .get("crossOriginFrame")
                .and_then(Value::as_bool)
                .unwrap_or(false)
                || result
                    .get("hit")
                    .and_then(|hit| hit.get("crossOriginFrame"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
            let upload_load_seq = manager.load_seq(&tab_id);
            call(&view, "uploadLanded", &[json!(true)]).await?;
            manager.offer_upload(&tab_id, paths);
            show_pointer(&view, x, y, true).await;
            native::mouse(&view, Mouse::Down, x, y, 1).await?;
            native::mouse(&view, Mouse::Up, x, y, 1).await?;
            let started = Instant::now();
            let mut opened = true;
            while manager.upload_pending(&tab_id) {
                if started.elapsed() >= UPLOAD_TIMEOUT {
                    opened = false;
                    break;
                }
                tokio::time::sleep(UPLOAD_POLL).await;
            }
            let cross_origin_frame =
                opened && (manager.upload_cross_origin(&tab_id) || hit_cross_origin_frame);
            let mut landed = false;
            if cross_origin_frame {
                tokio::time::sleep(CROSS_ORIGIN_UPLOAD_SETTLE).await;
                landed = true;
            } else {
                let landed_by = Instant::now() + UPLOAD_LANDING;
                while opened && !landed && Instant::now() < landed_by {
                    tokio::time::sleep(UPLOAD_POLL).await;
                    landed = call(&view, "uploadLanded", &[json!(false)]).await? == json!(true);
                }
            }
            manager.withdraw_upload(&tab_id);
            if placed {
                call(&view, "unplaceFileInput", &[]).await?;
            }
            if !opened {
                return Err("that did not open a file chooser; pass the selector or number of a file input, or of the button that opens one".into());
            }
            if !landed {
                return Err("a file chooser took the files, but no file input on the page changed, so the page did not get them; pass the selector or number of the button or drop zone that opens its chooser instead".into());
            }
            manager.retain_staged_upload(agent_id, &tab_id, staged_guard, upload_load_seq);
            put(&mut result, "uploaded", json!(names));
            if had_vault {
                put(&mut result, "blindUploaded", json!(true));
            }
            if cross_origin_frame {
                put(&mut result, "crossOriginFrame", json!(true));
                put(
                    &mut result,
                    "note",
                    json!("the file chooser ran inside a cross-origin frame, so main-frame DOM verification was skipped"),
                );
            }
            settle(manager, agent_id, &tab_id, &view).await;
            merge(
                result,
                report(manager, agent_id, &tab_id, params, false).await?,
            )
        }
        "browser.drag" => {
            let (tab_id, view) = target_tab(manager, agent_id, req_tab)?;
            let (from_x, from_y, from) =
                target(&view, params, "fromIndex", "fromX", "fromY").await?;
            let (to_x, to_y, to) = target(&view, params, "toIndex", "toX", "toY").await?;
            let dragged = call(
                &view,
                "html5Drag",
                &[json!(from_x), json!(from_y), json!(to_x), json!(to_y)],
            )
            .await?;
            show_pointer(&view, from_x, from_y, false).await;
            if dragged.get("dropped").is_none() {
                native::mouse(&view, Mouse::Move, from_x, from_y, 0).await?;
                native::mouse(&view, Mouse::Down, from_x, from_y, 1).await?;
                for step in 1..=DRAG_STEPS {
                    let progress = f64::from(step) / f64::from(DRAG_STEPS);
                    tokio::time::sleep(DRAG_STEP_DELAY).await;
                    native::mouse(
                        &view,
                        Mouse::Drag,
                        from_x + (to_x - from_x) * progress,
                        from_y + (to_y - from_y) * progress,
                        1,
                    )
                    .await?;
                }
                native::mouse(&view, Mouse::Up, to_x, to_y, 1).await?;
            }
            show_pointer(&view, to_x, to_y, false).await;
            settle(manager, agent_id, &tab_id, &view).await;
            merge(
                json!({ "from": from, "to": to, "dragged": dragged }),
                report(manager, agent_id, &tab_id, params, false).await?,
            )
        }
        "browser.type" => {
            let raw_text = text("text").ok_or_else(|| {
                if params.get("value").is_some() {
                    "text is required (use \"text\", not \"value\")"
                } else {
                    "text is required: pass text (and optional field, selector, or index)"
                }
            })?;
            let submit = params
                .get("submit")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let replace = params.get("replace").and_then(Value::as_bool) == Some(true);
            let (tab_id, view) = target_tab(manager, agent_id, req_tab)?;
            let (value, blind_ref, blind_masked, blind_sensitive) = if is_vault_ref(&raw_text) {
                let resolver = vault.ok_or("Vault blind-fill is unavailable on this host")?;
                let page_url = manager
                    .page(agent_id, &tab_id)
                    .map(|page| page.url)
                    .unwrap_or_default();
                let resolved = resolver(
                    raw_text.trim().to_owned(),
                    page_url,
                    "browser.type".to_owned(),
                    false,
                )
                .await?;
                let (value, masked_label, redaction_tokens, sensitive) = match resolved {
                    VaultResolved::Text {
                        value,
                        masked_label,
                        redaction_tokens,
                        sensitive,
                    } => (value, masked_label, redaction_tokens, sensitive),
                    VaultResolved::File { staged_path, .. } => {
                        remove_staged_file(&staged_path);
                        return Err(format!(
                            "{raw_text} is a Vault document; use browser_upload or vault_fill on a file input"
                        ));
                    }
                    VaultResolved::Credentials { .. } => {
                        return Err(format!(
                            "{raw_text} is a Vault credentials entry; specify a field like {raw_text}.username or {raw_text}.password for page inputs"
                        ));
                    }
                };
                if sensitive {
                    manager.record_blind_secrets(&tab_id, &redaction_tokens);
                }
                (
                    value,
                    Some(raw_text.trim().to_owned()),
                    Some(masked_label),
                    sensitive,
                )
            } else {
                (raw_text, None, None, false)
            };
            let mut at = serde_json::Map::new();
            if let Some(index) = index("index") {
                at.insert("index".into(), json!(index));
            }
            if let Some(selector) = text("selector") {
                at.insert("selector".into(), json!(selector));
            }
            if let Some(field) = text("field") {
                at.insert("text".into(), json!(field));
            }
            let at = if at.is_empty() {
                Value::Null
            } else {
                Value::Object(at)
            };
            let focus_hint = if blind_sensitive {
                Value::Null
            } else {
                json!(value)
            };
            let prepared =
                call_when_shown(&view, "focus", &[at.clone(), focus_hint, json!(replace)]).await?;
            if prepared.get("isSelect") == Some(&json!(true)) {
                let mut select_params = json!({
                    "tabId": tab_id,
                    "index": prepared.get("index").cloned().unwrap_or(Value::Null),
                    "value": value,
                });
                if let Some(report) = params.get("report") {
                    put(&mut select_params, "report", report.clone());
                }
                let mut selected = select_option(manager, agent_id, None, &select_params).await?;
                if blind_sensitive {
                    put(
                        &mut selected,
                        "value",
                        json!(blind_masked.as_deref().unwrap_or("••••••••")),
                    );
                    put(&mut selected, "blindFilled", json!(true));
                    if let Some(ref vref) = blind_ref {
                        put(&mut selected, "vaultRef", json!(vref));
                    }
                }
                return Ok(selected);
            }
            let replacing = prepared.get("replacing").and_then(Value::as_bool) == Some(true);
            if let Some(point) = prepared.get("clickFirst") {
                let coordinate = |key: &str| point.get(key).and_then(Value::as_f64).unwrap_or(0.0);
                let (x, y) = (coordinate("x"), coordinate("y"));
                native::mouse(&view, Mouse::Down, x, y, 1).await?;
                native::mouse(&view, Mouse::Up, x, y, 1).await?;
            }
            if !value.is_empty() {
                native::insert_text(&view, &value).await?;
            } else if replacing {
                native::key(&view, "Backspace").await?;
            }
            if let Some(dialog) = manager.dialog(&tab_id) {
                return Ok(json!({
                    "tabId": tab_id,
                    "typed": if blind_sensitive { Value::Null } else { json!(value.chars().count()) },
                    "blindFilled": blind_ref.is_some(),
                    "into": prepared.get("into").cloned().unwrap_or(Value::Null),
                    "replaced": replacing,
                    "submitted": false,
                    "dialog": dialog,
                    "note": native::dialog_blocked_error(&dialog),
                }));
            }
            let committed;
            if submit {
                let before_seq = manager.nav_seq(&tab_id);
                committed = call(
                    &view,
                    "commitField",
                    &[
                        at.clone(),
                        json!(value),
                        json!(replacing),
                        json!(blind_sensitive),
                    ],
                )
                .await?;
                native::key(&view, "Enter").await?;
                call_page_settle_tab(manager, &tab_id, &view).await;
                let _ = manager
                    .wait_until_loaded(agent_id, &tab_id, LOAD_TIMEOUT)
                    .await;
                wait_for_triggered_navigation(manager, agent_id, &tab_id, &view, before_seq, true)
                    .await;
            } else {
                committed = call(
                    &view,
                    "commitField",
                    &[
                        at.clone(),
                        json!(value),
                        json!(replacing),
                        json!(blind_sensitive),
                    ],
                )
                .await?;
                call_page_settle_tab(manager, &tab_id, &view).await;
                let _ = manager
                    .wait_until_loaded(agent_id, &tab_id, LOAD_TIMEOUT)
                    .await;
            }
            let mut typed = merge(
                json!({
                    "tabId": tab_id,
                    "typed": if blind_sensitive { Value::Null } else { json!(value.chars().count()) },
                    "into": prepared.get("into").cloned().unwrap_or(Value::Null),
                    "replaced": replacing,
                    "submitted": submit,
                }),
                committed,
            )?;
            if let Some(ref vref) = blind_ref {
                put(&mut typed, "blindFilled", json!(true));
                put(&mut typed, "vaultRef", json!(vref));
                if blind_sensitive {
                    put(
                        &mut typed,
                        "value",
                        json!(blind_masked.as_deref().unwrap_or("••••••••")),
                    );
                }
            } else if let Some(warning) = typing_missed(&value, &typed) {
                put(&mut typed, "warning", json!(warning));
            }
            if submit {
                return merge(
                    typed,
                    report(manager, agent_id, &tab_id, params, false).await?,
                );
            }
            if let Some(dialog) = manager.dialog(&tab_id) {
                put(&mut typed, "dialog", json!(dialog));
                put(
                    &mut typed,
                    "note",
                    json!(native::dialog_blocked_error(&dialog)),
                );
            }
            Ok(typed)
        }
        "browser.press" => {
            let key = text("key").ok_or("key is required")?;
            let (tab_id, view) = target_tab(manager, agent_id, req_tab)?;
            let is_enter = plain_enter(&key);
            let before_seq = manager.nav_seq(&tab_id);
            native::key(&view, &key).await?;
            call_page_settle_tab(manager, &tab_id, &view).await;
            let _ = manager
                .wait_until_loaded(agent_id, &tab_id, LOAD_TIMEOUT)
                .await;
            wait_for_triggered_navigation(manager, agent_id, &tab_id, &view, before_seq, is_enter)
                .await;
            merge(
                json!({ "pressed": key }),
                report(manager, agent_id, &tab_id, params, false).await?,
            )
        }
        "browser.drive" => {
            drive::run_tool(
                manager,
                agent_id,
                project,
                vault,
                resolve_profile,
                profiles,
                params,
            )
            .await
        }
        "browser.dialog" => {
            let accept = params
                .get("accept")
                .and_then(Value::as_bool)
                .ok_or("accept is required")?;
            let (tab_id, view) = resolve_tab(manager, agent_id, req_tab)?;
            let Some(dialog) = manager.dialog(&tab_id) else {
                if params.get("vaultRef").is_some()
                    || params.get("username").is_some()
                    || params.get("password").is_some()
                {
                    return Err("no HTTP auth challenge is open in this tab; pass vault:<id>.<field> to vault_fill or browser_type to fill a page input".into());
                }
                return Err("no dialog is open in this tab".into());
            };
            if let Some(auth) = dialog.auth {
                let mut blind_refs: Vec<String> = Vec::new();
                let creds = if !accept {
                    None
                } else {
                    let vault_ref = text("vaultRef")
                        .or_else(|| text("text"))
                        .filter(|s| !s.trim().is_empty());
                    let raw_user = text("username");
                    let raw_pass = text("password");
                    if vault_ref.is_some() && (raw_user.is_some() || raw_pass.is_some()) {
                        return Err("pass text (vault:<id>) or username/password, not both".into());
                    }
                    let auth_domain = auth.host.clone();
                    if let Some(vref) = vault_ref {
                        if !is_vault_ref(&vref) {
                            return Err(format!(
                                "for HTTP auth, text must be a vault:<id> reference (got '{vref}'); pass username and password instead"
                            ));
                        }
                        let resolver =
                            vault.ok_or("Vault blind-fill is unavailable on this host")?;
                        let resolved = resolver(
                            vref.trim().to_owned(),
                            auth_domain,
                            "browser.dialog".to_owned(),
                            false,
                        )
                        .await?;
                        let VaultResolved::Credentials {
                            username,
                            password,
                            redaction_tokens,
                            ..
                        } = resolved
                        else {
                            if let VaultResolved::File { staged_path, .. } = resolved {
                                remove_staged_file(&staged_path);
                            }
                            return Err(format!(
                                "{vref} is not a Vault secrets entry; pass vault:<id> for a Secrets entry or username/password with vault:<id>.<field>"
                            ));
                        };
                        manager.record_blind_secrets(&tab_id, &redaction_tokens);
                        blind_refs.push(vref.trim().to_owned());
                        Some((username, password))
                    } else if raw_user.is_some() || raw_pass.is_some() {
                        let username = match raw_user {
                            Some(raw) if is_vault_ref(&raw) => {
                                let resolver =
                                    vault.ok_or("Vault blind-fill is unavailable on this host")?;
                                let resolved = resolver(
                                    raw.trim().to_owned(),
                                    auth_domain.clone(),
                                    "browser.dialog".to_owned(),
                                    false,
                                )
                                .await?;
                                let VaultResolved::Text {
                                    value,
                                    redaction_tokens,
                                    sensitive,
                                    ..
                                } = resolved
                                else {
                                    if let VaultResolved::File { staged_path, .. } = resolved {
                                        remove_staged_file(&staged_path);
                                    }
                                    return Err(format!(
                                        "{raw} must resolve to a single Vault field (vault:<id>.username), or pass text: \"vault:<id>\""
                                    ));
                                };
                                if sensitive {
                                    manager.record_blind_secrets(&tab_id, &redaction_tokens);
                                }
                                blind_refs.push(raw.trim().to_owned());
                                value
                            }
                            Some(raw) => raw,
                            None => String::new(),
                        };
                        let password = match raw_pass {
                            Some(raw) if is_vault_ref(&raw) => {
                                let resolver =
                                    vault.ok_or("Vault blind-fill is unavailable on this host")?;
                                let resolved = resolver(
                                    raw.trim().to_owned(),
                                    auth_domain,
                                    "browser.dialog".to_owned(),
                                    false,
                                )
                                .await?;
                                let VaultResolved::Text {
                                    value,
                                    redaction_tokens,
                                    ..
                                } = resolved
                                else {
                                    if let VaultResolved::File { staged_path, .. } = resolved {
                                        remove_staged_file(&staged_path);
                                    }
                                    return Err(format!(
                                        "{raw} must resolve to a single Vault field (vault:<id>.password), or pass text: \"vault:<id>\""
                                    ));
                                };
                                manager.record_blind_secrets(&tab_id, &redaction_tokens);
                                blind_refs.push(raw.trim().to_owned());
                                value
                            }
                            Some(raw) => raw,
                            None => String::new(),
                        };
                        if !password.is_empty() {
                            let encoded = base64::engine::general_purpose::STANDARD
                                .encode(format!("{username}:{password}"));
                            manager.record_blind_secrets(&tab_id, &[password.clone(), encoded]);
                        }
                        Some((username, password))
                    } else {
                        return Err(format!(
                            "HTTP auth challenge on {} requires text: \"vault:<id>\" or username/password (which may be vault:<id>.<field> refs), or accept: false to cancel",
                            auth.display_host()
                        ));
                    }
                };
                native::answer_auth(&view, &tab_id, creds).await?;
                let _ = manager
                    .wait_until_loaded(agent_id, &tab_id, LOAD_TIMEOUT)
                    .await;
                if manager.dialog(&tab_id).is_none() {
                    call_page_settle_tab(manager, &tab_id, &view).await;
                }
                let mut res = report(manager, agent_id, &tab_id, params, false).await?;
                if !blind_refs.is_empty() {
                    put(&mut res, "blindFilled", json!(true));
                    if let [only] = blind_refs.as_slice() {
                        put(&mut res, "vaultRef", json!(only));
                    } else {
                        put(&mut res, "vaultRefs", json!(blind_refs));
                    }
                }
                return Ok(res);
            }
            native::answer_dialog(&view, &tab_id, accept, text("text")).await?;
            settle(manager, agent_id, &tab_id, &view).await;
            report(manager, agent_id, &tab_id, params, false).await
        }
        "browser.scroll" => {
            let delta = params
                .get("deltaY")
                .and_then(Value::as_f64)
                .map(|delta| delta.clamp(-20_000.0, 20_000.0));
            let (_, view) = target_tab(manager, agent_id, req_tab)?;
            call(
                &view,
                "scroll",
                &[
                    json!(delta),
                    element_target(params, "index"),
                    json!(text("to")),
                ],
            )
            .await
        }
        "browser.network" => {
            let since_current = match text("since").as_deref() {
                None => false,
                Some("navigation") => true,
                Some(_) => return Err("since must be \"navigation\"".into()),
            };
            let (tab_id, view) = target_tab(manager, agent_id, req_tab)?;
            let passed = |key: &str| params.get(key).cloned().unwrap_or(Value::Null);
            let mut result = read_records(
                &view,
                "network",
                &[
                    passed("limit"),
                    passed("filter"),
                    passed("method"),
                    passed("status"),
                    passed("id"),
                ],
            )
            .await
            .unwrap_or_else(|error| json!({ "recording": false, "note": error }));
            if params.get("id").is_some() {
                return Ok(result);
            }
            let needle = text("filter").map(|filter| filter.to_lowercase());
            let documents: Vec<_> = manager
                .documents(&tab_id, since_current)
                .into_iter()
                .filter(|load| {
                    needle
                        .as_ref()
                        .is_none_or(|needle| load.url.to_lowercase().contains(needle))
                })
                .collect();
            if let Value::Object(map) = &mut result {
                map.insert("documents".into(), json!(documents));
            }
            Ok(result)
        }
        "browser.evaluate" => {
            let script = text("script").ok_or("script is required")?;
            let started = Instant::now();
            let (tab_id, view) = target_tab(manager, agent_id, req_tab)?;
            manager
                .wait_until_loaded(agent_id, &tab_id, LOAD_TIMEOUT)
                .await;
            let limit = Duration::from_millis(
                params
                    .get("timeoutMs")
                    .and_then(Value::as_u64)
                    .unwrap_or(SCRIPT_TIMEOUT_MS)
                    .min(MAX_BLOCKING_MS),
            )
            .min(Duration::from_millis(MAX_BLOCKING_MS).saturating_sub(started.elapsed()));
            run_agent_script(
                &view,
                &script,
                limit,
                Some((manager, agent_id, tab_id.as_str())),
            )
            .await
            .map_err(|error| match error.starts_with(SCRIPT_RAN_OUT) {
                true => format!("{error}; {WAIT_INSTEAD}"),
                false => error,
            })
        }
        "browser.console" => {
            let (_, view) = target_tab(manager, agent_id, req_tab)?;
            read_records(
                &view,
                "console",
                &[
                    params
                        .get("limit")
                        .and_then(Value::as_u64)
                        .map(|value| json!(value))
                        .unwrap_or(Value::Null),
                    json!(params.get("errors").and_then(Value::as_bool) == Some(true)),
                ],
            )
            .await
        }
        "browser.screenshot" => {
            let held = text("viewport")
                .map(|name| {
                    Viewport::preset(&name)
                        .and_then(|preset| Viewport::sized(preset.width, preset.height).ok())
                        .ok_or_else(|| "viewport must be desktop, tablet or mobile".to_owned())
                })
                .transpose()?;
            let (tab_id, view) = target_tab(manager, agent_id, req_tab)?;
            if let Some(fixed) = held {
                manager
                    .resize_viewport(agent_id, &tab_id, fixed)
                    .map_err(|error| error.to_string())?;
                manager.settle_viewport(agent_id, &tab_id).await?;
            }
            let annotate = params.get("annotate").and_then(Value::as_bool) == Some(true);
            let full_page = params.get("fullPage").and_then(Value::as_bool) == Some(true);
            let named = element_target(params, "index");
            let area = if named == Value::Null {
                None
            } else {
                if full_page {
                    return Err("pass fullPage or an element, not both".into());
                }
                Some(call_when_shown(&view, "areaOf", &[named]).await?)
            };
            let marked = if annotate {
                let page = state(manager, agent_id, &tab_id).await?;
                let shown = call(&view, "showMarks", &[json!(true)]).await?;
                Some(marked_elements(&page, &shown))
            } else {
                let _ = call(&view, "pointerVisible", &[json!(false)]).await;
                None
            };
            let height = if full_page {
                call(&view, "pageHeight", &[])
                    .await?
                    .as_f64()
                    .map(Some)
                    .ok_or("the page did not report its height")?
            } else {
                None
            };
            let image = screenshot(&view, height, area.as_ref().map(area_rect)).await;
            let _ = if annotate {
                call(&view, "showMarks", &[json!(false)]).await
            } else {
                call(&view, "pointerVisible", &[json!(true)]).await
            };
            let page = manager.page(agent_id, &tab_id).unwrap_or_default();
            let mut result = json!({
                "tabId": tab_id,
                "url": page.url,
                "title": page.title,
                "mimeType": "image/jpeg",
                "data": base64::engine::general_purpose::STANDARD.encode(&image?),
            });
            if let Some(elements) = marked {
                put(&mut result, "elements", elements);
            }
            if let Some(area) = area {
                put(
                    &mut result,
                    "element",
                    json!({ "index": area.get("index"), "label": area.get("label") }),
                );
            }
            if height.is_some_and(|height| height > MAX_PAGE_HEIGHT) {
                put(&mut result, "cutAt", json!(MAX_PAGE_HEIGHT));
            }
            if let Some(fixed) = held {
                put(&mut result, "viewport", json!(fixed));
            }
            Ok(result)
        }
        "browser.record" => match params.get("stop").and_then(Value::as_bool) {
            Some(true) => crate::recording::stop(manager, agent_id).await,
            _ => crate::recording::start(manager, agent_id, req_tab, text("path")).await,
        },
        "browser.annotate" => {
            let (_, view) = target_tab(manager, agent_id, req_tab)?;
            let clear = params.get("clear").and_then(Value::as_bool) == Some(true);
            let placing = ["index", "x", "text"]
                .iter()
                .any(|key| params.get(*key).is_some());
            let cleared = if clear {
                call(&view, "clearAnnotations", &[]).await?
            } else {
                json!({})
            };
            if !placing {
                return Ok(cleared);
            }
            let number = |key: &str| params.get(key).cloned().unwrap_or(Value::Null);
            merge(
                call(
                    &view,
                    "annotate",
                    &[
                        number("index"),
                        number("x"),
                        number("y"),
                        number("text"),
                        number("durationMs"),
                    ],
                )
                .await?,
                cleared,
            )
        }
        "browser.wait" => {
            let (tab_id, _) = target_tab(manager, agent_id, req_tab)?;
            let Some(condition) = wait_condition(params) else {
                let ms = params
                    .get("ms")
                    .and_then(Value::as_u64)
                    .unwrap_or(1000)
                    .min(MAX_WAIT_MS);
                tokio::select! {
                    biased;
                    dialog = manager.wait_for_dialog(&tab_id) => {
                        return Err(native::dialog_blocked_error(&dialog));
                    }
                    () = tokio::time::sleep(Duration::from_millis(ms)) => {}
                }
                let _ = manager
                    .wait_until_loaded(agent_id, &tab_id, LOAD_TIMEOUT)
                    .await;
                if let Some(dialog) = manager.dialog(&tab_id) {
                    return Err(native::dialog_blocked_error(&dialog));
                }
                let mut result = report(manager, agent_id, &tab_id, params, false).await?;
                put(&mut result, "note", json!("a fixed wait; a condition such as text, selector, url, networkIdle, script or stable waits only as long as it takes"));
                return Ok(result);
            };
            let asked = params
                .get("timeoutMs")
                .and_then(Value::as_u64)
                .unwrap_or(DEFAULT_CONDITION_WAIT_MS);
            let limit = asked.min(MAX_CONDITION_WAIT_MS);
            let mut waited = wait_for(
                manager,
                agent_id,
                &tab_id,
                &condition,
                Duration::from_millis(limit),
            )
            .await?;
            if limit < asked && waited.get("met").and_then(Value::as_bool) == Some(false) {
                put(&mut waited, "cappedAtMs", json!(limit));
            }
            merge(
                waited,
                report(manager, agent_id, &tab_id, params, false).await?,
            )
        }
        "browser.viewport" => {
            let (tab_id, view) = target_tab(manager, agent_id, req_tab)?;
            let size = |key: &str| {
                params
                    .get(key)
                    .and_then(Value::as_u64)
                    .map(|value| u32::try_from(value).unwrap_or(u32::MAX))
            };
            let (mut width, mut height) = (size("width"), size("height"));
            if width.is_some() != height.is_some() && text("preset").is_none() {
                let now = call(&view, "viewportSize", &[]).await?;
                let current = |key: &str| now.get(key)?.as_u64().map(|value| value as u32);
                width = width.or_else(|| current("width"));
                height = height.or_else(|| current("height"));
            }
            let fixed = match (text("preset").as_deref(), width, height) {
                (Some(_), Some(_), _) | (Some(_), _, Some(_)) => {
                    return Err("pass a preset, or width and height, not both".into())
                }
                (Some("fit"), None, None) => Some(None),
                (Some(name), None, None) => Some(Some(
                    Viewport::preset(name)
                        .ok_or("preset must be desktop, tablet, mobile or fit")?,
                )),
                (None, Some(width), Some(height)) => Some(Some(Viewport::sized(width, height)?)),
                (None, None, None) => None,
                (None, _, _) => return Err("pass both width and height".into()),
            };
            if let Some(fixed) = fixed {
                manager
                    .set_viewport(agent_id, &tab_id, fixed)
                    .map_err(|error| error.to_string())?;
                let _ = manager
                    .wait_until_loaded(agent_id, &tab_id, LOAD_TIMEOUT)
                    .await;
                manager.settle_viewport(agent_id, &tab_id).await?;
            }
            let (_, view) = target_tab(manager, agent_id, Some(&tab_id))?;
            let mut size = call(&view, "viewportSize", &[]).await?;
            put(&mut size, "tabId", json!(tab_id));
            put(
                &mut size,
                "held",
                json!(manager.viewport(agent_id, &tab_id)),
            );
            Ok(size)
        }
        BROWSER_PICTURE_METHOD => {
            let url = text("url").ok_or("url is required")?;
            let loopback = url::Url::parse(&url).is_ok_and(|url| {
                url.scheme() == "http"
                    && url.host_str().is_some_and(crate::address::is_loopback_host)
            });
            if !loopback {
                return Err("the core takes pictures only of pages served on this machine".into());
            }
            let width = text("width").ok_or("width is required")?;
            let fixed =
                Viewport::preset(&width).ok_or("width must be desktop, tablet or mobile")?;
            let image = manager.private_picture_at(agent_id, &url, fixed).await?;
            Ok(json!({
                "url": url,
                "width": fixed.width,
                "mimeType": "image/jpeg",
                "data": base64::engine::general_purpose::STANDARD.encode(&image),
            }))
        }
        "browser.page" => {
            let source = std::path::PathBuf::from(text("path").ok_or("path is required")?);
            if !source.is_absolute() {
                return Err(format!("{} is not an absolute path", source.display()));
            }
            let roots = allowed_page_roots(project, &source);
            let width = params
                .get("width")
                .and_then(Value::as_u64)
                .unwrap_or(PAGE_PREVIEW_WIDTH);
            let written_in = source.parent().unwrap_or(&source).to_path_buf();
            let html = tokio::task::spawn_blocking(move || {
                let root_refs: Vec<&std::path::Path> = roots.iter().map(PathBuf::as_path).collect();
                sikemux_base::pages::build(&source, None, Some(&root_refs))
            })
            .await
            .map_err(|error| error.to_string())??;
            let prepared = sikemux_base::pages::prepare(&html);
            let preview_page = manager.temporary_page(
                &format!("preview-{}.html", agent_id.replace(':', "-")),
                prepared,
                Some(&written_in),
            )?;
            let mut preview = crate::preview::Preview::open(
                manager.host(),
                agent_id,
                preview_page.url(),
                (width as f64, PAGE_PREVIEW_HEIGHT as f64),
                crate::user_agent(),
                true,
            )?;
            preview.loaded(LOAD_TIMEOUT).await?;
            let view = preview.view();
            call_page_settle(view).await;
            let ran = match text("script") {
                Some(script) => {
                    let ran = run_agent_script(view, &script, PAGE_SCRIPT_LIMIT, None).await?;
                    call_page_settle(view).await;
                    Some(ran)
                }
                None => None,
            };
            let content_height = call(view, "contentHeight", &[]).await?;
            let console = read_records(view, "console", &[Value::Null, json!(false)]).await?;
            let _ = native::wait_helper(
                view,
                "if (document.fonts && document.fonts.ready) { await Promise.race([document.fonts.ready.catch(() => {}), new Promise((r) => setTimeout(r, 300))]); } return \"ok\";",
                Duration::from_millis(600),
            )
            .await;
            let lint = native::run_helper(view, PREVIEW_LINT_SCRIPT)
                .await
                .ok()
                .and_then(|raw| serde_json::from_str::<Value>(&raw).ok());
            let mut result = json!({
                "width": width,
                "viewportHeight": PAGE_PREVIEW_HEIGHT,
                "contentHeight": content_height,
                "console": console,
            });
            let mut warnings = Vec::new();
            let roster_names: Vec<String> = params
                .get("_rosterNames")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            if let Some(lint) = lint.as_ref().and_then(Value::as_object) {
                let unfolded_words = lint
                    .get("unfoldedWords")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                if let Some(words) = lint.get("unfoldedWords") {
                    put(&mut result, "unfoldedWords", words.clone());
                }
                if let Some(list) = lint.get("warnings").and_then(Value::as_array) {
                    warnings.extend(list.iter().cloned());
                }
                let visible_text = lint
                    .get("visibleText")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let prose_text = lint
                    .get("proseText")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let is_mockup = lint
                    .get("isMockup")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                warnings.extend(audit_preview_text(
                    visible_text,
                    prose_text,
                    unfolded_words,
                    &roster_names,
                    is_mockup,
                ));
            }
            if let Some(ran) = ran {
                put(&mut result, "script", ran);
            }
            if params.get("picture").and_then(Value::as_bool) != Some(false) {
                if let Some(selector) = text("selector") {
                    let tall = content_height
                        .as_f64()
                        .unwrap_or(PAGE_VIEWPORT_HEIGHT as f64)
                        .clamp(PAGE_VIEWPORT_HEIGHT as f64, MAX_PAGE_HEIGHT);
                    crate::manager::place(
                        view,
                        crate::viewport::Layout::Parked {
                            page: (width as f64, tall),
                        },
                        true,
                    );
                    call_page_settle(view).await;
                    let area =
                        call_when_shown(view, "areaOf", &[json!({ "selector": selector })]).await?;
                    let image = screenshot(view, None, Some(area_rect(&area))).await?;
                    let saved = std::env::temp_dir().join(format!(
                        "sikemux-element-{}.jpg",
                        uuid::Uuid::new_v4().simple()
                    ));
                    std::fs::write(&saved, &image)
                        .map_err(|error| format!("could not write {}: {error}", saved.display()))?;
                    put(&mut result, "saved", json!(saved));
                    put(&mut result, "element", json!(area.get("label")));
                    put(&mut result, "mimeType", json!("image/jpeg"));
                    put(
                        &mut result,
                        "data",
                        json!(base64::engine::general_purpose::STANDARD.encode(&image)),
                    );
                } else {
                    let full_page = params.get("fullPage").and_then(Value::as_bool) == Some(true);
                    let image = if full_page {
                        let page_height = call(view, "pageHeight", &[])
                            .await?
                            .as_f64()
                            .ok_or("the page did not report its height")?;
                        if page_height > MAX_PAGE_HEIGHT {
                            put(&mut result, "cutAt", json!(MAX_PAGE_HEIGHT));
                        }
                        screenshot(view, Some(page_height), None).await?
                    } else {
                        screenshot(view, None, None).await?
                    };
                    put(&mut result, "mimeType", json!("image/jpeg"));
                    put(
                        &mut result,
                        "data",
                        json!(base64::engine::general_purpose::STANDARD.encode(&image)),
                    );
                }
            }
            let mobile = if width > MOBILE_PREVIEW_WIDTH {
                crate::manager::place(
                    view,
                    crate::viewport::Layout::Parked {
                        page: (MOBILE_PREVIEW_WIDTH as f64, MOBILE_PREVIEW_HEIGHT as f64),
                    },
                    true,
                );
                let script = preview_mobile_check_script(true);
                native::wait_helper(view, &script, MOBILE_CHECK_TIMEOUT)
                    .await
                    .ok()
                    .flatten()
                    .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
            } else {
                let script = preview_mobile_check_script(false);
                native::run_helper(view, &script)
                    .await
                    .ok()
                    .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
            };
            merge_mobile_check(&mut result, warnings, mobile);
            Ok(result)
        }
        _ => Err("unknown browser method".into()),
    }
}

pub(super) async fn select_option(
    manager: &BrowserManager,
    agent_id: &str,
    vault: Option<&ResolveVault>,
    params: &Value,
) -> Result<Value, String> {
    let req_tab = requested_tab(params);
    let (tab_id, view) = target_tab(manager, agent_id, req_tab)?;
    let raw_value = params
        .get("value")
        .or_else(|| params.get("option"))
        .cloned()
        .filter(|v| !v.is_null())
        .ok_or("value is required")?;
    let (value, blind_ref, blind_masked, blind_sensitive) = if let Some(raw_str) =
        raw_value.as_str().filter(|s| is_vault_ref(s))
    {
        let resolver = vault.ok_or("Vault blind-fill is unavailable on this host")?;
        let page_url = manager
            .page(agent_id, &tab_id)
            .map(|page| page.url)
            .unwrap_or_default();
        let resolved = resolver(
            raw_str.trim().to_owned(),
            page_url,
            "browser.select".to_owned(),
            false,
        )
        .await?;
        let (resolved_value, masked_label, redaction_tokens, sensitive) = match resolved {
            VaultResolved::Text {
                value,
                masked_label,
                redaction_tokens,
                sensitive,
            } => (value, masked_label, redaction_tokens, sensitive),
            VaultResolved::File { staged_path, .. } => {
                remove_staged_file(&staged_path);
                return Err(format!(
                        "{raw_str} is a Vault document; use browser_upload or vault_fill on a file input"
                    ));
            }
            VaultResolved::Credentials { .. } => {
                return Err(format!(
                        "{raw_str} is a Vault credentials entry; specify a field like {raw_str}.username"
                    ));
            }
        };
        if sensitive {
            manager.record_blind_secrets(&tab_id, &redaction_tokens);
        }
        (
            json!(resolved_value),
            Some(raw_str.trim().to_owned()),
            Some(masked_label),
            sensitive,
        )
    } else {
        (raw_value, None, None, false)
    };
    let mut at = serde_json::Map::new();
    if let Some(index) = params.get("index").and_then(Value::as_u64) {
        at.insert("index".into(), json!(index));
    }
    if let Some(selector) = params.get("selector").and_then(Value::as_str) {
        at.insert("selector".into(), json!(selector));
    }
    if let Some(field) = params.get("field").and_then(Value::as_str) {
        at.insert("field".into(), json!(field));
    } else if let Some(text) = params.get("text").and_then(Value::as_str) {
        at.insert("text".into(), json!(text));
    }
    if at.is_empty() {
        return Err("pass index, selector, or field to identify the <select>".into());
    }
    let at = Value::Object(at);
    let mut picked = call_when_shown(&view, "select", &[at, value]).await?;
    call_page_settle_tab(manager, &tab_id, &view).await;
    let _ = manager
        .wait_until_loaded(agent_id, &tab_id, LOAD_TIMEOUT)
        .await;
    put(&mut picked, "tabId", json!(tab_id));
    if let Some(ref vref) = blind_ref {
        put(&mut picked, "blindFilled", json!(true));
        put(&mut picked, "vaultRef", json!(vref));
        if blind_sensitive {
            put(
                &mut picked,
                "value",
                json!(blind_masked.as_deref().unwrap_or("••••••••")),
            );
        }
    }
    merge(
        picked,
        report(manager, agent_id, &tab_id, params, false).await?,
    )
}

pub(super) async fn download_asset(
    manager: &BrowserManager,
    agent_id: &str,
    params: &Value,
) -> Result<Value, String> {
    let req_tab = requested_tab(params);
    let (tab_id, view) = target_tab(manager, agent_id, req_tab)?;
    let raw_url = params
        .get("url")
        .and_then(Value::as_str)
        .ok_or("url is required")?;
    let base = manager.page(agent_id, &tab_id).map(|page| page.url);
    let parsed = crate::downloads::validate_download_url(raw_url, base.as_deref())?;
    let filename = params
        .get("filename")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned);
    let dir = manager
        .held_downloads_dir()
        .ok_or("no download folder is available")?;

    let asset = if parsed.scheme() == "blob" {
        download_via_page_fetch(&view, &parsed, &dir, filename.as_deref()).await?
    } else if let Some(native_result) = native::download_asset(
        &view,
        parsed.as_str(),
        dir.clone(),
        filename.clone(),
        crate::downloads::MAX_DOWNLOAD_BYTES,
    )
    .await
    {
        native_result?
    } else {
        download_via_page_fetch(&view, &parsed, &dir, filename.as_deref()).await?
    };

    manager.note_download(
        agent_id,
        &tab_id,
        parsed.as_str(),
        &asset.path,
        crate::DownloadState::Finished,
        false,
    );
    Ok(json!({
        "tabId": tab_id,
        "path": asset.path.to_string_lossy(),
        "mimeType": asset.mime_type,
        "bytes": asset.bytes,
    }))
}

async fn download_via_page_fetch(
    view: &Tab,
    url: &url::Url,
    dir: &std::path::Path,
    filename: Option<&str>,
) -> Result<crate::downloads::DownloadedAsset, String> {
    let url_json = serde_json::to_string(url.as_str()).map_err(|error| error.to_string())?;
    let max_bytes = crate::downloads::MAX_IN_PAGE_DOWNLOAD_BYTES;
    let body = format!(
        r#"const res = await fetch({url_json}, {{ method: "GET", credentials: "include" }});
if (!res.ok) throw new Error("download failed with HTTP " + res.status);
const lenHeader = Number(res.headers.get("content-length") || "0");
if (lenHeader > {max_bytes}) throw new Error("download exceeds {max_bytes} byte size limit");
const buf = await res.arrayBuffer();
if (buf.byteLength > {max_bytes}) throw new Error("download exceeds {max_bytes} byte size limit");
const bytes = new Uint8Array(buf);
let binary = "";
const chunk = 0x8000;
for (let i = 0; i < bytes.length; i += chunk) {{
    binary += String.fromCharCode.apply(null, bytes.subarray(i, i + chunk));
}}
const mime = (res.headers.get("content-type") || "application/octet-stream").split(";")[0].trim() || "application/octet-stream";
const cd = res.headers.get("content-disposition") || "";
const match = /filename\*?=(?:UTF-8'')?["']?([^"';\r\n]+)["']?/i.exec(cd);
return JSON.stringify({{
    mimeType: mime,
    suggested: match ? decodeURIComponent(match[1]) : "",
    dataBase64: btoa(binary),
}});"#
    );
    let raw = native::run_script(view, &body, native::DOWNLOAD_ASSET_TIMEOUT)
        .await
        .map_err(|error| {
            if error.is_empty() {
                "download timed out after 30 s".to_owned()
            } else {
                error
            }
        })?;
    let parsed: Value =
        serde_json::from_str(&raw).map_err(|_| "download returned an unreadable payload")?;
    let data_b64 = parsed
        .get("dataBase64")
        .and_then(Value::as_str)
        .ok_or("download returned no data")?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data_b64)
        .map_err(|_| "could not decode downloaded bytes")?;
    if bytes.len() as u64 > max_bytes {
        return Err(format!("download exceeds {max_bytes} byte size limit"));
    }
    let suggested = parsed
        .get("suggested")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let mime_type = parsed
        .get("mimeType")
        .and_then(Value::as_str)
        .filter(|m| !m.is_empty())
        .unwrap_or("application/octet-stream")
        .to_owned();
    let dest = crate::downloads::contained_download_path(
        dir,
        url,
        filename,
        std::path::Path::new(suggested),
    )?;
    std::fs::write(&dest, &bytes)
        .map_err(|error| format!("could not write {}: {error}", dest.display()))?;
    #[cfg(target_os = "macos")]
    crate::downloads::quarantine(&dest);
    Ok(crate::downloads::DownloadedAsset {
        path: dest,
        mime_type,
        bytes: bytes.len() as u64,
    })
}

/// Whether `method` brings the agent's desk on screen: only a call that opens a page, or works
/// on the tab already there. A call with no tab to work on would show an empty desk.
fn brings_the_desk_out(method: &str, has_a_tab: bool) -> bool {
    match method {
        "browser.tab.close" | "browser.page" | BROWSER_PICTURE_METHOD => false,
        "browser.navigate" | "browser.drive" => true,
        _ => has_a_tab,
    }
}

fn allowed_local_roots(project: &str, include_temp: bool) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if !project.is_empty() {
        let project_path = PathBuf::from(project);
        if let Ok(real) = sikemux_process::files::real_path(&project_path) {
            if let Some(repo) = sikemux_process::files::repo_root(&real) {
                if let Ok(real_repo) = sikemux_process::files::real_path(repo) {
                    let fonts = real_repo.join("helpers/notch/Fonts");
                    if fonts.is_dir() {
                        roots.push(fonts);
                    }
                    roots.push(real_repo);
                }
            }
            let fonts = real.join("helpers/notch/Fonts");
            if fonts.is_dir() && !roots.contains(&fonts) {
                roots.push(fonts);
            }
            if !roots.contains(&real) {
                roots.push(real);
            }
        }
    }
    if include_temp {
        if let Ok(temp) = sikemux_process::files::real_path(std::env::temp_dir()) {
            if !roots.contains(&temp) {
                roots.push(temp);
            }
        }
    }
    roots
}

fn allowed_page_roots(project: &str, source: &std::path::Path) -> Vec<PathBuf> {
    let mut roots = allowed_local_roots(project, false);
    if let (Ok(temp), Ok(real_source)) = (
        sikemux_process::files::real_path(std::env::temp_dir()),
        sikemux_process::files::real_path(source),
    ) {
        if real_source.starts_with(&temp) {
            if let Some(parent) = real_source.parent() {
                let parent = parent.to_path_buf();
                if !roots.contains(&parent) {
                    roots.push(parent);
                }
            }
        }
    }
    roots
}

/// Runs an agent's script in `view`, an expression or statements ending in
/// return, and answers with what it returned as JSON.
async fn run_agent_script(
    view: &Tab,
    script: &str,
    limit: Duration,
    tab_ctx: Option<(&BrowserManager, &str, &str)>,
) -> Result<Value, String> {
    if let Some((manager, _, tab_id)) = tab_ctx {
        if let Some(dialog) = manager.dialog(tab_id) {
            return Err(native::dialog_blocked_error(&dialog));
        }
    }
    let body = match native::run_helper(view, &shape_check(script))
        .await?
        .as_str()
    {
        "expression" => script_body(&format!("return ({script}\n);")),
        "expression_trimmed" => {
            let expr = trimmed_expression(script).unwrap_or(script);
            script_body(&format!("return ({expr}\n);"))
        }
        "statements" => script_body(script),
        error => return Err(error.to_owned()),
    };
    let ran = match tab_ctx {
        Some((manager, _, tab_id)) => {
            tokio::select! {
                biased;
                dialog = manager.wait_for_dialog(tab_id) => {
                    return Err(native::dialog_blocked_error(&dialog));
                }
                result = native::run_script(view, &body, limit) => result,
            }
        }
        None => native::run_script(view, &body, limit).await,
    };
    if let Err(ref error) = ran {
        if native::is_navigated_error(error) {
            return Ok(navigated_script_result(tab_ctx));
        }
    }
    let answer = ran.map_err(|error| script_failure(&error, limit))?;
    if answer.len() > MAX_SCRIPT_RESULT {
        let cut = (0..=MAX_SCRIPT_RESULT)
            .rev()
            .find(|at| answer.is_char_boundary(*at))
            .unwrap_or(0);
        return Ok(json!({ "result": answer.get(..cut), "truncated": true }));
    }
    let result = serde_json::from_str::<Value>(&answer).unwrap_or(Value::String(answer));
    let returned_nothing = result.is_null();
    let mut answer = json!({ "result": result });
    if returned_nothing && !script.contains("return") && script.contains(';') {
        put(
            &mut answer,
            "note",
            json!("a script of several statements returns nothing unless it ends with return"),
        );
    }
    Ok(answer)
}

fn navigated_script_result(tab_ctx: Option<(&BrowserManager, &str, &str)>) -> Value {
    let mut answer = json!({
        "result": Value::Null,
        "navigated": true,
        "note": "the page navigated while the script ran, so its return value was not captured",
    });
    if let Some((manager, agent_id, tab_id)) = tab_ctx {
        put(&mut answer, "tabId", json!(tab_id));
        if let Some(page) = manager.page(agent_id, tab_id) {
            put(&mut answer, "url", json!(page.url));
        }
    }
    answer
}

/// Back, forward or reload in the targeted tab, then the page as it arrives.
async fn step(
    manager: &BrowserManager,
    agent_id: &str,
    tab_id: Option<&str>,
    go: &str,
    params: &Value,
) -> Result<Value, String> {
    let (tab_id, view) = target_tab(manager, agent_id, tab_id)?;
    crate::person::leave_be(&tab_id)?;
    let started = Instant::now();
    let before_seq = manager.nav_seq(&tab_id);
    let hard = params.get("hard").and_then(Value::as_bool) == Some(true);
    match go {
        "back" => manager
            .history_tab(agent_id, &tab_id, -1)
            .map_err(|error| error.to_string())?,
        "forward" => manager
            .history_tab(agent_id, &tab_id, 1)
            .map_err(|error| error.to_string())?,
        "reload" if hard => native::reload_from_origin(&view).await?,
        "reload" => manager
            .reload_tab_by_id(agent_id, &tab_id)
            .map_err(|error| error.to_string())?,
        other => return Err(format!("go must be back, forward or reload, not {other}")),
    }
    manager
        .wait_for_nav_start(agent_id, &tab_id, before_seq, NAV_START_WAIT)
        .await;
    let _ = manager
        .wait_until_loaded(agent_id, &tab_id, LOAD_TIMEOUT)
        .await;
    call_page_settle(&view).await;
    arrived(manager, agent_id, &tab_id, params, started, false, None).await
}

fn trimmed_expression(script: &str) -> Option<&str> {
    let trimmed = script.trim_end().trim_end_matches(';').trim_end();
    (!trimmed.is_empty() && trimmed != script).then_some(trimmed)
}

/// Whether `script` reads as an expression or as statements, or the syntax error that
/// stops both. It only parses, in the helper world, where the page's content policy
/// can't forbid it, so the page never runs a script that fails to parse: WebKit
/// crashed on macOS 26 while describing that error.
fn shape_check(script: &str) -> String {
    let source = serde_json::to_string(script).unwrap_or_else(|_| "\"\"".into());
    let trimmed = trimmed_expression(script)
        .and_then(|s| serde_json::to_string(s).ok())
        .unwrap_or_else(|| "null".into());
    format!(
        r#"const AsyncFunction = (async () => {{}}).constructor;
const source = {source};
const trimmed = {trimmed};
try {{ new AsyncFunction("return (" + source + "\n);"); return "expression"; }} catch {{}}
if (trimmed !== null) {{
    try {{ new AsyncFunction("return (" + trimmed + "\n);"); return "expression_trimmed"; }} catch {{}}
}}
try {{ new AsyncFunction(source); return "statements"; }}
catch (error) {{ return String(error); }}"#
    )
}

/// A script error in words an agent can act on.
fn script_failure(error: &str, limit: Duration) -> String {
    if error.is_empty() {
        format!("{SCRIPT_RAN_OUT} {} seconds", limit.as_secs())
    } else if error.contains("no longer reachable") {
        "the page navigated or reloaded while the script ran, so its result was lost; to reload, use browser_navigate with go reload".into()
    } else {
        error.to_owned()
    }
}

/// `path` with links followed, when a page may be given it: a file in the folders of the agent's
/// project, named in `from`, or where agents and their tools make files. Null in `from` allows
/// any file.
fn uploadable(manager: &BrowserManager, path: PathBuf, from: &Value) -> Result<PathBuf, String> {
    let Some(project) = from.as_array() else {
        return Ok(path);
    };
    let real = sikemux_process::files::real_path(&path)
        .map_err(|error| format!("{} could not be read: {error}", path.display()))?;
    let home = sikemux_process::paths::home()
        .and_then(|home| sikemux_process::files::real_path(home).ok());
    let made_by_tools = [
        Some(std::env::temp_dir()),
        cfg!(unix).then(|| PathBuf::from("/tmp")),
        manager.held_downloads_dir(),
        crate::recording::folder(manager),
    ];
    let allowed = (project.iter().filter_map(Value::as_str))
        .map(PathBuf::from)
        .chain(made_by_tools.into_iter().flatten())
        .filter_map(|folder| sikemux_process::files::real_path(folder).ok())
        .filter(|folder| !(home.as_ref()).is_some_and(|home| home.starts_with(folder)))
        .any(|folder| real.starts_with(folder));
    if allowed {
        Ok(real)
    } else {
        Err(format!(
            "{} is outside this project and the temporary folders, so it can't be given to a page; ask the person to add it themselves",
            path.display()
        ))
    }
}

/// Why a field's value after typing suggests the text did not land where it
/// was meant to, if it does.
fn typing_missed(typed: &str, result: &Value) -> Option<&'static str> {
    if result.get("consumed") == Some(&json!(true)) {
        return None;
    }
    let wanted = typed.split_whitespace().collect::<Vec<_>>().join(" ");
    if wanted.is_empty() {
        return None;
    }
    let Some(value) = result.get("value").and_then(Value::as_str) else {
        return Some(
            "the field's value could not be read, so check the page to see where the text went",
        );
    };
    if result.get("valueLength").is_some() && value.starts_with('\u{2022}') {
        return None;
    }
    let chars: Vec<char> = wanted.chars().collect();
    let ending: String = chars.iter().skip(chars.len().saturating_sub(40)).collect();
    if value.is_empty() {
        Some("the field is still empty, so the text went nowhere; the page may have moved focus, or the element is not a text field")
    } else if !value.contains(&ending) {
        Some("the field does not hold what was typed; the page may have reformatted it, or the text landed somewhere else")
    } else if result.get("replaced") == Some(&json!(false))
        && chars.len() >= 8
        && value.matches(ending.as_str()).count() > 1
    {
        Some("what was typed now appears more than once; pass replace: true to type over the field's text")
    } else {
        None
    }
}

/// Wraps an agent's script so whatever it returns, awaited, comes back as JSON.
/// Elements become their markup, since JSON has no way to spell a node.
fn script_body(script: &str) -> String {
    format!(
        r#"const value = await (async () => {{
{script}
}})();
const seen = new WeakSet();
try {{
    return JSON.stringify(value === undefined ? null : value, (key, item) => {{
    if (typeof Node === "function" && item instanceof Node) return String(item.outerHTML ?? item.textContent ?? "").slice(0, 2000);
    if (typeof item === "bigint" || typeof item === "function" || typeof item === "symbol") return String(item);
    if (typeof item === "object" && item !== null) {{
        if (seen.has(item)) return "[circular]";
        seen.add(item);
    }}
    return item;
    }}) ?? "null";
}} catch {{
    return JSON.stringify(String(value));
}}"#
    )
}

/// Whether `key` is Enter with nothing else held, which sends the form a field is in.
fn plain_enter(key: &str) -> bool {
    use crate::keys::{parse, Key, Modifiers, Named};
    parse(key).is_ok_and(|chord| {
        chord.key == Key::Named(Named::Enter) && chord.modifiers == Modifiers::default()
    })
}

/// The tab the agent is on, unless a dialog has frozen its page: a page
/// waiting on an alert answers nothing, so calling into it would only time out.
pub(crate) fn active(manager: &BrowserManager, agent_id: &str) -> Result<(String, Tab), String> {
    target_tab(manager, agent_id, None)
}

pub(crate) fn target_tab(
    manager: &BrowserManager,
    agent_id: &str,
    tab_id: Option<&str>,
) -> Result<(String, Tab), String> {
    let (tab_id, view) = resolve_tab(manager, agent_id, tab_id)?;
    if let Some(stall) = manager.stalled(&tab_id) {
        return Err(stall.message().into());
    }
    match manager.dialog(&tab_id) {
        Some(dialog) => Err(native::dialog_blocked_error(&dialog)),
        None => Ok((tab_id, view)),
    }
}

fn resolve_tab(
    manager: &BrowserManager,
    agent_id: &str,
    tab_id: Option<&str>,
) -> Result<(String, Tab), String> {
    manager.tab_view(agent_id, tab_id).map_err(|_| {
        if let Some(id) = tab_id {
            format!(
                "{id} {}; your open tabs are {}",
                manager.why_gone(id),
                tabs(manager, agent_id)
                    .get("tabs")
                    .cloned()
                    .unwrap_or_default()
            )
        } else {
            "no browser tab is open; call browser_navigate first. Quitting Sikemux closes tabs; an update's restart keeps them, but each page loads again from its address".to_string()
        }
    })
}

fn tabs(manager: &BrowserManager, agent_id: &str) -> Value {
    tabs_with_profiles(manager, agent_id, &[])
}

pub(crate) fn profile_slug_of(
    profile_id: Option<&str>,
    profiles: &[AgentProfileInfo],
) -> Option<String> {
    if profiles.len() <= 1 {
        return None;
    }
    profile_id
        .and_then(|id| profiles.iter().find(|p| p.id == id))
        .or_else(|| profiles.iter().find(|p| p.is_default))
        .or_else(|| profiles.first())
        .map(|profile| profile.slug.clone())
}

pub(crate) fn profiles_json(profiles: &[AgentProfileInfo]) -> Value {
    json!(profiles
        .iter()
        .map(|profile| {
            let mut entry = Map::new();
            entry.insert("slug".into(), json!(profile.slug));
            entry.insert("name".into(), json!(profile.name));
            if !profile.description.is_empty() {
                entry.insert("description".into(), json!(profile.description));
            }
            if profile.is_default {
                entry.insert("default".into(), json!(true));
            }
            if profile.access != "standard" {
                entry.insert("access".into(), json!(profile.access));
            }
            Value::Object(entry)
        })
        .collect::<Vec<_>>())
}

fn tabs_with_profiles(
    manager: &BrowserManager,
    agent_id: &str,
    profiles: &[AgentProfileInfo],
) -> Value {
    let snapshot = manager
        .snapshot(agent_id)
        .unwrap_or_else(|_| super::BrowserSnapshot {
            tabs: Vec::new(),
            active_tab_id: None,
        });
    json!({
        "activeTabId": snapshot.active_tab_id,
        "tabs": snapshot.tabs.iter().map(|tab| {
            let mut obj = Map::new();
            obj.insert("tabId".into(), json!(tab.id));
            obj.insert("url".into(), json!(tab.url));
            obj.insert("title".into(), json!(tab.title));
            obj.insert("active".into(), json!(tab.active));
            obj.insert("loading".into(), json!(tab.loading));
            if let Some(slug) = profile_slug_of(tab.profile_id.as_deref(), profiles) {
                obj.insert("profile".into(), json!(slug));
            }
            Value::Object(obj)
        }).collect::<Vec<_>>(),
    })
}

fn attach_profile_to_result(
    result: &mut Value,
    manager: &BrowserManager,
    agent_id: &str,
    tab_id: &str,
    profiles: &[AgentProfileInfo],
    include_catalog: bool,
) {
    if profiles.len() <= 1 {
        return;
    }
    let tab_profile_id = manager.tab_profile(agent_id, tab_id).profile_id;
    if let Some(slug) = profile_slug_of(tab_profile_id.as_deref(), profiles) {
        put(result, "profile", json!(slug));
    }
    if result.get("tabs").is_some() {
        put(
            result,
            "tabs",
            tabs_with_profiles(manager, agent_id, profiles)
                .get("tabs")
                .cloned()
                .unwrap_or_default(),
        );
    }
    if include_catalog {
        put(result, "profiles", profiles_json(profiles));
    }
}

async fn state(manager: &BrowserManager, agent_id: &str, tab_id: &str) -> Result<Value, String> {
    read_state(manager, agent_id, tab_id, "full", false, Value::Null, true).await
}

/// What an action hands back about the page, chosen by its `report`: only the
/// outcome, what changed since the last read (the default), or the full state.
async fn report(
    manager: &BrowserManager,
    agent_id: &str,
    tab_id: &str,
    params: &Value,
    include_tabs: bool,
) -> Result<Value, String> {
    match params.get("report").and_then(Value::as_str) {
        Some("outcome") => outcome(manager, agent_id, Some(tab_id)),
        Some("full") => state(manager, agent_id, tab_id).await,
        _ => {
            read_state(
                manager,
                agent_id,
                tab_id,
                "changes",
                false,
                Value::Null,
                include_tabs,
            )
            .await
        }
    }
}

fn outcome(
    manager: &BrowserManager,
    agent_id: &str,
    tab_id: Option<&str>,
) -> Result<Value, String> {
    let (tab_id, _) = resolve_tab(manager, agent_id, tab_id)?;
    let page = manager.page(agent_id, &tab_id).unwrap_or_default();
    let mut result = json!({
        "tabId": tab_id,
        "url": page.url,
        "title": page.title,
        "loading": page.loading,
    });
    if let Some(dialog) = manager.dialog(&tab_id) {
        put(&mut result, "dialog", json!(dialog));
    }
    Ok(result)
}

/// Which part of the text a read asks for, as the page script's `excerpt` takes it.
fn text_part(params: &Value) -> Result<Value, String> {
    let number = |key: &str| params.get(key).and_then(Value::as_u64);
    let chars = number("chars")
        .unwrap_or(AROUND_CHARS)
        .clamp(1, MAX_READ_CHARS);
    match (params.get("around").and_then(Value::as_str), number("tail")) {
        (Some(_), Some(_)) => Err("pass around or tail, not both".into()),
        (Some(around), None) => Ok(json!({ "around": around, "chars": chars })),
        (None, Some(tail)) => Ok(json!({ "tail": tail.clamp(1, MAX_READ_CHARS) })),
        (None, None) => Ok(Value::Null),
    }
}

/// The element lines that got a box on the picture, in the page's order.
fn marked_elements(page: &Value, shown: &Value) -> Value {
    let marked: Vec<String> = shown
        .get("marked")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_u64)
        .map(|id| format!("[{id}] "))
        .collect();
    let lines = page
        .get("elements")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .lines()
        .filter(|line| {
            marked
                .iter()
                .any(|prefix| line.starts_with(prefix.as_str()))
        })
        .collect::<Vec<_>>();
    json!(lines.join("\n"))
}

async fn read_state(
    manager: &BrowserManager,
    agent_id: &str,
    tab_id: &str,
    mode: &str,
    full_text: bool,
    part: Value,
    include_tabs: bool,
) -> Result<Value, String> {
    let (tab_id, view) = resolve_tab(manager, agent_id, Some(tab_id))?;
    let mut page = manager.page(agent_id, &tab_id).unwrap_or_default();
    let mut result = if let Some(dialog) = manager.dialog(&tab_id) {
        json!({
            "url": page.url,
            "title": page.title,
            "dialog": dialog,
            "note": native::dialog_blocked_error(&dialog),
        })
    } else if page.url == BLANK_URL {
        json!({ "url": BLANK_URL, "title": "", "elements": "", "text": "" })
    } else {
        let mut first = call(
            &view,
            "state",
            &[json!(mode), json!(full_text), part.clone()],
        )
        .await;
        let navigating = match &first {
            Err(error) => native::is_navigated_error(error),
            Ok(_) => manager
                .page(agent_id, &tab_id)
                .is_some_and(|current| current.loading),
        };
        if navigating {
            let _ = manager
                .wait_until_loaded(agent_id, &tab_id, LOAD_TIMEOUT)
                .await;
            if let Some(dialog) = manager.dialog(&tab_id) {
                page = manager.page(agent_id, &tab_id).unwrap_or_default();
                first = Ok(json!({
                    "url": page.url,
                    "title": page.title,
                    "dialog": dialog,
                    "note": native::dialog_blocked_error(&dialog),
                }));
            } else {
                call_page_settle_tab(manager, &tab_id, &view).await;
                page = manager.page(agent_id, &tab_id).unwrap_or_default();
                first = if page.url == BLANK_URL {
                    Ok(json!({ "url": BLANK_URL, "title": "", "elements": "", "text": "" }))
                } else {
                    call(&view, "state", &[json!(mode), json!(full_text), part]).await
                };
            }
        }
        first?
    };
    if let Some(viewport) = result.get_mut("viewport").and_then(Value::as_object_mut) {
        let fixed = manager.viewport(agent_id, &tab_id);
        let narrow = fixed.is_none()
            && viewport
                .get("width")
                .and_then(Value::as_u64)
                .is_some_and(|width| width < NARROW_VIEWPORT);
        viewport.insert(
            "fixed".into(),
            fixed.map_or(json!(false), |fixed| json!(fixed)),
        );
        if narrow {
            viewport.insert(
                "note".into(),
                json!("the pane is narrow, so the page may show its phone layout; browser_viewport with preset desktop lays it out wide"),
            );
        }
    }
    if let Value::Object(map) = &mut result {
        map.insert("tabId".into(), json!(tab_id));
        map.insert("loading".into(), json!(page.loading));
        map.insert("visible".into(), json!(manager.shown(agent_id, &tab_id)));
        if include_tabs || mode == "full" {
            map.insert(
                "tabs".into(),
                tabs(manager, agent_id)
                    .get("tabs")
                    .cloned()
                    .unwrap_or_default(),
            );
        }
    }
    Ok(result)
}

fn put(value: &mut Value, key: &str, field: Value) {
    if value.is_null() {
        *value = Value::Object(Map::new());
    }
    if let Value::Object(fields) = value {
        fields.insert(key.to_owned(), field);
    }
}

fn merge(mut action: Value, state: Value) -> Result<Value, String> {
    if let (Value::Object(target), Value::Object(source)) = (&mut action, state) {
        for (key, value) in source {
            target.entry(key).or_insert(value);
        }
    }
    Ok(action)
}

async fn wait_for_triggered_navigation(
    manager: &BrowserManager,
    agent_id: &str,
    tab_id: &str,
    view: &Tab,
    before_seq: u64,
    may_navigate: bool,
) {
    let is_loading = || {
        manager
            .page(agent_id, tab_id)
            .is_some_and(|page| page.loading)
    };
    if may_navigate && manager.nav_seq(tab_id) == before_seq && !is_loading() {
        manager
            .wait_for_nav_start(agent_id, tab_id, before_seq, NAV_START_WAIT)
            .await;
    }
    if manager.nav_seq(tab_id) != before_seq || is_loading() {
        let _ = manager
            .wait_until_loaded(agent_id, tab_id, LOAD_TIMEOUT)
            .await;
        if manager.dialog(tab_id).is_none() {
            call_page_settle_tab(manager, tab_id, view).await;
        }
    }
}

/// Gives the page one animation frame + microtask turn (capped at SETTLE_FRAME_MS)
/// so DOM mutations commit, then waits out any navigation that started.
async fn settle(manager: &BrowserManager, agent_id: &str, tab_id: &str, view: &Tab) {
    call_page_settle_tab(manager, tab_id, view).await;
    let _ = manager
        .wait_until_loaded(agent_id, tab_id, LOAD_TIMEOUT)
        .await;
}

async fn call_page_settle(view: &Tab) {
    let expr = format!("String(await window.__sikemux.settle({SETTLE_FRAME_MS}))");
    let _ = wait_page_helper(view, &expr, SETTLE_TIMEOUT).await;
}

async fn call_page_settle_tab(manager: &BrowserManager, tab_id: &str, view: &Tab) {
    tokio::select! {
        biased;
        _ = manager.wait_for_dialog(tab_id) => {}
        () = call_page_settle(view) => {}
    }
}

/// Call one of the page script's functions and parse what it returns. The
/// script always answers with a JSON string, because WebKit refuses to hand
/// back anything it cannot serialize.
pub(crate) async fn call(view: &Tab, function: &str, args: &[Value]) -> Result<Value, String> {
    unwrap_answer(page_answer(view, function, args).await?)
}

/// Runs an expression against `window.__sikemux` in the pre-injected helper world,
/// falling back to injecting `PAGE_SCRIPT` once if the world has not run it yet.
pub(crate) async fn wait_page_helper(
    view: &Tab,
    expr: &str,
    limit: Duration,
) -> Result<Option<String>, String> {
    let fast = format!("if (!window.__sikemux) return \"{NO_HELPER}\";\nreturn {expr};");
    match native::wait_helper(view, &fast, limit).await? {
        Some(raw) if raw == NO_HELPER => {
            native::wait_helper(view, &format!("{PAGE_SCRIPT}\nreturn {expr};"), limit).await
        }
        other => Ok(other),
    }
}

/// What one of the page script's functions answered, `ok` or `error`, before it is unwrapped.
async fn page_answer(view: &Tab, function: &str, args: &[Value]) -> Result<Value, String> {
    let answer = answer_of("window.__sikemux", function, args);
    let fast = format!("if (!window.__sikemux) return \"{NO_HELPER}\";\nreturn {answer};");
    let raw = native::run_helper(view, &fast).await?;
    let raw = if raw == NO_HELPER {
        native::run_helper(view, &format!("{PAGE_SCRIPT}\nreturn {answer};")).await?
    } else {
        raw
    };
    serde_json::from_str::<Value>(&raw)
        .map_err(|_| "the page returned an unreadable answer".to_string())
}

/// Read what the recorder kept for `function` ("network" or "console").
async fn read_records(view: &Tab, function: &str, args: &[Value]) -> Result<Value, String> {
    let raw = eval(view, &answer_of(RECORDS_SCRIPT.trim(), function, args)).await?;
    let outer: Value =
        serde_json::from_str(&raw).map_err(|_| "the page returned no answer".to_string())?;
    let inner = match outer {
        Value::String(text) => serde_json::from_str::<Value>(&text)
            .map_err(|_| "the page returned an unreadable answer".to_string())?,
        other => other,
    };
    unwrap_answer(inner)
}

fn answer_of(target: &str, function: &str, args: &[Value]) -> String {
    let args = args
        .iter()
        .map(|arg| serde_json::to_string(arg).unwrap_or_else(|_| "null".into()))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "JSON.stringify((() => {{ try {{ return {{ ok: ({target}).{function}({args}) }}; }} catch (error) {{ return {{ error: String((error && error.message) || error), missing: Boolean(error && error.missing) }}; }} }})())"
    )
}

fn unwrap_answer(inner: Value) -> Result<Value, String> {
    if let Some(error) = inner.get("error").and_then(Value::as_str) {
        return Err(error.to_owned());
    }
    inner
        .get("ok")
        .cloned()
        .ok_or_else(|| "the page returned no answer".to_string())
}

pub(crate) async fn eval(view: &Tab, script: &str) -> Result<String, String> {
    match tokio::time::timeout(EVAL_TIMEOUT, view.eval(script)).await {
        Ok(Ok(result)) if !result.is_empty() => Ok(result),
        Ok(_) => Err("the page did not answer, so it may not have loaded; browser_network's documents show whether its load failed".into()),
        Err(_) => Err("the page took over 10 s to answer, so a script is busy or a dialog holds it: answer any dialog with browser_dialog, or wait and try again".into()),
    }
}

fn area_rect(area: &Value) -> (f64, f64, f64, f64) {
    let side = |key: &str| area.get(key).and_then(Value::as_f64).unwrap_or(0.0);
    (side("left"), side("top"), side("width"), side("height"))
}

/// The visible part of the tab, only `area` of it, or with `height` the
/// whole page down to it.
pub(crate) async fn screenshot(
    view: &Tab,
    height: Option<f64>,
    area: Option<(f64, f64, f64, f64)>,
) -> Result<Vec<u8>, String> {
    #[cfg(target_os = "linux")]
    use crate::linux::page;
    #[cfg(target_os = "macos")]
    use crate::macos as page;
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    use crate::no_engine::page;
    #[cfg(windows)]
    use crate::windows::page;

    let (sender, receiver) = tokio::sync::oneshot::channel();
    let sender = std::sync::Mutex::new(Some(sender));
    view.run(move |webview| {
        let done: Box<dyn FnOnce(Result<Vec<u8>, String>) + Send> = Box::new(move |result| {
            if let Some(sender) = sender.locked().take() {
                let _ = sender.send(result);
            }
        });
        match height {
            Some(height) => page::full_page_jpeg(webview, height, MAX_PAGE_HEIGHT, done),
            None => page::snapshot_jpeg(webview, area, done),
        }
    });
    let limit = match height {
        Some(_) => FULL_PAGE_SHOT_TIMEOUT,
        None => EVAL_TIMEOUT,
    };
    match tokio::time::timeout(limit, receiver).await {
        Ok(Ok(result)) => result,
        Ok(Err(_)) => Err("screenshot was abandoned".into()),
        Err(_) if height.is_some() => Err("a whole-page screenshot took over 30 s; capture the visible part after browser_scroll, or one element by selector, instead".into()),
        Err(_) => Err("the screenshot took over 10 s, so the page is busy; wait for it with browser_wait and try again".into()),
    }
}

impl BrowserManager {
    /// Exports tab `tab_id` as a lossless PNG (either full page or visible viewport).
    pub async fn export_png(
        &self,
        agent_id: &str,
        tab_id: &str,
        full_page: bool,
    ) -> Result<Vec<u8>, String> {
        #[cfg(target_os = "linux")]
        use crate::linux::page;
        #[cfg(target_os = "macos")]
        use crate::macos as page;
        #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
        use crate::no_engine::page;
        #[cfg(windows)]
        use crate::windows::page;

        let view = self
            .loaded_view(agent_id, tab_id)
            .ok_or_else(|| "the tab is not loaded".to_string())?;
        let height = if full_page {
            call(&view, "pageHeight", &[])
                .await
                .ok()
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0)
        } else {
            0.0
        };
        let (sender, receiver) = tokio::sync::oneshot::channel();
        let sender = std::sync::Mutex::new(Some(sender));
        view.run(move |webview| {
            let done: Box<dyn FnOnce(Result<Vec<u8>, String>) + Send> = Box::new(move |result| {
                if let Some(sender) = sender.locked().take() {
                    let _ = sender.send(result);
                }
            });
            page::snapshot_png(webview, full_page, height, MAX_PAGE_HEIGHT, done);
        });
        let limit = if full_page {
            FULL_PAGE_SHOT_TIMEOUT
        } else {
            EVAL_TIMEOUT
        };
        match tokio::time::timeout(limit, receiver).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err("PNG export was abandoned".into()),
            Err(_) => Err("PNG export timed out".into()),
        }
    }

    /// Exports tab `tab_id` as a native vector PDF.
    pub async fn export_pdf(&self, agent_id: &str, tab_id: &str) -> Result<Vec<u8>, String> {
        #[cfg(target_os = "linux")]
        use crate::linux::page;
        #[cfg(target_os = "macos")]
        use crate::macos as page;
        #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
        use crate::no_engine::page;
        #[cfg(windows)]
        use crate::windows::page;

        let view = self
            .loaded_view(agent_id, tab_id)
            .ok_or_else(|| "the tab is not loaded".to_string())?;
        let height = call(&view, "pageHeight", &[])
            .await
            .ok()
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0);
        let (sender, receiver) = tokio::sync::oneshot::channel();
        let sender = std::sync::Mutex::new(Some(sender));
        view.run(move |webview| {
            let done: Box<dyn FnOnce(Result<Vec<u8>, String>) + Send> = Box::new(move |result| {
                if let Some(sender) = sender.locked().take() {
                    let _ = sender.send(result);
                }
            });
            page::export_pdf(webview, height, MAX_PAGE_HEIGHT, done);
        });
        match tokio::time::timeout(FULL_PAGE_SHOT_TIMEOUT, receiver).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err("PDF export was abandoned".into()),
            Err(_) => Err("PDF export timed out".into()),
        }
    }

    /// Captures a card thumbnail of a local artifact offscreen without opening a desk tab.
    pub async fn artifact_picture(&self, agent_id: &str, url: &str) -> Result<Vec<u8>, String> {
        let fixed = crate::viewport::Viewport::sized(1024, 640)?;
        self.private_picture_at(agent_id, url, fixed).await
    }

    /// A picture of `url` laid out at `fixed`, loaded again in a view of its own off screen, so
    /// the agent's tab and whatever the person is doing in it are left alone. The view is made
    /// on the first picture and kept, as making one holds up the window for a frame.
    pub async fn picture_at(
        &self,
        agent_id: &str,
        url: &str,
        fixed: crate::viewport::Viewport,
    ) -> Result<Vec<u8>, String> {
        self.picture_in(&self.picturer, false, agent_id, url, fixed, None)
            .await
    }

    /// [`Self::picture_at`] in a view of its own that keeps no cookies or storage and sees none
    /// of the desk's, for the pictures the core takes by itself.
    pub async fn private_picture_at(
        &self,
        agent_id: &str,
        url: &str,
        fixed: crate::viewport::Viewport,
    ) -> Result<Vec<u8>, String> {
        self.picture_in(&self.private_picturer, true, agent_id, url, fixed, None)
            .await
    }

    /// [`Self::private_picture_at`] cropped to the element `selector` finds, for a pin's spot.
    /// It refuses when the view lands off `url`'s page, as on a redirect to sign in, or the
    /// element is not there.
    pub async fn private_picture_of(
        &self,
        agent_id: &str,
        url: &str,
        fixed: crate::viewport::Viewport,
        selector: &str,
    ) -> Result<Vec<u8>, String> {
        self.picture_in(
            &self.private_picturer,
            true,
            agent_id,
            url,
            fixed,
            Some(selector),
        )
        .await
    }

    async fn picture_in(
        &self,
        picturer: &tokio::sync::Mutex<Option<crate::preview::Preview>>,
        private: bool,
        agent_id: &str,
        url: &str,
        fixed: crate::viewport::Viewport,
        selector: Option<&str>,
    ) -> Result<Vec<u8>, String> {
        let user_agent = fixed.user_agent().unwrap_or_else(crate::user_agent);
        let size = (f64::from(fixed.width), f64::from(fixed.height));
        let mut picturer = picturer.lock().await;
        let view = match picturer.as_mut() {
            Some(view) => {
                view.load(url, size, user_agent);
                view
            }
            None => picturer.insert(crate::preview::Preview::open(
                self.host(),
                agent_id,
                url,
                size,
                user_agent,
                private,
            )?),
        };
        let taken = async {
            view.loaded(LOAD_TIMEOUT).await?;
            call_page_settle(view.view()).await;
            let Some(selector) = selector else {
                return screenshot(view.view(), None, None).await;
            };
            let landed = call(view.view(), "pageAt", &[]).await?;
            let page = |url: &str| url.split(['?', '#']).next().unwrap_or(url).to_owned();
            if landed.as_str().map(page) != Some(page(url)) {
                return Err("the page went elsewhere, as to sign in".into());
            }
            let area = call(view.view(), "areaOf", &[json!({ "selector": selector })])
                .await
                .map_err(|_| "the pinned element is not on the page".to_string())?;
            call_page_settle(view.view()).await;
            screenshot(view.view(), None, Some(crate::pins::with_room(&area, size))).await
        }
        .await;
        view.view().hide();
        taken
    }

    pub fn page(&self, agent_id: &str, tab_id: &str) -> Option<super::TabPage> {
        self.agents
            .locked()
            .get(agent_id)
            .and_then(|agent| agent.strip.pages.get(tab_id).cloned())
    }

    /// Waits briefly for an async back/forward/reload to trigger provisional navigation.
    pub(crate) async fn wait_for_nav_start(
        &self,
        agent_id: &str,
        tab_id: &str,
        before_seq: u64,
        timeout: Duration,
    ) {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let notified = self.load_changed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.nav_seq(tab_id) != before_seq
                || self.page(agent_id, tab_id).is_some_and(|page| page.loading)
            {
                return;
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                return;
            }
        }
    }

    /// Resolves once the tab reports its load finished, or at the deadline.
    /// Wakes directly from `load_changed` instead of polling on a timer.
    pub async fn wait_until_loaded(&self, agent_id: &str, tab_id: &str, timeout: Duration) -> bool {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let load = self.load_changed.notified();
            let dialog = self.dialog_changed.notified();
            tokio::pin!(load);
            tokio::pin!(dialog);
            load.as_mut().enable();
            dialog.as_mut().enable();
            if self.dialog(tab_id).is_some() {
                return false;
            }
            match self.page(agent_id, tab_id) {
                Some(page) if !page.loading => return true,
                None => return false,
                _ => {}
            }
            let woke = tokio::select! {
                () = load => true,
                () = dialog => true,
                () = tokio::time::sleep_until(deadline) => false,
            };
            if !woke {
                return false;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(clippy::unwrap_used)]
    fn blind_fill_redaction_scrubs_outputs_errors_and_cleans_staged_files() {
        assert!(is_vault_ref("vault:vlt_123.password"));
        assert!(is_vault_ref("  vault:vlt_doc "));
        assert!(!is_vault_ref("regular input"));

        let secrets = vec![
            "4242 4242 4242 4242".to_owned(),
            "4242424242424242".to_owned(),
            "s3cr3t-token!".to_owned(),
        ];
        let mut payload = json!({
            "state": {
                "elements": "[1] Card 4242 4242 4242 4242",
                "console": ["Submitted 4242424242424242 with s3cr3t-token!"]
            },
            "error": "Failed typing s3cr3t-token!"
        });
        redact_value(&mut payload, &secrets);
        let serialized = serde_json::to_string(&payload).unwrap_or_default();
        assert!(!serialized.contains("4242 4242 4242 4242"));
        assert!(!serialized.contains("4242424242424242"));
        assert!(!serialized.contains("s3cr3t-token!"));

        let err = redact_text("page rejected 4242424242424242", &secrets);
        assert!(!err.contains("4242424242424242"));
        assert!(err.contains("••••••••"));

        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("nonce");
        std::fs::create_dir_all(&nested).unwrap();
        let staged = nested.join("passport.pdf");
        std::fs::write(&staged, b"secret-pdf").unwrap();
        assert!(staged.is_file());
        {
            let _guard = StagedFilesGuard(vec![staged.clone()]);
        }
        assert!(!staged.exists(), "staged document must be deleted on drop");
        assert!(
            !nested.exists(),
            "empty staging directory must be removed on drop"
        );
    }

    #[test]
    fn looking_at_the_page_with_no_tab_leaves_the_desk_shut() {
        assert!(!brings_the_desk_out("browser.state", false));
        assert!(!brings_the_desk_out("browser.page", false));
        assert!(brings_the_desk_out("browser.state", true));
        assert!(brings_the_desk_out("browser.navigate", false));
        assert!(brings_the_desk_out("browser.drive", false));
    }

    #[test]
    fn a_call_names_its_element_by_number_text_or_selector() {
        assert_eq!(
            element_target(&json!({ "text": "Save", "role": "button" }), "index"),
            json!({ "text": "Save", "role": "button" })
        );
        assert_eq!(
            element_target(&json!({ "selector": "#go", "role": "button" }), "index"),
            json!({ "selector": "#go" })
        );
        assert_eq!(
            element_target(&json!({ "x": 3, "y": 4 }), "index"),
            Value::Null
        );
        assert_eq!(
            element_target(&json!({ "fromIndex": 2, "text": "ignored" }), "fromIndex"),
            json!({ "index": 2 })
        );
    }

    #[test]
    fn typing_that_went_nowhere_or_doubled_up_is_called_out() {
        let after = |value: &str, replaced: bool| json!({ "value": value, "replaced": replaced });
        assert!(typing_missed("hello", &after("hello", true)).is_none());
        assert!(typing_missed("hello", &after("", true))
            .unwrap()
            .contains("still empty"));
        assert!(typing_missed("hello", &after("goodbye", true))
            .unwrap()
            .contains("does not hold"));
        assert!(
            typing_missed("adjunctive", &after("adjunctiveadjunctive", false))
                .unwrap()
                .contains("replace: true")
        );
        assert!(typing_missed("", &after("", true)).is_none());
        assert!(typing_missed(
            "secret",
            &json!({ "value": "\u{2022}\u{2022}", "valueLength": 6 })
        )
        .is_none());
        assert!(typing_missed(
            "alice@example.com",
            &json!({ "value": "", "consumed": true })
        )
        .is_none());
        assert_eq!(
            trimmed_expression("document.title;"),
            Some("document.title")
        );
        assert_eq!(trimmed_expression("document.title"), None);
    }

    #[test]
    fn a_fragment_change_is_told_apart_from_a_new_page() {
        assert!(crate::address::same_document(
            "https://a.test/doc",
            "https://a.test/doc#size"
        ));
        assert!(crate::address::same_document(
            "https://a.test/doc#a",
            "https://a.test/doc#b"
        ));
        assert!(!crate::address::same_document(
            "https://a.test/doc",
            "https://a.test/other#size"
        ));
        assert!(!crate::address::same_document(
            "https://a.test/doc#a",
            "https://a.test/doc"
        ));
    }

    #[test]
    fn an_annotated_picture_lists_only_the_elements_it_boxed() {
        let page =
            json!({ "elements": "[1] <a> Home (/)\n[12] <button> Save\n[2] <button> Hidden" });
        let listed = marked_elements(&page, &json!({ "marked": [12, 1] }));
        assert_eq!(listed, json!("[1] <a> Home (/)\n[12] <button> Save"));
    }

    /// A dispatched click is untrusted, and pages that check refuse it.
    #[test]
    fn clicks_and_keys_are_never_played_by_the_page_script() {
        for synthetic in [
            r#"Event("click""#,
            r#"Event("mousedown""#,
            r#"Event("keydown""#,
        ] {
            assert!(
                !PAGE_SCRIPT.contains(synthetic),
                "page.js dispatches {synthetic}"
            );
        }
    }

    /// The page script runs in a world of its own, which cannot see the
    /// globals the recorder leaves among the page's scripts.
    #[test]
    fn only_the_records_script_reads_the_recorder() {
        for global in ["__sikemuxNet", "__sikemuxConsole"] {
            assert!(!PAGE_SCRIPT.contains(global), "page.js reads {global}");
            assert!(
                RECORDS_SCRIPT.contains(global),
                "records.js misses {global}"
            );
        }
        assert!(
            answer_of(RECORDS_SCRIPT.trim(), "network", &[json!(5)]).contains("})).network(5) }")
        );
    }

    #[test]
    fn navigated_eval_error_produces_clear_navigated_result_and_dialog_error_matches_contract() {
        assert!(native::is_navigated_error(native::EVAL_NAVIGATED));
        assert!(native::is_navigated_error(
            "Execution context was destroyed."
        ));
        assert!(native::is_navigated_error(
            "the frame is no longer reachable"
        ));
        assert!(!native::is_navigated_error(
            "ReferenceError: x is not defined"
        ));

        let res = navigated_script_result(None);
        assert_eq!(res["navigated"], json!(true));
        assert_eq!(res["result"], Value::Null);
        assert!(res["note"]
            .as_str()
            .unwrap_or_default()
            .contains("navigated"));

        let dialog = crate::PageDialog {
            kind: "confirm",
            message: "Submit GST form?".into(),
            default_text: None,
            auth: None,
        };
        assert_eq!(
            native::dialog_blocked_error(&dialog),
            "blocked by confirm dialog: \"Submit GST form?\" — handle with browser_dialog or tab.dialog"
        );

        let auth = crate::AuthChallenge {
            scheme: "basic",
            host: "127.0.0.1".into(),
            port: Some(18006),
            realm: Some("NoVNC".into()),
            is_proxy: false,
            previous_failures: 0,
        };
        assert_eq!(auth.display_host(), "127.0.0.1:18006");
        let auth_dialog = auth.page_dialog(Some("operator".into()));
        assert_eq!(auth_dialog.kind, "auth");
        assert_eq!(auth_dialog.default_text.as_deref(), Some("operator"));
        assert!(native::dialog_blocked_error(&auth_dialog)
            .contains("blocked by HTTP basic auth challenge on 127.0.0.1:18006 (realm \"NoVNC\")"));

        assert_eq!(
            crate::parse_www_authenticate(r#"Basic realm="NoVNC Desk""#),
            ("basic", Some("NoVNC Desk".into()))
        );
        assert_eq!(
            crate::parse_www_authenticate(r#"Digest realm="Admin \"Zone\"", nonce="abc""#),
            ("digest", Some("Admin \"Zone\"".into()))
        );
        assert_eq!(crate::parse_www_authenticate("Basic"), ("basic", None));
    }

    #[test]
    fn preview_mobile_check_catches_desktop_only_overflow_and_passes_responsive_and_md_artifacts() {
        let rt = rquickjs::Runtime::new().unwrap();
        let ctx = rquickjs::Context::full(&rt).unwrap();

        let run_case = |viewport_attr: Option<(&str, bool)>,
                        desktop_sw: u64,
                        mobile_sw: u64,
                        body_overflow_x: &str,
                        elements_js: &str,
                        text_nodes_js: &str|
         -> Value {
            let meta_js = match viewport_attr {
                Some((content, auto)) => format!(
                    "{{ getAttribute: (k) => k === 'content' ? {} : null, hasAttribute: (k) => k === 'data-sikemux-auto' ? {} : false }}",
                    serde_json::to_string(content).unwrap(),
                    auto
                ),
                None => "null".to_owned(),
            };
            let mobile_script = preview_mobile_check_script(false);
            let (lint_raw, mobile_raw): (String, String) = ctx.with(|ctx| {
                let harness = format!(
                    r#"(() => {{
                    const makeEl = (spec) => {{
                        const el = {{
                            nodeType: 1,
                            tagName: (spec.tag || "DIV").toUpperCase(),
                            id: spec.id || "",
                            className: spec.className || "",
                            hidden: !!spec.hidden,
                            open: spec.open !== false,
                            textContent: spec.text || "",
                            parentElement: null,
                            _style: Object.assign({{
                                display: "block",
                                visibility: "visible",
                                opacity: "1",
                                overflowX: "visible",
                                pointerEvents: "auto",
                                fontSize: "16px",
                                color: "rgb(24, 24, 27)",
                                backgroundColor: "rgb(255, 255, 255)",
                                appearance: "none",
                                borderTopStyle: "solid",
                            }}, spec.style || {{}}),
                            _rect: Object.assign({{ left: 0, top: 0, right: 358, bottom: 40, width: 358, height: 40 }}, spec.rect || {{}}),
                            _attrs: spec.attrs || {{}},
                            getBoundingClientRect() {{ return this._rect; }},
                            getAttribute(k) {{ return this._attrs[k] ?? null; }},
                            closest(sel) {{
                                const tags = sel.toUpperCase().split(",").map((s) => s.trim());
                                for (let cur = this; cur; cur = cur.parentElement) {{
                                    if (tags.includes(cur.tagName)) return cur;
                                }}
                                return null;
                            }},
                            contains(other) {{
                                for (let cur = other; cur; cur = cur.parentElement) {{
                                    if (cur === this) return true;
                                }}
                                return false;
                            }},
                        }};
                        return el;
                    }};
                    globalThis.__buildScene = (vw, sw) => {{
                        const elements = ({elements_js}).map(makeEl);
                        const byId = Object.fromEntries(elements.filter((e) => e.id).map((e) => [e.id, e]));
                        const body = makeEl({{
                            tag: "BODY",
                            style: {{ overflowX: {body_overflow_x:?} }},
                            rect: {{ left: 0, top: 0, right: vw, bottom: 800, width: vw, height: 800 }},
                        }});
                        body.scrollWidth = sw;
                        const doc = makeEl({{
                            tag: "HTML",
                            rect: {{ left: 0, top: 0, right: vw, bottom: 800, width: vw, height: 800 }},
                        }});
                        doc.clientWidth = vw;
                        doc.scrollWidth = sw;
                        body.parentElement = doc;
                        for (let i = 0; i < elements.length; i++) {{
                            const spec = ({elements_js})[i];
                            elements[i].parentElement = spec.parent && byId[spec.parent] ? byId[spec.parent] : body;
                        }}
                        const textSpecs = {text_nodes_js};
                        const textNodes = textSpecs.map((t) => ({{
                            nodeValue: t.text,
                            parentElement: t.parent && byId[t.parent] ? byId[t.parent] : body,
                        }}));
                        body.querySelectorAll = (sel) => sel === "*" ? elements : [];
                        globalThis.window = globalThis;
                        globalThis.innerWidth = vw;
                        globalThis.NodeFilter = {{ SHOW_TEXT: 4 }};
                        globalThis.getComputedStyle = (el) => (el && el._style) || {{}};
                        globalThis.document = {{
                            documentElement: doc,
                            body,
                            fonts: [],
                            querySelector: (sel) => sel.includes("viewport") ? ({meta_js}) : null,
                            createTreeWalker: () => {{
                                let idx = 0;
                                return {{ nextNode: () => idx < textNodes.length ? textNodes[idx++] : null }};
                            }},
                        }};
                    }};
                    }})();"#
                );
                ctx.eval::<(), _>(harness.as_str()).unwrap();
                let run_lint = format!(
                    "__buildScene(1120, {desktop_sw}); (() => {{\n{PREVIEW_LINT_SCRIPT}\n}})()"
                );
                let lint_raw = ctx.eval::<String, _>(run_lint.as_str()).unwrap();
                let run_mobile = format!(
                    "__buildScene(390, {mobile_sw}); (() => {{\n{mobile_script}\n}})()"
                );
                let mobile_raw = ctx.eval::<String, _>(run_mobile.as_str()).unwrap();
                (lint_raw, mobile_raw)
            });

            let lint: Value = serde_json::from_str(&lint_raw).unwrap();
            let mobile: Value = serde_json::from_str(&mobile_raw).unwrap();
            let warnings = lint["warnings"].as_array().cloned().unwrap_or_default();
            let mut result = json!({});
            merge_mobile_check(&mut result, warnings, Some(mobile));
            result
        };

        // 1. Desktop-only overflowing HTML artifact (missing viewport + 900px fixed grid).
        let prepared_bad = sikemux_base::pages::prepare(
            "<!doctype html><html><head><title>Desktop Only</title></head><body><div class=\"dashboard-grid\" style=\"width:900px\">Wide</div></body></html>",
        );
        assert!(prepared_bad.contains("data-sikemux-auto"));
        let bad = run_case(
            Some(("width=device-width, initial-scale=1", true)),
            1120,
            900,
            "visible",
            r#"[{ tag: "DIV", id: "grid", className: "dashboard-grid", text: "Wide", rect: { left: 16, right: 916, width: 900, height: 200 } }]"#,
            r#"[{ parent: "grid", text: "Wide desktop dashboard metrics" }]"#,
        );
        assert_eq!(bad["mobileCheck"]["ok"], json!(false));
        assert_eq!(
            bad["mobileCheck"]["issues"],
            json!(["missingViewport", "mobileHorizontalOverflow"])
        );
        let bad_warnings = bad["warnings"].as_array().unwrap();
        assert!(bad_warnings.iter().any(|w| {
            w["kind"] == "mobileHorizontalOverflow"
                && w["overflowPx"] == 510
                && w["offenders"] == json!(["div#grid.dashboard-grid (900px)"])
        }));

        // 2. Clipped fixed-width card under body overflow-x:hidden + tiny prose text,
        //    while allowing a wide table inside an overflow-x:auto wrapper.
        let clipped = run_case(
            Some(("width=device-width, initial-scale=1", false)),
            1120,
            390,
            "hidden",
            r#"[
                { tag: "DIV", id: "wrap", className: "md-table-wrap", style: { overflowX: "auto" }, rect: { left: 16, right: 374, width: 358, height: 120 } },
                { tag: "TABLE", id: "tbl", parent: "wrap", text: "Col1 Col2", rect: { left: 16, right: 720, width: 704, height: 100 } },
                { tag: "DIV", id: "card", className: "pricing-card", text: "Plan", rect: { left: 16, right: 640, width: 624, height: 120 } },
                { tag: "P", id: "tiny", style: { fontSize: "10px" }, text: "Tiny text", rect: { left: 16, right: 374, width: 358, height: 40 } }
            ]"#,
            r#"[
                { parent: "tiny", text: "This body paragraph is intentionally rendered at ten pixels so the mobile readability check flags it cleanly." }
            ]"#,
        );
        assert_eq!(clipped["mobileCheck"]["ok"], json!(false));
        assert_eq!(
            clipped["mobileCheck"]["issues"],
            json!(["mobileClippedContent", "mobileSmallText"])
        );
        let clipped_warnings = clipped["warnings"].as_array().unwrap();
        assert!(clipped_warnings.iter().any(|w| {
            w["kind"] == "mobileClippedContent"
                && w["offenders"] == json!(["div#card.pricing-card (right 640px)"])
        }));
        assert!(clipped_warnings
            .iter()
            .any(|w| w["kind"] == "mobileSmallText" && w["bodyFontPx"].as_f64() == Some(10.0)));

        // 3. Clean responsive HTML + built-in Markdown artifact pass with zero mobile issues.
        let dir = tempfile::tempdir().unwrap();
        let md_path = dir.path().join("summary.md");
        std::fs::write(
            &md_path,
            "# Summary\n\nClean responsive write-up with a wide table.\n\n| A | B | C | D |\n| - | - | - | - |\n| 1 | 2 | 3 | 4 |\n",
        )
        .unwrap();
        let md_html = sikemux_base::pages::prepare(
            &sikemux_base::pages::build(&md_path, None, None).unwrap(),
        );
        assert!(md_html.contains("name=\"viewport\""));
        assert!(!md_html.contains("data-sikemux-auto"));
        let clean = run_case(
            Some(("width=device-width, initial-scale=1", false)),
            1120,
            390,
            "visible",
            r#"[
                { tag: "DIV", id: "wrap", className: "md-table-wrap", style: { overflowX: "auto" }, rect: { left: 16, right: 374, width: 358, height: 120 } },
                { tag: "TABLE", id: "tbl", parent: "wrap", text: "A B C D", rect: { left: 16, right: 640, width: 624, height: 100 } },
                { tag: "P", id: "bodyp", style: { fontSize: "16px" }, text: "Readable", rect: { left: 16, right: 374, width: 358, height: 48 } },
                { tag: "SPAN", id: "eyebrow", style: { fontSize: "11px" }, text: "REPORT", rect: { left: 16, right: 80, width: 64, height: 14 } }
            ]"#,
            r#"[
                { parent: "eyebrow", text: "REPORT" },
                { parent: "bodyp", text: "Clean responsive write-up rendered at sixteen pixels with an inner horizontally scrollable table wrapper." }
            ]"#,
        );
        assert_eq!(clean["mobileCheck"], json!({ "width": 390, "ok": true }));
        assert!(clean.get("warnings").is_none());

        // 4. Three-column HTML table & flex/grid prose columns that fit 390px horizontally
        //    without overflowing, yet crush multi-word prose into narrow vertical strips.
        let crushed = run_case(
            Some(("width=device-width, initial-scale=1", false)),
            1120,
            390,
            "visible",
            r#"[
                { tag: "TABLE", id: "cmp", rect: { left: 16, right: 374, width: 358, height: 220 } },
                { tag: "TD", id: "cell-short", parent: "cmp", text: "$12 / mo", style: { fontSize: "14px" }, rect: { left: 16, right: 120, width: 104, height: 32 } },
                { tag: "TD", id: "cell-crushed", parent: "cmp", text: "Runs on your awake Mac with residential IP and signed-in sessions", style: { fontSize: "14px", lineHeight: "19px" }, rect: { left: 120, right: 236, width: 116, height: 152 } },
                { tag: "DIV", id: "cards", style: { display: "grid" }, rect: { left: 16, right: 374, width: 358, height: 160 } },
                { tag: "DIV", id: "narrow-col", parent: "cards", text: "Multiple sentences squeezed inside a tiny column on phones", style: { fontSize: "14px", lineHeight: "19px" }, rect: { left: 16, right: 126, width: 110, height: 133 } }
            ]"#,
            r#"[]"#,
        );
        assert_eq!(crushed["mobileCheck"]["ok"], json!(false));
        assert_eq!(
            crushed["mobileCheck"]["issues"],
            json!(["mobileCrushedColumns"])
        );
        let crushed_warnings = crushed["warnings"].as_array().unwrap();
        assert!(crushed_warnings.iter().any(|w| {
            w["kind"] == "mobileCrushedColumns"
                && w["count"] == 2
                && w["offenders"]
                    == json!([
                        "td#cell-crushed (116px wide, ~8 lines)",
                        "div#narrow-col (110px wide, ~7 lines)"
                    ])
        }));

        // 5. Same prose stacked cleanly at <= 640px (full width) passes without warnings.
        let stacked = run_case(
            Some(("width=device-width, initial-scale=1", false)),
            1120,
            390,
            "visible",
            r#"[
                { tag: "TABLE", id: "cmp", rect: { left: 16, right: 374, width: 358, height: 180 } },
                { tag: "TD", id: "cell-stacked", parent: "cmp", text: "Runs on your awake Mac with residential IP and signed-in sessions", style: { display: "block", fontSize: "14px", lineHeight: "19px" }, rect: { left: 16, right: 374, width: 358, height: 48 } }
            ]"#,
            r#"[]"#,
        );
        assert_eq!(stacked["mobileCheck"], json!({ "width": 390, "ok": true }));
        assert!(stacked.get("warnings").is_none());
    }

    #[test]
    fn page_preview_lint_warns_when_used_declared_font_fails_or_stays_unloaded() {
        let run_fonts = |body_font: &str, fonts_js: &str| -> Vec<Value> {
            let rt = rquickjs::Runtime::new().unwrap();
            let ctx = rquickjs::Context::full(&rt).unwrap();
            let raw: String = ctx.with(|ctx| {
                let harness = format!(
                    r#"(() => {{
                        const doc = {{ scrollWidth: 1120, clientWidth: 1120, _style: {{ fontFamily: "{body_font}" }}, hasAttribute: () => false }};
                        const body = {{
                            scrollWidth: 1120,
                            _style: {{ fontFamily: "{body_font}", backgroundColor: "rgb(255, 255, 255)" }},
                            hasAttribute: () => false,
                            querySelectorAll: () => [],
                        }};
                        globalThis.window = globalThis;
                        globalThis.NodeFilter = {{ SHOW_TEXT: 4 }};
                        globalThis.getComputedStyle = (el) => (el && el._style) || {{}};
                        globalThis.document = {{
                            documentElement: doc,
                            body,
                            fonts: {fonts_js},
                            querySelector: (sel) => sel.includes("viewport") ? {{ hasAttribute: () => false, getAttribute: () => "width=device-width, initial-scale=1" }} : null,
                            createTreeWalker: () => ({{ nextNode: () => null }}),
                        }};
                    }})();
                    (() => {{
                        {PREVIEW_LINT_SCRIPT}
                    }})()"#
                );
                ctx.eval::<String, _>(harness.as_str()).unwrap()
            });
            let parsed: Value = serde_json::from_str(&raw).unwrap();
            parsed["warnings"].as_array().cloned().unwrap_or_default()
        };

        // 1. Used @font-face stuck "unloaded" (WebKit silent CSP/file:// fallback) warns explicitly.
        let unloaded = run_fonts(
            "'Figtree', sans-serif",
            r#"[{ family: '"Figtree"', status: "unloaded" }]"#,
        );
        assert!(
            unloaded.iter().any(|w| {
                w["kind"] == "failedFonts"
                    && w["fonts"] == json!(["Figtree"])
                    && w["message"].as_str().is_some_and(|m| m.contains("Figtree"))
            }),
            "{unloaded:?}"
        );

        // 2. Loaded family with another unused weight still "unloaded" produces no false positive.
        let loaded_with_extra_weight = run_fonts(
            "'Figtree', sans-serif",
            r#"[{ family: '"Figtree"', status: "loaded" }, { family: '"Figtree"', status: "unloaded" }]"#,
        );
        assert!(
            !loaded_with_extra_weight
                .iter()
                .any(|w| w["kind"] == "failedFonts"),
            "{loaded_with_extra_weight:?}"
        );

        // 3. Explicit "error" status always warns.
        let errored = run_fonts(
            "sans-serif",
            r#"[{ family: "BrokenFont", status: "error" }]"#,
        );
        assert!(
            errored
                .iter()
                .any(|w| w["kind"] == "failedFonts" && w["fonts"] == json!(["BrokenFont"])),
            "{errored:?}"
        );
    }
}
