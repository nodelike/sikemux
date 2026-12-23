((covered, look) => {
  const held = "__sikemuxQuote";
  if (window[held]) {
    window[held].covered = covered;
    window[held].restyle(look);
    window[held].place();
    return;
  }
  const root = document.body || document.documentElement;
  if (!root) return;
  // A Markdown artifact's own page; any other artifact is the agent's own HTML.
  const markdown = document.querySelector("main.md-doc");
  const scope = markdown || root;
  const state = { covered, place: () => {}, restyle: () => {} };
  Object.defineProperty(window, held, { value: state });

  const NAME = "sikemux-quote";
  const EDGE = 8;
  const GAP = 8;
  const LONGEST = 8000;
  // A highlight paints only the picked glyphs, where the page's own selection also fills the
  // gaps between and beside blocks. The agent's own HTML keeps the selection it styles.
  const hugs = !!markdown && typeof Highlight === "function" && !!(window.CSS && CSS.highlights);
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
  const shadow = host.attachShadow({ mode: "closed" });
  shadow.innerHTML =
    `<style>` +
    `:host{all:initial;--bg:#16151b;--hover:rgb(255 255 255/.06);--line:#3a3842;--ink:#ecebf2;` +
    `--accent:#a277ff;--font:Figtree}` +
    `button{all:unset;box-sizing:border-box;display:inline-flex;align-items:center;gap:6px;height:28px;` +
    `padding:0 11px 0 9px;border-radius:9px;cursor:pointer;white-space:nowrap;` +
    `font:500 12.5px/1 var(--font),-apple-system,BlinkMacSystemFont,system-ui,sans-serif;` +
    `color:var(--ink);background:var(--bg);border:1px solid var(--line);` +
    `box-shadow:0 2px 4px -2px rgb(0 0 0/.32),0 6px 16px -4px rgb(0 0 0/.36)}` +
    `button:hover{background:linear-gradient(var(--hover),var(--hover)),var(--bg)}` +
    `button:focus-visible{outline:2px solid var(--accent);outline-offset:2px}` +
    `svg{width:14px;height:14px;flex:none;color:var(--accent)}` +
    `</style>` +
    `<button type="button"><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" ` +
    `stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">` +
    `<path d="M21 15a2 2 0 0 1-2 2H7l-4 4V5a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2z"/>` +
    `<path d="M12 7v6"/><path d="M9 10h6"/></svg>Add to chat</button>`;
  document.documentElement.appendChild(host);

  // The app's own colours and font, so the pill is its chrome over any page.
  state.restyle = (look) => {
    for (const [name, value] of Object.entries(look || {})) host.style.setProperty(name, value);
  };
  state.restyle(look);

  const picked = () => {
    const selection = getSelection();
    if (!selection || selection.isCollapsed || !selection.rangeCount) return null;
    const range = selection.getRangeAt(0);
    if (!range.intersectsNode(scope)) return null;
    const text = selection.toString().trim();
    if (!text) return null;
    const rects = [...range.getClientRects()].filter((rect) => rect.width > 0 && rect.height > 0);
    return rects.length ? { text, rects } : null;
  };

  const hide = () => {
    host.style.display = "none";
  };
  const shown = () => host.style.display !== "none";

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
    const floor = innerHeight - state.covered - EDGE;
    const first = pick.rects[0];
    const last = pick.rects[pick.rects.length - 1];
    if (last.bottom < 0 || first.top > floor) return hide();
    host.style.display = "block";
    const width = host.offsetWidth;
    const height = host.offsetHeight;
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

  // Scroll and resize already arrive at most once a frame.
  const follow = () => {
    if (shown()) show();
  };
  state.place = follow;

  let dragging = false;
  const inside = (event) => event.composedPath().includes(host);
  // A right click, or a control click, opens the page's menu over the selection it keeps.
  const menu = (event) => event.button !== 0 || event.ctrlKey;
  document.addEventListener("selectionchange", () => {
    paint();
    if (dragging || !picked()) hide();
  });
  document.addEventListener(
    "mousedown",
    (event) => {
      if (inside(event) || menu(event)) return;
      dragging = true;
      hide();
    },
    true,
  );
  document.addEventListener(
    "mouseup",
    (event) => {
      if (inside(event) || menu(event)) return;
      dragging = false;
      setTimeout(show, 0);
    },
    true,
  );
  document.addEventListener(
    "keyup",
    (event) => {
      const all = event.key === "a" && (event.metaKey || event.ctrlKey);
      if (event.shiftKey || event.key === "Shift" || all) show();
    },
    true,
  );
  document.addEventListener(
    "keydown",
    (event) => {
      if (event.key === "Escape" && shown()) {
        hide();
        event.stopPropagation();
      }
    },
    true,
  );
  addEventListener("scroll", follow, { capture: true, passive: true });
  addEventListener("resize", follow);
  addEventListener("blur", hide);

  // On the host, so a click retargeted out of the closed shadow root lands here too.
  host.addEventListener("mousedown", (event) => event.preventDefault());
  host.addEventListener("click", (event) => {
    event.preventDefault();
    const pick = picked();
    hide();
    if (!pick) return;
    getSelection().removeAllRanges();
    const text = pick.text.length > LONGEST ? pick.text.slice(0, LONGEST) : pick.text;
    location.href = `sikemux:quote?text=${encodeURIComponent(text)}`;
  });
})
