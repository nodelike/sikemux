import {
  type KeyboardEvent,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
} from "react";

import { columnName, type Sheet, type Workbook } from "./table.ts";
import { settle } from "./store.ts";

const ROW = 24;
const HEAD = 20;
const NUMBERS = 44;
const MOST_COLUMNS = 256;
const SPARE = 12;

function count(n: number, one: string) {
  return `${n.toLocaleString("en-US")} ${one}${n === 1 ? "" : "s"}`;
}

/** One sheet in the Ledger look: cell bar, sticky letters and numbers, rows drawn as they scroll in. */
function Grid({ sheet }: { sheet: Sheet }) {
  const scroller = useRef<HTMLDivElement | null>(null);
  const [top, setTop] = useState(0);
  const [height, setHeight] = useState(600);
  const [chosen, setChosen] = useState<[number, number]>([0, 0]);
  const columns = Math.min(sheet.columns, MOST_COLUMNS);
  const rows = sheet.rows.length;

  useLayoutEffect(() => {
    const el = scroller.current;
    if (!el) return;
    const observer = new ResizeObserver(() => setHeight(el.clientHeight));
    observer.observe(el);
    return () => observer.disconnect();
  }, []);

  const first = Math.max(0, Math.floor(top / ROW) - SPARE);
  const last = Math.min(rows, Math.ceil((top + height) / ROW) + SPARE);
  const [row, column] = chosen;
  const cell = sheet.rows[row]?.[column];
  const widths = sheet.widths.slice(0, columns);

  function move(event: KeyboardEvent<HTMLDivElement>) {
    const step: Record<string, [number, number]> = {
      ArrowUp: [-1, 0],
      ArrowDown: [1, 0],
      ArrowLeft: [0, -1],
      ArrowRight: [0, 1],
    };
    const by = step[event.key];
    if (!by || rows === 0) return;
    event.preventDefault();
    const next: [number, number] = [
      Math.min(rows - 1, Math.max(0, row + by[0])),
      Math.min(Math.max(columns - 1, 0), Math.max(0, column + by[1])),
    ];
    setChosen(next);
    const el = scroller.current;
    if (!el) return;
    const pad = getComputedStyle(el);
    const bottom = el.clientHeight - parseFloat(pad.paddingBottom);
    const right = el.clientWidth - parseFloat(pad.paddingRight);
    const y = HEAD + next[0] * ROW;
    if (y < el.scrollTop + HEAD) el.scrollTop = y - HEAD;
    else if (y + ROW > el.scrollTop + bottom) el.scrollTop = y + ROW - bottom;
    const x = NUMBERS + widths.slice(0, next[1]).reduce((a, b) => a + b, 0);
    const w = widths[next[1]] ?? 0;
    if (x < el.scrollLeft + NUMBERS) el.scrollLeft = x - NUMBERS;
    else if (x + w > el.scrollLeft + right) el.scrollLeft = x + w - right;
  }

  const capped = sheet.rowCount > rows || sheet.columns > columns;
  return (
    <>
      <div className="ld-fx">
        <span className="ld-cell">
          {columnName(column)}
          {row + 1}
        </span>
        <i>fx</i>
        <span className="ld-value">{cell?.input ?? ""}</span>
      </div>
      <div
        ref={scroller}
        className="ld-scroll"
        tabIndex={0}
        aria-label={`${sheet.name} cells`}
        onKeyDown={move}
        onScroll={(event) => setTop(event.currentTarget.scrollTop)}
      >
        <table className="ld-grid">
          <colgroup>
            <col style={{ width: NUMBERS }} />
            {widths.map((width, index) => (
              <col key={index} style={{ width }} />
            ))}
          </colgroup>
          <thead>
            <tr>
              <th className="ld-corner" />
              {widths.map((_, index) => (
                <th key={index} className={index === column ? "on" : undefined}>
                  {columnName(index)}
                </th>
              ))}
            </tr>
          </thead>
          <tbody>
            {first > 0 ? (
              <tr style={{ height: first * ROW }} aria-hidden />
            ) : null}
            {sheet.rows.slice(first, last).map((cells, offset) => {
              const at = first + offset;
              return (
                <tr key={at}>
                  <td className={at === row ? "rn on" : "rn"}>{at + 1}</td>
                  {widths.map((_, index) => {
                    const value = cells[index];
                    const classes = [
                      value?.numeric ? "n" : "",
                      value?.negative ? "neg" : "",
                      value?.bold ? "b" : "",
                      at === row && index === column ? "sel" : "",
                    ]
                      .filter(Boolean)
                      .join(" ");
                    return (
                      <td
                        key={index}
                        className={classes || undefined}
                        onMouseDown={() => setChosen([at, index])}
                      >
                        {value?.negative
                          ? value.text.replace(/^-/, "\u2212")
                          : value?.text}
                      </td>
                    );
                  })}
                </tr>
              );
            })}
            {last < rows ? (
              <tr style={{ height: (rows - last) * ROW }} aria-hidden />
            ) : null}
          </tbody>
        </table>
        {rows === 0 ? <p className="ld-note">This sheet is empty.</p> : null}
        {capped ? (
          <p className="ld-note">
            Showing the first {count(rows, "row")}
            {sheet.columns > columns ? ` and ${count(columns, "column")}` : ""}.
            Download the file to see the rest.
          </p>
        ) : null}
      </div>
    </>
  );
}

function Stats({ sheet }: { sheet: Sheet | undefined }) {
  if (!sheet) return <span className="mt" />;
  return (
    <span className="mt">
      {count(sheet.rowCount, "row")} · {count(sheet.columns, "column")}
    </span>
  );
}

export function TableView({ sheet }: { sheet: Sheet }) {
  return (
    <div className="ld">
      <Grid sheet={sheet} />
      <div className="ld-sheets">
        <Stats sheet={sheet} />
      </div>
    </div>
  );
}

export function WorkbookView({ workbook }: { workbook: Workbook }) {
  const [index, setIndex] = useState(0);
  const [loaded, setLoaded] = useState<{
    index: number;
    sheet: Sheet | Error;
  }>();
  const sheet = loaded?.index === index ? loaded.sheet : undefined;

  useEffect(
    () => settle(workbook.load(index), (sheet) => setLoaded({ index, sheet })),
    [workbook, index],
  );

  return (
    <div className="ld">
      {sheet instanceof Error ? (
        <p className="ld-note">This sheet could not be read.</p>
      ) : sheet ? (
        <Grid key={index} sheet={sheet} />
      ) : (
        <div className="ld-wait" />
      )}
      <div className="ld-sheets" role="tablist">
        {workbook.sheets.map((each, at) => (
          <button
            key={each.part}
            type="button"
            role="tab"
            aria-selected={at === index}
            className={at === index ? "on" : undefined}
            onClick={() => setIndex(at)}
          >
            {each.name}
          </button>
        ))}
        <Stats sheet={sheet instanceof Error ? undefined : sheet} />
      </div>
    </div>
  );
}

/** The top-left corner of a sheet, for a rail tile. */
export function SheetCorner({ sheet }: { sheet: Sheet }) {
  const columns = Math.min(4, sheet.columns);
  return (
    <div className="tl-sheet">
      {sheet.rows.slice(0, 6).map((cells, row) => (
        <div key={row}>
          {Array.from({ length: columns }, (_, column) => {
            const cell = cells[column];
            return (
              <span
                key={column}
                className={cell?.numeric ? "n" : cell?.bold ? "b" : undefined}
              >
                {cell?.text}
              </span>
            );
          })}
        </div>
      ))}
    </div>
  );
}
