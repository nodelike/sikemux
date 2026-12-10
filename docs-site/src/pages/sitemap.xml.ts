import type { APIRoute } from "astro";
import { alternatesForPage, canonicalUrl, lastModifiedForPage, source } from "@/lib/source";

export const GET: APIRoute = ({ site }) => {
  const urls = source.getPages().map((page) => {
    const loc = canonicalUrl(page.url, site);
    const lastmod = lastModifiedForPage(page);
    const alternates = alternatesForPage(page, site);
    const lines = [`    <loc>${loc}</loc>`];
    if (lastmod) lines.push(`    <lastmod>${lastmod}</lastmod>`);
    for (const alt of alternates) {
      lines.push(`    <xhtml:link rel="alternate" hreflang="${alt.hreflang}" href="${alt.href}" />`);
    }
    return `  <url>\n${lines.join("\n")}\n  </url>`;
  });
  const body = `<?xml version="1.0" encoding="UTF-8"?>
<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9" xmlns:xhtml="http://www.w3.org/1999/xhtml">
${urls.join("\n")}
</urlset>
`;
  return new Response(body, { headers: { "Content-Type": "application/xml; charset=utf-8" } });
};
