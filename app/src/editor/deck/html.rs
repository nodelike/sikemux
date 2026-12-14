//! Turns a parsed PowerPoint deck into a self-contained interactive HTML slide viewer
//! suitable for sharing as a Sikemux Artifact (zero external network fetches).

use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::Arc;

use base64::Engine as _;
use gpui_kit::{Image, ImageFormat, Rgba};

use super::pptx::{
    Align, Anchor, Deck, Form, Frame, Paint, Paragraph, Shape, Slide, Step, Table, TextBox, Unshown,
};

/// Leaves comfortable headroom below the 12 MiB artifact limit for HTML chrome and CSP headers.
const MAX_IMAGE_BYTES: usize = 9 * 1024 * 1024;
const SINGLE_SPACING: f32 = 1.2;

struct Assets {
    by_ptr: HashMap<usize, Option<usize>>,
    uris: Vec<String>,
    used_bytes: usize,
    grad_seq: usize,
}

impl Assets {
    fn new() -> Self {
        Self {
            by_ptr: HashMap::new(),
            uris: Vec::new(),
            used_bytes: 0,
            grad_seq: 0,
        }
    }

    fn next_grad(&mut self) -> usize {
        self.grad_seq += 1;
        self.grad_seq
    }

    fn add(&mut self, image: &Arc<Image>) -> Option<usize> {
        let key = Arc::as_ptr(image) as usize;
        if let Some(&existing) = self.by_ptr.get(&key) {
            return existing;
        }
        let mime = match image.format {
            ImageFormat::Png => "image/png",
            ImageFormat::Jpeg => "image/jpeg",
            ImageFormat::Webp => "image/webp",
            ImageFormat::Gif => "image/gif",
            ImageFormat::Svg => "image/svg+xml",
            ImageFormat::Bmp => "image/bmp",
            ImageFormat::Tiff => "image/tiff",
            _ => "application/octet-stream",
        };
        let encoded_len = image.bytes.len().div_ceil(3) * 4 + mime.len() + 16;
        if self.used_bytes + encoded_len > MAX_IMAGE_BYTES {
            self.by_ptr.insert(key, None);
            return None;
        }
        let encoded = base64::engine::general_purpose::STANDARD.encode(&image.bytes);
        let uri = format!("data:{mime};base64,{encoded}");
        self.used_bytes += uri.len();
        let idx = self.uris.len();
        self.uris.push(uri);
        self.by_ptr.insert(key, Some(idx));
        Some(idx)
    }
}

