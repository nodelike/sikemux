import type { ReactNode } from "react";

/** A file's name that gives up its middle, so its ending is always in view. */
export function FileName({ name }: { name: string }) {
  const cut = name.length > 16 ? name.length - 9 : name.length;
  return (
    <span className="rq-fname" title={name}>
      <span>{name.slice(0, cut)}</span>
      {cut < name.length ? <span>{name.slice(cut)}</span> : null}
    </span>
  );
}

export function FileChip({
  icon,
  name,
  note,
  end,
  label,
  busy,
  faded,
  onClick,
}: {
  icon: string;
  name: string;
  note?: string;
  end?: ReactNode;
  label?: string;
  busy?: boolean;
  faded?: boolean;
  onClick?: () => void;
}) {
  const inside = (
    <>
      <img src={icon} alt="" />
      <FileName name={name} />
      {note ? <small>{note}</small> : null}
      {end}
    </>
  );
  const className = faded ? "rq-chip old" : "rq-chip";
  return onClick ? (
    <button
      type="button"
      className={className}
      aria-label={label}
      aria-busy={busy}
      disabled={busy}
      onClick={onClick}
    >
      {inside}
    </button>
  ) : (
    <span className={className}>{inside}</span>
  );
}
