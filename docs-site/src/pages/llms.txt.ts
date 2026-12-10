import type { APIRoute } from "astro";
import { markdownUrl, orderedDocSections } from "@/lib/source";

export const GET: APIRoute = ({ site }) => {
  const sections = orderedDocSections().map(({ name, pages }) => {
    const lines = pages.map(
      (page) => `- [${page.data.title}](${new URL(markdownUrl(page.slugs), site)}): ${page.data.description}`,
    );
    return `## ${name}\n\n${lines.join("\n")}`;
  });
  const fullUrl = new URL("/llms-full.txt", site);
  const body = `# Sikemux\n\n> Own your software factory. Agents build and ship. You make the calls. Official Sikemux documentation (https://sikemux.com · https://github.com/nodelike/sikemux).\n\nFull documentation in one file: ${fullUrl}\n\n${sections.join("\n\n")}\n`;
  return new Response(body, { headers: { "Content-Type": "text/plain; charset=utf-8" } });
};