pub(crate) fn render(deck: &Deck, title: &str) -> String {
    let mut assets = Assets::new();
    let (w, h) = deck.size;
    let count = deck.slides.len();
    let has_notes = deck
        .slides
        .iter()
        .any(|s| s.notes.as_deref().is_some_and(|n| !n.trim().is_empty()));

    let mut slides_markup = String::new();
    let mut thumbs_markup = String::new();
    let mut meta_json = String::from("[");

    for (idx, slide) in deck.slides.iter().enumerate() {
        let slide_html = render_slide(deck, slide, &mut assets);
        let active = if idx == 0 { " active" } else { "" };
        let _ = write!(
            slides_markup,
            "<div class=\"slide-slot{active}\" data-slide=\"{idx}\"><div class=\"slide-fit\"><div class=\"slide-frame\" style=\"width:{w:.2}px;height:{h:.2}px\">{slide_html}</div></div></div>"
        );
        let num = idx + 1;
        let _ = write!(
            thumbs_markup,
            "<button type=\"button\" class=\"thumb{active}\" data-go=\"{idx}\" aria-label=\"Slide {num}\"><span class=\"thumb-num\">{num}</span><span class=\"thumb-box\"><span class=\"slide-frame thumb-frame\" style=\"width:{w:.2}px;height:{h:.2}px\">{slide_html}</span></span></button>"
        );
        if idx > 0 {
            meta_json.push(',');
        }
        let slide_title = slide.title.as_deref().unwrap_or("");
        let slide_notes = slide.notes.as_deref().unwrap_or("");
        let _ = write!(
            meta_json,
            "{{\"t\":{},\"n\":{}}}",
            json_string(slide_title),
            json_string(slide_notes),
        );
    }
    meta_json.push(']');

    let mut imgs_json = String::from("[");
    for (idx, uri) in assets.uris.iter().enumerate() {
        if idx > 0 {
            imgs_json.push(',');
        }
        imgs_json.push_str(&json_string(uri));
    }
    imgs_json.push(']');

    let safe_title = escape_html(title);
    let notes_btn = if has_notes {
        "<button type=\"button\" id=\"btn-notes\" class=\"bar-btn\" aria-pressed=\"false\" title=\"Speaker notes (N)\">Notes</button>"
    } else {
        ""
    };

    format!(
        r##"<!doctype html>
<html lang="en" data-sikemux-raw>
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{safe_title}</title>
<style>
:root {{
  color-scheme: light dark;
  --bg: #f5f5f7;
  --bar: #ffffff;
  --rail: #f0f0f2;
  --border: #e2e2e6;
  --fg: #18181b;
  --muted: #6e6e77;
  --accent: #3b82f6;
  --btn-hover: #ececf0;
  --shadow: 0 12px 32px #0000001f, 0 2px 6px #00000012;
}}
@media (prefers-color-scheme: dark) {{
  :root {{
    --bg: #131316;
    --bar: #1a1a1f;
    --rail: #16161a;
    --border: #2a2a32;
    --fg: #f3f3f6;
    --muted: #9898a6;
    --accent: #60a5fa;
    --btn-hover: #25252d;
    --shadow: 0 16px 40px #00000066, 0 2px 8px #00000044;
  }}
}}
*, *::before, *::after {{ box-sizing: border-box; }}
html, body {{
  margin: 0;
  padding: 0;
  width: 100%;
  height: 100%;
  overflow: hidden;
  background: var(--bg);
  color: var(--fg);
  font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, Helvetica, Arial, sans-serif;
  -webkit-font-smoothing: antialiased;
}}
.app {{
  display: flex;
  flex-direction: column;
  width: 100%;
  height: 100%;
}}
.bar {{
  flex: none;
  height: 40px;
  padding: 0 12px;
  display: flex;
  align-items: center;
  gap: 10px;
  background: var(--bar);
  border-bottom: 1px solid var(--border);
  font-size: 12px;
}}
.counter {{
  flex: none;
  font-weight: 600;
  font-variant-numeric: tabular-nums;
}}
.slide-title {{
  flex: 1;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  color: var(--muted);
}}
.bar-actions {{
  flex: none;
  display: flex;
  align-items: center;
  gap: 4px;
}}
.bar-btn {{
  height: 26px;
  padding: 0 9px;
  border: 1px solid var(--border);
  border-radius: 6px;
  background: transparent;
  color: var(--fg);
  font: inherit;
  font-size: 12px;
  cursor: pointer;
  display: inline-flex;
  align-items: center;
  justify-content: center;
}}
.bar-btn:hover:not(:disabled) {{ background: var(--btn-hover); }}
.bar-btn:disabled {{ opacity: 0.4; cursor: default; }}
.bar-btn[aria-pressed="true"] {{
  border-color: var(--accent);
  color: var(--accent);
}}
.main {{
  flex: 1;
  min-height: 0;
  display: flex;
  flex-direction: row;
}}
.rail {{
  flex: none;
  width: 176px;
  background: var(--rail);
  border-right: 1px solid var(--border);
  overflow-y: auto;
  overflow-x: hidden;
  padding: 10px 8px;
  display: flex;
  flex-direction: column;
  gap: 8px;
}}
.thumb {{
  border: 0;
  background: transparent;
  padding: 4px;
  border-radius: 6px;
  cursor: pointer;
  display: flex;
  align-items: flex-start;
  gap: 6px;
  text-align: left;
  color: var(--muted);
}}
.thumb:hover {{ background: var(--btn-hover); }}
.thumb.active {{ color: var(--fg); }}
.thumb-num {{
  flex: none;
  width: 18px;
  font-size: 11px;
  font-variant-numeric: tabular-nums;
  text-align: right;
  padding-top: 2px;
}}
.thumb-box {{
  flex: 1;
  min-width: 0;
  position: relative;
  overflow: hidden;
  border-radius: 4px;
  border: 2px solid transparent;
  background: #ffffff;
  aspect-ratio: {w:.4} / {h:.4};
}}
.thumb.active .thumb-box {{ border-color: var(--accent); }}
.thumb-frame {{
  position: absolute;
  top: 0;
  left: 0;
  transform-origin: 0 0;
  pointer-events: none;
}}
.stage-col {{
  flex: 1;
  min-width: 0;
  min-height: 0;
  display: flex;
  flex-direction: column;
}}
.stage {{
  flex: 1;
  min-width: 0;
  min-height: 0;
  position: relative;
  padding: 20px;
  display: flex;
  align-items: center;
  justify-content: center;
  overflow: hidden;
}}
.slide-slot {{
  display: none;
  width: 100%;
  height: 100%;
  align-items: center;
  justify-content: center;
}}
.slide-slot.active {{ display: flex; }}
.slide-fit {{
  position: relative;
  overflow: hidden;
  border-radius: 3px;
  box-shadow: var(--shadow);
}}
.slide-frame {{
  position: relative;
  overflow: hidden;
  transform-origin: 0 0;
  user-select: text;
}}
.notes {{
  flex: none;
  height: 120px;
  background: var(--bar);
  border-top: 1px solid var(--border);
  padding: 10px 16px;
  overflow-y: auto;
  font-size: 13px;
  line-height: 1.5;
  white-space: pre-wrap;
}}
.notes[hidden] {{ display: none; }}
.notes-empty {{ color: var(--muted); font-style: italic; }}
.s-bg {{
  position: absolute;
  inset: 0;
  width: 100%;
  height: 100%;
  object-fit: fill;
  pointer-events: none;
}}
.s-sh {{ position: absolute; }}
.s-txt {{
  position: absolute;
  inset: 0;
  display: flex;
  flex-direction: column;
  overflow: visible;
}}
.s-p {{
  display: flex;
  flex: none;
  width: 100%;
  align-items: baseline;
}}
.s-b {{ flex: none; }}
.s-t {{ flex: 1; min-width: 0; word-break: break-word; }}
.s-tbl {{ display: flex; flex-direction: column; }}
.s-tr {{ display: flex; flex: none; }}
.s-td {{ flex: none; position: relative; }}
.s-un {{
  display: flex;
  align-items: center;
  justify-content: center;
  border: 1px dashed;
}}
@media (max-width: 680px) {{
  .main {{ flex-direction: column-reverse; }}
  .rail {{
    width: 100%;
    height: 84px;
    border-right: 0;
    border-top: 1px solid var(--border);
    flex-direction: row;
    overflow-x: auto;
    overflow-y: hidden;
    padding: 8px;
  }}
  .thumb {{
    flex: none;
    width: 112px;
    flex-direction: column;
    gap: 2px;
  }}
  .thumb-num {{ width: auto; text-align: left; padding-top: 0; }}
  .thumb-box {{ width: 100%; }}
  .stage {{ padding: 10px; }}
}}
</style>
</head>
<body>
<div class="app">
  <header class="bar">
    <span class="counter" id="counter">1 / {count}</span>
    <span class="slide-title" id="slide-title"></span>
    <div class="bar-actions">
      {notes_btn}
      <button type="button" id="btn-prev" class="bar-btn" title="Previous slide">Prev</button>
      <button type="button" id="btn-next" class="bar-btn" title="Next slide">Next</button>
    </div>
  </header>
  <div class="main">
    <nav class="rail" id="rail" aria-label="Slides">{thumbs_markup}</nav>
    <div class="stage-col">
      <main class="stage" id="stage">{slides_markup}</main>
      <section class="notes" id="notes" hidden></section>
    </div>
  </div>
</div>
<script>
(function() {{
  const W = {w:.4};
  const H = {h:.4};
  const COUNT = {count};
  const META = {meta_json};
  const IMGS = {imgs_json};

  document.querySelectorAll('img[data-img]').forEach(function(el) {{
    const uri = IMGS[Number(el.getAttribute('data-img'))];
    if (uri) el.src = uri;
  }});

  let at = 0;
  let notesOpen = false;
  const slots = Array.from(document.querySelectorAll('.slide-slot'));
  const thumbs = Array.from(document.querySelectorAll('.thumb'));
  const counter = document.getElementById('counter');
  const titleEl = document.getElementById('slide-title');
  const notesEl = document.getElementById('notes');
  const btnPrev = document.getElementById('btn-prev');
  const btnNext = document.getElementById('btn-next');
  const btnNotes = document.getElementById('btn-notes');
  const stage = document.getElementById('stage');

  function layoutStage() {{
    const cs = getComputedStyle(stage);
    const availW = Math.max(1, stage.clientWidth - parseFloat(cs.paddingLeft) - parseFloat(cs.paddingRight));
    const availH = Math.max(1, stage.clientHeight - parseFloat(cs.paddingTop) - parseFloat(cs.paddingBottom));
    const scale = Math.min(availW / W, availH / H);
    const activeSlot = slots[at];
    if (!activeSlot) return;
    const fit = activeSlot.firstElementChild;
    const frame = fit.firstElementChild;
    fit.style.width = (W * scale).toFixed(2) + 'px';
    fit.style.height = (H * scale).toFixed(2) + 'px';
    frame.style.transform = 'scale(' + scale.toFixed(6) + ')';
  }}

  function layoutThumbs() {{
    thumbs.forEach(function(btn) {{
      const box = btn.querySelector('.thumb-box');
      const frame = box.firstElementChild;
      const bw = box.clientWidth;
      if (bw > 0) {{
        frame.style.transform = 'scale(' + (bw / W).toFixed(6) + ')';
      }}
    }});
  }}

  function updateNotes() {{
    if (!notesEl) return;
    notesEl.hidden = !notesOpen;
    if (!notesOpen) return;
    const raw = (META[at] && META[at].n) || '';
    if (raw.trim()) {{
      notesEl.className = 'notes';
      notesEl.textContent = raw;
    }} else {{
      notesEl.className = 'notes notes-empty';
      notesEl.textContent = 'No speaker notes for this slide.';
    }}
  }}

  function go(next) {{
    if (COUNT === 0) return;
    const clamped = Math.max(0, Math.min(COUNT - 1, next));
    slots[at].classList.remove('active');
    thumbs[at].classList.remove('active');
    at = clamped;
    slots[at].classList.add('active');
    thumbs[at].classList.add('active');
    thumbs[at].scrollIntoView({{ block: 'nearest', inline: 'nearest' }});
    counter.textContent = (at + 1) + ' / ' + COUNT;
    titleEl.textContent = (META[at] && META[at].t) || '';
    btnPrev.disabled = at === 0;
    btnNext.disabled = at >= COUNT - 1;
    updateNotes();
    layoutStage();
  }}

  thumbs.forEach(function(btn) {{
    btn.addEventListener('click', function() {{ go(Number(btn.getAttribute('data-go'))); }});
  }});
  btnPrev.addEventListener('click', function() {{ go(at - 1); }});
  btnNext.addEventListener('click', function() {{ go(at + 1); }});
  if (btnNotes) {{
    btnNotes.addEventListener('click', function() {{
      notesOpen = !notesOpen;
      btnNotes.setAttribute('aria-pressed', notesOpen ? 'true' : 'false');
      updateNotes();
      layoutStage();
    }});
  }}
  window.addEventListener('keydown', function(e) {{
    if (e.metaKey || e.ctrlKey || e.altKey) return;
    if (e.key === 'ArrowRight' || e.key === 'ArrowDown' || e.key === 'PageDown' || e.key === ' ') {{
      e.preventDefault(); go(at + 1);
    }} else if (e.key === 'ArrowLeft' || e.key === 'ArrowUp' || e.key === 'PageUp') {{
      e.preventDefault(); go(at - 1);
    }} else if (e.key === 'Home') {{
      e.preventDefault(); go(0);
    }} else if (e.key === 'End') {{
      e.preventDefault(); go(COUNT - 1);
    }} else if ((e.key === 'n' || e.key === 'N') && btnNotes) {{
      e.preventDefault(); btnNotes.click();
    }}
  }});

  if (typeof ResizeObserver !== 'undefined') {{
    new ResizeObserver(function() {{ layoutStage(); layoutThumbs(); }}).observe(stage);
  }}
  window.addEventListener('resize', function() {{ layoutStage(); layoutThumbs(); }});
  go(0);
  requestAnimationFrame(function() {{ layoutStage(); layoutThumbs(); }});
}})();
</script>
</body>
</html>"##
    )
}

