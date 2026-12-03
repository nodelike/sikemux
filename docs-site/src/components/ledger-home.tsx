import { Check, Copy } from "lucide-react";
import { useState } from "react";
import {
  AGENTS,
  CONNECTORS_FLAT,
  HOME_FAQS,
  INSTALL_COMMAND,
  type BrandName,
  type PageIconName,
} from "@/lib/catalog";
import { BrandMark, PageGlyph } from "./brand-mark";
import { FaqList } from "./showcases";

function InstallCopyField({ cmd = INSTALL_COMMAND }: { cmd?: string }) {
  const [copied, setCopied] = useState(false);

  const onCopy = () => {
    navigator.clipboard?.writeText(cmd).catch(() => {});
    setCopied(true);
    setTimeout(() => setCopied(false), 1500);
  };

  return (
    <button
      type="button"
      className={`install${copied ? " is-copied" : ""}`}
      onClick={onCopy}
      aria-label="Copy the install command"
    >
      <i aria-hidden="true">$</i>
      <code>{cmd}</code>
      {copied ? (
        <Check className="ic ic-copied" size={14} aria-hidden={true} />
      ) : (
        <Copy className="ic" size={14} aria-hidden={true} />
      )}
    </button>
  );
}

function QuickCell({
  href,
  icon,
  title,
  description,
  marks,
  trailing,
}: {
  href: string;
  icon: PageIconName;
  title: string;
  description: string;
  marks?: BrandName[];
  trailing?: React.ReactNode;
}) {
  return (
    <a className="a-cell" href={href}>
      <span className="a-cell-top">
        <PageGlyph icon={icon} size={20} />
        {marks && (
          <span className="a-cell-marks">
            {marks.map((mark) => (
              <BrandMark key={mark} name={mark} size={15} />
            ))}
          </span>
        )}
        {trailing && <span className="a-cell-marks">{trailing}</span>}
      </span>
      <b>{title}</b>
      <p>{description}</p>
    </a>
  );
}

