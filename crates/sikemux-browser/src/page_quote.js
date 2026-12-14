((covered) => {
  const held = "__sikemuxQuote";
  if (window[held]) {
    window[held].covered = covered;
    return;
  }
  const doc = document.querySelector("main.md-doc");
  if (!doc) return;
  const state = { covered };
  Object.defineProperty(window, held, { value: state });

  const NAME = "sikemux-quote";
  const EDGE = 8;
  const GAP = 8;
  const LONGEST = 8000;
  // A highlight paints only the picked glyphs, where the page's own selection also fills the
  // gaps between and beside blocks.
  const hugs = typeof Highlight === "function" && !!(window.CSS && CSS.highlights);
  if (hugs) {
    const sheet = new CSSStyleSheet();
    sheet.replaceSync(
      `::selection{background:transparent;color:inherit}` +
        `::highlight(${NAME}){background:color-mix(in oklab,var(--md-accent,#1d4ed8) 26%,transparent)}`,
    );
    document.adoptedStyleSheets = [...document.adoptedStyleSheets, sheet];
  }

  const host = document.createElement("div");
  host.setAttribute("data-sikemux-quote", "");
  host.style.cssText =
    "position:fixed;left:0;top:0;z-index:2147483647;display:none;width:max-content;" +
    "user-select:none;-webkit-user-select:none";
  const root = host.attachShadow({ mode: "closed" });
  root.innerHTML =
    `<style>` +
    `:host{all:initial}` +
    `button{all:unset;box-sizing:border-box;display:inline-flex;align-items:center;gap:6px;height:28px;` +
    `padding:0 11px 0 9px;border-radius:9px;cursor:pointer;white-space:nowrap;` +
    `font:500 12.5px/1 Figtree,-apple-system,BlinkMacSystemFont,"Segoe UI",system-ui,sans-serif;` +
    `color:var(--md-ink,#18181b);` +
    `background:color-mix(in oklab,var(--md-bg,#fff) 94%,var(--md-ink,#18181b));` +
    `border:1px solid var(--md-line-strong,#d4d4d8);` +
    `box-shadow:0 10px 28px -8px rgb(0 0 0/.28),0 2px 6px -2px rgb(0 0 0/.14);` +
    `-webkit-backdrop-filter:blur(10px);backdrop-filter:blur(10px);` +
    `animation:in 140ms cubic-bezier(.16,1,.3,1)}` +
    `button:hover{background:color-mix(in oklab,var(--md-bg,#fff) 86%,var(--md-ink,#18181b))}` +
    `button:focus-visible{outline:2px solid var(--md-accent,#1d4ed8);outline-offset:2px}` +
    `svg{width:14px;height:14px;flex:none;color:var(--md-accent,#1d4ed8)}` +
    `@keyframes in{from{opacity:0;transform:translateY(2px) scale(.98)}}` +
    `@media (prefers-reduced-motion:reduce){button{animation:none}}` +
    `</style>` +
    `<button type="button"><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" ` +
    `stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">` +
    `<path d="M21 15a2 2 0 0 1-2 2H7l-4 4V5a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2z"/>` +
    `<path d="M12 7v6"/><path d="M9 10h6"/></svg>Add to chat</button>`;
  document.documentElement.appendChild(host);
  const button = root.querySelector("button");

  const picked = () => {
    const selection = getSelection();
    if (!selection || selection.isCollapsed || !selection.rangeCount) return null;
    const range = selection.getRangeAt(0);
    if (!range.intersectsNode(doc)) return null;
    const text = selection.toString().trim();
    if (!text) return null;
    const rects = [...range.getClientRects()].filter((rect) => rect.width > 0 && rect.height > 0);
    return rects.length ? { text, rects } : null;
  };

  const hide = () => {
    host.style.display = "none";
  };

  const paint = () => {
    if (!hugs) return;
    const selection = getSelection();
    if (!selection || selection.isCollapsed || !selection.rangeCount) {
      CSS.highlights.delete(NAME);
      return;
    }
    const ranges = [];
    for (let at = 0; at < selection.rangeCount; at++) ranges.push(selection.getRangeAt(at));
    CSS.highlights.set(NAME, new Highlight(...ranges));
  };

  const show = () => {
    const pick = picked();
    if (!pick) return hide();
    host.style.display = "block";
    const width = host.offsetWidth;
    const height = host.offsetHeight;
    const first = pick.rects[0];
    const last = pick.rects[pick.rects.length - 1];
    const floor = innerHeight - state.covered - EDGE;
    let line = first;
    let top = first.top - GAP - height;
    if (top < EDGE) {
      line = last;
      top = last.bottom + GAP;
    }
    top = Math.max(EDGE, Math.min(top, floor - height));
    const centre = line.left + line.width / 2;
    const left = Math.max(EDGE, Math.min(centre - width / 2, innerWidth - EDGE - width));
    host.style.transform = `translate(${Math.round(left)}px,${Math.round(top)}px)`;
  };

  let dragging = false;
  const inside = (event) => event.composedPath().includes(host);
  document.addEventListener("selectionchange", () => {
    paint();
    if (dragging || !picked()) hide();
  });
  document.addEventListener(
    "mousedown",
    (event) => {
      if (inside(event)) return;
      dragging = true;
      hide();
    },
    true,
  );
  document.addEventListener(
    "mouseup",
    (event) => {
      dragging = false;
      if (!inside(event)) setTimeout(show, 0);
    },
    true,
  );
  document.addEventListener(
    "keyup",
    (event) => {
      if (event.shiftKey || (event.key === "a" && (event.metaKey || event.ctrlKey))) show();
    },
    true,
  );
  document.addEventListener(
    "keydown",
    (event) => {
      if (event.key === "Escape" && host.style.display !== "none") {
        hide();
        event.stopPropagation();
      }
    },
    true,
  );
  addEventListener("scroll", hide, { capture: true, passive: true });
  addEventListener("resize", hide);
  addEventListener("blur", hide);

  button.addEventListener("mousedown", (event) => event.preventDefault());
  button.addEventListener("click", (event) => {
    event.preventDefault();
    const pick = picked();
    hide();
    if (!pick) return;
    getSelection().removeAllRanges();
    const text = pick.text.length > LONGEST ? pick.text.slice(0, LONGEST) : pick.text;
    location.href = `sikemux:quote?text=${encodeURIComponent(text)}`;
  });
})
