import {
  SearchDialog,
  SearchDialogContent,
  SearchDialogFooter,
  SearchDialogInput,
  SearchDialogList,
  SearchDialogListItem,
  SearchDialogOverlay,
  useSearch,
  type SearchItemType,
  type SharedProps,
} from "fumadocs-ui/components/dialog/search";
import { useHighlightQuery, useStaticSearch, type SearchResultItem } from "fumadocs-core/search/client";
import { FileText, Hash, Search as SearchIcon } from "lucide-react";
import { useMemo } from "react";
import { navInfoForUrl } from "@/lib/catalog";
import { PageGlyph } from "./brand-mark";

type Result = { id: string; url: string; type: "page" | "heading" | "text"; content: string; section?: string };

const SUGGESTED: Result[] = [
  { id: "s-install", url: "/getting-started/install", type: "page", content: "Install", section: "Getting started" },
  { id: "s-agents", url: "/agents/supported", type: "page", content: "Supported agents", section: "Agents" },
  {
    id: "s-worktrees",
    url: "/agents/worktrees-and-handoffs",
    type: "page",
    content: "Parallel worktrees and handoffs",
    section: "Agents",
  },
  { id: "s-connectors", url: "/agents/connectors", type: "page", content: "Connectors", section: "Agents" },
  { id: "s-phone", url: "/getting-started/phone", type: "page", content: "Your phone", section: "Getting started" },
  { id: "s-keys", url: "/reference/keyboard-shortcuts", type: "page", content: "Keyboard shortcuts", section: "Reference" },
  { id: "s-cli", url: "/reference/cli", type: "page", content: "CLI", section: "Reference" },
  { id: "s-mcp", url: "/reference/mcp-tools", type: "page", content: "MCP tools", section: "Reference" },
];

function lastRow(markdown: string) {
  return markdown
    .split("\n")
    .filter((line) => line.trim() && !/^[\s|:-]+$/.test(line))
    .at(-1)!;
}

function plain(markdown: string) {
  return markdown
    .replace(/!?\[([^\]]*)\]\([^)]*\)/g, "$1")
    .replace(/`|\*\*?|__/g, "")
    .replace(/^\s*\|\s*|\s*\|\s*$/g, "")
    .replace(/\s*\|\s*/g, " · ")
    .replace(/\s+/g, " ")
    .trim();
}

function flatten(items: SearchResultItem[]): Result[] {
  const results: Result[] = [];
  for (const item of items) {
    const records = item.type === "table" ? item.rows : [item];
    for (const record of records) {
      const section = record.breadcrumbs?.filter((crumb) => crumb !== "Docs").join(" / ");
      results.push({
        id: record.id,
        url: record.url,
        type: record.type,
        content: plain(item.type === "table" ? lastRow(record.content) : record.content),
        section,
      });
    }
  }
  return results;
}

function Row({ item, onClick }: { item: SearchItemType; onClick: () => void }) {
  const { query } = useSearch();
  const highlight = useHighlightQuery(query);
  const result = item as unknown as Result;
  const nav = result.type === "page" ? navInfoForUrl(result.url) : undefined;
  return (
    <SearchDialogListItem item={item} onClick={onClick} className="search-row" data-kind={result.type}>
      {result.type === "page" ? (
        nav ? (
          <PageGlyph icon={nav.icon} size={15} className="search-icon" />
        ) : (
          <FileText className="search-icon" size={15} aria-hidden={true} />
        )
      ) : (
        <Hash className="search-icon" size={14} aria-hidden={true} />
      )}
      <span ref={highlight} className="search-text">
        {result.content}
      </span>
      {result.type === "page" && result.section && <span className="search-section">{result.section}</span>}
    </SearchDialogListItem>
  );
}

export default function Search(props: SharedProps) {
  const search = useStaticSearch({});
  const results = useMemo(() => (search.data ? flatten(search.data.items) : undefined), [search.data]);
  return (
    <SearchDialog {...search} {...props}>
      <SearchDialogOverlay className="search-overlay" />
      <SearchDialogContent className="search-dialog">
        <div className="search-head">
          <SearchIcon className="search-head-icon" size={16} aria-hidden={true} />
          <SearchDialogInput placeholder="Search docs" />
          <kbd>esc</kbd>
        </div>
        <p className="search-label">{search.search ? "Results" : "Suggested"}</p>
        <SearchDialogList
          className="search-list"
          items={(search.search ? (results ?? null) : SUGGESTED) as SearchItemType[] | null}
          Item={(row) => <Row key={row.item.id} {...row} />}
          Empty={() => <p className="search-empty">No results for &ldquo;{search.search}&rdquo;</p>}
        />
        <SearchDialogFooter className="search-foot">
          <span>
            <kbd>↑</kbd>
            <kbd>↓</kbd> Move
          </span>
          <span>
            <kbd>↵</kbd> Open
          </span>
          <span>
            <kbd>esc</kbd> Close
          </span>
        </SearchDialogFooter>
      </SearchDialogContent>
    </SearchDialog>
  );
}