fn render_slide(deck: &Deck, slide: &Slide, assets: &mut Assets) -> String {
    let (w, h) = deck.size;
    let mut out = String::new();
    let mut bg_style = format!("position:relative;width:{w:.2}px;height:{h:.2}px;overflow:hidden;");
    let mut bg_img = String::new();
    match &slide.ground {
        Paint::Solid(color) => {
            let _ = write!(bg_style, "background:{};", hex(*color));
        }
        Paint::Fade { angle, from, to } => {
            let _ = write!(
                bg_style,
                "background:linear-gradient({angle:.1}deg,{},{});",
                hex(*from),
                hex(*to),
            );
        }
        Paint::Picture(image) => {
            if let Some(id) = assets.add(image) {
                let _ = write!(bg_img, "<img class=\"s-bg\" data-img=\"{id}\" alt=\"\">");
            }
        }
    }
    let _ = write!(out, "<div style=\"{bg_style}\">{bg_img}");
    for layer in &slide.layers {
        for shape in layer.iter() {
            render_shape(shape, slide.ink, assets, &mut out);
        }
    }
    out.push_str("</div>");
    out
}

fn render_shape(shape: &Shape, ink: Rgba, assets: &mut Assets, out: &mut String) {
    let Frame { x, y, w, h } = shape.frame;
    match &shape.form {
        Form::Box(round) => {
            let mut style = format!("left:{x:.2}px;top:{y:.2}px;width:{w:.2}px;height:{h:.2}px;");
            let rad = w.min(h) * round;
            if rad > 0.01 {
                let _ = write!(style, "border-radius:{rad:.2}px;");
            }
            let mut pic = String::new();
            match &shape.fill {
                Some(Paint::Solid(color)) => {
                    let _ = write!(style, "background:{};", hex(*color));
                }
                Some(Paint::Fade { angle, from, to }) => {
                    let _ = write!(
                        style,
                        "background:linear-gradient({angle:.1}deg,{},{});",
                        hex(*from),
                        hex(*to),
                    );
                }
                Some(Paint::Picture(image)) => {
                    if let Some(id) = assets.add(image) {
                        let _ = write!(pic, "<img class=\"s-bg\" data-img=\"{id}\" alt=\"\">");
                    }
                }
                None => {}
            }
            if let Some(line) = shape.line {
                let sw = line.width.max(0.5);
                let _ = write!(style, "border:{sw:.2}px solid {};", hex(line.color));
            }
            let _ = write!(out, "<div class=\"s-sh\" style=\"{style}\">{pic}");
            if let Some(text) = &shape.text {
                render_textbox(text, true, out);
            }
            out.push_str("</div>");
        }
        Form::Outline(steps) => {
            let mut path_d = String::new();
            for step in steps.iter() {
                match *step {
                    Step::Move(px, py) => {
                        let _ = write!(path_d, "M{:.2} {:.2}", px * w, py * h);
                    }
                    Step::Line(px, py) => {
                        let _ = write!(path_d, "L{:.2} {:.2}", px * w, py * h);
                    }
                    Step::Curve(ax, ay, bx, by, px, py) => {
                        let _ = write!(
                            path_d,
                            "C{:.2} {:.2} {:.2} {:.2} {:.2} {:.2}",
                            ax * w,
                            ay * h,
                            bx * w,
                            by * h,
                            px * w,
                            py * h,
                        );
                    }
                    Step::Close => path_d.push('Z'),
                }
            }
            let mut defs = String::new();
            let fill_attr = match &shape.fill {
                Some(Paint::Solid(color)) => hex(*color),
                Some(Paint::Fade { angle, from, to }) => {
                    let gid = assets.next_grad();
                    let rad = (*angle - 90.).to_radians();
                    let dx = rad.cos() * 0.5;
                    let dy = rad.sin() * 0.5;
                    let (x1, y1) = ((0.5 - dx) * 100., (0.5 - dy) * 100.);
                    let (x2, y2) = ((0.5 + dx) * 100., (0.5 + dy) * 100.);
                    let _ = write!(
                        defs,
                        "<defs><linearGradient id=\"g{gid}\" x1=\"{x1:.1}%\" y1=\"{y1:.1}%\" x2=\"{x2:.1}%\" y2=\"{y2:.1}%\"><stop offset=\"0%\" stop-color=\"{}\"/><stop offset=\"100%\" stop-color=\"{}\"/></linearGradient></defs>",
                        hex(*from),
                        hex(*to),
                    );
                    format!("url(#g{gid})")
                }
                _ => "none".to_owned(),
            };
            let stroke_attr = match shape.line {
                Some(line) => format!(
                    " stroke=\"{}\" stroke-width=\"{:.2}\"",
                    hex(line.color),
                    line.width.max(0.5),
                ),
                None => String::new(),
            };
            let _ = write!(
                out,
                "<div class=\"s-sh\" style=\"left:{x:.2}px;top:{y:.2}px;width:{w:.2}px;height:{h:.2}px;\"><svg viewBox=\"0 0 {w:.2} {h:.2}\" width=\"{w:.2}\" height=\"{h:.2}\" style=\"position:absolute;inset:0;width:100%;height:100%;overflow:visible\">{defs}<path d=\"{path_d}\" fill=\"{fill_attr}\"{stroke_attr}/></svg>"
            );
            if let Some(text) = &shape.text {
                render_textbox(text, true, out);
            }
            out.push_str("</div>");
        }
        Form::Line { rises } => {
            let Some(line) = shape.line else {
                return;
            };
            let (x1, y1, x2, y2) = if *rises {
                (0.0, h, w, 0.0)
            } else {
                (0.0, 0.0, w, h)
            };
            let _ = write!(
                out,
                "<div class=\"s-sh\" style=\"left:{x:.2}px;top:{y:.2}px;width:{w:.2}px;height:{h:.2}px;\"><svg viewBox=\"0 0 {w:.2} {h:.2}\" width=\"{w:.2}\" height=\"{h:.2}\" style=\"position:absolute;inset:0;width:100%;height:100%;overflow:visible\"><line x1=\"{x1:.2}\" y1=\"{y1:.2}\" x2=\"{x2:.2}\" y2=\"{y2:.2}\" stroke=\"{}\" stroke-width=\"{:.2}\"/></svg></div>",
                hex(line.color),
                line.width.max(0.5),
            );
        }
        Form::Picture { image, crop, round } => {
            let Some(id) = assets.add(image) else {
                return;
            };
            let [left, top, right, bottom] = *crop;
            let cut = crop.iter().any(|c| *c > 0.001) && left + right < 0.95 && top + bottom < 0.95;
            let rad = w.min(h) * round;
            let rad_css = if rad > 0.01 {
                format!("border-radius:{rad:.2}px;")
            } else {
                String::new()
            };
            if !cut {
                let _ = write!(
                    out,
                    "<div class=\"s-sh\" style=\"left:{x:.2}px;top:{y:.2}px;width:{w:.2}px;height:{h:.2}px;\"><img data-img=\"{id}\" alt=\"\" style=\"width:100%;height:100%;object-fit:fill;display:block;{rad_css}\"></div>"
                );
            } else {
                let whole_w = w / (1. - left - right);
                let whole_h = h / (1. - top - bottom);
                let _ = write!(
                    out,
                    "<div class=\"s-sh\" style=\"left:{x:.2}px;top:{y:.2}px;width:{w:.2}px;height:{h:.2}px;overflow:hidden;{rad_css}\"><img data-img=\"{id}\" alt=\"\" style=\"position:absolute;left:{:.2}px;top:{:.2}px;width:{whole_w:.2}px;height:{whole_h:.2}px;object-fit:fill;\"></div>",
                    -left * whole_w,
                    -top * whole_h,
                );
            }
        }
        Form::Table(table) => {
            let _ = write!(
                out,
                "<div class=\"s-sh s-tbl\" style=\"left:{x:.2}px;top:{y:.2}px;width:{w:.2}px;\">"
            );
            render_table(table, out);
            out.push_str("</div>");
        }
        Form::Unshown(what) => {
            let label = match what {
                Unshown::Chart => "Chart",
                Unshown::Diagram => "Diagram",
                Unshown::Picture => "Picture",
                Unshown::Object => "Object",
            };
            let border = hex(Rgba { a: 0.25, ..ink });
            let color = hex(Rgba { a: 0.6, ..ink });
            let _ = write!(
                out,
                "<div class=\"s-sh s-un\" style=\"left:{x:.2}px;top:{y:.2}px;width:{w:.2}px;height:{h:.2}px;border-color:{border};color:{color};font-size:14px;\">{label}</div>"
            );
        }
    }
}

