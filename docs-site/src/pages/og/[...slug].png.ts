import type { APIRoute, GetStaticPaths } from "astro";
import { navInfoForUrl } from "@/lib/catalog";
import { renderDocOgPng } from "@/lib/og/card";
import { ogSlugForSlugs, source } from "@/lib/source";

export const getStaticPaths: GetStaticPaths = () =>
  source.getPages().map((page) => {
    const isHome = page.slugs.length === 0;
    const nav = navInfoForUrl(page.url);
    const eyebrow = isHome
      ? "SIKEMUX 0.6 DOCUMENTATION"
      : nav
        ? `${nav.sectionNumber} · ${nav.sectionTitle}`
        : page.slugs[0] === "zh"
          ? "SIKEMUX DOCS · ZH"
          : "SIKEMUX DOCS";
    return {
      params: { slug: ogSlugForSlugs(page.slugs) },
      props: {
        id: page.url,
        eyebrow,
        title: isHome ? "Own your software factory." : page.data.title,
        description: page.data.description,
        meta: isHome ? "Sikemux 0.6 · macOS, Linux, Windows, iOS, Android" : "Sikemux 0.6 · Technical Docs",
      },
    };
  });

export const GET: APIRoute<{
  id: string;
  eyebrow: string;
  title: string;
  description: string;
  meta: string;
}> = async ({ props }) => {
  const png = await renderDocOgPng(props);
  return new Response(png as BodyInit, {
    headers: {
      "Content-Type": "image/png",
      "Cache-Control": "public, max-age=31536000, immutable",
    },
  });
};