export function LedgerHome() {
  return (
    <div className="a-home">
      <section className="a-hero">
        <div className="a-pills">
          <span className="pill">
            <i className="dot" aria-hidden="true" />
            Sikemux 0.6
          </span>
          <a className="pill" href="/llms.txt">
            llms.txt
          </a>
          <a className="pill" href="/llms-full.txt">
            llms-full.txt
          </a>
        </div>
        <h1>Own your software factory.</h1>
        <p className="lede">
          Agents build and ship. You make the calls. Install Sikemux on Mac, Windows or Linux, run Claude Code, Codex
          and more, and drive it from the keyboard, the CLI or an agent.
        </p>
        <div className="a-cta">
          <a className="btn btn-ink" href="/getting-started/install">
            Get started
          </a>
          <InstallCopyField />
        </div>
        <p className="a-plat">
          <BrandMark name="apple" size={14} />
          <span>macOS</span>
          <BrandMark name="linux" size={14} />
          <span>Linux</span>
          <BrandMark name="windows" size={14} />
          <span>Windows</span>
          <BrandMark name="apple" size={14} />
          <span>iPhone</span>
          <BrandMark name="android" size={14} />
          <span>Android</span>
        </p>
      </section>

      <section className="a-sec rule" aria-labelledby="sec-start">
        <header className="a-led">
          <span id="sec-start">01 · Start here</span>
          <a href="/getting-started/install">Getting started, 14 pages</a>
        </header>
        <div className="a-cells">
          <QuickCell
            href="/getting-started/install"
            icon="download"
            title="Install"
            description="One line on a Mac or Linux, an installer on Windows, or just the core on a server."
            marks={["apple", "linux", "windows"]}
          />
          <QuickCell
            href="/getting-started/first-launch"
            icon="rocket"
            title="First launch"
            description="The two-step setup: a working agent, then your projects."
          />
          <QuickCell
            href="/getting-started/projects"
            icon="folder"
            title="Open a project"
            description="Projects, and the sikemux.json that adds actions and processes to one."
          />
          <QuickCell
            href="/getting-started/phone"
            icon="phone"
            title="Your phone"
            description="Your account's devices, glances and widgets, the lock, and adding a host with a code."
            marks={["apple", "android"]}
          />
        </div>
      </section>

      <section className="a-sec rule" aria-labelledby="sec-agents">
        <header className="a-led">
          <span id="sec-agents">02 · Agents</span>
          <a href="/agents/supported">Supported agents</a>
        </header>
        <div className="a-ledger" role="table" aria-label="Supported coding agents">
          <div className="a-lrow a-lhead" role="row">
            <span role="columnheader">Agent</span>
            <span role="columnheader">Maker</span>
            <span role="columnheader">Sikemux runs</span>
            <span role="columnheader">Auto</span>
            <span role="columnheader">Accounts</span>
            <span role="columnheader">Limits</span>
          </div>
          {AGENTS.map((agent) => (
            <a key={agent.mark} className="a-lrow" href={agent.url} role="row">
              <span className="a-lname" role="cell">
                <BrandMark name={agent.mark} size={20} />
                <b>{agent.name}</b>
              </span>
              <span role="cell">{agent.maker}</span>
              <code role="cell">{agent.runs}</code>
              <span role="cell">
                {agent.auto ? (
                  <Check className="yes" size={15} aria-label="Yes" />
                ) : (
                  <i className="no" aria-label="No" />
                )}
              </span>
              <span role="cell">
                {agent.accounts ? (
                  <Check className="yes" size={15} aria-label="Yes" />
                ) : (
                  <i className="no" aria-label="No" />
                )}
              </span>
              <span role="cell">
                {agent.limits ? (
                  <Check className="yes" size={15} aria-label="Yes" />
                ) : (
                  <i className="no" aria-label="No" />
                )}
              </span>
            </a>
          ))}
        </div>
        <div className="a-cells a-cells-3 a-cells-top-border">
          <QuickCell
            href="/agents/worktrees-and-handoffs"
            icon="git"
            title="Parallel worktrees & handoffs"
            description="APFS copy-on-write worktrees, per-checkout ports, linear landing, and live harness handoffs."
          />
          <QuickCell
            href="/agents/agent-kernel"
            icon="cube"
            title="The Agent Kernel"
            description="One local Rust core owning transcripts, edits, leases, rooms, and verified receipts."
          />
          <QuickCell
            href="/browser/desk-tabs"
            icon="tabs"
            title="Desk browser & Vault"
            description="Built-in WebKit tabs agents read and click in beside you, with blind-fill credentials."
          />
        </div>
      </section>

      <section className="a-sec rule" aria-labelledby="sec-connect">
        <header className="a-led">
          <span id="sec-connect">03 · Connect</span>
          <a href="/agents/connectors">Connectors</a>
        </header>
        <div className="a-wall">
          {CONNECTORS_FLAT.map((item) => (
            <a key={item.mark} href={item.href ?? "/agents/connectors"}>
              <BrandMark name={item.mark} size={24} />
              <span>{item.name}</span>
            </a>
          ))}
        </div>
        <div className="a-cells a-cells-3">
          <QuickCell
            href="/agents/providers"
            icon="stack"
            title="Model providers"
            description="Run chats on a provider's API key, or any OpenAI-compatible base URL."
            marks={["openrouter", "ollama", "deepseek"]}
          />
          <QuickCell
            href="/agents/secrets"
            icon="onepassword"
            title="Secrets from 1Password"
            description="Keep a key in 1Password and give Sikemux only its op:// reference."
          />
          <QuickCell
            href="/agents/connectors#remote-mcp"
            icon="plug"
            title="Remote MCP"
            description="22 services that run an MCP server of their own, one click each."
            marks={["notion", "figma", "stripe"]}
          />
        </div>
      </section>

      <section className="a-sec rule" aria-labelledby="sec-ref">
        <header className="a-led">
          <span id="sec-ref">04 · Reference</span>
          <a href="/reference/keyboard-shortcuts">3 pages</a>
        </header>
        <div className="a-cells a-cells-3">
          <QuickCell
            href="/reference/keyboard-shortcuts"
            icon="command"
            title="Keyboard shortcuts"
            description="Every default shortcut, on a Mac and on Linux."
            trailing={
              <span className="keys">
                <kbd>⌘</kbd>
                <kbd>⇧</kbd>
                <kbd>P</kbd>
              </span>
            }
          />
          <QuickCell
            href="/reference/cli"
            icon="terminal"
            title="CLI"
            description="Run this host's core, open files and projects, call Sikemux's tools."
            trailing={<code>$ sikemux</code>}
          />
          <QuickCell
            href="/reference/mcp-tools"
            icon="wrench"
            title="MCP tools"
            description="The MCP tools every agent in Sikemux gets."
            trailing={<code>sikemux-tools</code>}
          />
        </div>
      </section>

      <section className="a-sec rule" aria-labelledby="sec-faq">
        <header className="a-led">
          <span id="sec-faq">05 · Frequently asked questions</span>
          <a href="/llms.txt">Machine-readable docs</a>
        </header>
        <div className="a-faq-wrap">
          <FaqList items={HOME_FAQS} />
        </div>
      </section>
    </div>
  );
}