fn render_table(table: &Table, out: &mut String) {
    let rule = hex(table.rule);
    for row in &table.rows {
        let _ = write!(
            out,
            "<div class=\"s-tr\" style=\"min-height:{:.2}px;\">",
            row.height
        );
        let mut column = 0;
        for cell in &row.cells {
            let from = column;
            column += cell.span;
            if cell.span == 0 {
                continue;
            }
            let Some(slice) = table.columns.get(from..column) else {
                continue;
            };
            let wide: f32 = slice.iter().sum();
            let mut style = format!("width:{wide:.2}px;border:0.5px solid {rule};");
            match &cell.fill {
                Some(Paint::Solid(color)) => {
                    let _ = write!(style, "background:{};", hex(*color));
                }
                Some(Paint::Fade { angle, from, to }) => {
                    let _ = write!(
                        style,
                        "background:linear-gradient({angle:.1}deg,{},{});",
                        hex(*from),
                        hex(*to),
                    );
                }
                _ => {}
            }
            let _ = write!(out, "<div class=\"s-td\" style=\"{style}\">");
            if let Some(text) = &cell.text {
                render_textbox(text, false, out);
            }
            out.push_str("</div>");
        }
        out.push_str("</div>");
    }
}

fn render_textbox(text: &TextBox, absolute: bool, out: &mut String) {
    let [left, top, right, bottom] = text.inset;
    let justify = match text.anchor {
        Anchor::Top => "flex-start",
        Anchor::Middle => "center",
        Anchor::Bottom => "flex-end",
    };
    let (class_attr, extra) = if absolute {
        (" class=\"s-txt\"", "")
    } else {
        ("", "width:100%;height:100%;")
    };
    let _ = write!(
        out,
        "<div{class_attr} style=\"display:flex;flex-direction:column;{extra}justify-content:{justify};padding:{top:.2}px {right:.2}px {bottom:.2}px {left:.2}px;\">"
    );
    for p in &text.paragraphs {
        render_paragraph(p, text.wraps, out);
    }
    out.push_str("</div>");
}

