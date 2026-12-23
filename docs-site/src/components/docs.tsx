import { navigate } from "astro:transitions/client";
import type { AstroProviderProps } from "fumadocs-core/framework/astro";
import type { TOCItemType } from "fumadocs-core/toc";
import { useSearchContext } from "fumadocs-ui/contexts/search";
import { RootProvider } from "fumadocs-ui/provider/astro";
import {
  ArrowLeft,
  ArrowUp,
  Check,
  ChevronDown,
  ChevronRight,
  Copy,
  ExternalLink,
  FileText,
  Menu,
  Search as SearchIcon,
  X,
} from "lucide-react";
import { useEffect, useRef, useState, type ReactNode } from "react";
import { flushSync } from "react-dom";
import {
  NAV_SECTIONS,
  navInfoForUrl,
  neighborsForUrl,
  normalizeUrl,
  sectionIdForUrl,
  sectionPageCount,
} from "@/lib/catalog";
import { BrandMark, PageGlyph, agentBrandOf } from "./brand-mark";
import { LedgerHome } from "./ledger-home";
import Search from "./search";

const TOP_LINKS = [
  { label: "Features", href: "https://sikemux.com/#features" },
  { label: "Agents", href: "https://sikemux.com/#agents" },
  { label: "Docs", href: "/", current: true },
  { label: "Compare", href: "https://sikemux.com/compare" },
  { label: "Changelog", href: "https://sikemux.com/changelog" },
  { label: "Blog", href: "https://sikemux.com/blog" },
];

export interface DocsProps {
  pathname: string;
  params: AstroProviderProps["params"];
  title: string;
  description: string;
  toc: TOCItemType[];
  markdownUrl: string;
  editUrl: string;
  readingMinutes?: number;
  updatedLabel?: string;
  section?: { name: string; url: string };
  kind: "landing" | "page" | "missing";
  children?: ReactNode;
}

export function Docs(props: DocsProps) {
  return (
    <RootProvider
      pathname={props.pathname}
      params={props.params}
      navigate={navigate}
      theme={{ enabled: false }}
      search={{ SearchDialog: Search }}
    >
      <LedgerShell {...props} />
    </RootProvider>
  );
}

