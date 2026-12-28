import {
  type CSSProperties,
  type ReactNode,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
} from "react";

import {
  css,
  type Deck,
  type Paint,
  type Paragraph,
  type Shape,
  type Slide,
  type TextBox,
} from "./pptx.ts";

export function useNarrow(): boolean {
  const query = "(max-width: 700px)";
  const [narrow, setNarrow] = useState(() => matchMedia(query).matches);
  useEffect(() => {
    const list = matchMedia(query);
    const change = () => setNarrow(list.matches);
    list.addEventListener("change", change);
    return () => list.removeEventListener("change", change);
  }, []);
  return narrow;
}

function background(paint: Paint | undefined): string | undefined {
  if (!paint) return undefined;
  if (paint.kind === "solid") return css(paint.color);
  if (paint.kind === "fade")
    return `linear-gradient(${paint.angle}deg, ${css(paint.from)}, ${css(paint.to)})`;
  return `url("${paint.url}") center / 100% 100% no-repeat`;
}

function flat(paint: Paint | undefined): string {
  if (paint?.kind === "solid") return css(paint.color);
  if (paint?.kind === "fade") return css(paint.from);
  return "none";
}

function fontStack(font: string | undefined): string {
  const stand =
    font && /mono|consol|courier|menlo|monaco/i.test(font)
      ? "Menlo, Consolas, monospace"
      : font &&
          /times|georgia|cambria|garamond|serif|palatino|book/i.test(font) &&
          !/sans/i.test(font)
        ? '"Times New Roman", Georgia, serif'
        : '"Helvetica Neue", Arial, "Segoe UI", sans-serif';
  return font ? `"${font.replace(/"/g, "")}", ${stand}` : stand;
}

function Line({ paragraph, wraps }: { paragraph: Paragraph; wraps: boolean }) {
  const leading = 1.2 * paragraph.leading;
  const style: CSSProperties = {
    marginTop: paragraph.before,
    fontSize: paragraph.size,
    lineHeight: leading,
    fontFamily: fontStack(paragraph.font),
    textAlign: paragraph.align,
    paddingLeft: Math.max(
      0,
      paragraph.bullet ? paragraph.margin - paragraph.hang : paragraph.margin,
    ),
  };
  if (!paragraph.text.trim())
    return (
      <div
        className="dk-p"
        style={{ ...style, height: paragraph.size * leading }}
      />
    );
  return (
    <div className="dk-p" style={style}>
      {paragraph.bullet ? (
        <span
          className="dk-bullet"
          style={{
            minWidth: paragraph.hang,
            paddingRight: paragraph.hang === 0 ? 6 : 0,
            color: paragraph.bulletColor
              ? css(paragraph.bulletColor)
              : undefined,
          }}
        >
          {paragraph.bullet}
        </span>
      ) : null}
      <div
        className="dk-runs"
        style={{
          whiteSpace: wraps ? "pre-wrap" : "pre",
          textAlign: paragraph.align,
        }}
      >
        {paragraph.runs.map((run, at) => (
          <span
            key={at}
            style={{
              color: css(run.ink.color),
              fontWeight: run.ink.bold ? 700 : 400,
              fontStyle: run.ink.italic ? "italic" : undefined,
              textDecoration: run.ink.underline ? "underline" : undefined,
            }}
          >
            {run.text}
          </span>
        ))}
      </div>
    </div>
  );
}

function Text({ text }: { text: TextBox }) {
  const [left, top, right, bottom] = text.inset;
  return (
    <div
      className="dk-text"
      style={{
        padding: `${top}px ${right}px ${bottom}px ${left}px`,
        justifyContent:
          text.anchor === "middle"
            ? "center"
            : text.anchor === "bottom"
              ? "flex-end"
              : "flex-start",
      }}
    >
      {text.paragraphs.map((paragraph, at) => (
        <Line key={at} paragraph={paragraph} wraps={text.wraps} />
      ))}
    </div>
  );
}