fn render_paragraph(p: &Paragraph, wraps: bool, out: &mut String) {
    let line = SINGLE_SPACING * p.leading;
    let mut style = format!(
        "margin-top:{:.2}px;font-size:{:.2}px;line-height:{line:.3};",
        p.before, p.size
    );
    if let Some(font) = &p.font {
        let _ = write!(style, "font-family:'{}',sans-serif;", escape_css_str(font));
    }
    if p.text.trim().is_empty() {
        let h = p.size * line;
        let _ = write!(
            out,
            "<div class=\"s-p\" style=\"{style}height:{h:.2}px;\"></div>"
        );
        return;
    }
    let align = match p.align {
        Align::Left => "left",
        Align::Center => "center",
        Align::Right => "right",
    };
    let wrap_css = if wraps { "" } else { "white-space:nowrap;" };

    if let Some(bullet) = &p.bullet {
        let pad_left = (p.margin - p.hang).max(0.);
        let _ = write!(style, "padding-left:{pad_left:.2}px;");
        let first_color = p
            .inks
            .first()
            .map(|(_, ink)| format!("color:{};", hex(ink.color)))
            .unwrap_or_default();
        let pad_right = if p.hang > 0. { 0. } else { 6. };
        let _ = write!(
            out,
            "<div class=\"s-p\" style=\"{style}\"><span class=\"s-b\" style=\"min-width:{:.2}px;padding-right:{pad_right:.2}px;{first_color}\">{}</span><span class=\"s-t\" style=\"text-align:{align};{wrap_css}\">",
            p.hang,
            escape_html(bullet),
        );
    } else {
        let _ = write!(
            out,
            "<div class=\"s-p\" style=\"{style}padding-left:{:.2}px;\"><span class=\"s-t\" style=\"text-align:{align};{wrap_css}\">",
            p.margin,
        );
    }
    render_runs(&p.text, &p.inks, out);
    out.push_str("</span></div>");
}

