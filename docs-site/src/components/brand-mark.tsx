import {
  Archive,
  BookOpen,
  Bookmark,
  Box,
  Command,
  Contrast,
  Database,
  Download,
  Fingerprint,
  Folder,
  Gauge,
  GitBranch,
  Globe,
  Home,
  Keyboard,
  Laptop,
  Layers,
  Link2,
  List,
  MessageSquare,
  MousePointerClick,
  Play,
  Plug,
  Puzzle,
  RefreshCw,
  Rocket,
  Server,
  Shield,
  Smartphone,
  Sparkles,
  Terminal,
  Type,
  AppWindow,
  Wrench,
} from "lucide-react";
import type { ComponentType } from "react";
import type { BrandName, PageIconName } from "@/lib/catalog";

const rawBrandModules = import.meta.glob<string>("../assets/brands/*.svg", {
  query: "?raw",
  import: "default",
  eager: true,
});

const urlBrandModules = import.meta.glob<{ default: { src: string } | string }>("../assets/brands/*.svg", {
  eager: true,
});

const CURRENT_COLOR_MARKS = new Set<BrandName>([
  "android",
  "apple",
  "claude",
  "discord",
  "github",
  "grok",
  "hermes",
  "intercom",
  "linear",
  "linux",
  "notion",
  "ollama",
  "opencode",
  "pi",
  "railway",
  "vercel",
  "windows",
]);

const BRAND_SET = new Set<string>(
  Object.keys(rawBrandModules).map((file) => file.replace(/^.*\/([^/]+)\.svg$/, "$1")),
);

function getRawSvg(name: BrandName): string {
  return rawBrandModules[`../assets/brands/${name}.svg`] ?? "";
}

function getSvgUrl(name: BrandName): string {
  const mod = urlBrandModules[`../assets/brands/${name}.svg`]?.default;
  if (!mod) return "";
  return typeof mod === "string" ? mod : mod.src;
}

export function isBrandName(name: string): name is BrandName {
  return BRAND_SET.has(name);
}

export function agentBrandOf(url: string | undefined): BrandName | undefined {
  const slug = url?.match(/^\/each-agent\/([\w-]+)/)?.[1];
  if (!slug) return undefined;
  const key = slug === "claude-code" ? "claude" : slug;
  return isBrandName(key) ? key : undefined;
}

export function BrandMark({
  name,
  size = 16,
  className = "",
}: {
  name: BrandName;
  size?: number;
  className?: string;
}) {
  if (CURRENT_COLOR_MARKS.has(name)) {
    const raw = getRawSvg(name);
    return (
      <span
        className={`mk mk-${name} ${className}`.trim()}
        style={{ width: size, height: size, fontSize: size }}
        aria-hidden="true"
        dangerouslySetInnerHTML={{ __html: raw }}
      />
    );
  }
  const src = getSvgUrl(name);
  return (
    <img
      className={`mk mk-img mk-${name} ${className}`.trim()}
      src={src}
      width={size}
      height={size}
      alt=""
      aria-hidden="true"
      decoding="async"
    />
  );
}

const LUCIDE_MAP: Record<string, ComponentType<{ className?: string; size?: number; "aria-hidden"?: boolean }>> = {
  book: BookOpen,
  download: Download,
  rocket: Rocket,
  folder: Folder,
  run: Play,
  contrast: Contrast,
  keyboard: Keyboard,
  text: Type,
  puzzle: Puzzle,
  phone: Smartphone,
  stash: Archive,
  laptop: Laptop,
  refresh: RefreshCw,
  "log-lines": List,
  agents: Sparkles,
  message: MessageSquare,
  shield: Shield,
  gauge: Gauge,
  home: Home,
  bookmark: Bookmark,
  cube: Box,
  git: GitBranch,
  server: Server,
  plug: Plug,
  link: Link2,
  database: Database,
  stack: Layers,
  tabs: AppWindow,
  pointer: MousePointerClick,
  fingerprint: Fingerprint,
  globe: Globe,
  command: Command,
  terminal: Terminal,
  wrench: Wrench,
};

export function PageGlyph({
  icon,
  size = 15,
  className = "",
}: {
  icon: PageIconName;
  size?: number;
  className?: string;
}) {
  if (isBrandName(icon)) {
    return <BrandMark name={icon} size={size} className={className} />;
  }
  const Icon = LUCIDE_MAP[icon] ?? BookOpen;
  return <Icon className={`ic ${className}`.trim()} size={size} aria-hidden={true} />;
}
