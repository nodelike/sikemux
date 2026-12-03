import type { APIRoute } from "astro";
import { canonicalUrl, formatPageMarkdown, orderedDocSections } from "@/lib/source";

export const GET: APIRoute = ({ site }) => {
  const docs = orderedDocSections()
    .flatMap((section) => section.pages)
    .map((page) =>
      formatPageMarkdown(page.data.title, page.data.entry.body ?? "", canonicalUrl(page.url, site), page.url).trimEnd(),
    );
  const body = `# Sikemux Documentation\n\n> Own your software factory. Agents build and ship. You make the calls. Official Sikemux documentation (https://sikemux.com · https://github.com/nodelike/sikemux).\n\n---\n\n${docs.join("\n\n---\n\n")}\n`;
  return new Response(body, { headers: { "Content-Type": "text/plain; charset=utf-8" } });
};
