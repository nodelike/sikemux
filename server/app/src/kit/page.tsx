import { IconSearch } from "@shared/ui/Icons";
import type { HTMLAttributes, MouseEvent, ReactNode } from "react";

/** One page of the console: its crumbs and title, its tabs, what needs saying, then its parts, all in one column. */
export function Page({
  crumbs,
  lead,
  title,
  sub,
  actions,
  tabs,
  notice,
  narrow,
  children,
}: {
  crumbs?: ReactNode;
  lead?: ReactNode;
  title: ReactNode;
  sub?: ReactNode;
  actions?: ReactNode;
  tabs?: ReactNode;
  notice?: ReactNode;
  /** Keeps settings and bills to a line that is easy to read across. */
  narrow?: boolean;
  children?: ReactNode;
}) {
  return (
    <div className={narrow ? "page narrow" : "page"}>
      {crumbs}
      <PageHeader lead={lead} title={title} sub={sub} actions={actions} />
      {tabs}
      {notice}
      {children}
    </div>
  );
}

export function PageHeader({
  lead,
  title,
  sub,
  actions,
}: {
  lead?: ReactNode;
  title: ReactNode;
  sub?: ReactNode;
  actions?: ReactNode;
}) {
  return (
    <header className="page-head">
      {lead ? <span className="lead">{lead}</span> : null}
      <div className="words">
        <h1>{title}</h1>
        {sub ? <p className="sub">{sub}</p> : null}
      </div>
      {actions ? <div className="acts">{actions}</div> : null}
    </header>
  );
}

export type Follow = (
  to: string,
) => (event: MouseEvent<HTMLAnchorElement>) => void;

/** Where a page sits: each place above it, then the page itself. */
export function Crumbs({
  follow,
  above,
  here,
}: {
  follow: Follow;
  above: { name: ReactNode; to: string }[];
  here: ReactNode;
}) {
  return (
    <nav className="crumbs" aria-label="Where this is">
      {above.flatMap(({ name, to }) => [
        <a key={to} href={to} onClick={follow(to)}>
          {name}
        </a>,
        <span key={`${to}/`} aria-hidden="true">
          /
        </span>,
      ])}
      <span aria-current="page">{here}</span>
    </nav>
  );
}

/** The parts of a page, each with its own address. A `count` still loading is `null`. */
export function Tabs({
  label,
  tabs,
  current,
  follow,
}: {
  label: string;
  tabs: { to: string; name: ReactNode; count?: number | null }[];
  current: string;
  follow: Follow;
}) {
  return (
    <nav className="tabs" aria-label={label}>
      {tabs.map(({ to, name, count }) => (
        <a
          key={to}
          className="tab"
          aria-current={to === current ? "page" : undefined}
          href={to}
          onClick={follow(to)}
        >
          {name}
          {count === undefined ? null : count === null ? (
            <span className="count waiting" />
          ) : (
            <span className="count">{count}</span>
          )}
        </a>
      ))}
    </nav>
  );
}

/** Search, filters and a page's own tools, above the table they work on. */
export function Toolbar({ children }: { children: ReactNode }) {
  return <div className="toolbar">{children}</div>;
}

export function SearchBar({
  label,
  value,
  onChange,
}: {
  label: string;
  value: string;
  onChange: (value: string) => void;
}) {
  return (
    <label className="search">
      <IconSearch size={14} />
      <input
        type="search"
        aria-label={label}
        placeholder={label}
        value={value}
        onChange={(event) => onChange(event.target.value)}
      />
    </label>
  );
}

export function Filters<Value extends string>({
  label,
  options,
  value,
  onChange,
}: {
  label: string;
  options: { value: Value; name: ReactNode; count?: number }[];
  value: Value;
  onChange: (value: Value) => void;
}) {
  return (
    <div className="filters" role="group" aria-label={label}>
      {options.map((option) => (
        <button
          key={option.value}
          type="button"
          aria-pressed={option.value === value}
          onClick={() => onChange(option.value)}
        >
          {option.name}
          {option.count === undefined ? null : <span>{option.count}</span>}
        </button>
      ))}
    </div>
  );
}

