// Runs inside a browser tab on behalf of the agent. Elements the agent may
// act on are numbered by `state` and looked up by that number afterwards.
// It runs in a script world of its own: it shares the page's DOM, but the
// page's scripts can neither see it nor replace the built-ins it uses.
(() => {
    if (window.__sikemux) return;
    const INTERACTIVE =
        'a[href], button, input, select, textarea, summary, label, [role="button"], [role="link"], [role="tab"], [role="menuitem"], [role="checkbox"], [role="radio"], [role="option"], [role="switch"], [role="textbox"], [role="combobox"], [contenteditable]:not([contenteditable="false"]), [onclick], [tabindex]:not([tabindex="-1"])';
    // Controls in their own right. Anything else in INTERACTIVE, such as a
    // label or a div with a click handler, may just be part of a control.
    const CONTROL = 'a[href], button, input, select, textarea, summary, iframe, frame, [role], [contenteditable]:not([contenteditable="false"])';
    const NON_TEXT_INPUTS = new Set(["checkbox", "radio", "button", "submit", "reset", "image", "file", "hidden"]);
    const TEXT_CAP = 2000;
    const FULL_TEXT_CAP = 40000;
    const MAX_FOUND = 30;
    const MAX_OFFSCREEN = 40;
    const MAX_MARK_SHARE = 0.4;
    const MAX_REMEMBERED = 2000;
    const CONTEXT_TEXT = 200;
    const IMPLICIT_ROLES = { A: "link", BUTTON: "button", SUMMARY: "button", SELECT: "combobox", TEXTAREA: "textbox", OPTION: "option" };
    const INPUT_ROLES = { checkbox: "checkbox", radio: "radio", button: "button", submit: "button", reset: "button", image: "button", range: "slider", search: "searchbox" };

    const compact = (value) => String(value ?? "").replace(/\s+/g, " ").trim();
    // An error saying what a call names is not on the page yet, which a page still drawing may show in a moment.
    const missing = (message) => Object.assign(new Error(message), { missing: true });
    const submitControl = (element) => {
        const control = element.closest("button, input");
        if (!control || control.disabled) return null;
        const type = (control.getAttribute("type") || (control.tagName === "BUTTON" ? "submit" : "text")).toLowerCase();
        return type === "submit" || type === "image" ? control : null;
    };
    const localHost = (host) => {
        const h = String(host || "").replace(/\.$/, "").toLowerCase();
        return h === "localhost" || h.endsWith(".localhost") || h === "[::1]" || h === "::1" || h.endsWith(".local") || h.startsWith("127.");
    };
    // A form read by its attributes, since a field named "action" or "method" hides the properties.
    const writeOfForm = (form, control) => {
        const method = ((control && control.getAttribute("formmethod")) || form.getAttribute("method") || "get").toUpperCase();
        if (method === "GET" || method === "DIALOG") return null;
        let url;
        try {
            url = new URL((control && control.getAttribute("formaction")) || form.getAttribute("action") || location.href, document.baseURI);
        } catch {
            return null;
        }
        if (!/^https?:$/.test(url.protocol) || localHost(url.hostname)) return null;
        return { method, origin: url.origin, path: url.pathname, query: url.search };
    };
    let passStyles = null;
    let passRects = null;
    const styleOf = (element) => {
        if (!passStyles) return getComputedStyle(element);
        let style = passStyles.get(element);
        if (!style) {
            style = getComputedStyle(element);
            passStyles.set(element, style);
        }
        return style;
    };
    const rawRectOf = (element) => {
        if (!passRects) return element.getBoundingClientRect();
        let rect = passRects.get(element);
        if (!rect) {
            rect = element.getBoundingClientRect();
            passRects.set(element, rect);
        }
        return rect;
    };
    const shown = (element) => {
        const rect = rawRectOf(element);
        if (rect.width < 1 || rect.height < 1) return false;
        const style = styleOf(element);
        return style.visibility !== "hidden" && style.display !== "none" && style.opacity !== "0";
    };
    const inViewport = (rect) => rect.bottom > 0 && rect.right > 0 && rect.top < innerHeight && rect.left < innerWidth;
    const offscreenBy = (rect) => {
        if (inViewport(rect)) return null;
        if (rect.bottom <= 0) return { side: "above", distance: -rect.bottom };
        if (rect.top >= innerHeight) return { side: "below", distance: rect.top - innerHeight };
        return { side: "to the side", distance: rect.right <= 0 ? -rect.right : rect.left - innerWidth };
    };
    const isFrame = (element) => element.tagName === "IFRAME" || element.tagName === "FRAME";
    // A frame from the same site can be read; another site's frame cannot.
    const frameDocument = (frame) => {
        try {
            return frame.contentDocument;
        } catch {
            return null;
        }
    };
    // Where an element's own viewport sits in the tab, summed over every frame
    // it is nested in, so a point inside a frame can be clicked from the top.
    const frameOffset = (element) => {
        let x = 0;
        let y = 0;
        for (let view = element.ownerDocument.defaultView; view && view !== window; ) {
            const frame = view.frameElement;
            if (!frame) break;
            const rect = rawRectOf(frame);
            const style = styleOf(frame);
            x += rect.left + frame.clientLeft + parseFloat(style.paddingLeft);
            y += rect.top + frame.clientTop + parseFloat(style.paddingTop);
            view = frame.ownerDocument.defaultView;
        }
        return { x, y };
    };
    const rectOf = (element) => {
        const rect = rawRectOf(element);
        const offset = frameOffset(element);
        return { left: rect.left + offset.x, top: rect.top + offset.y, right: rect.right + offset.x, bottom: rect.bottom + offset.y, width: rect.width, height: rect.height };
    };
    const elementAt = (x, y) => {
        let found = document.elementFromPoint(x, y);
        while (found) {
            let deeper = null;
            if (found.shadowRoot) {
                const offset = frameOffset(found);
                deeper = found.shadowRoot.elementFromPoint(x - offset.x, y - offset.y);
            } else if (isFrame(found)) {
                const inner = frameDocument(found);
                if (inner && inner.documentElement) {
                    const offset = frameOffset(inner.documentElement);
                    deeper = inner.elementFromPoint(x - offset.x, y - offset.y);
                }
            }
            if (!deeper || deeper === found) break;
            found = deeper;
        }
        return found;
    };
    const parentAcross = (node) => {
        if (node.parentElement) return node.parentElement;
        const root = node.getRootNode();
        if (root.host) return root.host;
        return (root.defaultView && root.defaultView.frameElement) || null;
    };
    const within = (inner, outer) => {
        for (let node = inner; node; node = parentAcross(node)) if (node === outer) return true;
        return false;
    };
    // The part of an element a person can see: its box cut by every scrolling
    // or clipping container around it, and by the viewport.
    const visibleRect = (element) => {
        let { left, top, right, bottom } = rectOf(element);
        let fixed = styleOf(element).position === "fixed";
        for (let node = parentAcross(element); node && left < right && top < bottom; node = parentAcross(node)) {
            const style = styleOf(node);
            const root = node === node.ownerDocument.documentElement || node === node.ownerDocument.body;
            const clips = isFrame(node) || (!fixed && !root && (style.overflowX !== "visible" || style.overflowY !== "visible"));
            if (isFrame(node)) fixed = false;
            if (clips) {
                const clip = rectOf(node);
                left = Math.max(left, clip.left);
                top = Math.max(top, clip.top);
                right = Math.min(right, clip.right);
                bottom = Math.min(bottom, clip.bottom);
            }
            if (style.position === "fixed") fixed = true;
        }
        left = Math.max(left, 0);
        top = Math.max(top, 0);
        right = Math.min(right, innerWidth);
        bottom = Math.min(bottom, innerHeight);
        return right - left >= 1 && bottom - top >= 1 ? { left, top, right, bottom, width: right - left, height: bottom - top } : null;
    };
    const sameControl = (element, top) => {
        if (!top) return false;
        const root = top === top.ownerDocument.documentElement || top === top.ownerDocument.body;
        if (within(top, element) || (!root && within(element, top))) return true;
        const topLabel = top.tagName === "LABEL" ? top : top.closest && top.closest("label");
        if (topLabel && topLabel.control === element) return true;
        const elLabel = element.tagName === "LABEL" ? element : element.closest && element.closest("label");
        if (elLabel && elLabel.control && within(top, elLabel.control)) return true;
        return false;
    };
    const CLICK_PROBES = [
        [0.5, 0.5],
        [0.5, 0.25],
        [0.5, 0.75],
        [0.25, 0.5],
        [0.75, 0.5],
        [0.2, 0.2],
        [0.8, 0.2],
        [0.2, 0.8],
        [0.8, 0.8],
    ];
    const probeUncovered = (element) => {
        const rect = visibleRect(element);
        if (!rect) return null;
        const clamp = (v, lo, hi) => (hi > lo ? Math.min(Math.max(v, lo), hi) : (lo + hi) / 2);
        const minX = Math.max(0, rect.left + (rect.width >= 2 ? 1 : 0));
        const maxX = Math.min(innerWidth - 1, rect.right - (rect.width >= 2 ? 1 : 0));
        const minY = Math.max(0, rect.top + (rect.height >= 2 ? 1 : 0));
        const maxY = Math.min(innerHeight - 1, rect.bottom - (rect.height >= 2 ? 1 : 0));
        for (const [across, down] of CLICK_PROBES) {
            const x = clamp(rect.left + rect.width * across, minX, maxX);
            const y = clamp(rect.top + rect.height * down, minY, maxY);
            if (sameControl(element, elementAt(x, y))) return { x, y };
        }
        return null;
    };
    const coverLayerRect = (top) => {
        for (let node = top; node && node !== document.body && node !== document.documentElement; node = parentAcross(node)) {
            const pos = styleOf(node).position;
            if (pos === "fixed" || pos === "sticky") {
                const r = rectOf(node);
                if (r.width < innerWidth * 0.9 || r.height < innerHeight * 0.9) return r;
            }
        }
        return rectOf(top);
    };
    const scrollClearOfCover = (element, coverRect) => {
        const scroller = scrollerOf(element);
        const elRect = rectOf(element);
        if (coverRect && scroller) {
            const vMoves = [];
            if (coverRect.top <= 4 && coverRect.bottom < innerHeight * 0.75) {
                vMoves.push(-(coverRect.bottom - elRect.top + 16));
            }
            if (coverRect.bottom >= innerHeight - 4 && coverRect.top > innerHeight * 0.25) {
                vMoves.push(elRect.bottom - coverRect.top + 16);
            }
            for (const dy of vMoves) {
                const prev = scroller.scrollTop;
                scroller.scrollTop = prev + dy;
                const hit = probeUncovered(element);
                if (hit) return hit;
                scroller.scrollTop = prev;
            }
            if (scroller.scrollWidth > scroller.clientWidth) {
                const hMoves = [];
                if (coverRect.right >= innerWidth - 4 && coverRect.left > innerWidth * 0.25) {
                    hMoves.push(elRect.right - coverRect.left + 16);
                }
                if (coverRect.left <= 4 && coverRect.right < innerWidth * 0.75) {
                    hMoves.push(-(coverRect.right - elRect.left + 16));
                }
                for (const dx of hMoves) {
                    const prev = scroller.scrollLeft;
                    scroller.scrollLeft = prev + dx;
                    const hit = probeUncovered(element);
                    if (hit) return hit;
                    scroller.scrollLeft = prev;
                }
            }
        }
        for (const block of ["start", "end"]) {
            element.scrollIntoView({ block, inline: "nearest", behavior: "instant" });
            const hit = probeUncovered(element);
            if (hit) return hit;
        }
        return null;
    };
    const coveringControl = (top) => {
        for (let node = top; node && node !== document.body && node !== document.documentElement; node = parentAcross(node)) {
            if (node.matches && node.matches(INTERACTIVE)) return node;
        }
        return top;
    };
    const reaches = (element, x, y) => sameControl(element, elementAt(x, y));
    const PROBES = [
        [0.5, 0.5],
        [0.2, 0.2],
        [0.8, 0.2],
        [0.2, 0.8],
        [0.8, 0.8],
    ];
    // Where the element shows through, or null when it is hidden, cut off or
    // lying under something else, such as a modal's backdrop.
    const onScreen = (element) => {
        if (element.closest("[inert], [aria-hidden='true']")) return null;
        const rect = visibleRect(element);
        if (!rect) return null;
        return PROBES.some(([across, down]) => reaches(element, rect.left + rect.width * across, rect.top + rect.height * down)) ? rect : null;
    };
    const openModal = () => {
        let modal = null;
        try {
            modal = document.querySelector("dialog:modal");
        } catch {
            modal = null;
        }
        return modal || [...document.querySelectorAll('[aria-modal="true"]')].find(shown) || null;
    };
    const focused = () => {
        let element = document.activeElement;
        while (element && isFrame(element)) {
            const inner = frameDocument(element);
            if (!inner || !inner.activeElement) break;
            element = inner.activeElement;
        }
        return element;
    };
    const describe = (element) => label(element) || element.tagName.toLowerCase();
    // Styled switches often hide the real checkbox inside the label or wrapper
    // a person clicks, so its state is read from there.
    const toggleOf = (element) => {
        if (element.tagName === "INPUT" || element.hasAttribute("aria-checked") || element.hasAttribute("aria-pressed")) return element;
        if (element.tagName === "LABEL" && element.control) return element.control;
        const inner = element.querySelectorAll('input[type="checkbox"], input[type="radio"], [role="switch"], [role="checkbox"]');
        return inner.length === 1 ? inner[0] : element;
    };
    const blindElements = new WeakSet();
    // What a field holds now, cut short; passwords and blind-filled fields never leave the page.
    const currentValue = (element) => {
        if (element.tagName === "SELECT") return compact(element.selectedOptions && element.selectedOptions[0] ? element.selectedOptions[0].textContent : element.value).slice(0, 80) || null;
        if (element.tagName !== "INPUT" && element.tagName !== "TEXTAREA") return null;
        if (["checkbox", "radio", "button", "submit", "reset", "image", "file", "hidden"].includes(element.type)) return null;
        if (!element.value) return null;
        if (element.type === "password" || blindElements.has(element)) return "•".repeat(Math.min(element.value.length, 12));
        return compact(element.value).slice(0, 80);
    };
    const label = (element) =>
        compact(
            element.getAttribute("aria-label") ||
                labelledBy(element) ||
                (element.labels && element.labels[0] && element.labels[0].innerText) ||
                element.placeholder ||
                element.innerText ||
                (!blindElements.has(element) && element.type !== "password" && element.value) ||
                element.title ||
                element.alt ||
                (isFrame(element) && element.src ? `frame from ${new URL(element.src, location.href).host}` : "") ||
                "",
        ).slice(0, 96);
    // Every name an element goes by, so it can be found by any of them.
    const names = (element) =>
        [
            element.getAttribute("aria-label"),
            labelledBy(element),
            element.labels && element.labels[0] && element.labels[0].innerText,
            element.placeholder,
            element.innerText,
            element.value,
            element.title,
            element.alt,
            element.getAttribute("name"),
            element.id,
        ]
            .map((value) => (typeof value === "string" ? compact(value).toLowerCase() : ""))
            .filter(Boolean);
    const labelledBy = (element) => {
        const ids = compact(element.getAttribute("aria-labelledby"));
        if (!ids) return "";
        return ids
            .split(" ")
            .map((id) => element.ownerDocument.getElementById(id))
            .filter(Boolean)
            .map((part) => part.innerText || part.textContent || "")
            .join(" ");
    };
    const roleOf = (element) => {
        const explicit = compact(element.getAttribute("role")).split(" ")[0];
        if (explicit) return explicit.toLowerCase();
        if (element.tagName === "INPUT") return INPUT_ROLES[element.type] || "textbox";
        return IMPLICIT_ROLES[element.tagName] || (element.isContentEditable ? "textbox" : element.tagName.toLowerCase());
    };
    const nestedRoots = (root) => {
        const extra = [];
        const doc = root.ownerDocument || root;
        const start = root === doc ? doc.documentElement : root;
        if (!start) return extra;
        const walker = doc.createTreeWalker(start, NodeFilter.SHOW_ELEMENT);
        if (start.shadowRoot || isFrame(start)) extra.push(start);
        for (let el = walker.nextNode(); el; el = walker.nextNode()) {
            if (el.shadowRoot || isFrame(el)) extra.push(el);
        }
        return extra;
    };
    // Open shadow roots and same-site frames hold the controls on many sites;
    // querySelectorAll on the document alone would miss every one of them.
    // Another site's frame is listed whole, to be clicked into.
    const interactive = (root, out) => {
        const controls = [...root.querySelectorAll(INTERACTIVE)];
        const extras = nestedRoots(root);
        if (!extras.length) {
            out.push(...controls);
            return out;
        }
        const merged = [...new Set([...controls, ...extras])].sort((a, b) =>
            a === b ? 0 : a.compareDocumentPosition(b) & Node.DOCUMENT_POSITION_FOLLOWING ? -1 : 1,
        );
        const controlSet = new Set(controls);
        for (const element of merged) {
            if (controlSet.has(element)) out.push(element);
            if (element.shadowRoot) interactive(element.shadowRoot, out);
            if (isFrame(element)) {
                const inner = frameDocument(element);
                if (inner) interactive(inner, out);
                else out.push(element);
            }
        }
        return out;
    };
    const refs = () => window.__sikemuxRefs || new Map();
    const numbering = () => window.__sikemuxNumbers || (window.__sikemuxNumbers = { ids: new WeakMap(), next: 0, seen: new Map() });
    const numberOf = (element) => {
        const numbers = numbering();
        if (!numbers.ids.has(element)) numbers.ids.set(element, numbers.next++);
        return numbers.ids.get(element);
    };
    const briefText = (node, budget) => {
        let text = "";
        const walker = node.ownerDocument.createTreeWalker(node, NodeFilter.SHOW_TEXT);
        for (let part = walker.nextNode(); part && text.length < budget; part = walker.nextNode()) text += ` ${part.data}`;
        return compact(text).slice(0, budget);
    };
    // A typed value is left out, so a field is still itself once filled in,
    // and so are numbers around it, which counters and clocks change on every
    // render.
    const identity = (element) => {
        const typed = currentValue(element) != null ? compact(element.value).toLowerCase() : null;
        const own = briefText(element, CONTEXT_TEXT);
        let context = "";
        for (let node = parentAcross(element), hops = 0; node && hops < 3 && !context; node = parentAcross(node), hops++) {
            const text = briefText(node, CONTEXT_TEXT);
            if (text !== own) context = text.replace(/\d+/g, "#");
        }
        return JSON.stringify([element.tagName, element.type || "", roleOf(element), ...names(element).filter((name) => name !== typed), context]);
    };
    // What each number the agent was shown named, so the number still finds
    // its element after the page swaps in a fresh copy of it.
    const remember = (id, element) => {
        const seen = numbering().seen;
        if (seen.has(id)) return;
        seen.set(id, { label: describe(element), identity: identity(element) });
        if (seen.size > MAX_REMEMBERED) seen.delete(seen.keys().next().value);
    };
    const refound = (index) => {
        const was = numbering().seen.get(index);
        if (!was) return null;
        listing();
        const same = [...refs().values()].filter((element) => element.isConnected && identity(element) === was.identity);
        return same.length === 1 ? same[0] : null;
    };
    const pick = (index) => {
        const element = refs().get(index);
        if (element && element.isConnected) return element;
        const numbers = window.__sikemuxNumbers;
        if (!numbers || index >= numbers.next) {
            const latest = numbers && numbers.next ? `; this page has handed out [0] to [${numbers.next - 1}]` : "; this page has not been read yet";
            throw new Error(`no element [${index}]${latest}. Numbers start again on every new page, so read browser_state or browser_find first`);
        }
        const again = refound(index);
        if (again) return again;
        const label = element ? describe(element) : numbers.seen.get(index)?.label;
        const was = label ? ` ("${label}")` : "";
        throw new Error(`no element [${index}]${was}: it has left the page or is hidden now, so read browser_state or browser_find again`);
    };
    // Elements named by a CSS selector, searched through open shadow roots and
    // same-site frames the way the element list is.
    const selected = (selector) => {
        const found = [];
        const search = (root) => {
            try {
                found.push(...root.querySelectorAll(selector));
            } catch {
                throw new Error(`"${selector}" is not a valid CSS selector`);
            }
            for (const element of nestedRoots(root)) {
                if (element.shadowRoot) search(element.shadowRoot);
                if (isFrame(element)) {
                    const inner = frameDocument(element);
                    if (inner) search(inner);
                }
            }
        };
        search(document);
        return found;
    };
    // An element outside the list, numbered so later calls can use it.
    const numberFor = (element) => {
        const id = numberOf(element);
        const current = window.__sikemuxRefs || (window.__sikemuxRefs = new Map());
        current.set(id, element);
        remember(id, element);
        return id;
    };
    const entry = (id, element) => {
        remember(id, element);
        const tag = element.tagName.toLowerCase();
        const parts = [`[${id}]`, `<${tag}${element.type ? ` type=${element.type}` : ""}${element.name ? ` name=${compact(element.name)}` : ""}>`];
        const text = label(element);
        if (text) parts.push(text);
        if (tag === "a") parts.push(`(${compact(element.getAttribute("href")).slice(0, 80)})`);
        const filled = currentValue(element);
        if (filled != null && filled !== text) parts.push(`value="${filled}"`);
        const toggle = toggleOf(element);
        const checked = toggle.getAttribute("aria-checked") ?? toggle.getAttribute("aria-pressed");
        if (toggle.checked || checked === "true") parts.push("[checked]");
        else if (checked === "mixed") parts.push("[mixed]");
        else if (toggle.type === "checkbox" || toggle.type === "radio" || checked === "false") parts.push("[unchecked]");
        const expanded = element.getAttribute("aria-expanded");
        if (expanded === "true") parts.push("[expanded]");
        if (expanded === "false") parts.push("[collapsed]");
        if (element.getAttribute("aria-selected") === "true") parts.push("[selected]");
        if (element.disabled || element.getAttribute("aria-disabled") === "true") parts.push("[disabled]");
        if (isFrame(element)) parts.push("(another site's frame: its inside cannot be read; click it or use x,y to reach in)");
        const key = parts.join(" ");
        const offscreen = offscreenBy(rectOf(element));
        return { key, line: offscreen ? `${key} [offscreen]` : key, offscreen };
    };
    // What sits around an element besides its own label, such as the row a
    // repeated Open button belongs to.
    const surroundings = (element) => {
        const own = compact(element.innerText || element.value || "");
        for (let node = parentAcross(element), hops = 0; node && hops < 3; node = parentAcross(node), hops++) {
            const text = briefText(node, 120);
            if (text && text !== own) return compact(own ? text.replace(own, " ") : text).slice(0, 48);
        }
        return "";
    };
    // Entry lines for a list of numbered elements, with what sits around the
    // ones that would otherwise read the same.
    const lines = (pairs) => {
        const entries = pairs.map(([id, element]) => entry(id, element));
        const same = (one) => one.key.replace(/^\[\d+\] /, "");
        const counts = new Map();
        for (const one of entries) counts.set(same(one), (counts.get(same(one)) || 0) + 1);
        return entries
            .map((one, at) => {
                const around = counts.get(same(one)) > 1 ? surroundings(pairs[at][1]) : "";
                return around ? `${one.line} · ${around}` : one.line;
            })
            .join("\n");
    };
    const OVERLAY_CANDIDATES =
        'dialog[open], [aria-modal="true"], [role="dialog"], [role="alertdialog"], [role="menu"], [role="listbox"], [role="tooltip"], [style*="fixed"], [style*="sticky"], [style*="z-index"], header, nav, aside, footer';
    const rectsOverlap = (a, b) => a.left < b.right && a.right > b.left && a.top < b.bottom && a.bottom > b.top;
    // Fixed, sticky, modal or popover layers currently visible in the viewport.
    const activeOverlays = () => {
        const overlays = [];
        const candidates = new Set(document.querySelectorAll(OVERLAY_CANDIDATES));
        try {
            for (const el of document.querySelectorAll(":popover-open")) candidates.add(el);
        } catch {}
        if (document.body) {
            for (const child of document.body.children) {
                if (child.tagName !== "SIKEMUX-OVERLAY") candidates.add(child);
            }
        }
        for (const el of candidates) {
            if (el.tagName === "SIKEMUX-OVERLAY") continue;
            const style = styleOf(el);
            if (style.display === "none" || style.visibility === "hidden" || style.opacity === "0" || style.pointerEvents === "none") continue;
            const pos = style.position;
            const isLayer = pos === "fixed" || pos === "sticky" || el.matches('dialog[open], [aria-modal="true"], [role="dialog"], [role="alertdialog"], [role="menu"], [role="listbox"]') || (pos === "absolute" && Number(style.zIndex) > 0);
            if (!isLayer) continue;
            const rect = rawRectOf(el);
            if (rect.width >= 1 && rect.height >= 1 && inViewport(rect)) overlays.push({ el, rect });
        }
        return overlays;
    };
    // Lying under a modal, a banner or a menu, or shut off by the page.
    const covered = (element, modal, overlays) => {
        if (element.closest("[inert], [aria-hidden='true']")) return true;
        if (modal && !within(element, modal)) return true;
        const own = rectOf(element);
        if (!inViewport(own)) return false;
        const hitsOverlay = overlays.some(({ el, rect }) => el !== element && !within(element, el) && !within(el, element) && rectsOverlap(own, rect));
        if (!hitsOverlay) return false;
        const rect = visibleRect(element);
        return Boolean(rect) && !PROBES.some(([across, down]) => reaches(element, rect.left + rect.width * across, rect.top + rect.height * down));
    };
    // An element keeps its number for as long as it stays on the page, so a
    // number read a moment ago never lands on a neighbour after a re-render.
    // Covered elements and the parts of a listed control keep a number but are
    // left out of the list.
    const listing = () => {
        passStyles = new WeakMap();
        passRects = new WeakMap();
        try {
            const listed = new Map();
            const current = new Map();
            const present = interactive(document, []).filter(shown);
            const modal = openModal();
            const overlays = activeOverlays();
            const reachable = new Set(present.filter((element) => !covered(element, modal, overlays)));
            const insideReachable = (element) => {
                for (let node = parentAcross(element); node; node = parentAcross(node)) if (reachable.has(node)) return true;
                return false;
            };
            const partOfAnother = (element) =>
                (!element.matches(CONTROL) && insideReachable(element)) || (element.tagName === "LABEL" && reachable.has(element.control));
            for (const element of present) {
                const id = numberOf(element);
                current.set(id, element);
                if (reachable.has(element) && !partOfAnother(element)) listed.set(id, entry(id, element));
            }
            window.__sikemuxRefs = current;
            return listed;
        } finally {
            passStyles = null;
            passRects = null;
        }
    };
    const pageLines = () =>
        String((document.body && document.body.innerText) || "")
            .split("\n")
            .map(compact)
            .filter(Boolean);
    const clip = (text, cap) => (text.length > cap ? `${text.slice(0, cap)}…` : text);
    // The part of `text` a read asks for: `chars` around the first place `around`
    // shows, or the last `tail` characters. Null when it asks for neither.
    const excerpt = (text, read) => {
        if (!read) return null;
        if (read.tail != null) {
            const from = Math.max(0, text.length - read.tail);
            return { text: (from > 0 ? "…" : "") + text.slice(from), textLength: text.length, textCut: undefined };
        }
        if (read.around == null) return null;
        const at = text.toLowerCase().indexOf(compact(read.around).toLowerCase());
        if (at < 0) return { text: "", textLength: text.length, textCut: undefined, note: `"${read.around}" is not in the text` };
        const from = Math.max(0, at - Math.floor(read.chars / 2));
        const to = Math.min(text.length, from + read.chars);
        return { text: (from > 0 ? "…" : "") + text.slice(from, to) + (to < text.length ? "…" : ""), textAt: at, textLength: text.length, textCut: undefined };
    };
    const without = (lines, taken) => {
        const counts = new Map();
        for (const line of taken) counts.set(line, (counts.get(line) || 0) + 1);
        return lines.filter((line) => {
            const left = counts.get(line) || 0;
            if (left) counts.set(line, left - 1);
            return !left;
        });
    };
    // Every element in view is kept, but only the offscreen ones nearest the
    // view, so a long page does not flood the report; the rest are counted.
    const trim = (entries) => {
        const nearest = entries
            .filter(([, listedEntry]) => listedEntry.offscreen)
            .sort(([, a], [, b]) => a.offscreen.distance - b.offscreen.distance);
        const dropped = new Set(nearest.slice(MAX_OFFSCREEN).map(([id]) => id));
        return { kept: entries.filter(([id]) => !dropped.has(id)), dropped: nearest.slice(MAX_OFFSCREEN) };
    };
    const offscreenNote = (dropped, what) => {
        const sides = new Map();
        for (const [, listedEntry] of dropped) sides.set(listedEntry.offscreen.side, (sides.get(listedEntry.offscreen.side) || 0) + 1);
        const split = ["above", "below", "to the side"].filter((side) => sides.has(side)).map((side) => `${sides.get(side)} ${side}`);
        return `${dropped.length} more ${what} offscreen and not listed (${split.join(", ")}); scroll toward them or use browser_find`;
    };
    // Numbers the agent has not been shown yet are only listed once they come
    // into view or change, and only numbers it was shown are reported removed.
    const changes = (last, listed, lines) => {
        const found = {};
        const moved = new Set([...listed].filter(([id, now]) => !last.listed.has(id) || last.listed.get(id).key !== now.key).map(([id]) => id));
        const unseen = [...listed].filter(([id, now]) => !last.shown.has(id) && (!now.offscreen || moved.has(id)));
        const { kept, dropped } = trim(unseen);
        const keptIds = new Set(kept.map(([id]) => id));
        const elements = [...listed].filter(([id]) => keptIds.has(id) || (last.shown.has(id) && moved.has(id)));
        const removed = [...last.shown].filter((id) => !listed.has(id));
        const added = without(lines, last.lines).join("\n");
        const gone = without(last.lines, lines).join("\n");
        if (elements.length) found.elements = elements.map(([, now]) => now.line).join("\n");
        if (dropped.length) found.offscreen = offscreenNote(dropped, "new elements are");
        if (removed.length) found.removed = removed;
        if (added) found.textAdded = clip(added, TEXT_CAP);
        if (gone) found.textRemoved = clip(gone, TEXT_CAP);
        const shown = new Set([...[...last.shown].filter((id) => listed.has(id)), ...elements.map(([id]) => id)]);
        return { found: Object.keys(found).length ? found : "none", shown };
    };
    const matching = (query, role) => {
        const wanted = compact(query).toLowerCase();
        const wantedRole = role ? compact(role).toLowerCase() : null;
        const listed = listing();
        const candidates = [...refs()].filter(([id, element]) => listed.has(id) && (!wantedRole || roleOf(element) === wantedRole));
        const exact = candidates.filter(([, element]) => names(element).includes(wanted));
        const found = exact.length ? exact : candidates.filter(([, element]) => names(element).some((name) => name.includes(wanted)));
        return found.filter(([, element]) => !found.some(([, other]) => other !== element && within(other, element)));
    };
    // Elements that show the words themselves outside any control, such as a
    // heading, a caption or a clickable card that is a plain div.
    const textHolders = (query) => {
        const wanted = compact(query).toLowerCase();
        const first = wanted.split(" ")[0];
        const holders = [];
        if (!wanted || !document.body) return holders;
        const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
        for (let node = walker.nextNode(); node && holders.length < MAX_FOUND; node = walker.nextNode()) {
            if (!node.data.toLowerCase().includes(first)) continue;
            let holder = node.parentElement;
            for (let hops = 0; holder && hops < 3 && !compact(holder.innerText).toLowerCase().includes(wanted); hops++) holder = holder.parentElement;
            if (!holder || holder === document.body || holders.includes(holder) || !compact(holder.innerText).toLowerCase().includes(wanted) || !shown(holder)) continue;
            holders.push(holder);
        }
        const deepest = holders.filter((holder) => !holders.some((other) => other !== holder && within(other, holder)));
        const exact = deepest.filter((holder) => compact(holder.innerText).toLowerCase() === wanted);
        return (exact.length ? exact : deepest).map((holder) => [numberFor(holder), holder]);
    };
    const isFillable = (element) => {
        if (!element) return false;
        if (element.tagName === "TEXTAREA" || element.tagName === "SELECT") return true;
        if (element.tagName === "INPUT") return !NON_TEXT_INPUTS.has((element.type || "text").toLowerCase());
        if (element.isContentEditable) return true;
        const role = roleOf(element);
        return role === "textbox" || role === "searchbox" || role === "combobox" || role === "spinbutton";
    };
    const controlOfLabel = (element) => {
        if (!element) return null;
        const lbl = element.tagName === "LABEL" ? element : element.closest && element.closest("label");
        if (!lbl) return null;
        if (lbl.control && isFillable(lbl.control)) return lbl.control;
        const inner = [...lbl.querySelectorAll('input, textarea, select, [contenteditable]:not([contenteditable="false"])')].filter(isFillable);
        return inner.length === 1 ? inner[0] : null;
    };
    const unwrapForType = (element) => (isFillable(element) ? element : controlOfLabel(element) || element);
    const CSS_PSEUDO = /:(?:first|last|nth|only|not|is|where|has|checked|disabled|enabled|focus|hover|active|empty|root|target|visited|link|placeholder-shown|required|optional|valid|invalid)/i;
    const looksLikeSelector = (text) => {
        if (typeof text !== "string") return false;
        const s = text.trim();
        if (!s || s.length > 512) return false;
        if (/^(?:[#\.][a-zA-Z_-]|\[[^\]]+\])/.test(s)) return true;
        if (/^[a-zA-Z*][\w-]*(?:[#\.][a-zA-Z_-][\w-]*|\[[^\]]+\])/.test(s)) return true;
        if (/[>+~]/.test(s) && /^[a-zA-Z0-9_*#.\[\]="':()\-,\s>+~]+$/.test(s)) return true;
        if (CSS_PSEUDO.test(s) || s.includes("::")) return true;
        if (/\s+(?:[#\.][a-zA-Z_-]|\[[^\]]+\]|[a-zA-Z][\w-]*(?:[#\.][a-zA-Z_-]|\[[^\]]+\]))/.test(s)) return true;
        return false;
    };
    // The numbered elements a call names by `selector` or `text`, and what to
    // say when that is not exactly one.
    const named = (target, fillable = false) => {
        if (target.selector != null) {
            const found = selected(target.selector)
                .filter(shown)
                .map((element) => [numberFor(element), element]);
            return { found, none: `nothing shown matches "${target.selector}"`, many: `${found.length} shown elements match "${target.selector}"`, narrower: "a narrower selector" };
        }
        if (target.text == null) return null;
        const selectorLike = !target.role && looksLikeSelector(target.text);
        if (selectorLike) {
            try {
                const bySel = selected(target.text).filter(shown);
                if (bySel.length) {
                    const found = bySel.map((element) => [numberFor(element), element]);
                    return { found, none: `nothing shown matches "${target.text}"`, many: `${found.length} shown elements match "${target.text}"`, narrower: "a narrower selector" };
                }
            } catch {}
        }
        const scope = target.role ? ` with role ${target.role}` : "";
        const labelled = matching(target.text, target.role);
        const found = labelled.length || target.role ? labelled : textHolders(target.text);
        const otherRoles = target.role && !found.length ? matching(target.text, null) : [];
        const hint = otherRoles.length
            ? `; these have that text with another role:\n${lines(otherRoles.slice(0, 10))}`
            : selectorLike
              ? "; try browser_find or browser_state"
              : "; try browser_find with part of the words";
        const none = selectorLike
            ? `nothing shown matches selector or text "${target.text}"${hint}`
            : `nothing${scope} shows or is labelled "${target.text}"${hint}`;
        return { found, none, many: `${found.length} elements${scope} match "${target.text}"`, narrower: "a role or fuller text" };
    };
    const narrowFillable = (found) => {
        const deduped = [];
        const seen = new Set();
        for (const [, raw] of found) {
            const element = unwrapForType(raw);
            if (!element || seen.has(element)) continue;
            seen.add(element);
            deduped.push([numberFor(element), element]);
        }
        if (deduped.length <= 1) return deduped;
        const onlyFillable = deduped.filter(([, element]) => isFillable(element));
        return onlyFillable.length ? onlyFillable : deduped;
    };
    const centre = (element) => {
        const rect = rectOf(element);
        return { x: rect.left + rect.width / 2, y: rect.top + rect.height / 2 };
    };
    const selectContents = (element) => {
        if (element.tagName === "INPUT" || element.tagName === "TEXTAREA") {
            element.select();
            return element.value.length > 0;
        }
        const range = element.ownerDocument.createRange();
        range.selectNodeContents(element);
        const selection = element.ownerDocument.defaultView.getSelection();
        selection.removeAllRanges();
        selection.addRange(range);
        return compact(element.textContent).length > 0;
    };
    const setNativeValue = (element, value) => {
        const proto =
            element.tagName === "TEXTAREA"
                ? HTMLTextAreaElement.prototype
                : element.tagName === "SELECT"
                  ? HTMLSelectElement.prototype
                  : HTMLInputElement.prototype;
        const setter = Object.getOwnPropertyDescriptor(proto, "value")?.set;
        if (setter) setter.call(element, value);
        else element.value = value;
    };
    let typingSession = null;
    const typingContainer = (element) => {
        let best = element.parentElement || element;
        for (let node = element.parentElement, hops = 0; node && hops < 3; node = node.parentElement, hops++) {
            if (node === node.ownerDocument.body || node === node.ownerDocument.documentElement) break;
            best = node;
            if (node.matches("form, tr, ul, ol, fieldset, [role='combobox'], [role='listbox']")) break;
        }
        return best;
    };
    const startTypingSession = (element) => {
        if (typingSession) typingSession.cleanup();
        typingSession = null;
        if (!element || isFrame(element)) return;
        const doc = element.ownerDocument;
        const container = typingContainer(element);
        const onInput = (event) => {
            if (event.target === element || within(event.target, element)) session.sawInput = true;
        };
        const session = {
            element,
            container,
            textBefore: container ? compact(container.innerText || container.textContent || "").toLowerCase() : "",
            sawInput: false,
            mutated: false,
            observer: null,
            cleanup() {
                doc.removeEventListener("beforeinput", onInput, true);
                doc.removeEventListener("input", onInput, true);
                if (this.observer) {
                    this.observer.disconnect();
                    this.observer = null;
                }
            },
        };
        doc.addEventListener("beforeinput", onInput, true);
        doc.addEventListener("input", onInput, true);
        if (container && typeof MutationObserver === "function") {
            session.observer = new MutationObserver(() => {
                session.mutated = true;
            });
            session.observer.observe(container, { childList: true, subtree: true, characterData: true });
        }
        typingSession = session;
    };
    const describeOption = (option) => {
        const text = compact(option.textContent || option.label || "");
        return text && text !== option.value ? `"${text}" (${option.value})` : `"${option.value}"`;
    };
    const matchOption = (select, wanted) => {
        const raw = String(wanted ?? "");
        const trimmed = compact(raw);
        const lower = trimmed.toLowerCase();
        const options = [...select.options];
        const exact =
            options.find((opt) => opt.value === raw) ||
            options.find((opt) => compact(opt.textContent) === trimmed || compact(opt.label) === trimmed);
        if (exact) return exact;
        const ciMatches = options.filter(
            (opt) =>
                opt.value.trim().toLowerCase() === lower ||
                compact(opt.textContent).toLowerCase() === lower ||
                compact(opt.label).toLowerCase() === lower,
        );
        const ciEnabled = ciMatches.filter((opt) => !opt.disabled);
        if (ciEnabled.length === 1) return ciEnabled[0];
        if (ciMatches.length === 1) return ciMatches[0];
        if (lower) {
            const partial = options.filter(
                (opt) =>
                    !opt.disabled &&
                    (compact(opt.textContent).toLowerCase().includes(lower) ||
                        compact(opt.label).toLowerCase().includes(lower) ||
                        opt.value.toLowerCase().includes(lower)),
            );
            if (partial.length === 1) return partial[0];
            if (partial.length > 1) {
                throw new Error(
                    `multiple options match "${raw}": ${partial.slice(0, 10).map(describeOption).join(", ")}`,
                );
            }
        }
        throw new Error(
            `no option matching "${raw}"; the options are: ${options.slice(0, 30).map(describeOption).join(", ")}`,
        );
    };

    // What the agent draws over the page: a pointer that follows its actions,
    // a ripple where it clicks, boxes and captions it places. The layer ignores
    // the pointer, so clicks and hit tests pass straight through it.
    const OVERLAY_STYLE = [
        ":host { all: initial; }",
        ":host([aside]) .layer * { pointer-events: none !important; }",
        ".layer { position: fixed; inset: 0; pointer-events: none; z-index: 2147483647; font: 600 12px/1.3 -apple-system, system-ui, sans-serif; }",
        ".layer.quiet .pointer, .layer.quiet .ripple, .layer.quiet .hover, .layer.quiet .hover-tag { visibility: hidden; }",
        ".pointer { position: absolute; left: 0; top: 0; width: 18px; height: 18px; margin: -2.1px 0 0 -2.1px; transition: transform 220ms cubic-bezier(.2,.7,.3,1), opacity 400ms; opacity: 0; }",
        ".pointer.shown { opacity: 1; }",
        // The shadow falls along the arrow's own diagonal; a straight-down one makes it look lopsided.
        ".pointer svg { display: block; overflow: visible; filter: drop-shadow(1px 1px 2px rgba(0, 0, 0, .28)); }",
        ".ripple { position: absolute; width: 36px; height: 36px; margin: -18px 0 0 -18px; border-radius: 50%; border: 2px solid #a277ff; background: rgba(162, 119, 255, .1); animation: ripple 520ms ease-out forwards; }",
        "@keyframes ripple { from { transform: scale(.3); opacity: 1; } to { transform: scale(1.4); opacity: 0; } }",
        ".box { position: absolute; border: 2px solid #ff4f7b; border-radius: 3px; }",
        ".box.marks { border-width: 1px; }",
        ".tag { position: absolute; left: -2px; bottom: 100%; margin-bottom: 2px; padding: 1px 5px; border-radius: 3px; background: #ff4f7b; color: #fff; white-space: nowrap; max-width: 320px; overflow: hidden; text-overflow: ellipsis; }",
        ".box.marks .tag { bottom: auto; top: 0; margin: 0; padding: 0 3px; font-size: 10px; border-radius: 0 0 3px 0; }",
        ".snip { position: absolute; inset: 0; pointer-events: auto; cursor: crosshair; }",
        ".snip-box { position: absolute; border: 1.5px solid var(--snip); border-radius: 2px; background: color-mix(in srgb, var(--snip) 8%, transparent); box-shadow: 0 0 0 100vmax rgba(0, 0, 0, .12); }",
        ".snip-box.taken { box-shadow: none; animation: taken 520ms ease-out forwards; }",
        "@keyframes taken { from { background: color-mix(in srgb, var(--snip) 40%, transparent); } to { background: transparent; border-color: transparent; } }",
        ".hover { position: absolute; border: 1.5px solid var(--snip); border-radius: 4px; background: color-mix(in srgb, var(--snip) 10%, transparent); pointer-events: none; }",
        ".hover-tag { position: absolute; padding: 2px 7px; border-radius: 5px; background: var(--pin-ground, #1c1b21); border: 1px solid var(--pin-line, #2c2b33); color: var(--pin-ink, #e7e5ef); font: 500 11px/1.35 Figtree, -apple-system, system-ui, sans-serif; white-space: nowrap; max-width: 340px; overflow: hidden; text-overflow: ellipsis; box-shadow: 0 4px 12px rgba(0, 0, 0, .3); pointer-events: none; }",
        ".hover-tag .dim { color: var(--pin-quiet, #8b8898); margin-left: 5px; }",
        ".draft-ring { position: absolute; border: 1.5px solid var(--pin-accent); border-radius: 6px; background: color-mix(in srgb, var(--pin-accent) 7%, transparent); pointer-events: auto; cursor: pointer; }",
        ".draft-badge { position: absolute; min-width: 20px; height: 20px; padding: 0 5px; margin: -10px 0 0 -10px; box-sizing: border-box; border-radius: 10px; background: var(--pin-accent); color: #fff; font: 600 11px/20px Figtree, -apple-system, system-ui, sans-serif; text-align: center; box-shadow: 0 0 0 2px var(--pin-ground, #1c1b21), 0 2px 8px rgba(0, 0, 0, .35); pointer-events: auto; cursor: pointer; }",
        ".unanchored-tray { position: fixed; top: 10px; right: 10px; display: flex; flex-direction: column; align-items: flex-end; gap: 6px; max-width: 260px; pointer-events: none; z-index: 2; }",
        ".unanchored-pill { position: static !important; max-width: 240px; overflow: hidden; text-overflow: ellipsis; }",
        ".edit-bar { position: absolute; display: flex; align-items: center; gap: 4px; padding: 4px; border-radius: 8px; background: var(--pin-ground, #1c1b21); border: 1px solid var(--pin-line, #2c2b33); box-shadow: 0 8px 24px rgba(0, 0, 0, .38); pointer-events: auto; }",
        ".edit-bar button { all: unset; height: 24px; padding: 0 9px; border-radius: 5px; font: 500 11.5px/24px Figtree, -apple-system, system-ui, sans-serif; color: var(--pin-ink, #e7e5ef); cursor: pointer; }",
        ".edit-bar button:hover { background: rgba(255, 255, 255, .08); }",
        ".edit-bar button.primary { background: color-mix(in srgb, var(--pin-accent, #a277ff) 20%, transparent); color: var(--pin-accent, #a277ff); }",
        ".edit-bar button.danger { color: #ff6b7a; }",
        ".ring { position: absolute; border: 1.5px dashed var(--pin-accent); border-radius: 6px; pointer-events: auto; cursor: pointer; }",
        ".pill, .float { font: 500 12px/1.4 Figtree, -apple-system, system-ui, sans-serif; color: var(--pin-ink); background: var(--pin-ground); border: 1px solid var(--pin-line); box-shadow: 0 8px 24px rgba(0, 0, 0, .35); }",
        ".pill { position: absolute; display: flex; align-items: center; gap: 5px; height: 22px; padding: 0 8px; border-radius: 11px; white-space: nowrap; pointer-events: auto; cursor: pointer; }",
        ".pill .quiet, .float .quiet { color: var(--pin-quiet); }",
        ".done { position: absolute; width: 16px; height: 16px; margin: -8px 0 0 -8px; border-radius: 50%; background: var(--pin-accent); box-shadow: 0 0 0 2px #fff, 0 2px 6px rgba(0, 0, 0, .3); display: grid; place-items: center; pointer-events: auto; cursor: pointer; }",
        ".done svg { width: 9px; height: 9px; }",
        ".float { position: absolute; width: 310px; border-radius: 12px; padding: 10px 12px; box-sizing: border-box; pointer-events: auto; }",
        ".float.wide { width: 340px; }",
        ".float input { all: unset; display: block; width: 100%; font: 500 13px/1.4 Figtree, -apple-system, system-ui, sans-serif; color: var(--pin-ink); caret-color: var(--pin-accent); }",
        ".float input::placeholder { color: var(--pin-quiet); }",
        ".float .what { margin-top: 6px; color: var(--pin-quiet); font-size: 11.5px; display: flex; align-items: center; gap: 5px; }",
        ".float .what span { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }",
        ".float .foot { display: flex; align-items: center; gap: 6px; margin: 9px -12px -10px; padding: 7px 10px; border-top: 1px solid var(--pin-line); color: var(--pin-quiet); font-size: 11.5px; }",
        ".float .foot .grow { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }",
        ".float .said { margin-top: 4px; }",
        ".float .shots { display: grid; grid-template-columns: 1fr 1fr; gap: 8px; margin-top: 8px; }",
        ".float .shots b { display: block; font-size: 10px; letter-spacing: .14em; color: var(--pin-quiet); margin-bottom: 4px; }",
        ".float .shots img { display: block; width: 100%; border-radius: 5px; background: #fff; }",
        ".float .thread div { display: flex; gap: 10px; margin: 3px 0; }",
        ".float .thread .who { flex: none; width: 46px; color: var(--pin-quiet); overflow: hidden; text-overflow: ellipsis; }",
        ".float button { all: unset; height: 22px; padding: 0 8px; border-radius: 5px; border: 1px solid var(--pin-line); color: var(--pin-ink); font: 500 11px/22px Figtree, -apple-system, system-ui, sans-serif; cursor: pointer; white-space: nowrap; }",
        ".float button:hover { background: rgba(255, 255, 255, .07); }",
        ".float button.primary { border-color: color-mix(in srgb, var(--pin-accent) 45%, transparent); background: color-mix(in srgb, var(--pin-accent) 18%, transparent); color: var(--pin-accent); }",
        ".float button.ghost { border-color: transparent; color: var(--pin-quiet); }",
        ".float button.ghost:hover { color: var(--pin-ink); }",
        ".float button.danger { border-color: transparent; color: #ff6b7a; }",
        ".caption { position: absolute; left: 50%; bottom: 28px; transform: translateX(-50%); max-width: 80%; padding: 10px 16px; border-radius: 8px; background: rgba(17, 17, 20, .86); color: #fff; font-size: 15px; font-weight: 500; text-align: center; }",
    ].join("\n");
    const POINTER_SVG =
        '<svg viewBox="0 0 20 20" width="18" height="18"><defs><linearGradient id="fill" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="#c3a3ff"/><stop offset="1" stop-color="#7c4dff"/></linearGradient></defs>' +
        '<path d="M2.4 3.3 Q1.8 1.8 3.3 2.4 L15.8 7.3 Q18.2 8.3 15.6 8.8 L11.6 9.7 Q10 10 9.7 11.6 L8.8 15.6 Q8.3 18.2 7.3 15.8 Z" fill="url(#fill)" stroke="#fff" stroke-width="1.8" stroke-linejoin="round"/></svg>';
    let overlay = null;
    // While the agent's pointer shows, every overlay on the page, a snip catcher or pin ring
    // included, lets the agent's clicks through to the page beneath.
    const AGENT_POINTER_MS = 2500;
    let asideTimer = 0;
    const standAside = () => {
        const hosts = document.querySelectorAll("sikemux-overlay");
        hosts.forEach((host) => host.setAttribute("aside", ""));
        clearTimeout(asideTimer);
        asideTimer = setTimeout(() => hosts.forEach((host) => host.removeAttribute("aside")), AGENT_POINTER_MS);
    };
    let placedInput = null;
    let uploadLanded = false;
    let watchingUploads = false;
    const layer = () => {
        if (overlay && overlay.host.isConnected) return overlay;
        const host = document.createElement("sikemux-overlay");
        const root = host.attachShadow({ mode: "closed" });
        root.innerHTML = `<style>${OVERLAY_STYLE}</style><div class="layer"><div class="pointer">${POINTER_SVG}</div></div>`;
        document.documentElement.appendChild(host);
        overlay = { host, layer: root.querySelector(".layer"), pointer: root.querySelector(".pointer"), notes: [], marks: [], fade: 0 };
        const follow = () => overlay && [...overlay.notes, ...overlay.marks].forEach(place);
        addEventListener("scroll", follow, { capture: true, passive: true });
        addEventListener("resize", follow, { passive: true });
        return overlay;
    };
    const place = (note) => {
        if (!note.element) return;
        if (!note.element.isConnected) return note.node.remove();
        const rect = visibleRect(note.element);
        if (!rect) return (note.node.style.display = "none");
        Object.assign(note.node.style, { display: "", left: `${rect.left - 3}px`, top: `${rect.top - 3}px`, width: `${rect.width + 2}px`, height: `${rect.height + 2}px` });
    };
    const box = (element, point, text, className) => {
        const node = document.createElement("div");
        node.className = className;
        if (text) {
            const tag = document.createElement("div");
            tag.className = "tag";
            tag.textContent = text;
            node.append(tag);
        }
        const note = { element, node };
        if (element) place(note);
        else Object.assign(node.style, { left: `${point.x - 14}px`, top: `${point.y - 14}px`, width: "24px", height: "24px", borderRadius: "50%" });
        layer().layer.append(node);
        return note;
    };

    // Snip, Pin, and Direct-Edit modes on a desk's page.
    const SNIP_ELEMENTS = 6;
    const SNIP_HTML = 600;
    const SNIP_SMALLEST = 4;
    let snipWaiter = null;
    let snipMissed = null;
    let snipMode = null;
    const domEdits = [];
    let activeEditSession = null;
    const answerSnip = (value) => {
        if (!snipWaiter) return (snipMissed = value);
        const waiter = snipWaiter;
        snipWaiter = null;
        waiter(value);
    };
    const selectorOf = (element) => {
        const steps = [];
        for (let node = element; node instanceof Element && steps.length < 5; node = node.parentElement) {
            if (node.id && !/\d{4,}/.test(node.id)) {
                steps.unshift(`#${CSS.escape(node.id)}`);
                break;
            }
            const classes = [...node.classList].filter((name) => !/\d{4,}|[:[\]]/.test(name)).slice(0, 2);
            let step = node.tagName.toLowerCase() + classes.map((name) => `.${CSS.escape(name)}`).join("");
            const twins = node.parentElement ? [...node.parentElement.children].filter((other) => other.tagName === node.tagName) : [];
            if (twins.length > 1) step += `:nth-of-type(${twins.indexOf(node) + 1})`;
            steps.unshift(step);
            if (node === document.body) break;
        }
        return steps.join(" > ");
    };
    const snipEntry = (element) => ({ selector: selectorOf(element), tag: element.tagName.toLowerCase(), text: describe(element), html: clip(compact(element.outerHTML), SNIP_HTML) });
    const elementPayload = (element) => {
        const rect = rectOf(element);
        return {
            tag: element.tagName.toLowerCase(),
            label: pinLabel(element),
            text: clip(compact(describe(element)), 120),
            selector: selectorOf(element),
            html: clip(compact(element.outerHTML), SNIP_HTML),
            url: location.href,
            page: pageName(),
            title: document.title,
            viewport: { width: innerWidth, height: innerHeight },
            rect: { left: Math.round(rect.left), top: Math.round(rect.top), width: Math.round(rect.width), height: Math.round(rect.height) },
        };
    };
    // The outermost elements lying mostly inside `area`, or the smallest one holding all of it.
    const snipped = (area) => {
        const overlap = (rect) =>
            Math.max(0, Math.min(rect.right, area.right) - Math.max(rect.left, area.left)) * Math.max(0, Math.min(rect.bottom, area.bottom) - Math.max(rect.top, area.top));
        const inside = [];
        let more = 0;
        const visit = (element) => {
            const rect = element.getBoundingClientRect();
            const size = rect.width * rect.height;
            if (size >= 1 && overlap(rect) >= size * 0.6 && shown(element)) {
                if (inside.length < SNIP_ELEMENTS) inside.push(element);
                else more += 1;
                return;
            }
            if (size >= 1 && !overlap(rect)) return;
            for (const child of element.children) visit(child);
        };
        if (document.body) visit(document.body);
        const found = { left: area.left, top: area.top, width: area.right - area.left, height: area.bottom - area.top, viewport: { width: innerWidth, height: innerHeight }, url: location.href, title: document.title };
        if (inside.length) return { ...found, elements: inside.map(snipEntry), ...(more ? { more } : {}) };
        let holder = elementAt((area.left + area.right) / 2, (area.top + area.bottom) / 2);
        for (; holder && holder !== document.body; holder = parentAcross(holder)) {
            const rect = rectOf(holder);
            if (rect.left <= area.left && rect.top <= area.top && rect.right >= area.right && rect.bottom >= area.bottom) break;
        }
        return holder ? { ...found, holder: snipEntry(holder) } : found;
    };
    const snippedElement = (element, rect) => ({
        left: rect.left,
        top: rect.top,
        width: rect.width,
        height: rect.height,
        viewport: { width: innerWidth, height: innerHeight },
        url: location.href,
        title: document.title,
        elements: [snipEntry(element)],
    });
    // A thin crosshair in the app's accent, outlined in white so it shows on any page.
    const snipCursor = (accent) => {
        const arms = "M12 2v7M12 15v7M2 12h7M15 12h7";
        const svg =
            `<svg xmlns='http://www.w3.org/2000/svg' width='24' height='24' viewBox='0 0 24 24'>` +
            `<path d='${arms}' stroke='white' stroke-width='3' stroke-linecap='round'/>` +
            `<path d='${arms}' stroke='${accent}' stroke-width='1.5' stroke-linecap='round'/>` +
            `<circle cx='12' cy='12' r='1.2' fill='${accent}'/></svg>`;
        return `url("data:image/svg+xml;utf8,${encodeURIComponent(svg)}") 12 12, crosshair`;
    };
    const finishActiveEdit = (commit) => {
        if (!activeEditSession) return;
        const session = activeEditSession;
        activeEditSession = null;
        session.finish(commit);
    };
    const endOnEscape = (event) => {
        if (event.key !== "Escape") return;
        if (activeEditSession) {
            event.preventDefault();
            event.stopPropagation();
            finishActiveEdit(false);
            return;
        }
        if (overlay && overlay.layer.querySelector(".float, .edit-bar")) {
            event.preventDefault();
            event.stopPropagation();
            closeFloat();
            return;
        }
        event.preventDefault();
        event.stopPropagation();
        stopSnipping();
        answerSnip({ ended: true });
    };
    const stopSnipping = () => {
        finishActiveEdit(true);
        snipMode = null;
        if (overlay) overlay.layer.querySelectorAll(".snip, .snip-box, .hover, .hover-tag, .float.asking, .edit-bar").forEach((node) => node.remove());
        hovered = null;
        hoverTag = null;
        removeEventListener("keydown", endOnEscape, true);
    };
    const openEditBar = (element) => {
        closeFloat();
        const bar = document.createElement("div");
        bar.className = "edit-bar";
        bar.innerHTML = `<button class="primary" data-act="text">Edit text</button><button class="danger" data-act="hide">Hide</button><button data-act="attach">Attach chip</button><button data-act="cancel">✕</button>`;
        layer().layer.append(bar);
        floatNear(bar, rectOf(element));
        outlineOn(element, false);
        const startInlineText = () => {
            bar.remove();
            outlineOn(null);
            const catcher = overlay && overlay.layer.querySelector(".snip");
            if (catcher) catcher.style.pointerEvents = "none";
            const prevAttr = element.getAttribute("contenteditable");
            const prevOutline = element.style.outline;
            const prevOffset = element.style.outlineOffset;
            const beforeText = compact(element.innerText || element.textContent || "");
            const originalText = element.textContent;
            element.setAttribute("contenteditable", "plaintext-only");
            element.style.outline = "2px solid var(--pin-accent, #a277ff)";
            element.style.outlineOffset = "2px";
            element.focus();
            try {
                const range = document.createRange();
                range.selectNodeContents(element);
                const sel = window.getSelection();
                sel.removeAllRanges();
                sel.addRange(range);
            } catch {}
            const onKey = (ev) => {
                if (ev.key === "Enter" && !ev.shiftKey) {
                    ev.preventDefault();
                    ev.stopPropagation();
                    finishActiveEdit(true);
                } else if (ev.key === "Escape") {
                    ev.preventDefault();
                    ev.stopPropagation();
                    finishActiveEdit(false);
                }
            };
            const onBlur = () => finishActiveEdit(true);
            element.addEventListener("keydown", onKey, true);
            element.addEventListener("blur", onBlur, true);
            activeEditSession = {
                finish(commit) {
                    element.removeEventListener("keydown", onKey, true);
                    element.removeEventListener("blur", onBlur, true);
                    if (prevAttr == null) element.removeAttribute("contenteditable");
                    else element.setAttribute("contenteditable", prevAttr);
                    element.style.outline = prevOutline;
                    element.style.outlineOffset = prevOffset;
                    if (catcher) catcher.style.pointerEvents = "";
                    if (!commit) {
                        element.textContent = originalText;
                        return;
                    }
                    const afterText = compact(element.innerText || element.textContent || "");
                    if (afterText === beforeText) return;
                    domEdits.push({ kind: "text", element, restoreText: originalText });
                    answerSnip({
                        domEdit: {
                            kind: "text",
                            selector: selectorOf(element),
                            label: pinLabel(element),
                            before: beforeText,
                            after: afterText,
                            html: clip(compact(element.outerHTML), SNIP_HTML),
                            url: location.href,
                            page: pageName(),
                            title: document.title,
                            viewport: { width: innerWidth, height: innerHeight },
                        },
                    });
                },
            };
        };
        bar.addEventListener("click", (ev) => {
            const btn = ev.target && ev.target.closest && ev.target.closest("button[data-act]");
            if (!btn) return;
            ev.stopPropagation();
            const act = btn.dataset.act;
            if (act === "cancel") return closeFloat();
            if (act === "text") return startInlineText();
            if (act === "attach") {
                closeFloat();
                const payload = elementPayload(element);
                flashTaken(payload.rect);
                return answerSnip({ element: payload });
            }
            if (act === "hide") {
                const payload = elementPayload(element);
                const prevDisplay = element.style.display;
                element.style.display = "none";
                domEdits.push({ kind: "hide", element, restoreDisplay: prevDisplay });
                closeFloat();
                answerSnip({
                    domEdit: {
                        kind: "hide",
                        selector: payload.selector,
                        label: payload.label,
                        before: payload.text,
                        after: "",
                        html: payload.html,
                        url: payload.url,
                        page: payload.page,
                        title: payload.title,
                        viewport: payload.viewport,
                    },
                });
            }
        });
    };
    const snipLayer = (mode) => {
        const { layer: root } = layer();
        snipMode = mode;
        let catcher = root.querySelector(".snip");
        if (catcher) {
            catcher.dataset.mode = mode;
            return;
        }
        catcher = document.createElement("div");
        catcher.className = "snip";
        catcher.dataset.mode = mode;
        let start = null;
        let drawn = null;
        const corner = (event) => ({ x: Math.min(Math.max(event.clientX, 0), innerWidth), y: Math.min(Math.max(event.clientY, 0), innerHeight) });
        const between = (from, to) => ({ left: Math.min(from.x, to.x), top: Math.min(from.y, to.y), right: Math.max(from.x, to.x), bottom: Math.max(from.y, to.y) });
        const draw = (rect) => Object.assign(drawn.style, { left: `${rect.left}px`, top: `${rect.top}px`, width: `${rect.right - rect.left}px`, height: `${rect.bottom - rect.top}px` });
        catcher.addEventListener("pointerdown", (event) => {
            if (event.button !== 0) return;
            if (panState.space) return;
            event.preventDefault();
            if (snipMode === "snip") {
                outlineOn(null);
                catcher.setPointerCapture(event.pointerId);
                start = corner(event);
                drawn = document.createElement("div");
                drawn.className = "snip-box";
                draw(between(start, start));
                root.append(drawn);
                return;
            }
            const element = hitUnder(catcher, event);
            if (!element) return;
            if (snipMode === "edit") return openEditBar(element);
            if (event.shiftKey) {
                closeFloat();
                const payload = elementPayload(element);
                flashTaken(payload.rect);
                return answerSnip({ element: payload });
            }
            askPin(element);
        });
        catcher.addEventListener("pointermove", (event) => {
            if (panState.space) return;
            if (start) draw(between(start, corner(event)));
            else outline(catcher, event);
        });
        catcher.addEventListener("pointerleave", () => outline(catcher, null));
        catcher.addEventListener("pointerup", (event) => {
            if (!start) return;
            const area = between(start, corner(event));
            start = null;
            drawn.remove();
            outlineOn(null);
            let found = null;
            if (area.right - area.left < SNIP_SMALLEST || area.bottom - area.top < SNIP_SMALLEST) {
                const element = hitUnder(catcher, event);
                const rect = element && visibleRect(element);
                if (!rect) return;
                found = snippedElement(element, rect);
            } else {
                catcher.style.pointerEvents = "none";
                found = snipped(area);
                catcher.style.pointerEvents = "";
            }
            root.classList.add("quiet");
            requestAnimationFrame(() => requestAnimationFrame(() => answerSnip(found)));
        });
        root.append(catcher);
        addEventListener("keydown", endOnEscape, true);
    };
    const flashTaken = (taken) => {
        const node = document.createElement("div");
        node.className = "snip-box taken";
        Object.assign(node.style, { left: `${taken.left}px`, top: `${taken.top}px`, width: `${taken.width}px`, height: `${taken.height}px` });
        layer().layer.append(node);
        setTimeout(() => node.remove(), 600);
    };

    // Pins: a click in pin mode puts a note on the element under it, either queued in a
    // numbered review batch or sent immediately. Placed pins draw a ring while open, a done mark
    // once answered, and fall back to a corner tray if v2 restructured the DOM selector.
    const CHECK_SVG = '<svg viewBox="0 0 10 10"><path d="M2 5.2 4.1 7.2 8 2.8" fill="none" stroke="#fff" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/></svg>';
    const PIN_SVG = '<svg viewBox="0 0 12 12" width="10" height="10"><path d="M4.5 1.5h3M5 1.5v3.2L3 7h6L7 4.7V1.5M6 7v3.5" fill="none" stroke="currentColor" stroke-width="1.1" stroke-linecap="round" stroke-linejoin="round"/></svg>';
    let pinWaiter = null;
    const pinMissed = [];
    const answerPin = (value) => {
        if (!pinWaiter) return pinMissed.push(value);
        const waiter = pinWaiter;
        pinWaiter = null;
        waiter(value);
    };
    const pinState = { list: [], drafts: [], marks: [], open: null, look: null };
    let hovered = null;
    let hoverTag = null;
    const hitUnder = (catcher, event) => {
        catcher.style.pointerEvents = "none";
        const found = elementAt(event.clientX, event.clientY);
        catcher.style.pointerEvents = "";
        return found && found !== document.documentElement && found !== document.body ? found : null;
    };
    const outlineOn = (element, showTag = true) => {
        if (!element) {
            if (hovered) (hovered.node.remove(), (hovered = null));
            if (hoverTag) (hoverTag.remove(), (hoverTag = null));
            return;
        }
        if (!hovered) {
            const node = document.createElement("div");
            node.className = "hover";
            layer().layer.append(node);
            hovered = { node };
        }
        hovered.element = element;
        place(hovered);
        if (!showTag) {
            if (hoverTag) (hoverTag.remove(), (hoverTag = null));
            return;
        }
        if (!hoverTag) {
            hoverTag = document.createElement("div");
            hoverTag.className = "hover-tag";
            layer().layer.append(hoverTag);
        }
        const rect = visibleRect(element) || rectOf(element);
        const tag = element.tagName.toLowerCase();
        const name = clip(pinLabel(element), 34);
        const hint = snipMode === "pin" ? "Click to pin · ⇧Click attach" : "Click to edit or hide";
        hoverTag.innerHTML = `<span></span><span class="dim"></span>`;
        hoverTag.firstChild.textContent = name && name !== tag ? `<${tag}> ${name}` : `<${tag}>`;
        hoverTag.lastChild.textContent = hint;
        const top = rect.top > 28 ? rect.top - 26 : Math.min(rect.bottom + 6, innerHeight - 28);
        const left = Math.min(Math.max(rect.left, 8), Math.max(8, innerWidth - 260));
        Object.assign(hoverTag.style, { left: `${left}px`, top: `${top}px` });
    };
    const outline = (catcher, event) => {
        if (layer().layer.querySelector(".float.asking, .edit-bar")) return;
        outlineOn(event ? hitUnder(catcher, event) : null, snipMode !== "snip");
    };
    const kindOf = (element) => {
        const tag = element.tagName.toLowerCase();
        const role = element.getAttribute("role");
        if (tag === "button" || role === "button") return "button";
        if (tag === "a") return "link";
        if (/^(input|textarea|select)$/.test(tag)) return "field";
        if (/^h[1-6]$/.test(tag)) return "heading";
        if (tag === "img" || tag === "svg") return "picture";
        if (/^(ul|ol|table)$/.test(tag)) return "list";
        return "";
    };
    const pinLabel = (element) => {
        const words = clip(compact(describe(element)).replace(/^"|"$/g, "").replace(/[^\p{L}\p{N})]+$/u, ""), 40);
        const kind = kindOf(element);
        return kind ? `${words} ${kind}` : words;
    };
    const pageName = () => clip(compact(document.title.split(/\s[·|–—-]\s/)[0] || location.pathname), 40);
    const floatNear = (node, rect) => {
        const width = node.offsetWidth || 310;
        const left = Math.min(Math.max(rect.left, 8), Math.max(8, innerWidth - width - 8));
        const below = rect.bottom + 8;
        const height = node.offsetHeight || 96;
        const top = below + height > innerHeight - 8 ? Math.max(rect.top - height - 8, 8) : below;
        Object.assign(node.style, { left: `${left}px`, top: `${top}px` });
    };
    const closeFloat = () => {
        if (layer().layer.querySelector(".float.asking, .edit-bar")) outlineOn(null);
        layer().layer.querySelectorAll(".float, .edit-bar").forEach((node) => node.remove());
        pinState.open = null;
        pinState.marks.forEach(placePinMark);
    };
    const askPin = (element) => {
        closeFloat();
        const float = document.createElement("div");
        float.className = "float asking";
        float.innerHTML = `<input placeholder="Say what to change…"><div class="what">${PIN_SVG} <span></span></div><div class="foot"><button class="ghost" data-act="attach">Attach chip</button><span class="grow"></span><button data-act="send">Send ⌘↵</button><button class="primary" data-act="add">Add pin ↵</button></div>`;
        float.querySelector(".what span").textContent = `${pinLabel(element)} · ${pageName()}`;
        layer().layer.append(float);
        floatNear(float, rectOf(element));
        outlineOn(element, false);
        const input = float.querySelector("input");
        const buildPin = (note) => {
            const rect = rectOf(element);
            return {
                note,
                label: pinLabel(element),
                page: pageName(),
                selector: selectorOf(element),
                html: clip(compact(element.outerHTML), SNIP_HTML),
                url: location.href,
                title: document.title,
                viewport: { width: innerWidth, height: innerHeight },
                rect: { left: rect.left, top: rect.top, width: rect.width, height: rect.height },
            };
        };
        const submit = (immediate) => {
            const note = compact(input.value);
            if (!note) return;
            const payload = buildPin(note);
            closeFloat();
            answerSnip(immediate ? { pin: payload } : { draftPin: payload });
        };
        input.addEventListener("keydown", (key) => {
            key.stopPropagation();
            if (key.key === "Escape") return closeFloat();
            if (key.key !== "Enter") return;
            key.preventDefault();
            submit(Boolean(key.metaKey || key.ctrlKey));
        });
        float.addEventListener("click", (ev) => {
            const btn = ev.target && ev.target.closest && ev.target.closest("button[data-act]");
            if (!btn) return;
            ev.stopPropagation();
            const act = btn.dataset.act;
            if (act === "attach") {
                closeFloat();
                const payload = elementPayload(element);
                flashTaken(payload.rect);
                return answerSnip({ element: payload });
            }
            if (act === "send") return submit(true);
            if (act === "add") return submit(false);
        });
        input.focus();
    };
    const minutes = (ms) => `about ${Math.max(1, Math.round(ms / 60000))} min`;
    const ago = (ms) => (ms < 60000 ? "just now" : `${Math.round(ms / 60000)} min ago`);
    const openDraftPin = (draft, anchorRect) => {
        closeFloat();
        const float = document.createElement("div");
        float.className = "float";
        float.innerHTML = `<input placeholder="Edit note…"><div class="what">${PIN_SVG} <span></span></div><div class="foot"><button class="danger" data-act="remove">Remove</button><span class="grow"></span><button class="primary" data-act="save">Update ↵</button></div>`;
        const input = float.querySelector("input");
        input.value = draft.note || "";
        float.querySelector(".what span").textContent = `#${draft.number} · ${draft.label || draft.selector}`;
        layer().layer.append(float);
        floatNear(float, anchorRect);
        const save = () => {
            const note = compact(input.value);
            if (!note) return;
            answerPin({ updateDraft: { id: draft.id, note } });
            closeFloat();
        };
        input.addEventListener("keydown", (key) => {
            key.stopPropagation();
            if (key.key === "Escape") return closeFloat();
            if (key.key === "Enter") {
                key.preventDefault();
                save();
            }
        });
        float.addEventListener("click", (ev) => {
            const btn = ev.target && ev.target.closest && ev.target.closest("button[data-act]");
            if (!btn) return;
            ev.stopPropagation();
            if (btn.dataset.act === "remove") {
                answerPin({ removeDraft: { id: draft.id } });
                closeFloat();
            } else if (btn.dataset.act === "save") {
                save();
            }
        });
        input.focus();
        pinState.open = `draft:${draft.id}`;
        pinState.marks.forEach(placePinMark);
    };
    const openPin = (pin, fallbackRect) => {
        closeFloat();
        let element = null;
        try {
            element = document.querySelector(pin.selector);
        } catch {}
        const anchorRect = element ? rectOf(element) : fallbackRect || { left: innerWidth - 350, top: 44, right: innerWidth - 16, bottom: 44, width: 320, height: 0 };
        const float = document.createElement("div");
        float.className = "float wide";
        const said = [...pin.notes].reverse().find((note) => note.by === "agent");
        if (pin.state === "answered" && !pin.reopened) {
            float.innerHTML = `<div><b></b> <span class="quiet"></span></div><div class="said"></div><div class="shots"></div><div class="foot"><input class="grow" placeholder="Still off? Say what…"><button>Looks right</button></div>`;
            float.querySelector("b").textContent = pin.who;
            float.querySelector(".quiet").textContent = `answered · ${ago(Date.now() - pin.since)}${element ? "" : " · from earlier version"}`;
            float.querySelector(".said").textContent = said ? clip(said.words, 280) : "";
            const shots = float.querySelector(".shots");
            for (const [name, src] of [["BEFORE", pin.beforeData], ["AFTER", pin.afterData]]) {
                if (!src) continue;
                const cell = document.createElement("div");
                cell.innerHTML = `<b>${name}</b><img>`;
                cell.querySelector("img").src = src;
                shots.append(cell);
            }
            if (!shots.children.length) shots.remove();
        } else {
            float.innerHTML = `<div class="thread"></div><div class="foot"><span class="grow"></span></div>`;
            const thread = float.querySelector(".thread");
            for (const note of pin.notes) {
                const row = document.createElement("div");
                row.innerHTML = `<span class="who"></span><span></span>`;
                row.firstChild.textContent = note.by === "agent" ? pin.who : "You";
                row.lastChild.textContent = clip(note.words, 200);
                thread.append(row);
            }
            float.querySelector(".foot .grow").textContent = pin.stopped ? `${pin.who} stopped before answering` : `${pin.reopened ? "Reopened" : "Sent"} · ${pin.who} · ${minutes(Date.now() - pin.since)}`;
            if (pin.state === "answered") {
                float.querySelector(".foot").insertAdjacentHTML("beforeend", "<button>Looks right</button>");
            }
            const input = document.createElement("input");
            input.placeholder = "Add to it…";
            input.style.marginTop = "8px";
            float.insertBefore(input, float.querySelector(".foot"));
        }
        const input = float.querySelector("input");
        input.addEventListener("keydown", (key) => {
            key.stopPropagation();
            if (key.key === "Escape") return closeFloat();
            if (key.key !== "Enter" || !compact(input.value)) return;
            answerPin({ note: { id: pin.id, words: compact(input.value) } });
            closeFloat();
        });
        const right = float.querySelector("button");
        if (right) right.addEventListener("click", () => (answerPin({ looksRight: { id: pin.id } }), closeFloat()));
        layer().layer.append(float);
        floatNear(float, anchorRect);
        input.focus();
        pinState.open = pin.id;
        pinState.marks.forEach(placePinMark);
    };
    const placePinMark = (mark) => {
        if (!mark.element) return;
        if (!mark.element.isConnected) {
            try {
                mark.element = document.querySelector(mark.selector) || mark.element;
            } catch {}
        }
        const rect = mark.element.isConnected ? visibleRect(mark.element) : null;
        for (const node of mark.nodes) node.style.display = rect ? "" : "none";
        if (!rect) return;
        const [first, second] = mark.nodes;
        if (mark.isDraft) {
            Object.assign(first.style, { left: `${rect.left - 3}px`, top: `${rect.top - 3}px`, width: `${rect.width + 6}px`, height: `${rect.height + 6}px` });
            if (second) Object.assign(second.style, { left: `${rect.right}px`, top: `${rect.top}px` });
            return;
        }
        if (mark.pin.state === "answered" && !mark.pin.reopened) {
            Object.assign(first.style, { left: `${rect.right}px`, top: `${rect.top}px` });
            return;
        }
        Object.assign(first.style, { left: `${rect.left - 5}px`, top: `${rect.top - 5}px`, width: `${rect.width + 8}px`, height: `${rect.height + 8}px` });
        if (second) Object.assign(second.style, { left: `${rect.left - 4}px`, top: `${rect.bottom + 8}px`, display: pinState.open === mark.pin.id ? "none" : "" });
    };
    let pinFrame = 0;
    const followPins = () => {
        if (pinFrame) return;
        pinFrame = requestAnimationFrame(() => {
            pinFrame = 0;
            pinState.marks.forEach(placePinMark);
        });
    };
    let followingPins = false;
    const drawPins = () => {
        const { layer: root } = layer();
        pinState.marks.forEach((mark) => mark.nodes.forEach((node) => node.remove()));
        pinState.marks = [];
        root.querySelectorAll(".unanchored-tray").forEach((node) => node.remove());
        const look = pinState.look || {};
        root.style.setProperty("--pin-accent", look.accent || "#a277ff");
        root.style.setProperty("--pin-ground", look.ground || "#1c1b21");
        root.style.setProperty("--pin-ink", look.ink || "#e7e5ef");
        root.style.setProperty("--pin-quiet", look.quiet || "#8b8898");
        root.style.setProperty("--pin-line", look.line || "#2c2b33");
        let tray = null;
        const ensureTray = () => {
            if (!tray) {
                tray = document.createElement("div");
                tray.className = "unanchored-tray";
                root.append(tray);
            }
            return tray;
        };
        for (const pin of pinState.list) {
            let element = null;
            try {
                element = document.querySelector(pin.selector);
            } catch {}
            if (!element) {
                const pill = document.createElement("div");
                pill.className = "pill unanchored-pill";
                pill.innerHTML = `<span></span><span class="quiet"></span>`;
                pill.firstChild.textContent = pin.label || pin.who;
                pill.lastChild.textContent = `· ${pin.state === "answered" ? "answered" : pin.stopped ? "stopped" : "open"}`;
                pill.addEventListener("click", (event) => {
                    event.stopPropagation();
                    const r = pill.getBoundingClientRect();
                    pinState.open === pin.id ? closeFloat() : openPin(pin, r);
                });
                ensureTray().append(pill);
                pinState.marks.push({ pin, selector: pin.selector, element: null, nodes: [pill] });
                continue;
            }
            const nodes = [];
            if (pin.state === "answered" && !pin.reopened) {
                const done = document.createElement("div");
                done.className = "done";
                done.innerHTML = CHECK_SVG;
                nodes.push(done);
            } else {
                const ring = document.createElement("div");
                ring.className = "ring";
                const pill = document.createElement("div");
                pill.className = "pill";
                pill.innerHTML = `<span></span><span class="quiet"></span>`;
                pill.firstChild.textContent = pin.who;
                pill.lastChild.textContent = `· ${pin.stopped ? "stopped" : pin.working ? minutes(Date.now() - pin.since) : "sent"}`;
                nodes.push(ring, pill);
            }
            for (const node of nodes) {
                node.addEventListener("click", (event) => {
                    event.stopPropagation();
                    pinState.open === pin.id ? closeFloat() : openPin(pin);
                });
                root.append(node);
            }
            const mark = { pin, selector: pin.selector, element, nodes };
            placePinMark(mark);
            pinState.marks.push(mark);
        }
        for (const draft of pinState.drafts) {
            let element = null;
            try {
                element = document.querySelector(draft.selector);
            } catch {}
            if (!element) {
                const pill = document.createElement("div");
                pill.className = "pill unanchored-pill";
                pill.innerHTML = `<span></span><span class="quiet"></span>`;
                pill.firstChild.textContent = `#${draft.number} ${draft.label || "Pin"}`;
                pill.lastChild.textContent = `· ${clip(draft.note || "", 26)}`;
                pill.addEventListener("click", (event) => {
                    event.stopPropagation();
                    const r = pill.getBoundingClientRect();
                    pinState.open === `draft:${draft.id}` ? closeFloat() : openDraftPin(draft, r);
                });
                ensureTray().append(pill);
                pinState.marks.push({ isDraft: true, selector: draft.selector, element: null, nodes: [pill] });
                continue;
            }
            const ring = document.createElement("div");
            ring.className = "draft-ring";
            const badge = document.createElement("div");
            badge.className = "draft-badge";
            badge.textContent = String(draft.number);
            const nodes = [ring, badge];
            for (const node of nodes) {
                node.addEventListener("click", (event) => {
                    event.stopPropagation();
                    pinState.open === `draft:${draft.id}` ? closeFloat() : openDraftPin(draft, rectOf(element));
                });
                root.append(node);
            }
            const mark = { isDraft: true, selector: draft.selector, element, nodes };
            placePinMark(mark);
            pinState.marks.push(mark);
        }
        if (pinState.open) {
            const stillOpen = pinState.open.startsWith("draft:")
                ? pinState.drafts.some((d) => `draft:${d.id}` === pinState.open)
                : pinState.list.some((pin) => pin.id === pinState.open);
            if (!stillOpen) closeFloat();
        }
        if (!followingPins) {
            followingPins = true;
            addEventListener("scroll", followPins, { capture: true, passive: true });
            addEventListener("resize", followPins, { passive: true });
        }
    };

    // Lightweight Space+drag or middle-mouse canvas pan for zoomed / multi-artboard pages.
    const panState = { space: false, dragging: false, lastX: 0, lastY: 0 };
    const isTypingTarget = (target) =>
        Boolean(target && target instanceof Element && (target.isContentEditable || /^(INPUT|TEXTAREA|SELECT)$/.test(target.tagName)));
    addEventListener(
        "keydown",
        (ev) => {
            if (ev.code === "Space" && !ev.repeat && !isTypingTarget(ev.target) && !(overlay && overlay.layer.querySelector(".float input:focus"))) {
                panState.space = true;
                if (document.documentElement) document.documentElement.style.cursor = "grab";
            }
        },
        true,
    );
    addEventListener(
        "keyup",
        (ev) => {
            if (ev.code === "Space" && panState.space) {
                panState.space = false;
                panState.dragging = false;
                if (document.documentElement) document.documentElement.style.cursor = "";
            }
        },
        true,
    );
    addEventListener(
        "pointerdown",
        (ev) => {
            if ((panState.space && ev.button === 0) || ev.button === 1) {
                panState.dragging = true;
                panState.lastX = ev.clientX;
                panState.lastY = ev.clientY;
                if (document.documentElement) document.documentElement.style.cursor = "grabbing";
                ev.preventDefault();
            }
        },
        true,
    );
    addEventListener(
        "pointermove",
        (ev) => {
            if (!panState.dragging) return;
            const dx = ev.clientX - panState.lastX;
            const dy = ev.clientY - panState.lastY;
            panState.lastX = ev.clientX;
            panState.lastY = ev.clientY;
            window.scrollBy(-dx, -dy);
            ev.preventDefault();
        },
        true,
    );
    const stopPan = () => {
        if (!panState.dragging) return;
        panState.dragging = false;
        if (document.documentElement) document.documentElement.style.cursor = panState.space ? "grab" : "";
    };
    addEventListener("pointerup", stopPan, true);
    addEventListener("pointercancel", stopPan, true);

    const scrollerOf = (element) => {
        for (let node = element; node; node = parentAcross(node)) {
            if (node === document.body || node === document.documentElement) break;
            const style = getComputedStyle(node);
            if (/(auto|scroll|overlay)/.test(style.overflowY) && node.scrollHeight > node.clientHeight) return node;
        }
        return document.scrollingElement || document.documentElement;
    };
    const scrollState = (scroller) => ({ y: Math.round(scroller.scrollTop), height: scroller.scrollHeight, viewport: scroller.clientHeight, atBottom: scroller.scrollTop + scroller.clientHeight >= scroller.scrollHeight - 2 });

    window.__sikemux = {
        // "changes" answers with what differs from the previous read of this
        // page, and with everything when there was none.
        state(mode, fullText, read) {
            const listed = listing();
            const lines = pageLines();
            const last = window.__sikemuxLast;
            const page = { url: location.href, title: document.title, scroll: { y: Math.round(scrollY), height: document.documentElement.scrollHeight, viewport: innerHeight } };
            if (mode === "changes" && last) {
                const { found, shown } = changes(last, listed, lines);
                window.__sikemuxLast = { listed, lines, shown };
                return { ...page, changes: found };
            }
            const { kept, dropped } = trim([...listed]);
            window.__sikemuxLast = { listed, lines, shown: new Set(kept.map(([id]) => id)) };
            const text = lines.join("\n");
            const cap = fullText ? FULL_TEXT_CAP : TEXT_CAP;
            return {
                ...page,
                viewport: { width: innerWidth, height: innerHeight },
                elements: kept.map(([, listedEntry]) => listedEntry.line).join("\n"),
                ...(dropped.length ? { offscreen: offscreenNote(dropped, "elements are") } : {}),
                text: clip(text, cap),
                ...(text.length > cap ? { textLength: text.length, textCut: "around, tail or fullText read past the cut" } : {}),
                ...excerpt(text, read),
            };
        },
        find(query, role) {
            const found = matching(query, role);
            const result = { matches: found.length, elements: lines(found.slice(0, MAX_FOUND)) };
            if (!found.length) {
                const holders = textHolders(query);
                result.note = holders.length ? "the words are on the page but on no control; these elements show them" : "nothing on the page shows those words";
                if (holders.length) result.elements = lines(holders);
                if (role) {
                    const wantedRole = compact(role).toLowerCase();
                    const listed = listing();
                    const sameRole = [...listed].filter(([id]) => roleOf(refs().get(id)) === wantedRole).slice(0, MAX_FOUND);
                    if (sameRole.length) {
                        result.note = `no ${wantedRole} is named that way; these are every ${wantedRole} on the page`;
                        result.elements = sameRole.map(([, listedEntry]) => listedEntry.line).join("\n");
                    }
                }
            }
            return result;
        },
        // Whether the page shows what an agent is waiting for. Every condition
        // given must hold at once.
        check(condition) {
            const failing = [];
            let cachedText = null;
            const rawText = () => compact((document.body && document.body.textContent) || "").toLowerCase();
            const text = () => (cachedText ?? (cachedText = pageLines().join("\n").toLowerCase()));
            if (condition.text != null) {
                const needle = compact(condition.text).toLowerCase();
                if (!rawText().includes(needle) || !text().includes(needle)) failing.push(`text "${condition.text}" is not on the page`);
            }
            if (condition.textGone != null) {
                const needle = compact(condition.textGone).toLowerCase();
                if (rawText().includes(needle) && text().includes(needle)) failing.push(`text "${condition.textGone}" is still on the page`);
            }
            if (condition.selector != null && !selected(condition.selector).some(shown)) failing.push(`nothing shown matches "${condition.selector}"`);
            if (condition.selectorGone != null && selected(condition.selectorGone).some(shown)) failing.push(`"${condition.selectorGone}" is still shown`);
            if (condition.url != null && !location.href.includes(condition.url)) failing.push(`the url is ${location.href}, which does not contain "${condition.url}"`);
            if (condition.urlGone != null && location.href.includes(condition.urlGone)) failing.push(`the url is still ${location.href}`);
            return { met: failing.length === 0, failing };
        },
        // Waits one animation frame and microtask turn (capped at maxMs) so React/Vue
        // renders commit without a fixed 250ms sleep.
        settle(maxMs = 45) {
            return new Promise((resolve) => {
                let done = false;
                const finish = () => {
                    if (done) return;
                    done = true;
                    resolve(true);
                };
                const timer = setTimeout(finish, maxMs);
                requestAnimationFrame(() =>
                    setTimeout(() => {
                        clearTimeout(timer);
                        finish();
                    }, 0),
                );
            });
        },
        // Event-driven MutationObserver wait for text/selector/url/stable conditions.
        watch(condition, timeoutMs) {
            const started = performance.now();
            const stableSelector = condition.stable || null;
            const quietMs = typeof condition.quietMs === "number" ? condition.quietMs : 1000;
            const readStable = () => {
                if (!stableSelector) return { ok: true, text: null };
                try {
                    const read = this.extract(stableSelector, null);
                    return { ok: true, text: JSON.stringify(read) };
                } catch (error) {
                    return { ok: false, error: String((error && error.message) || error) };
                }
            };
            const evaluate = (stableState) => {
                const base = this.check(condition);
                const failing = [...base.failing];
                if (stableSelector) {
                    const now = readStable();
                    if (!now.ok) {
                        stableState.last = null;
                        stableState.since = performance.now();
                        failing.push(now.error);
                    } else {
                        if (stableState.last !== now.text) {
                            stableState.last = now.text;
                            stableState.since = performance.now();
                        }
                        const still = performance.now() - stableState.since;
                        if (still < quietMs) {
                            failing.push(`the text of ${stableSelector} changed ${Math.round(still)} ms ago`);
                        }
                    }
                }
                return failing;
            };
            const stableState = { last: null, since: started };
            const initial = evaluate(stableState);
            if (initial.length === 0) {
                return Promise.resolve({ met: true, waitedMs: Math.round(performance.now() - started) });
            }
            if (timeoutMs <= 0) {
                return Promise.resolve({ met: false, waitedMs: Math.round(performance.now() - started), failing: initial });
            }
            return new Promise((resolve) => {
                let settled = false;
                let debounce = 0;
                let stableTimer = 0;
                let urlTimer = 0;
                let deadlineTimer = 0;
                let observer = null;
                const finish = (met, failing) => {
                    if (settled) return;
                    settled = true;
                    clearTimeout(debounce);
                    clearTimeout(stableTimer);
                    clearInterval(urlTimer);
                    clearTimeout(deadlineTimer);
                    if (observer) observer.disconnect();
                    removeEventListener("popstate", trigger);
                    removeEventListener("hashchange", trigger);
                    const waitedMs = Math.round(performance.now() - started);
                    resolve(met ? { met: true, waitedMs } : { met: false, waitedMs, failing });
                };
                const runCheck = () => {
                    debounce = 0;
                    const failing = evaluate(stableState);
                    if (failing.length === 0) return finish(true, []);
                    if (stableSelector && stableState.last != null) {
                        clearTimeout(stableTimer);
                        const waitMore = Math.max(10, Math.ceil(quietMs - (performance.now() - stableState.since)));
                        stableTimer = setTimeout(runCheck, waitMore);
                    }
                };
                const trigger = () => {
                    if (settled || debounce) return;
                    debounce = setTimeout(runCheck, 16);
                };
                if (document.documentElement) {
                    observer = new MutationObserver(trigger);
                    observer.observe(document.documentElement, { childList: true, subtree: true, characterData: true, attributes: true });
                }
                if (condition.url != null || condition.urlGone != null) {
                    addEventListener("popstate", trigger);
                    addEventListener("hashchange", trigger);
                    urlTimer = setInterval(runCheck, 100);
                }
                if (stableSelector && stableState.last != null) {
                    stableTimer = setTimeout(runCheck, quietMs);
                }
                deadlineTimer = setTimeout(() => finish(false, evaluate(stableState)), timeoutMs);
            });
        },
        // The number of the element a call names by `index`, `text` (with an
        // optional `role`) or `selector`. An index given beside text or a
        // selector picks one of the elements they match.
        resolve(target, fillable = false) {
            const match = named(target, fillable);
            if (!match) {
                if (target.index != null) {
                    if (!fillable) return target.index;
                    const element = unwrapForType(pick(target.index));
                    return numberFor(element);
                }
                throw new Error("pass index, text or selector");
            }
            const found = fillable ? narrowFillable(match.found) : match.found;
            const listed = () => lines(found.slice(0, 10));
            if (found.length === 1 && (target.index == null || target.index === found[0][0])) return found[0][0];
            if (!found.length) throw missing(match.none);
            if (target.index != null) {
                if (found.some(([id]) => id === target.index)) return target.index;
                throw new Error(`element [${target.index}] is not one of the ${found.length} that match; nothing was done. Pass one of these numbers as index:\n${listed()}`);
            }
            const countNote = found.length === match.found.length ? match.many : `${found.length} fillable elements match`;
            throw new Error(`${countNote}; nothing was done. Pass ${match.narrower}, or one of these numbers as index:\n${listed()}`);
        },
        point(target, expectLabel) {
            const element = pick(typeof target === "number" ? target : this.resolve(target));
            const index = numberOf(element);
            if (expectLabel != null && !names(element).some((name) => name.includes(compact(expectLabel).toLowerCase()))) {
                throw new Error(`element [${index}] is "${describe(element)}", not "${expectLabel}"; nothing was done`);
            }
            const link = element.closest && element.closest("a[href]");
            const href = link ? compact(link.getAttribute("href")) : "";
            const mayNavigate = Boolean((link && href && !href.startsWith("#") && !/^javascript:/i.test(href)) || submitControl(element));
            element.scrollIntoView({ block: "center", inline: "center", behavior: "instant" });
            standAside();
            let hit = probeUncovered(element);
            if (!hit) {
                const vis = visibleRect(element);
                const probe = vis ? { x: vis.left + vis.width / 2, y: vis.top + vis.height / 2 } : centre(element);
                const top = elementAt(probe.x, probe.y);
                hit = scrollClearOfCover(element, top && !sameControl(element, top) ? coverLayerRect(top) : null);
                if (!hit) element.scrollIntoView({ block: "center", inline: "center", behavior: "instant" });
            }
            if (hit) {
                return { index, x: hit.x, y: hit.y, label: label(element), covered: null, mayNavigate };
            }
            const vis = visibleRect(element);
            const point = vis ? { x: vis.left + vis.width / 2, y: vis.top + vis.height / 2 } : centre(element);
            const top = elementAt(point.x, point.y);
            if (top && !sameControl(element, top)) {
                const cover = coveringControl(top);
                return { index, x: point.x, y: point.y, label: label(element), covered: describe(cover), coveredTag: cover.tagName.toLowerCase(), mayNavigate };
            }
            return { index, x: point.x, y: point.y, label: label(element), covered: "outside the visible area", mayNavigate };
        },
        // The part of an element a person can see, scrolled into view, for a
        // picture of just that element.
        areaOf(target) {
            const element = pick(this.resolve(target));
            const index = numberOf(element);
            element.scrollIntoView({ block: "nearest", inline: "nearest", behavior: "instant" });
            const rect = visibleRect(element);
            if (!rect) throw new Error(`element [${index}] ("${describe(element)}") is hidden or cut off, so there is nothing of it to capture`);
            return { index, label: describe(element), left: rect.left, top: rect.top, width: rect.width, height: rect.height };
        },
        // What a click at a point will land on, so a click by coordinates can
        // say what it hit.
        hitAt(x, y, expectLabel) {
            if (x > innerWidth || y > innerHeight) throw new Error(`${x},${y} is outside the ${innerWidth}×${innerHeight} viewport; nothing was done`);
            standAside();
            const top = elementAt(x, y);
            if (!top || top === document.documentElement || top === document.body) {
                if (expectLabel != null) throw new Error(`nothing but the page itself is at ${x},${y}, not "${expectLabel}"; nothing was done`);
                return { x, y, hit: null };
            }
            let control = top;
            for (let node = top; node; node = parentAcross(node)) {
                if (node.matches && node.matches(INTERACTIVE)) {
                    control = node;
                    break;
                }
            }
            const numbers = window.__sikemuxNumbers;
            const index = numbers && numbers.ids.has(control) ? numbers.ids.get(control) : null;
            const hit = { tag: control.tagName.toLowerCase(), label: describe(control), ...(index != null ? { index } : {}) };
            if (expectLabel != null) {
                const wanted = compact(expectLabel).toLowerCase();
                const named = [...names(control), ...names(top)].some((name) => name.includes(wanted));
                if (!named) throw new Error(`${x},${y} is on ${hit.tag} "${hit.label}", not "${expectLabel}"; nothing was done`);
            }
            return { x, y, hit };
        },
        focus(target, text, replace) {
            const element = target == null ? focused() : unwrapForType(pick(typeof target === "number" ? target : this.resolve(target, true)));
            if (!element || (element === element.ownerDocument.body && !element.isContentEditable)) throw new Error("nothing is focused, so there is nowhere to type; pass the field's index or selector, or click into it first");
            if (element.tagName === "SELECT") {
                return { isSelect: true, index: numberFor(element), label: describe(element) };
            }
            const into = describe(element);
            if (target == null) {
                startTypingSession(element);
                return { replacing: replace ? selectContents(element) : false, into };
            }
            element.scrollIntoView({ block: "center", inline: "center", behavior: "instant" });
            if (isFrame(element)) {
                standAside();
                return { replacing: false, clickFirst: centre(element), into };
            }
            element.focus({ preventScroll: true });
            startTypingSession(element);
            return { replacing: selectContents(element), into };
        },
        select(target, value) {
            let element = null;
            if (typeof target === "number") {
                element = pick(target);
            } else if (target && target.field != null && target.selector == null) {
                let bySelector = [];
                try {
                    bySelector = selected(target.field).filter((el) => el.tagName === "SELECT" && shown(el));
                } catch {}
                if (bySelector.length === 1) {
                    element = bySelector[0];
                } else {
                    const combos = matching(target.field, "combobox").filter(([, el]) => el.tagName === "SELECT");
                    if (combos.length === 1) element = combos[0][1];
                    else element = pick(this.resolve({ text: target.field, ...(target.index != null ? { index: target.index } : {}) }));
                }
            } else {
                element = pick(this.resolve(target));
            }
            const index = numberFor(element);
            if (element.tagName !== "SELECT") {
                throw new Error(`element [${index}] ("${describe(element)}") is <${element.tagName.toLowerCase()}>, not a <select>`);
            }
            if (element.disabled) {
                throw new Error(`select [${index}] ("${describe(element)}") is disabled`);
            }
            element.scrollIntoView({ block: "center", inline: "center", behavior: "instant" });
            element.focus({ preventScroll: true });
            const wanted = Array.isArray(value) ? value : [value];
            if (!wanted.length) throw new Error("pass at least one option value or label");
            if (!element.multiple && wanted.length > 1) {
                throw new Error(`select [${index}] ("${describe(element)}") does not allow multiple options`);
            }
            const matched = wanted.map((item) => matchOption(element, item));
            if (element.multiple) {
                const chosen = new Set(matched);
                for (const opt of element.options) opt.selected = chosen.has(opt);
            } else {
                const option = matched[0];
                option.selected = true;
                element.selectedIndex = option.index;
                setNativeValue(element, option.value);
            }
            element.dispatchEvent(new Event("input", { bubbles: true, composed: true }));
            element.dispatchEvent(new Event("change", { bubbles: true, composed: true }));
            const selectedOptions = [...element.selectedOptions].map((opt) => ({
                value: opt.value,
                text: compact(opt.textContent || opt.label || ""),
            }));
            const first = selectedOptions[0] || { value: element.value, text: "" };
            return {
                index,
                label: describe(element),
                value: first.value,
                text: first.text,
                selected: element.multiple ? selectedOptions : first.value,
            };
        },
        commitField(target, expectedValue, replace, blind) {
            const session = typingSession;
            typingSession = null;
            let element = null;
            try {
                element = target == null ? focused() : unwrapForType(pick(typeof target === "number" ? target : this.resolve(target, true)));
            } catch (err) {
                if (session && session.element) element = session.element;
                else {
                    if (session) session.cleanup();
                    throw err;
                }
            }
            if (element && blind) {
                blindElements.add(element);
            }
            const activeSession = session && (!element || session.element === element) ? session : null;
            const sawInput = Boolean(activeSession && activeSession.sawInput);
            const preRecords = activeSession && activeSession.observer ? activeSession.observer.takeRecords() : [];
            const preMutated = Boolean(activeSession && (activeSession.mutated || preRecords.length > 0));
            let hadValueBeforeChange = false;
            if (
                element &&
                element.isConnected &&
                !isFrame(element) &&
                (element.tagName === "INPUT" || element.tagName === "TEXTAREA") &&
                !["checkbox", "radio", "button", "submit", "reset", "image", "file", "hidden"].includes(element.type)
            ) {
                const special =
                    element.tagName === "INPUT" &&
                    ["date", "time", "datetime-local", "month", "week", "color", "range", "number"].includes(element.type);
                const want = expectedValue == null ? null : String(expectedValue);
                const alreadyConsumed = want != null && want.length > 0 && element.value.length === 0 && (sawInput || preMutated);
                const missed =
                    !alreadyConsumed &&
                    want != null &&
                    ((special && element.value !== want) ||
                        (replace && element.value !== want) ||
                        (want.length > 0 && element.value.length === 0));
                if (missed && !element.readOnly && !element.disabled) {
                    setNativeValue(element, want);
                    element.dispatchEvent(new Event("input", { bubbles: true, composed: true }));
                }
                hadValueBeforeChange = element.value.length > 0;
                if (!alreadyConsumed) {
                    element.dispatchEvent(new Event("change", { bubbles: true, composed: true }));
                }
            }
            const postRecords = activeSession && activeSession.observer ? activeSession.observer.takeRecords() : [];
            const mutated = preMutated || postRecords.length > 0;
            const container = activeSession ? activeSession.container : null;
            const textBefore = activeSession ? activeSession.textBefore : "";
            if (session) session.cleanup();
            const out = element && element.isConnected ? this.valueOf(target) : { value: "" };
            const needle = compact(String(expectedValue ?? "").replace(/[\r\n\t,;]+$/g, "")).toLowerCase();
            if (out.value === "" && needle.length > 0 && (sawInput || hadValueBeforeChange)) {
                const containerAfter = container && container.isConnected ? compact(container.innerText || container.textContent || "").toLowerCase() : "";
                const gainedText = Boolean(containerAfter && containerAfter.split(needle).length > textBefore.split(needle).length);
                if (mutated || gainedText) out.consumed = true;
            }
            return out;
        },
        // WebKit only acts on a bare pointer move while its page is active, so
        // when the real move left nothing hovered the page is told by hand.
        hover(x, y) {
            const target = elementAt(x, y);
            if (!target) return { hovered: null };
            if (target.matches(":hover")) return { hovered: describe(target) };
            const offset = frameOffset(target);
            const init = { bubbles: true, cancelable: true, composed: true, clientX: x - offset.x, clientY: y - offset.y, view: target.ownerDocument.defaultView };
            const entered = { ...init, bubbles: false, cancelable: false };
            const path = [];
            for (let node = target; node; node = node.parentElement) path.unshift(node);
            target.dispatchEvent(new PointerEvent("pointerover", init));
            target.dispatchEvent(new MouseEvent("mouseover", init));
            for (const node of path) {
                node.dispatchEvent(new PointerEvent("pointerenter", entered));
                node.dispatchEvent(new MouseEvent("mouseenter", entered));
            }
            target.dispatchEvent(new PointerEvent("pointermove", init));
            target.dispatchEvent(new MouseEvent("mousemove", init));
            return { hovered: describe(target), note: "Sikemux is in the background, so the page got hover events but CSS :hover styles do not apply" };
        },
        // The write sending the form under this point would make, if any.
        writeAt(x, y) {
            const element = elementAt(x, y);
            const control = element && submitControl(element);
            return control && control.form ? writeOfForm(control.form, control) : null;
        },
        // The write pressing Enter in this field would make, if any.
        writeOfField(target) {
            const element = target == null ? focused() : unwrapForType(pick(typeof target === "number" ? target : this.resolve(target, true)));
            if (!element || isFrame(element)) return null;
            const control = submitControl(element);
            if (control) return control.form ? writeOfForm(control.form, control) : null;
            const entersForm = element.tagName === "INPUT" && !["button", "reset", "file", "hidden"].includes(element.type);
            return entersForm && element.form ? writeOfForm(element.form, null) : null;
        },
        // A long value shows its end, where typing lands, with its length.
        valueOf(target) {
            const element = target == null ? focused() : unwrapForType(pick(typeof target === "number" ? target : this.resolve(target, true)));
            if (!element || isFrame(element)) return { value: null };
            const raw = "value" in element && typeof element.value === "string" ? element.value : element.innerText;
            const value = compact(raw);
            if (element.type === "password" || blindElements.has(element)) return { value: "•".repeat(Math.min(value.length, 12)), valueLength: value.length };
            return value.length > 400 ? { value: `…${value.slice(-400)}`, valueLength: value.length } : { value };
        },
        // A draggable element hands its drag to the system, which a synthesized
        // mouse cannot steer, so these drags are played out as DOM events.
        html5Drag(fromX, fromY, toX, toY) {
            const grabbed = elementAt(fromX, fromY);
            const source = grabbed && grabbed.closest('[draggable="true"], a[href]:not([draggable="false"]), img:not([draggable="false"])');
            if (!source) return { html5: false };
            const target = elementAt(toX, toY);
            if (!target) throw new Error("nothing is under the drop point");
            const data = new DataTransfer();
            const fire = (element, type, x, y) => {
                const init = { bubbles: true, cancelable: true, composed: true, clientX: x, clientY: y, dataTransfer: data };
                const event = typeof DragEvent === "function" ? new DragEvent(type, init) : new MouseEvent(type, init);
                if (!event.dataTransfer) Object.defineProperty(event, "dataTransfer", { value: data });
                return element.dispatchEvent(event);
            };
            if (!fire(source, "dragstart", fromX, fromY)) return { html5: true, dropped: false, note: "the page cancelled the drag" };
            fire(target, "dragenter", toX, toY);
            const refused = fire(target, "dragover", toX, toY);
            if (!refused) fire(target, "drop", toX, toY);
            fire(source, "dragend", toX, toY);
            return { html5: true, dropped: !refused, onto: describe(target) };
        },
        mark(x, y, ripple) {
            const { layer: root, pointer } = layer();
            standAside();
            // A tab nobody can see runs no transitions, which would leave the
            // pointer stuck where it started.
            pointer.style.transition = document.visibilityState === "visible" ? "" : "none";
            pointer.style.transform = `translate(${x}px, ${y}px)`;
            pointer.classList.add("shown");
            if (ripple) {
                const ripple = document.createElement("div");
                ripple.className = "ripple";
                Object.assign(ripple.style, { left: `${x}px`, top: `${y}px` });
                root.append(ripple);
                setTimeout(() => ripple.remove(), 600);
            }
            clearTimeout(overlay.fade);
            overlay.fade = setTimeout(() => pointer.classList.remove("shown"), AGENT_POINTER_MS);
            return {};
        },
        annotate(index, x, y, text, durationMs) {
            const element = index == null ? null : pick(index);
            if (element || x != null) {
                if (element) element.scrollIntoView({ block: "center", inline: "center", behavior: "instant" });
                const note = box(element, { x, y }, text, "box");
                overlay.notes.push(note);
                if (durationMs) setTimeout(() => note.node.remove(), durationMs);
                if (element && !onScreen(element)) return { annotated: describe(element), note: "the element is hidden or covered, so its box may not show where you expect" };
                return { annotated: element ? describe(element) : { x, y } };
            }
            if (!text) throw new Error("pass text for a caption, or an element or point to box");
            const { layer: root } = layer();
            root.querySelector(".caption")?.remove();
            const caption = document.createElement("div");
            caption.className = "caption";
            caption.textContent = text;
            root.append(caption);
            if (durationMs) setTimeout(() => caption.remove(), durationMs);
            return { caption: text };
        },
        clearAnnotations() {
            if (!overlay) return { cleared: 0 };
            const cleared = overlay.notes.length + (overlay.layer.querySelector(".caption") ? 1 : 0);
            overlay.notes.forEach((note) => note.node.remove());
            overlay.notes = [];
            overlay.layer.querySelector(".caption")?.remove();
            return { cleared };
        },
        // Numbers every element from the latest state on the page itself, so a
        // picture and the element list can be matched up.
        showMarks(visible) {
            if (overlay) overlay.marks.forEach((mark) => mark.node.remove());
            if (!visible) {
                if (overlay) overlay.marks = [];
                return {};
            }
            const modal = openModal();
            const seen = [...refs()]
                .filter(([, element]) => element.isConnected && (!modal || within(element, modal)))
                .map(([id, element]) => ({ id, element, rect: onScreen(element) }))
                .filter((mark) => mark.rect);
            const most = innerWidth * innerHeight * MAX_MARK_SHARE;
            const kept = seen.length > 1 ? seen.filter((mark) => mark.rect.width * mark.rect.height <= most) : seen;
            layer().marks = kept.map((mark) => box(mark.element, null, String(mark.id), "box marks"));
            return { marked: kept.map((mark) => mark.id) };
        },
        viewportSize() {
            return { width: innerWidth, height: innerHeight };
        },
        // Where a real click opens the chooser of the file input an upload names,
        // or of the page's only one when it names none. A hidden input, or one
        // something covers, is laid on top of the page until `unplaceFileInput`.
        // Null when the target is something else to click, such as a button.
        fileInput(target) {
            const isFileInput = (element) => element.tagName === "INPUT" && element.type === "file";
            let element = null;
            if (target == null || target.selector != null) {
                let inputs = (target == null ? selected('input[type="file"]') : selected(target.selector)).filter(isFileInput);
                const chosen = target && target.index != null && inputs.find((input) => numberOf(input) === target.index);
                if (chosen) inputs = [chosen];
                if (inputs.length > 1) {
                    const listed = lines(inputs.slice(0, 10).map((input) => [numberFor(input), input]));
                    throw new Error(`${inputs.length} file inputs match; nothing was done. Pass one of these numbers as index:\n${listed}`);
                }
                if (target == null && !inputs.length) throw missing("the page has no file input; pass the number or selector of the button that opens a chooser");
                element = inputs[0] || null;
            } else if (target.index != null && target.text == null) {
                const picked = pick(target.index);
                element = isFileInput(picked) ? picked : null;
            }
            if (!element) return null;
            const named = { index: numberFor(element), label: describe(element) };
            const middle = (rect) => ({ x: rect.left + rect.width / 2, y: rect.top + rect.height / 2 });
            if (shown(element)) {
                element.scrollIntoView({ block: "center", inline: "center", behavior: "instant" });
                const rect = visibleRect(element);
                const at = rect && middle(rect);
                if (at && reaches(element, at.x, at.y)) return { ...named, ...at };
            }
            placedInput = { element, style: element.getAttribute("style") };
            element.style.cssText += ";position:fixed!important;left:0!important;top:0!important;width:24px!important;height:24px!important;margin:0!important;display:block!important;visibility:visible!important;opacity:0.01!important;pointer-events:auto!important;transform:none!important;z-index:2147483647!important";
            let rect = rectOf(element);
            if (rect.width < 1 || rect.height < 1) {
                this.unplaceFileInput();
                throw new Error("the file input sits inside something hidden; pass the number or selector of the button that opens its chooser");
            }
            // A modal dialog, or an ancestor that makes its own layer, can still cover it; the top layer is above both.
            if (!reaches(element, middle(rect).x, middle(rect).y) && typeof element.showPopover === "function") {
                placedInput.popover = element.getAttribute("popover");
                element.setAttribute("popover", "manual");
                try {
                    element.showPopover();
                } catch {}
                rect = rectOf(element);
            }
            const at = middle(rect);
            if (!reaches(element, at.x, at.y)) {
                const over = elementAt(at.x, at.y);
                this.unplaceFileInput();
                throw new Error(`the file input stays under ${over ? describe(over) : "something else"}, so a click cannot reach it; pass the number or selector of the button that opens its chooser`);
            }
            return { ...named, ...at };
        },
        // Whether a file input on the page took files since the last call,
        // which says the page really got them.
        uploadLanded(reset) {
            if (!watchingUploads) {
                watchingUploads = true;
                const landed = (event) => {
                    if (event.target && event.target.type === "file") uploadLanded = true;
                };
                addEventListener("change", landed, true);
                addEventListener("input", landed, true);
            }
            const landed = uploadLanded;
            if (reset) uploadLanded = false;
            return landed;
        },
        unplaceFileInput() {
            if (placedInput) {
                const { element, style, popover } = placedInput;
                if (popover !== undefined) {
                    try {
                        element.hidePopover();
                    } catch {}
                    if (popover == null) element.removeAttribute("popover");
                    else element.setAttribute("popover", popover);
                }
                if (style == null) element.removeAttribute("style");
                else element.setAttribute("style", style);
            }
            placedInput = null;
            return {};
        },
        pageHeight() {
            return Math.max(document.documentElement.scrollHeight, document.body ? document.body.scrollHeight : 0);
        },
        // The height the page's content needs, which a short page's scrollHeight hides behind the viewport's.
        contentHeight() {
            return Math.ceil(document.documentElement.getBoundingClientRect().height);
        },
        // Turns snip, pin, or direct-edit mode on or off.
        snip(mode, taken, accent) {
            const missed = snipMissed;
            snipMissed = null;
            if (snipWaiter) answerSnip(null);
            if (!mode) {
                stopSnipping();
                return null;
            }
            if (missed && missed.ended) return missed;
            const resolved = mode === true ? "snip" : String(mode);
            snipLayer(resolved);
            const color = /^#[0-9a-f]{6}$/i.test(accent || "") ? accent : "#a277ff";
            overlay.layer.style.setProperty("--snip", color);
            const catcher = overlay.layer.querySelector(".snip");
            catcher.style.cursor = resolved === "snip" ? snipCursor(color) : resolved === "edit" ? "cell" : "pointer";
            overlay.layer.classList.remove("quiet");
            if (taken) flashTaken(taken);
            if (missed) return missed;
            return new Promise((resolve) => {
                snipWaiter = resolve;
            });
        },
        // Restores all temporary direct DOM edits made in edit mode.
        resetEdits() {
            finishActiveEdit(false);
            while (domEdits.length) {
                const edit = domEdits.pop();
                if (!edit.element || !edit.element.isConnected) continue;
                if (edit.kind === "text") edit.element.textContent = edit.restoreText;
                else if (edit.kind === "hide") edit.element.style.display = edit.restoreDisplay;
            }
            return {};
        },
        // Measures the page's natural content width to compute a fit-to-pane zoom factor.
        fitZoom(currentZoom) {
            const z = Number(currentZoom) > 0.05 ? Number(currentZoom) : 1.0;
            const viewportWidth = Math.max(innerWidth * z, 1);
            let contentWidth = Math.max(
                document.documentElement ? document.documentElement.scrollWidth : 0,
                document.body ? document.body.scrollWidth : 0,
            );
            const boards = document.querySelectorAll("[data-artboard], .artboard");
            for (const board of boards) {
                const r = board.getBoundingClientRect();
                contentWidth = Math.max(contentWidth, r.right + scrollX);
            }
            if (contentWidth <= 1) return 1.0;
            const scale = (viewportWidth - 16) / contentWidth;
            return Math.max(0.25, Math.min(1.0, Math.round(scale * 100) / 100));
        },
        // The pins and queued draft pins placed on this page, drawn over it.
        pins(list, look, drafts) {
            pinState.list = Array.isArray(list) ? list : [];
            pinState.drafts = Array.isArray(drafts) ? drafts : [];
            pinState.look = look || null;
            drawPins();
            return {};
        },
        pageAt() {
            return location.href;
        },
        // Where the element `selector` finds sits in the viewport, when it is in sight; nothing
        // scrolls.
        pinRect(selector) {
            let element = null;
            try {
                element = document.querySelector(selector);
            } catch {
                return null;
            }
            const rect = element && visibleRect(element);
            return rect ? { left: rect.left, top: rect.top, width: rect.width, height: rect.height } : null;
        },
        // Waits for the person to answer a pin: another note, or that it looks right.
        pinWait() {
            if (pinWaiter) {
                const waiter = pinWaiter;
                pinWaiter = null;
                waiter(null);
            }
            if (pinMissed.length) return pinMissed.shift();
            return new Promise((resolve) => {
                pinWaiter = resolve;
            });
        },
        pointerVisible(visible) {
            if (overlay) overlay.layer.classList.toggle("quiet", !visible);
            return {};
        },
        // Moves the page, or the scrolling element a target names, by deltaY
        // or to its top or bottom; a target with neither is brought into view.
        scroll(deltaY, target, to) {
            const element = target == null ? null : pick(this.resolve(target));
            const page = document.scrollingElement || document.documentElement;
            const scroller = element && (deltaY != null || to != null) ? scrollerOf(element) : page;
            if (element && deltaY == null && to == null) {
                element.scrollIntoView({ block: "center", inline: "nearest", behavior: "instant" });
                return { revealed: describe(element), onScreen: Boolean(onScreen(element)), ...scrollState(page) };
            }
            if (to === "top") scroller.scrollTo({ top: 0, behavior: "instant" });
            else if (to === "bottom") scroller.scrollTo({ top: scroller.scrollHeight, behavior: "instant" });
            else scroller.scrollBy({ top: deltaY ?? 600, behavior: "instant" });
            return scrollState(scroller);
        },
        extract(selector, read) {
            const roots = selector ? selected(selector) : [document.body];
            if (selector && roots.length === 0) throw new Error(`nothing matches "${selector}"`);
            const CAP = 40000;
            const keptLines = (text) => String(text).split("\n").map(compact).filter(Boolean).join("\n");
            const textOf = (root) => keptLines((root && (root.innerText || root.textContent)) || "") || compact(root && (root.getAttribute("aria-label") || root.getAttribute("alt") || root.getAttribute("title") || root.value || ""));
            if (!selector || roots.length === 1) {
                const text = textOf(roots[0]);
                return { url: location.href, title: document.title, text: clip(text, CAP), matches: roots.length, ...excerpt(text, read) };
            }
            let room = CAP;
            const parts = [];
            for (const root of roots) {
                if (room <= 0) break;
                const text = clip(textOf(root), Math.min(room, 4000));
                room -= text.length;
                parts.push(text || `<${root.tagName.toLowerCase()}> with no text`);
            }
            const result = { url: location.href, title: document.title, matches: roots.length, parts };
            if (parts.length < roots.length) result.note = `the text ran past ${CAP} characters, so only the first ${parts.length} matches are here`;
            return result;
        },
    };
})();
