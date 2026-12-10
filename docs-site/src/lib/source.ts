import { execFileSync } from "node:child_process";
import { statSync } from "node:fs";
import { relative, resolve } from "node:path";
import { getCollection, type CollectionEntry } from "astro:content";
import type { Node } from "fumadocs-core/page-tree";
import { loader, type StaticSource } from "fumadocs-core/source";
import { AGENTS, CONNECTOR_GROUPS, PAGE_FAQS, REMOTE_MCP_SERVERS, navInfoForUrl, normalizeUrl } from "./catalog";

const contentDir = "src/content/docs";

async function collections(): Promise<
  StaticSource<{
    metaData: CollectionEntry<"meta">["data"];
    pageData: CollectionEntry<"docs">["data"] & { entry: CollectionEntry<"docs"> };
  }>
> {
  const pages = (await getCollection("docs")).map((entry) => ({
    type: "page" as const,
    path: relative(contentDir, entry.filePath!),
    data: { ...entry.data, entry },
  }));
  const metas = (await getCollection("meta")).map((entry) => ({
    type: "meta" as const,
    path: relative(contentDir, entry.filePath!),
    data: entry.data,
  }));
  return { files: [...pages, ...metas] };
}

export const source = loader({ source: await collections(), baseUrl: "/" });

export type DocPage = ReturnType<typeof source.getPages>[number];

export interface DocLocale {
  lang: string;
  ogLocale: string;
  hreflang: string;
}

export interface AlternateLink {
  hreflang: string;
  href: string;
  ogLocale?: string;
}

export interface DocSection {
  name: string;
  pages: DocPage[];
}

export const SITE_ORIGIN = "https://docs.sikemux.com";

export function canonicalUrl(pathname: string, site: URL | undefined): string {
  const normalized = normalizeUrl(pathname);
  return new URL(normalized, site ?? SITE_ORIGIN).href;
}

export const markdownUrl = (slugs: string[]) => `/${slugs.length > 0 ? slugs.join("/") : "index"}.md`;

export const ogSlugForSlugs = (slugs: string[]) => (slugs.length > 0 ? slugs.join("/") : "index");

export function ogImageUrlForSlugs(slugs: string[], site: URL | undefined): string {
  return new URL(`/og/${ogSlugForSlugs(slugs)}.png`, site ?? SITE_ORIGIN).href;
}

export function localeForSlugs(slugs: string[]): DocLocale {
  if (slugs[0] === "zh") {
    return { lang: "zh-Hans", ogLocale: "zh_CN", hreflang: "zh-Hans" };
  }
  return { lang: "en", ogLocale: "en_US", hreflang: "en" };
}

const LOCALIZED_URL_PAIRS: [string, string][] = [["/agents/providers", "/zh/model-plans"]];

export function alternatesForPage(page: DocPage, site: URL | undefined): AlternateLink[] {
  const urls = new Set(source.getPages().map((candidate) => normalizeUrl(candidate.url)));
  const current = normalizeUrl(page.url);
  let enUrl: string | undefined;
  let zhUrl: string | undefined;

  for (const [en, zh] of LOCALIZED_URL_PAIRS) {
    if (current === en || current === zh) {
      enUrl = en;
      zhUrl = zh;
      break;
    }
  }

  if (!enUrl || !zhUrl) {
    if (page.slugs[0] === "zh") {
      const candidate = page.slugs.length > 1 ? `/${page.slugs.slice(1).join("/")}` : "/";
      if (urls.has(candidate)) {
        enUrl = candidate;
        zhUrl = current;
      }
    } else {
      const candidate = page.slugs.length > 0 ? `/zh/${page.slugs.join("/")}` : "/zh";
      if (urls.has(candidate)) {
        enUrl = current;
        zhUrl = candidate;
      }
    }
  }

  if (!enUrl || !zhUrl || !urls.has(enUrl) || !urls.has(zhUrl)) return [];

  return [
    { hreflang: "en", href: canonicalUrl(enUrl, site), ogLocale: "en_US" },
    { hreflang: "zh-Hans", href: canonicalUrl(zhUrl, site), ogLocale: "zh_CN" },
    { hreflang: "x-default", href: canonicalUrl(enUrl, site) },
  ];
}

export function cleanMarkdownBody(body: string, pageUrl?: string): string {
  const agentsMarkdown = AGENTS.map((a) => `- [${a.name}](${a.url}) (${a.maker}): runs \`${a.runs}\``).join("\n");
  const connectorsMarkdown = CONNECTOR_GROUPS.map(
    (g) => `- **${g.category}:** ${g.items.map((i) => i.name).join(", ")}`,
  ).join("\n");
  const mcpMarkdown = REMOTE_MCP_SERVERS.map((s) => s.name).join(", ");
  const pageFaqs = pageUrl ? PAGE_FAQS[normalizeUrl(pageUrl)] : undefined;
  const faqMarkdown = pageFaqs
    ? `## Frequently asked questions\n\n${pageFaqs.map((f) => `### ${f.question}\n\n${f.answer}`).join("\n\n")}`
    : "";

  return body
    .replace(/^import\s+.+;\s*$/gm, "")
    .replace(/\{\/\*[\s\S]*?\*\/\}\n*/g, "")
    .replace(/<AgentGrid[^>]*\/>/g, agentsMarkdown)
    .replace(/<ConnectorGrid[^>]*\/>/g, connectorsMarkdown)
    .replace(/<RemoteMcpWall[^>]*\/>/g, `Remote MCP services: ${mcpMarkdown}.`)
    .replace(/<FaqList[^>]*\/>/g, faqMarkdown)
    .replace(/<Callout(?:\s+[^>]*)?>\s*([\s\S]*?)\s*<\/Callout>/g, (_, inner: string) =>
      inner
        .trim()
        .split("\n")
        .map((line) => `> ${line}`)
        .join("\n"),
    )
    .replace(/<Cards>\s*([\s\S]*?)\s*<\/Cards>/g, (_, inner: string) =>
      inner
        .replace(
          /<Card[^>]*title="([^"]+)"[^>]*href="([^"]+)"[^>]*>\s*([\s\S]*?)\s*<\/Card>/g,
          (_, title: string, href: string, text: string) =>
            `- [${title}](${href}): ${text.replace(/\s+/g, " ").trim()}`,
        )
        .replace(/^\s+/gm, "")
        .trim(),
    )
    .replace(/\n{3,}/g, "\n\n")
    .trim();
}

