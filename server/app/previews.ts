import type { Plugin } from "vite";

interface Preview {
  title: string;
  description: string;
  /** What the preview itself says, when it is not the page's own description. */
  short?: string;
  /** Left out where one built page answers for many addresses, so each link stands for itself. */
  url?: string;
  picture: { src: string; width: number; height: number; alt: string };
  card: "summary" | "summary_large_image";
}

const DEFAULT_APP_ORIGIN = "https://app.sikemux.com";

export function normalizeAppOrigin(raw?: string): string {
  const trimmed = raw?.trim().replace(/\/+$/, "");
  if (!trimmed) return DEFAULT_APP_ORIGIN;
  const parsed = URL.parse(trimmed);
  if (
    !parsed ||
    (parsed.protocol !== "https:" && parsed.protocol !== "http:")
  ) {
    return DEFAULT_APP_ORIGIN;
  }
  return parsed.origin;
}

function withOrigin(url: string, origin: string): string {
  return url.startsWith(DEFAULT_APP_ORIGIN)
    ? `${origin}${url.slice(DEFAULT_APP_ORIGIN.length)}`
    : url;
}

const ICON: Preview["picture"] = {
  src: `${DEFAULT_APP_ORIGIN}/apple-touch-icon.png`,
  width: 256,
  height: 256,
  alt: "Sikemux",
};

/** Each built page and what a link to it previews as. A preview robot never gets the part after `#`, so it can say nothing of what was shared but what its host sent. */
const PREVIEWS: Record<string, Preview> = {
  "index.html": {
    title: "Sign in · Sikemux",
    description:
      "Sign in to your Sikemux account to see the hosts and clients on it. Own your software factory: agents build and ship, you make the calls.",
    short:
      "One account for every device you use with Sikemux. Sign in on each, and they find each other.",
    url: `${DEFAULT_APP_ORIGIN}/`,
    picture: {
      src: "https://sikemux.com/og.jpg",
      width: 1200,
      height: 630,
      alt: "Sikemux: own your software factory. Agents build and ship, you make the calls.",
    },
    card: "summary_large_image",
  },
  "shared-artifact.html": {
    title: "Shared artifact · Sikemux",
    description:
      "An artifact an agent made, shared from Sikemux. Open the link to see it.",
    picture: ICON,
    card: "summary",
  },
  // What the API serves for a share whose host sent its title, with the places filled in.
  "titled-artifact.html": {
    title: "__TITLE__",
    description: "__ABOUT__",
    picture: {
      src: `${DEFAULT_APP_ORIGIN}/p/__ID__/preview.png`,
      width: 1200,
      height: 630,
      alt: "__TITLE__",
    },
    card: "summary_large_image",
  },
  "shared-chat.html": {
    title: "Shared chat · Sikemux",
    description:
      "A chat with a coding agent, shared from Sikemux. Open the link to read it.",
    picture: ICON,
    card: "summary",
  },
  "shared-request.html": {
    title: "Shared request · Sikemux",
    description: "Someone is asking for your answer. Open the link to see it.",
    picture: ICON,
    card: "summary",
  },
};

const SLOT = "<!--preview-->";

function pageAt(path: string): string {
  if (path.startsWith("/p/")) return "shared-artifact.html";
  if (path.startsWith("/s/")) return "shared-chat.html";
  if (path.startsWith("/r/")) return "shared-request.html";
  return "index.html";
}

function tags({
  title,
  description,
  short = description,
  url,
  picture,
  card,
}: Preview): string {
  const meta = (key: "name" | "property", name: string, content: string) =>
    `<meta ${key}="${name}" content="${content}" />`;
  return [
    `<title>${title}</title>`,
    meta("name", "description", description),
    ...(url
      ? [
          `<link rel="canonical" href="${url}" />`,
          meta("property", "og:url", url),
        ]
      : []),
    meta("property", "og:type", "website"),
    meta("property", "og:site_name", "Sikemux"),
    meta("property", "og:title", title),
    meta("property", "og:description", short),
    meta("property", "og:image", picture.src),
    meta("property", "og:image:width", String(picture.width)),
    meta("property", "og:image:height", String(picture.height)),
    meta("property", "og:image:alt", picture.alt),
    meta("property", "og:locale", "en_US"),
    meta("name", "twitter:card", card),
    meta("name", "twitter:title", title),
    meta("name", "twitter:description", short),
    meta("name", "twitter:image", picture.src),
    meta("name", "twitter:creator", "@nodelike"),
  ].join("\n    ");
}

export function buildPreviews(
  appOrigin = DEFAULT_APP_ORIGIN,
): Record<string, Preview> {
  const origin = normalizeAppOrigin(appOrigin);
  return Object.fromEntries(
    Object.entries(PREVIEWS).map(([fileName, preview]) => [
      fileName,
      {
        ...preview,
        ...(preview.url ? { url: withOrigin(preview.url, origin) } : {}),
        picture: {
          ...preview.picture,
          src: withOrigin(preview.picture.src, origin),
        },
      },
    ]),
  );
}

/** Builds the app's one page once for each kind of link, alike but for what the link previews as. Caddy picks which to serve. */
export function previews(options?: { appOrigin?: string }): Plugin {
  const configured = buildPreviews(
    options?.appOrigin ?? process.env.VITE_APP_ORIGIN ?? process.env.APP_ORIGIN,
  );
  return {
    name: "sikemux-previews",
    enforce: "post",
    transformIndexHtml(html, { server, originalUrl = "/" }) {
      const preview = server && configured[pageAt(originalUrl)];
      return preview ? html.replace(SLOT, tags(preview)) : html;
    },
    generateBundle(_, bundle) {
      const built = bundle["index.html"];
      const html = built?.type === "asset" ? String(built.source) : "";
      if (!built || !html.includes(SLOT))
        this.error("index.html has nowhere to put its preview");
      for (const [fileName, preview] of Object.entries(configured)) {
        const source = html.replace(SLOT, tags(preview));
        if (fileName === "index.html") Object.assign(built, { source });
        else this.emitFile({ type: "asset", fileName, source });
      }
    },
  };
}
