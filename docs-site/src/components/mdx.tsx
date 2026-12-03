import { Check, ChevronRight, Copy, FileCode2 } from "lucide-react";
import type { ComponentProps, ReactNode } from "react";
import type { PageIconName } from "@/lib/catalog";
import { BrandMark, PageGlyph, agentBrandOf } from "./brand-mark";
import { AgentGrid, ConnectorGrid, FaqList, RemoteMcpWall } from "./showcases";

const ICON_ALIASES: Record<string, PageIconName> = {
  bot: "agents",
  download: "download",
  globe: "globe",
  keyboard: "keyboard",
  plug: "plug",
  git: "git",
  cube: "cube",
  phone: "phone",
  database: "database",
  onepassword: "onepassword",
  message: "message",
  rocket: "rocket",
  folder: "folder",
  shield: "shield",
  stack: "stack",
  terminal: "terminal",
  wrench: "wrench",
};

function Cards({ children }: { children?: ReactNode }) {
  return <div className="cards">{children}</div>;
}

function Card({
  icon,
  title,
  href,
  description,
  children,
}: {
  icon?: string;
  title: string;
  href: string;
  description?: string;
  children?: ReactNode;
}) {
  const glyph = icon ? (ICON_ALIASES[icon] ?? (icon as PageIconName)) : "book";
  return (
    <a className="card" href={href}>
      <span className="card-i">
        <PageGlyph icon={glyph} size={18} />
      </span>
      <span className="card-b">
        <b>{title}</b>
        <span>{description ?? children}</span>
      </span>
      <ChevronRight className="card-go ic" size={14} aria-hidden={true} />
    </a>
  );
}

function Callout({
  type = "info",
  title,
  children,
}: {
  type?: "info" | "note" | "tip" | "warn" | "warning" | "error";
  title?: string;
  children?: ReactNode;
}) {
  const normalized =
    type === "warn" || type === "warning" || type === "error" ? "warn" : type === "tip" ? "tip" : "note";
  const label = normalized === "warn" ? "Warning" : normalized === "tip" ? "Tip" : "Note";
  return (
    <aside className={`callout callout-${normalized}`}>
      <div>
        <p className="callout-k">{label}</p>
        {title && <p className="callout-t">{title}</p>}
        <div className="callout-body">{children}</div>
      </div>
    </aside>
  );
}

function CodeBlock(props: ComponentProps<"pre"> & { "data-language"?: string; "data-title"?: string; title?: string }) {
  const lang = props["data-language"] ?? "";
  const title = props.title || props["data-title"];
  const label = title || (lang ? lang.toUpperCase() : "CODE");

  return (
    <figure className="code">
      <figcaption>
        <span className="code-file">
          <FileCode2 className="ic" size={14} aria-hidden={true} />
          <b>{label}</b>
        </span>
        {title && lang ? <span className="code-lang">{lang.toUpperCase()}</span> : null}
        <button type="button" className="code-copy" data-code-copy aria-label="Copy code">
          <Copy className="ic ic-copy" size={13} aria-hidden={true} />
          <Check className="ic ic-check" size={13} aria-hidden={true} />
          <span>Copy</span>
        </button>
      </figcaption>
      <div className="code-scroll">
        <pre {...props} />
      </div>
    </figure>
  );
}

function Table(props: ComponentProps<"table">) {
  return (
    <div className="tbl">
      <table {...props} />
    </div>
  );
}

function Link({ children, ...props }: ComponentProps<"a">) {
  const agent = agentBrandOf(props.href);
  if (!agent) return <a {...props}>{children}</a>;
  return (
    <a {...props} className="agent-link">
      <BrandMark name={agent} size={14} />
      {children}
    </a>
  );
}

export const mdxComponents = {
  a: Link,
  pre: CodeBlock,
  table: Table,
  Callout,
  Card,
  Cards,
  AgentGrid,
  ConnectorGrid,
  RemoteMcpWall,
  FaqList,
};
