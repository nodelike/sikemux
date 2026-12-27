import type { CSSProperties, ReactNode } from "react";

import { DataTable, Td, Tr, type Column } from "./table.tsx";

type Shape = "line" | "circle" | "squircle" | "pill" | "box";

/** A grey stand-in for something still loading. `size` is a round one's side, or any other's width. */
export function Skeleton({
  shape = "line",
  size = 80,
}: {
  shape?: Shape;
  size?: number;
}) {
  const round = shape === "circle" || shape === "squircle";
  return (
    <span
      className={`bone ${shape}`}
      aria-hidden="true"
      style={
        (round ? { "--z": `${size}px` } : { width: size }) as CSSProperties
      }
    />
  );
}

/** A name with a line under it. */
export function SkeletonWords({
  width = 120,
  under,
}: {
  width?: number;
  under?: number;
}) {
  return (
    <span className="bones">
      <Skeleton size={width} />
      {under ? <Skeleton size={under} /> : null}
    </span>
  );
}

const LENGTHS = [128, 96, 144, 112, 88, 132];

/** A table still loading, in the columns and row height it will have. */
export function SkeletonTable({
  label,
  cols,
  tall,
  rows = 6,
  lead,
  under,
  cells = [],
}: {
  label: string;
  cols: Column[];
  tall?: boolean;
  rows?: number;
  lead?: "circle" | "squircle";
  under?: boolean;
  /** What each column after the first holds; `null` leaves it blank. */
  cells?: ({ shape?: Shape; size?: number } | null)[];
}) {
  return (
    <DataTable label={label} cols={cols} tall={tall} busy>
      {Array.from({ length: rows }, (_, row) => (
        <Tr key={row}>
          <Td>
            {lead ? <Skeleton shape={lead} size={28} /> : null}
            <SkeletonWords
              width={LENGTHS[row % LENGTHS.length]}
              under={under ? 84 : undefined}
            />
          </Td>
          {cols.slice(1).map(({ from, end }, at) => {
            const cell = cells[at];
            return (
              <Td
                key={at}
                from={from}
                end={end || (at === cols.length - 2 && !cell)}
              >
                {cell ? <Skeleton {...cell} /> : null}
              </Td>
            );
          })}
        </Tr>
      ))}
    </DataTable>
  );
}

/** A card of rows still loading. */
export function SkeletonRows({
  rows = 3,
  lead,
  under = true,
  end,
}: {
  rows?: number;
  lead?: "circle" | "squircle";
  /** Whether the rows have a line under their name. */
  under?: boolean;
  end?: ReactNode;
}) {
  return (
    <ul className="card rows" aria-busy="true">
      {Array.from({ length: rows }, (_, row) => (
        <li key={row} className="row">
          {lead ? <Skeleton shape={lead} size={30} /> : null}
          <span className="what">
            <SkeletonWords
              width={LENGTHS[row % LENGTHS.length]}
              under={under ? 200 : undefined}
            />
          </span>
          <span className="end">
            {end ?? <Skeleton shape="box" size={64} />}
          </span>
        </li>
      ))}
    </ul>
  );
}
