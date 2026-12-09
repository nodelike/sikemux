(text, matchCase, wholeWord, step) => {
  const state = (window.__sikemuxFind ??= { key: "", ranges: [], at: -1 });
  const key = JSON.stringify([text, matchCase, wholeWord]);
  if (step === 0 || state.key !== key) {
    state.key = key;
    state.ranges = text ? collect() : [];
    const below = state.ranges.findIndex((range) => range.getBoundingClientRect().bottom >= 0);
    state.at = state.ranges.length ? Math.max(below, 0) : -1;
  } else if (state.ranges.length) {
    const count = state.ranges.length;
    state.at = (state.at + step + count) % count;
  }
  paint();
  reveal(state.ranges[state.at]);
  return { at: Math.max(state.at, 0), count: state.ranges.length };

  function collect() {
    const escaped = text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
    const word = "[\\p{L}\\p{N}_]";
    const source = wholeWord ? `(?<!${word})${escaped}(?!${word})` : escaped;
    const pattern = new RegExp(source, matchCase ? "gu" : "giu");
    const shown = new Map();
    const visible = (element) => {
      if (!shown.has(element)) {
        const hidden =
          /^(SCRIPT|STYLE|NOSCRIPT|TEMPLATE|TEXTAREA)$/.test(element.tagName) ||
          (element.checkVisibility ? !element.checkVisibility() : !element.getClientRects().length);
        shown.set(element, !hidden);
      }
      return shown.get(element);
    };
    const ranges = [];
    const walker = document.createTreeWalker(document.body ?? document.documentElement, NodeFilter.SHOW_TEXT);
    for (let node = walker.nextNode(); node; node = walker.nextNode()) {
      if (!node.parentElement || !visible(node.parentElement)) continue;
      for (const match of node.data.matchAll(pattern)) {
        if (!match[0]) continue;
        const range = document.createRange();
        range.setStart(node, match.index);
        range.setEnd(node, match.index + match[0].length);
        ranges.push(range);
      }
    }
    return ranges;
  }

  function paint() {
    if (!window.CSS?.highlights || typeof Highlight !== "function") {
      const current = state.ranges[state.at];
      const selection = window.getSelection();
      selection?.removeAllRanges();
      if (current) selection?.addRange(current);
      return;
    }
    if (!state.sheet) {
      state.sheet = new CSSStyleSheet();
      state.sheet.replaceSync(
        "::highlight(sikemux-find){background-color:#fde68a;color:#1c1917}" +
          "::highlight(sikemux-find-current){background-color:#f97316;color:#fff}",
      );
      document.adoptedStyleSheets = [...document.adoptedStyleSheets, state.sheet];
    }
    const current = new Highlight(...(state.ranges[state.at] ? [state.ranges[state.at]] : []));
    current.priority = 1;
    CSS.highlights.set("sikemux-find", new Highlight(...state.ranges));
    CSS.highlights.set("sikemux-find-current", current);
  }

  function reveal(range) {
    if (!range) return;
    const rect = range.getBoundingClientRect();
    if (rect.top >= 0 && rect.bottom <= innerHeight) return;
    range.startContainer.parentElement?.scrollIntoView({ block: "center", inline: "nearest" });
    const moved = range.getBoundingClientRect();
    if (moved.top < 0 || moved.bottom > innerHeight) {
      window.scrollBy(0, moved.top - innerHeight / 2);
    }
  }
}