function LedgerShell(props: DocsProps) {
  const { setOpenSearch } = useSearchContext();
  const [mobileNavOpen, setMobileNavOpen] = useState(false);
  const currentUrl = normalizeUrl(props.pathname);
  const [openSection, setOpenSection] = useState<string | null>(() => sectionIdForUrl(currentUrl));
  const navInfo = navInfoForUrl(currentUrl);
  const neighbors = neighborsForUrl(currentUrl);
  const agentBrand = agentBrandOf(currentUrl);
  const isHome = props.kind === "landing";
  const isMissing = props.kind === "missing";

  useEffect(() => {
    setMobileNavOpen(false);
    setOpenSection(sectionIdForUrl(currentUrl));
  }, [currentUrl]);

  useEffect(() => {
    if (typeof window !== "undefined" && new URLSearchParams(window.location.search).get("q")) {
      setOpenSearch(true);
    }
  }, [setOpenSearch]);

  useEffect(() => {
    const onClick = (event: MouseEvent) => {
      const target = event.target instanceof Element ? event.target.closest<HTMLButtonElement>("[data-code-copy]") : null;
      if (!target) return;
      const text = target.closest("figure.code")?.querySelector("pre")?.textContent ?? "";
      if (!text) return;
      navigator.clipboard?.writeText(text).catch(() => {});
      const label = target.querySelector("span");
      target.classList.add("is-copied");
      if (label) label.textContent = "Copied";
      window.setTimeout(() => {
        target.classList.remove("is-copied");
        if (label) label.textContent = "Copy";
      }, 1400);
    };
    document.addEventListener("click", onClick);
    return () => document.removeEventListener("click", onClick);
  }, []);

  useEffect(() => {
    if (!mobileNavOpen) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setMobileNavOpen(false);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [mobileNavOpen]);

  const toggleSection = (id: string) => {
    setOpenSection((prev) => (prev === id ? null : id));
  };

  return (
    <div className={`d-a a${isHome ? " v-home" : " v-article"}`}>
      <header className="a-nav">
        <div className="a-nav-in">
          <button
            type="button"
            className="a-mob-btn"
            aria-label={mobileNavOpen ? "Close navigation" : "Open navigation"}
            aria-expanded={mobileNavOpen}
            onClick={() => setMobileNavOpen((v) => !v)}
          >
            {mobileNavOpen ? <X size={18} aria-hidden={true} /> : <Menu size={18} aria-hidden={true} />}
          </button>
          <a className="a-logo" href="/" aria-label="Sikemux Docs home">
            <img src="/brand/lockup-white.svg" alt="Sikemux" width="92" height="19" decoding="async" />
          </a>
          <nav className="a-links" aria-label="Site">
            {TOP_LINKS.map((link) => (
              <a
                key={link.label}
                href={link.href}
                aria-current={link.current ? "page" : undefined}
              >
                {link.label}
              </a>
            ))}
          </nav>
          <div className="a-right">
            <button
              type="button"
              className="a-search"
              onClick={() => setOpenSearch(true)}
              aria-label="Search docs"
            >
              <SearchIcon className="ic" size={14} aria-hidden={true} />
              <span>Search docs</span>
              <span className="keys">
                <kbd>⌘</kbd>
                <kbd>K</kbd>
              </span>
            </button>
            <a className="a-gh" href="https://github.com/nodelike/sikemux" rel="noopener noreferrer">
              <BrandMark name="github" size={16} />
              <span>GitHub</span>
            </a>
            <a className="btn btn-ink btn-sm" href="https://sikemux.com/#download">
              Download
            </a>
          </div>
        </div>
      </header>

      {mobileNavOpen && (
        <div className="a-drawer-backdrop" onClick={() => setMobileNavOpen(false)}>
          <nav
            className="a-drawer"
            aria-label="Documentation navigation"
            onClick={(e) => e.stopPropagation()}
          >
            <div className="a-drawer-head">
              <span>Documentation</span>
              <button type="button" onClick={() => setMobileNavOpen(false)} aria-label="Close navigation">
                <X size={16} aria-hidden={true} />
              </button>
            </div>
            <SidebarContent currentUrl={currentUrl} openSection={openSection} onToggle={toggleSection} />
          </nav>
        </div>
      )}

      <div className={`a-frame${isHome || isMissing ? " is-home" : ""}`}>
        <aside className="a-side" aria-label="Documentation sections">
          <div className="a-side-in">
            <SidebarContent currentUrl={currentUrl} openSection={openSection} onToggle={toggleSection} />
          </div>
        </aside>

        <main className="a-main" id="top">
          {isHome ? (
            <LedgerHome />
          ) : isMissing ? (
            <section className="a-missing">
              <p className="a-missing-code">404</p>
              <h1>{props.title}</h1>
              <p className="lede">{props.description}</p>
              <div className="a-cta">
                <a className="btn btn-ink" href="/">
                  Docs home
                </a>
                <a className="btn btn-quiet" href="/getting-started/install">
                  Install Sikemux
                </a>
              </div>
            </section>
          ) : (
            <>
              <header className="a-head rule-b">
                <nav className="crumbs" aria-label="Breadcrumb">
                  <a href="/">Docs</a>
                  {props.section && (
                    <>
                      <i aria-hidden="true">/</i>
                      <a href={props.section.url}>{props.section.name}</a>
                    </>
                  )}
                  <i aria-hidden="true">/</i>
                  <span>{navInfo?.title ?? props.title}</span>
                </nav>
                <h1 className={agentBrand ? "agent-title" : undefined}>
                  {agentBrand && <BrandMark name={agentBrand} size={32} />}
                  {props.title}
                </h1>
                <p className="lede">{props.description}</p>
                <div className="a-meta">
                  {props.readingMinutes ? <span>{props.readingMinutes} min read</span> : null}
                  {props.updatedLabel ? <span>Updated {props.updatedLabel}</span> : null}
                  <span>Sikemux 0.6</span>
                </div>
                <ArticleActions markdownUrl={props.markdownUrl} editUrl={props.editUrl} />
              </header>
              <article className="prose">
                {props.children}
                {(neighbors.prev || neighbors.next) && (
                  <nav className="pager" aria-label="Adjacent pages">
                    {neighbors.prev ? (
                      <a href={neighbors.prev.url}>
                        <small>Previous</small>
                        <span>
                          <ArrowLeft className="ic" size={14} aria-hidden={true} />
                          {neighbors.prev.title}
                        </span>
                      </a>
                    ) : (
                      <span className="pager-empty" aria-hidden="true" />
                    )}
                    {neighbors.next ? (
                      <a href={neighbors.next.url} className="pager-n">
                        <small>Next</small>
                        <span>
                          {neighbors.next.title}
                          <ChevronRight className="ic" size={14} aria-hidden={true} />
                        </span>
                      </a>
                    ) : (
                      <span className="pager-empty" aria-hidden="true" />
                    )}
                  </nav>
                )}
              </article>
            </>
          )}
        </main>

        {!isHome && !isMissing && <LedgerToc items={props.toc} markdownUrl={props.markdownUrl} />}
      </div>

      <footer className="a-foot rule">
        <div className="a-foot-grid">
          <div className="a-foot-brand">
            <img src="/brand/lockup-white.svg" alt="Sikemux" width="102" height="21" decoding="async" />
            <p>Own your software factory. Agents build and ship. You make the calls.</p>
          </div>
          <div>
            <h4>Docs</h4>
            <a href="/getting-started/install">Getting started</a>
            <a href="/agents/supported">Agents</a>
            <a href="/browser/desk-tabs">Browser</a>
            <a href="/reference/keyboard-shortcuts">Reference</a>
          </div>
          <div>
            <h4>Product</h4>
            <a href="https://sikemux.com/#agents">Agents</a>
            <a href="https://sikemux.com/#themes">Themes</a>
            <a href="https://sikemux.com/changelog">Changelog</a>
            <a href="/getting-started/phone">Phone</a>
          </div>
          <div>
            <h4>Help</h4>
            <a href="https://sikemux.com/blog">Blog</a>
            <a href="https://discord.gg/UKfmHpF9kX" rel="noopener noreferrer">
              Discord
            </a>
            <a href="https://github.com/nodelike/sikemux" rel="noopener noreferrer">
              GitHub
            </a>
            <a href="/llms.txt">llms.txt</a>
          </div>
        </div>
        <div className="a-foot-bar">
          <span>Docs for Sikemux 0.6</span>
          <span>© Nodelike</span>
        </div>
        <div className="a-foot-word" aria-hidden="true">
          <img src="/brand/wordmark-white.svg" alt="" width="1240" height="173" decoding="async" />
        </div>
      </footer>
    </div>
  );
}

function SidebarContent({
  currentUrl,
  openSection,
  onToggle,
}: {
  currentUrl: string;
  openSection: string | null;
  onToggle: (id: string) => void;
}) {
  return (
    <>
      {NAV_SECTIONS.map((section) => {
        const isClosed = openSection !== section.id;
        return (
          <section key={section.id} className={`a-sec-nav${isClosed ? " is-closed" : ""}`}>
            <button
              type="button"
              className="a-sec-h"
              aria-expanded={!isClosed}
              onClick={(event) => {
                const header = event.currentTarget;
                const scroller = header.closest(".a-side-in, .a-drawer");
                const top = header.getBoundingClientRect().top;
                flushSync(() => onToggle(section.id));
                // Folding a long section above can pull this header out of view.
                scroller?.scrollBy({ top: header.getBoundingClientRect().top - top, behavior: "instant" });
              }}
            >
              <i>{section.number}</i>
              <span>{section.title}</span>
              <em>{sectionPageCount(section)}</em>
              <ChevronDown className="ic" size={13} aria-hidden={true} />
            </button>
            {!isClosed &&
              (section.grid ? (
                <div className="a-agents">
                  {section.groups[0].items.map((item) => {
                    const active = normalizeUrl(item.url) === currentUrl;
                    return (
                      <a
                        key={item.url}
                        href={item.url}
                        className={`a-agent${active ? " is-cur" : ""}`}
                        aria-current={active ? "page" : undefined}
                      >
                        <PageGlyph icon={item.icon} size={20} />
                        <span>{item.title}</span>
                      </a>
                    );
                  })}
                </div>
              ) : (
                section.groups.map((group, idx) => (
                  <div key={group.label ?? idx} className="nav-sub">
                    {group.items.map((item) => {
                      const active = normalizeUrl(item.url) === currentUrl;
                      return (
                        <a
                          key={item.url}
                          href={item.url}
                          className={`nav-row${active ? " is-cur" : ""}`}
                          aria-current={active ? "page" : undefined}
                        >
                          <PageGlyph icon={item.icon} size={15} />
                          <span className="nav-t">{item.title}</span>
                          {item.marks && (
                            <span className="nav-marks">
                              {item.marks.map((mark) => (
                                <BrandMark key={mark} name={mark} size={12} />
                              ))}
                            </span>
                          )}
                        </a>
                      );
                    })}
                  </div>
                ))
              ))}
          </section>
        );
      })}
    </>
  );
}

function ArticleActions({ markdownUrl, editUrl }: { markdownUrl: string; editUrl: string }) {
  const [copied, setCopied] = useState(false);
  const cacheRef = useRef<string | null>(null);

  const onCopyMarkdown = async () => {
    try {
      if (!cacheRef.current) {
        const res = await fetch(markdownUrl);
        if (res.ok) cacheRef.current = await res.text();
      }
      if (cacheRef.current) {
        await navigator.clipboard.writeText(cacheRef.current);
        setCopied(true);
        setTimeout(() => setCopied(false), 1500);
      }
    } catch {
      // Ignore clipboard failures in restricted contexts.
    }
  };

  return (
    <div className="actions">
      <button type="button" className={copied ? "is-copied" : undefined} onClick={onCopyMarkdown}>
        {copied ? (
          <Check className="ic ic-copied" size={14} aria-hidden={true} />
        ) : (
          <Copy className="ic" size={14} aria-hidden={true} />
        )}
        <span>{copied ? "Copied" : "Copy Markdown"}</span>
      </button>
      <a href={markdownUrl}>
        <FileText className="ic" size={14} aria-hidden={true} />
        <span>View as Markdown</span>
      </a>
      <a href={editUrl} rel="noopener noreferrer">
        <BrandMark name="github" size={14} />
        <span>Edit on GitHub</span>
      </a>
    </div>
  );
}

function LedgerToc({ items, markdownUrl }: { items: TOCItemType[]; markdownUrl: string }) {
  const filtered = items.filter((item) => item.depth >= 2 && item.depth <= 3);
  const [activeId, setActiveId] = useState<string>(filtered[0]?.url.slice(1) ?? "");

  useEffect(() => {
    setActiveId(filtered[0]?.url.slice(1) ?? "");
    if (filtered.length === 0) return;

    const ids = filtered.map((item) => item.url.slice(1));
    const onScroll = () => {
      let current = ids[0];
      for (const id of ids) {
        const el = document.getElementById(id);
        if (el && el.getBoundingClientRect().top < 150) {
          current = id;
        }
      }
      setActiveId(current);
    };
    onScroll();
    window.addEventListener("scroll", onScroll, { passive: true });
    return () => window.removeEventListener("scroll", onScroll);
  }, [filtered.map((i) => i.url).join("|")]);

  return (
    <aside className="a-toc" aria-label="On this page">
      <div className="a-toc-in">
        {filtered.length > 0 && (
          <>
            <p className="toc-h">On this page</p>
            <nav className="toc">
              {filtered.map((item) => {
                const id = item.url.slice(1);
                return (
                  <a
                    key={item.url}
                    href={item.url}
                    className={`toc-${item.depth}${activeId === id ? " is-on" : ""}`}
                  >
                    {item.title}
                  </a>
                );
              })}
            </nav>
          </>
        )}
        <div className="a-toc-foot">
          <a href="#top">
            <ArrowUp className="ic" size={13} aria-hidden={true} />
            Back to top
          </a>
          {markdownUrl && (
            <a href={markdownUrl}>
              <ExternalLink className="ic" size={13} aria-hidden={true} />
              Open as Markdown
            </a>
          )}
        </div>
      </div>
    </aside>
  );
}
