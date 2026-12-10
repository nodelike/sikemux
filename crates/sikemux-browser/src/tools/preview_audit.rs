//! Preview page layout, viewport, prose, and mobile-width audit helpers.

use std::time::Duration;

use serde_json::{json, Value};

use super::put;

pub(super) const PAGE_PREVIEW_WIDTH: u64 = 1120;
pub(super) const PAGE_PREVIEW_HEIGHT: u64 = 800;
pub(super) const MOBILE_PREVIEW_WIDTH: u64 = 390;
pub(super) const MOBILE_PREVIEW_HEIGHT: u64 = 844;
pub(super) const MOBILE_CHECK_TIMEOUT: Duration = Duration::from_millis(800);
pub(super) const PAGE_VIEWPORT_HEIGHT: u64 = 600;
pub(super) const PAGE_SCRIPT_LIMIT: Duration = Duration::from_secs(20);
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

pub(super) fn audit_preview_text(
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

pub(super) fn real_email_masked(candidate: &str) -> Option<String> {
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
