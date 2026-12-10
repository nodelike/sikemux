(text, matchCase, wholeWord, step, token = 0) => {
  const latest = window.__sikemuxFindToken ?? 0;
  if (token && token < latest) return null;
  if (token) window.__sikemuxFindToken = token;

  const state = (window.__sikemuxFind ??= { key: "", ranges: [], at: -1 });
  const key = JSON.stringify([text, matchCase, wholeWord]);
  const changed = step === 0 || state.key !== key;
  const stale =
    !changed &&
    state.ranges.some(
      (range) =>
        range.collapsed ||
        !range.startContainer.isConnected ||
        !range.endContainer.isConnected,
    );
  if (changed || stale) {
    state.key = key;
    state.ranges = text ? collect() : [];
    if (!state.ranges.length) {
      state.at = -1;
    } else if (changed) {
      const below = state.ranges.findIndex(
        (range) => range.getBoundingClientRect().bottom >= 0,
      );
      state.at = Math.max(below, 0);
    } else {
      const count = state.ranges.length;
      const from = Math.min(Math.max(state.at, 0), count - 1);
      state.at = (((from + step) % count) + count) % count;
    }
  } else if (state.ranges.length) {
    const count = state.ranges.length;
    state.at = (state.at + step + count) % count;
  }
  paint();
  reveal(state.ranges[state.at]);
  return { at: Math.max(state.at, 0), count: state.ranges.length };

  function collect() {
    const root = document.body ?? document.documentElement;
    if (!root) return [];
    const escaped = text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
    const word = "[\\p{L}\\p{N}_]";
    const source = wholeWord ? `(?<!${word})${escaped}(?!${word})` : escaped;
    const pattern = new RegExp(source, matchCase ? "gu" : "giu");

    const hiddenTags =
      /^(SCRIPT|STYLE|NOSCRIPT|TEMPLATE|TEXTAREA|OPTION|TITLE|HEAD)$/;
    const breakerTags =
      /^(BR|HR|IMG|INPUT|SELECT|TEXTAREA|IFRAME|VIDEO|AUDIO|CANVAS|SVG|OBJECT|EMBED)$/;
    const styles = new Map();
    const styleOf = (element) => {
      let style = styles.get(element);
      if (!style) {
        style = getComputedStyle(element);
        styles.set(element, style);
      }
      return style;
    };
    const shown = new Map();
    const visible = (element) => {
      if (!shown.has(element)) {
        const tag = element.tagName.toUpperCase();
        const style = styleOf(element);
        const hidden =
          hiddenTags.test(tag) ||
          style.visibility === "hidden" ||
          style.visibility === "collapse" ||
          (element.checkVisibility
            ? !element.checkVisibility()
            : !element.getClientRects().length);
        shown.set(element, !hidden);
      }
      return shown.get(element);
    };
    const blocks = new Map();
    const isInline = (element) =>
      /^(inline|contents|ruby)/.test(styleOf(element).display);
    const blockOf = (element) => {
      let current = element;
      const trail = [];
      while (
        current &&
        current !== root &&
        !blocks.has(current) &&
        isInline(current)
      ) {
        trail.push(current);
        current = current.parentElement;
      }
      const owner = (current && blocks.get(current)) ?? current ?? root;
      for (const el of trail) blocks.set(el, owner);
      if (current && !blocks.has(current)) blocks.set(current, owner);
      return owner;
    };

    const ranges = [];
    let segments = [];
    let parts = [];
    let runLen = 0;
    let runBlock = null;

    const flush = () => {
      if (!segments.length) return;
      const joined = parts.join("");
      let segIdx = 0;
      for (const match of joined.matchAll(pattern)) {
        if (!match[0]) continue;
        const start = match.index;
        const end = start + match[0].length;
        while (segIdx < segments.length && segments[segIdx].end <= start)
          segIdx++;
        let endIdx = segIdx;
        while (endIdx < segments.length && segments[endIdx].end < end) endIdx++;
        if (segIdx >= segments.length || endIdx >= segments.length) break;
        const range = document.createRange();
        range.setStart(segments[segIdx].node, start - segments[segIdx].start);
        range.setEnd(segments[endIdx].node, end - segments[endIdx].start);
        ranges.push(range);
      }
      segments = [];
      parts = [];
      runLen = 0;
      runBlock = null;
    };

    const walker = document.createTreeWalker(
      root,
      NodeFilter.SHOW_ELEMENT | NodeFilter.SHOW_TEXT,
    );
    for (let node = walker.nextNode(); node; node = walker.nextNode()) {
      if (node.nodeType === Node.ELEMENT_NODE) {
        const tag = node.tagName.toUpperCase();
        if (breakerTags.test(tag) || !isInline(node)) {
          flush();
        }
        continue;
      }
      if (!node.data || !node.parentElement || !visible(node.parentElement))
        continue;
      const block = blockOf(node.parentElement);
      if (block !== runBlock) {
        flush();
        runBlock = block;
      }
      const start = runLen;
      runLen += node.data.length;
      segments.push({ node, start, end: runLen });
      parts.push(node.data);
    }
    flush();
    return ranges;
  }

  function paint() {
    if (!window.CSS?.highlights || typeof Highlight !== "function") {
      const current = state.ranges[state.at];
      const selection = window.getSelection();
      selection?.removeAllRanges();
      if (current) {
        selection?.addRange(current);
        state.usedSelection = true;
      }
      return;
    }
    if (!state.sheet) {
      state.sheet = new CSSStyleSheet();
      state.sheet.replaceSync(
        "::highlight(sikemux-find){background-color:#fde68a;color:#1c1917}" +
          "::highlight(sikemux-find-current){background-color:#f97316;color:#fff}",
      );
      document.adoptedStyleSheets = [
        ...document.adoptedStyleSheets,
        state.sheet,
      ];
    }
    const all = new Highlight();
    for (const range of state.ranges) all.add(range);
    const current = new Highlight();
    if (state.ranges[state.at]) current.add(state.ranges[state.at]);
    current.priority = 1;
    window.CSS.highlights.set("sikemux-find", all);
    window.CSS.highlights.set("sikemux-find-current", current);
  }

  function reveal(range) {
    if (!range) return;
    let rect = range.getBoundingClientRect();
    for (
      let el = range.startContainer.parentElement;
      el;
      el = el.parentElement
    ) {
      if (el === document.documentElement || el === document.scrollingElement)
        break;
      const style = getComputedStyle(el);
      const scrollY =
        /(auto|scroll|overlay)/.test(style.overflowY) &&
        el.scrollHeight > el.clientHeight + 1;
      const scrollX =
        /(auto|scroll|overlay)/.test(style.overflowX) &&
        el.scrollWidth > el.clientWidth + 1;
      if (!scrollY && !scrollX) continue;
      const box = el.getBoundingClientRect();
      let moved = false;
      if (scrollY && (rect.top < box.top || rect.bottom > box.bottom)) {
        el.scrollTop +=
          rect.top - box.top - Math.max(0, box.height - rect.height) / 2;
        moved = true;
      }
      if (scrollX && (rect.left < box.left || rect.right > box.right)) {
        el.scrollLeft +=
          rect.left - box.left - Math.max(0, box.width - rect.width) / 2;
        moved = true;
      }
      if (moved) rect = range.getBoundingClientRect();
    }
    const dy =
      rect.top < 0 || rect.bottom > innerHeight
        ? rect.top - Math.max(0, innerHeight - rect.height) / 2
        : 0;
    const dx =
      rect.left < 0 || rect.right > innerWidth
        ? rect.left - Math.max(0, innerWidth - rect.width) / 2
        : 0;
    if (dx || dy) window.scrollBy(dx, dy);
  }
};
