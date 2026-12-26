import { IconChevron } from "@shared/ui/Icons";
import type { CSSProperties, ReactNode } from "react";

/** A column. `from` leaves it out where there is little room: `wide` goes first, `mid` on a phone. */
export type Column = {
  name?: ReactNode;
  width: string;
  from?: "wide" | "mid";
  /** Lines it up on the right, for amounts. */
  end?: boolean;
};

const widths = (cols: Column[]) => cols.map(({ width }) => width).join(" ");

/** Rows under column headings, in one framed card. What searches or filters them stands above, in a `Toolbar`. */
export function DataTable({
  label,
  cols,
  tall,
  busy,
  children,
}: {
  label: string;
  cols: Column[];
  tall?: boolean;
  busy?: boolean;
  children?: ReactNode;
}) {
  const style = {
    "--cols": widths(cols),
    "--cols-mid": widths(cols.filter(({ from }) => from !== "wide")),
    "--cols-phone": widths(cols.filter(({ from }) => !from)),
  } as CSSProperties;
  return (
    <div
      className={tall ? "card table tall" : "card table"}
      role="table"
      aria-label={label}
      aria-busy={busy || undefined}
      style={style}
    >
      <div className="tr th" role="row">
        {cols.map(({ name, from, end }, at) => (
          <span
            key={at}
            role="columnheader"
            className={[from, end && "end"].filter(Boolean).join(" ")}
          >
            {name}
          </span>
        ))}
      </div>
      {children}
    </div>
  );
}

/** A table's row. `lit` flashes one that has just come. */
export function Tr({
  lit,
  soft,
  children,
}: {
  lit?: boolean;
  soft?: boolean;
  children?: ReactNode;
}) {
  return (
    <div
      className={["tr", lit && "lit", soft && "soft"].filter(Boolean).join(" ")}
      role="row"
    >
      {children}
    </div>
  );
}

/** A cell, left out where its column's `from` is. `open` lets a menu's outline show past its edge. */
export function Td({
  from,
  end,
  open,
  children,
}: {
  from?: Column["from"];
  end?: boolean;
  open?: boolean;
  children?: ReactNode;
}) {
  return (
    <div
      className={["td", from, end && "end", open && "open"]
        .filter(Boolean)
        .join(" ")}
      role="cell"
    >
      {children}
    </div>
  );
}

/** Says a whole row leads somewhere. */
export function GoMark() {
  return (
    <span className="go-mark" aria-hidden="true">
      <IconChevron size={14} className="s" />
    </span>
  );
}

/** Who or what a row is about: its picture, its name, and a line under it. `phone` is said only where the other cells are left out. */
export function Who({
  lead,
  name,
  detail,
  phone,
}: {
  lead?: ReactNode;
  name: ReactNode;
  detail?: ReactNode;
  phone?: ReactNode;
}) {
  return (
    <span className="who">
      {lead}
      <span className="words">
        <b>
          {typeof name === "string" ? (
            <span className="cut">{name}</span>
          ) : (
            name
          )}
        </b>
        {detail ? <small>{detail}</small> : null}
        {phone ? <small className="phone">{phone}</small> : null}
      </span>
    </span>
  );
}