function Drawn({ shape }: { shape: Shape }) {
  const { frame, form, line } = shape;
  const place: CSSProperties = {
    left: frame.x,
    top: frame.y,
    width: frame.w,
    height: frame.h,
  };
  const stroke = line
    ? { stroke: css(line.color), strokeWidth: Math.max(line.width, 0.5) }
    : { stroke: "none" };
  switch (form.kind) {
    case "box":
      return (
        <div
          className="dk-shape"
          style={{
            ...place,
            borderRadius: Math.min(frame.w, frame.h) * form.round,
            background: background(shape.fill),
            border: line
              ? `${Math.max(line.width, 0.5)}px solid ${css(line.color)}`
              : undefined,
          }}
        >
          {shape.text ? <Text text={shape.text} /> : null}
        </div>
      );
    case "outline": {
      const d = form.steps
        .map((step) =>
          step[0] === "Z"
            ? "Z"
            : `${step[0]}${step
                .slice(1)
                .map((v, i) =>
                  ((v as number) * (i % 2 ? frame.h : frame.w)).toFixed(2),
                )
                .join(" ")}`,
        )
        .join("");
      return (
        <div className="dk-shape" style={place}>
          <svg className="dk-svg" width={frame.w} height={frame.h}>
            <path d={d} fill={flat(shape.fill)} {...stroke} />
          </svg>
          {shape.text ? <Text text={shape.text} /> : null}
        </div>
      );
    }
    case "line":
      return (
        <svg
          className="dk-svg"
          style={{ position: "absolute", ...place }}
          width={Math.max(frame.w, 1)}
          height={Math.max(frame.h, 1)}
        >
          <line
            x1={0}
            y1={form.rises ? frame.h : 0}
            x2={frame.w}
            y2={form.rises ? 0 : frame.h}
            {...stroke}
          />
        </svg>
      );
    case "picture": {
      const [l, t, r, b] = form.crop;
      const cropped =
        [l, t, r, b].some((cut) => Math.abs(cut) > 0.001) &&
        l + r < 0.95 &&
        t + b < 0.95;
      const whole = cropped
        ? { width: frame.w / (1 - l - r), height: frame.h / (1 - t - b) }
        : { width: frame.w, height: frame.h };
      return (
        <div
          className="dk-shape dk-clip"
          style={{
            ...place,
            borderRadius: Math.min(frame.w, frame.h) * form.round,
          }}
        >
          <img
            src={form.url}
            alt=""
            draggable={false}
            style={{
              ...whole,
              left: cropped ? -l * whole.width : 0,
              top: cropped ? -t * whole.height : 0,
            }}
          />
        </div>
      );
    }
    case "table": {
      const { table } = form;
      return (
        <div className="dk-shape dk-table" style={place}>
          {table.rows.map((row, at) => {
            let column = 0;
            return (
              <div
                key={at}
                className="dk-row"
                style={{ minHeight: row.height }}
              >
                {row.cells.map((cell, index) => {
                  const width = table.columns
                    .slice(column, column + cell.span)
                    .reduce((a, b) => a + b, 0);
                  column += cell.span;
                  if (cell.span === 0) return null;
                  return (
                    <div
                      key={index}
                      className="dk-cell"
                      style={{
                        width,
                        background: background(cell.fill),
                        borderColor: css(table.rule),
                      }}
                    >
                      {cell.text ? <Text text={cell.text} /> : null}
                    </div>
                  );
                })}
              </div>
            );
          })}
        </div>
      );
    }
  }
}

/** One slide drawn in points and scaled to `width` pixels. */
export function SlideView({
  deck,
  slide,
  width,
}: {
  deck: Deck;
  slide: Slide;
  width: number;
}) {
  const [w, h] = deck.size;
  const scale = width / w;
  return (
    <div className="dk-slide" style={{ width, height: h * scale }}>
      <div
        className="dk-points"
        style={{
          width: w,
          height: h,
          transform: `scale(${scale})`,
          background: background(slide.ground),
          color: css(slide.ink),
        }}
      >
        {slide.shapes.map((shape, at) => (
          <Drawn key={at} shape={shape} />
        ))}
      </div>
    </div>
  );
}

export function DeckView({ deck, corner }: { deck: Deck; corner?: ReactNode }) {
  const narrow = useNarrow();
  const [index, setIndex] = useState(0);
  const stage = useRef<HTMLDivElement | null>(null);
  const film = useRef<HTMLDivElement | null>(null);
  const [room, setRoom] = useState({ w: 0, h: 0 });
  const count = deck.slides.length;
  const slide = deck.slides[index];

  useLayoutEffect(() => {
    const el = stage.current;
    if (!el) return;
    const observer = new ResizeObserver(() =>
      setRoom({ w: el.clientWidth, h: el.clientHeight }),
    );
    observer.observe(el);
    return () => observer.disconnect();
  }, []);

  useEffect(() => {
    function onKey(event: KeyboardEvent) {
      const target = event.target as HTMLElement | null;
      if (
        event.defaultPrevented ||
        target?.closest(".rd-rail, input, textarea, [contenteditable]")
      )
        return;
      const back = ["ArrowLeft", "ArrowUp", "PageUp"].includes(event.key);
      const ahead = ["ArrowRight", "ArrowDown", "PageDown", " "].includes(
        event.key,
      );
      if (!back && !ahead) return;
      event.preventDefault();
      setIndex((at) => Math.min(count - 1, Math.max(0, at + (back ? -1 : 1))));
    }
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [count]);

  useEffect(() => {
    film.current
      ?.querySelector(".on")
      ?.scrollIntoView({ block: "nearest", inline: "nearest" });
  }, [index]);

  const inset = narrow ? 12 : 24;
  const [w, h] = deck.size;
  const width = Math.max(
    0,
    Math.min(room.w - inset * 2, ((room.h - inset * 2) * w) / h),
  );

  return (
    <div className="dk">
      <div className="dk-bar">
        <span className="dk-count">
          {index + 1} / {count}
        </span>
        {slide.title ? <span className="dk-title">{slide.title}</span> : null}
      </div>
      <div className="dk-body">
        <div ref={film} className="dk-film" aria-label="Slides">
          {deck.slides.map((each, at) => (
            <button
              key={at}
              type="button"
              className={at === index ? "on" : undefined}
              aria-label={`Slide ${at + 1}`}
              aria-current={at === index}
              onClick={() => setIndex(at)}
            >
              <span className="dk-no">{at + 1}</span>
              <span className="dk-thumb">
                <SlideView deck={deck} slide={each} width={narrow ? 92 : 114} />
              </span>
            </button>
          ))}
        </div>
        <div ref={stage} className="dk-stage">
          {width > 0 ? (
            <div className="dk-shown">
              <SlideView deck={deck} slide={slide} width={width} />
            </div>
          ) : null}
          {corner}
        </div>
      </div>
    </div>
  );
}