fn render_runs(text: &str, inks: &[(std::ops::Range<usize>, super::pptx::Ink)], out: &mut String) {
    if inks.is_empty() {
        out.push_str(&escape_html(text));
        return;
    }
    let mut cursor = 0;
    for (range, ink) in inks {
        let start = range.start.min(text.len());
        let end = range.end.min(text.len());
        let Some(run) = (start < end).then(|| text.get(start..end)).flatten() else {
            continue;
        };
        if start > cursor {
            if let Some(gap) = text.get(cursor..start) {
                out.push_str(&escape_html(gap));
            }
        }
        let mut style = format!("color:{};", hex(ink.color));
        if ink.bold {
            style.push_str("font-weight:700;");
        }
        if ink.italic {
            style.push_str("font-style:italic;");
        }
        if ink.underline {
            style.push_str("text-decoration:underline;");
        }
        let _ = write!(out, "<span style=\"{style}\">{}</span>", escape_html(run));
        cursor = end;
    }
    if let Some(tail) = text.get(cursor..).filter(|tail| !tail.is_empty()) {
        out.push_str(&escape_html(tail));
    }
}

fn hex(color: Rgba) -> String {
    let ch = |v: f32| (v.clamp(0., 1.) * 255.).round() as u8;
    let (r, g, b, a) = (ch(color.r), ch(color.g), ch(color.b), ch(color.a));
    if a == 255 {
        format!("#{r:02x}{g:02x}{b:02x}")
    } else {
        format!("#{r:02x}{g:02x}{b:02x}{a:02x}")
    }
}

fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

fn escape_css_str(text: &str) -> String {
    text.chars()
        .filter(|c| !matches!(c, '\'' | '"' | ';' | '<' | '>' | '{' | '}' | '\\'))
        .collect()
}

fn json_string(text: &str) -> String {
    // Also escapes `<` so `</script>` inside slide text or notes can never close the script tag.
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '<' => out.push_str("\\u003c"),
            '>' => out.push_str("\\u003e"),
            '&' => out.push_str("\\u0026"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