/** A labelled part of a page. */
export function Section({
  label,
  count,
  aside,
  foot,
  className,
  children,
  ...props
}: HTMLAttributes<HTMLElement> & {
  label?: ReactNode;
  count?: number;
  aside?: ReactNode;
  foot?: ReactNode;
}) {
  return (
    <section
      {...props}
      className={className ? `section ${className}` : "section"}
    >
      {label ? (
        <div className="cap">
          <h2>{label}</h2>
          {count === undefined ? null : <span className="count">{count}</span>}
          {aside ? <div className="aside">{aside}</div> : null}
        </div>
      ) : null}
      {children}
      {foot ? <div className="fine">{foot}</div> : null}
    </section>
  );
}

export function Card({
  className = "",
  ...rest
}: HTMLAttributes<HTMLDivElement>) {
  return <div {...rest} className={`card ${className}`.trimEnd()} />;
}

export function Rows({ children }: { children?: ReactNode }) {
  return <ul className="card rows">{children}</ul>;
}

/** A thing in a card: its picture, its name and a line about it, what can be done, and anything open under it. */
export function Row({
  lead,
  name,
  detail,
  end,
  wrap,
  children,
}: {
  lead?: ReactNode;
  name: ReactNode;
  detail?: ReactNode;
  end?: ReactNode;
  /** Puts `end` on its own line where there is little room. */
  wrap?: boolean;
  children?: ReactNode;
}) {
  return (
    <li className={wrap ? "row wrap" : "row"}>
      {lead ? <span className="lead">{lead}</span> : null}
      <span className="what">
        <span className="nm">{name}</span>
        {detail ? <span className="dt">{detail}</span> : null}
      </span>
      {end ? <span className="end">{end}</span> : null}
      {children ? <div className="more">{children}</div> : null}
    </li>
  );
}

/** A row's icon in a soft square. */
export function Tile({ children }: { children: ReactNode }) {
  return <span className="tile">{children}</span>;
}

/** One thing to know before reading the page, and what can be done about it. */
export function Notice({
  icon,
  tone,
  title,
  actions,
  children,
}: {
  icon: ReactNode;
  tone?: "warn" | "bad" | "ok";
  title: ReactNode;
  actions?: ReactNode;
  children?: ReactNode;
}) {
  return (
    <div className={tone ? `notice ${tone}` : "notice"} role="status">
      {icon}
      <div className="words">
        <b>{title}</b>
        {children ? <p>{children}</p> : null}
      </div>
      {actions ? <div className="acts">{actions}</div> : null}
    </div>
  );
}

/** What a list says while it holds nothing. */
export function EmptyState({
  title,
  actions,
  children,
}: {
  title: ReactNode;
  actions?: ReactNode;
  children?: ReactNode;
}) {
  return (
    <div className="empty">
      <h2>{title}</h2>
      {children ? <p>{children}</p> : null}
      {actions ? <div className="acts">{actions}</div> : null}
    </div>
  );
}

export function Badge({
  tone,
  title,
  children,
}: {
  tone?: "strong" | "warn" | "bad";
  title?: string;
  children: ReactNode;
}) {
  return (
    <span className={tone ? `badge ${tone}` : "badge"} title={title}>
      {children}
    </span>
  );
}

/** How something stands, as a dot and a word. */
export function StatusPill({
  tone,
  children,
}: {
  tone?: "ok" | "wait" | "bad";
  children: ReactNode;
}) {
  return (
    <span className={tone ? `status ${tone}` : "status"}>
      <i />
      {children}
    </span>
  );
}

/** The server's words for what went wrong. */
export function Problem({ children }: { children?: ReactNode }) {
  return children ? (
    <p className="problem" role="alert">
      {children}
    </p>
  ) : null;
}