export function formatPageMarkdown(title: string, body: string, sourceUrl?: string, pageUrl?: string): string {
  const text = cleanMarkdownBody(body, pageUrl);
  const header = sourceUrl ? `# ${title}\n\nSource: ${sourceUrl}` : `# ${title}`;
  return `${header}\n\n${text}\n`;
}

export function readingTimeMinutes(body: string): number {
  const plain = cleanMarkdownBody(body)
    .replace(/```[\s\S]*?```/g, " ")
    .replace(/[#*_`[\]()>|]/g, " ");
  const words = plain.split(/\s+/).filter(Boolean).length;
  return Math.max(1, Math.round(words / 220));
}

export function formatUpdatedDate(iso: string | undefined): string | undefined {
  if (!iso) return undefined;
  const date = new Date(iso);
  if (Number.isNaN(date.valueOf())) return undefined;
  return date.toLocaleDateString("en-GB", { day: "numeric", month: "short", year: "numeric", timeZone: "UTC" });
}

function collectPages(node: Node, seen: Set<string>): DocPage[] {
  if (node.type === "page") {
    const page = source.getNodePage(node);
    if (!page || seen.has(page.url)) return [];
    seen.add(page.url);
    return [page];
  }
  if (node.type === "folder") {
    const pages: DocPage[] = [];
    if (node.index) {
      const indexPage = source.getNodePage(node.index);
      if (indexPage && !seen.has(indexPage.url)) {
        seen.add(indexPage.url);
        pages.push(indexPage);
      }
    }
    for (const child of node.children) {
      pages.push(...collectPages(child, seen));
    }
    return pages;
  }
  return [];
}

export function orderedDocSections(): DocSection[] {
  const seen = new Set<string>();
  const sections: DocSection[] = [];

  const root = source.getPage([]);
  if (root) {
    seen.add(root.url);
    sections.push({ name: "Overview", pages: [root] });
  }

  for (const node of source.getPageTree().children) {
    if (node.type !== "folder") continue;
    const pages = collectPages(node, seen);
    if (pages.length > 0) {
      sections.push({ name: String(node.name), pages });
    }
  }

  const remaining = source.getPages().filter((page) => !seen.has(page.url));
  const zhPages = remaining.filter((page) => page.slugs[0] === "zh");
  const otherPages = remaining.filter((page) => page.slugs[0] !== "zh");

  if (zhPages.length > 0) {
    sections.push({ name: "中文 (Chinese)", pages: zhPages });
  }
  if (otherPages.length > 0) {
    sections.push({ name: "Other", pages: otherPages });
  }

  return sections;
}

export function sectionForPage(page: DocPage): { name: string; url: string } | undefined {
  if (page.slugs.length === 0) return undefined;
  const nav = navInfoForUrl(page.url);
  if (nav) {
    return { name: nav.sectionTitle, url: nav.sectionUrl };
  }
  for (const node of source.getPageTree().children) {
    if (node.type !== "folder") continue;
    const pages = collectPages(node, new Set());
    if (pages.some((candidate) => candidate.url === page.url)) {
      return { name: String(node.name), url: normalizeUrl(pages[0].url) };
    }
  }
  if (page.slugs[0] === "zh") {
    return { name: "中文", url: normalizeUrl(page.url) };
  }
  return undefined;
}

let lastModifiedCache: Map<string, string> | undefined;

function loadLastModifiedMap(): Map<string, string> {
  if (lastModifiedCache) return lastModifiedCache;
  const map = new Map<string, string>();
  try {
    const out = execFileSync("git", ["log", "--format=COMMIT %cI", "--name-only", "--", contentDir], {
      encoding: "utf8",
      stdio: ["ignore", "pipe", "ignore"],
    });
    let currentDate: string | undefined;
    const marker = `${contentDir}/`;
    for (const rawLine of out.split("\n")) {
      const line = rawLine.trim();
      if (!line) continue;
      if (line.startsWith("COMMIT ")) {
        const parsed = new Date(line.slice("COMMIT ".length));
        currentDate = Number.isNaN(parsed.valueOf()) ? undefined : parsed.toISOString().replace(/\.\d{3}Z$/, "Z");
        continue;
      }
      if (!currentDate) continue;
      const idx = line.indexOf(marker);
      if (idx === -1) continue;
      const rel = line.slice(idx + marker.length);
      if (!map.has(rel)) map.set(rel, currentDate);
    }
  } catch {
    // Fall back to filesystem mtime when git history is unavailable.
  }
  lastModifiedCache = map;
  return map;
}

export function lastModifiedForPage(page: DocPage): string | undefined {
  const fromGit = loadLastModifiedMap().get(page.path.replaceAll("\\", "/"));
  if (fromGit) return fromGit;
  try {
    const filePath = page.data.entry.filePath ?? resolve(contentDir, page.path);
    return statSync(filePath).mtime.toISOString().replace(/\.\d{3}Z$/, "Z");
  } catch {
    return undefined;
  }
}
