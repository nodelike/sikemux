import type { APIRoute, GetStaticPaths } from "astro";
import { formatPageMarkdown, markdownUrl, source } from "@/lib/source";

export const getStaticPaths: GetStaticPaths = () =>
  source.getPages().map((page) => ({
    params: { slug: markdownUrl(page.slugs).slice(1, -".md".length) },
    props: { title: page.data.title, body: page.data.entry.body ?? "" },
  }));

export const GET: APIRoute<{ title: string; body: string }> = ({ props: { title, body } }) =>
  new Response(formatPageMarkdown(title, body), {
    headers: { "Content-Type": "text/markdown; charset=utf-8" },
  });
