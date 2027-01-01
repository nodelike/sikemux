import { fromBase64Url, webCipher } from "@shared/share/cipher";
import type { ShareLink } from "@shared/share/link";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import { config } from "../config.ts";
import {
  ChunkedAssetLoader,
  parseSealedPage,
  type SealedPage,
} from "./chunkedAssets.ts";
import { framedHtml, type ScrollPos } from "./SandboxFrame.tsx";

export type Shown = {
  scroll: ScrollPos;
  page: SealedPage;
  proof: string;
  srcDoc: string;
  generation: number;
};

export type LoadedArtifact =
  | { kind: "loading" }
  | ({ kind: "page" } & Shown)
  | { kind: "gone" }
  | { kind: "failed" };

type FetchResult =
  | { kind: "unchanged" }
  | { kind: "page"; page: SealedPage; proof: string; etag: string | null }
  | { kind: "gone" }
  | { kind: "failed" };

function shown(
  page: SealedPage,
  proof: string,
  scroll: ScrollPos,
  generation: number,
): Shown {
  const srcDoc =
    page.version === 3
      ? ""
      : framedHtml(page.html, page.version === 2 ? page.assets : {}, scroll);
  return { page, proof, srcDoc, generation, scroll };
}

function hex(bytes: Uint8Array): string {
  return Array.from(bytes, (byte) => byte.toString(16).padStart(2, "0")).join(
    "",
  );
}

async function fetchPage(
  link: ShareLink,
  ifNoneMatch: string | null,
): Promise<FetchResult> {
  const cipher = webCipher(link);
  const proof = hex(fromBase64Url(await cipher.viewerProof()));
  const response = await fetch(`${config.apiUrl}/v1/pages/${link.id}`, {
    cache: "no-store",
    headers: {
      accept: "application/vnd.sikemux.page-url+json, text/plain",
      "x-page-proof": proof,
      ...(ifNoneMatch ? { "if-none-match": ifNoneMatch } : {}),
    },
  });
  if (response.status === 304) return { kind: "unchanged" };
  if (response.status === 404) return { kind: "gone" };
  if (!response.ok) return { kind: "failed" };
  const etag = response.headers.get("etag");
  let sealed: string;
  if (
    response.headers
      .get("content-type")
      ?.includes("application/vnd.sikemux.page-url+json")
  ) {
    const payload = (await response.json()) as { url?: unknown };
    if (typeof payload.url !== "string") return { kind: "failed" };
    const blob = await fetch(payload.url, { cache: "no-store" });
    if (blob.status === 404) return { kind: "gone" };
    if (!blob.ok) return { kind: "failed" };
    sealed = await blob.text();
  } else {
    sealed = await response.text();
  }
  const text = await cipher.open(sealed);
  if (text === null) return { kind: "gone" };
  try {
    const parsed = parseSealedPage(JSON.parse(text));
    return parsed
      ? { kind: "page", page: parsed, proof, etag }
      : { kind: "gone" };
  } catch {
    return { kind: "gone" };
  }
}

/**
 * Fetches and opens a shared artifact, and looks for a newer version whenever the person comes
 * back to the tab. `refresh` looks at once.
 */
export function useSharedArtifact(link: ShareLink | null) {
  const [loaded, setLoaded] = useState<LoadedArtifact>({ kind: "loading" });
  const etagRef = useRef<string | null>(null);
  const scrollRef = useRef<ScrollPos>({ x: 0, y: 0 });
  const checkingRef = useRef(false);
  const generationRef = useRef(0);
  const linkRef = useRef(link);

  useEffect(() => {
    linkRef.current = link;
    if (!link) return;
    let current = true;
    etagRef.current = null;
    scrollRef.current = { x: 0, y: 0 };
    void fetchPage(link, null)
      .catch((): FetchResult => ({ kind: "failed" }))
      .then((result) => {
        if (!current) return;
        if (result.kind === "page") {
          etagRef.current = result.etag;
          setLoaded({
            kind: "page",
            ...shown(
              result.page,
              result.proof,
              { x: 0, y: 0 },
              ++generationRef.current,
            ),
          });
        } else if (result.kind !== "unchanged") {
          setLoaded(result);
        }
      });
    return () => {
      current = false;
      linkRef.current = null;
    };
  }, [link]);

  const refresh = useCallback(() => {
    const asked = linkRef.current;
    if (!asked || checkingRef.current || !etagRef.current) return;
    checkingRef.current = true;
    void fetchPage(asked, etagRef.current)
      .catch((): FetchResult => ({ kind: "failed" }))
      .then((result) => {
        if (linkRef.current !== asked) return;
        if (result.kind === "page") {
          etagRef.current = result.etag;
          setLoaded({
            kind: "page",
            ...shown(
              result.page,
              result.proof,
              scrollRef.current,
              ++generationRef.current,
            ),
          });
        } else if (result.kind === "gone") {
          etagRef.current = null;
          setLoaded(result);
        }
      })
      .finally(() => {
        checkingRef.current = false;
      });
  }, []);

  useEffect(() => {
    function onReturn() {
      if (document.visibilityState === "visible") refresh();
    }
    window.addEventListener("focus", onReturn);
    document.addEventListener("visibilitychange", onReturn);
    return () => {
      window.removeEventListener("focus", onReturn);
      document.removeEventListener("visibilitychange", onReturn);
    };
  }, [refresh]);

  const loader = useMemo(
    () =>
      link &&
      loaded.kind === "page" &&
      loaded.page.version === 2 &&
      Object.keys(loaded.page.assets).length > 0
        ? new ChunkedAssetLoader(link, loaded.proof, loaded.page)
        : null,
    [link, loaded],
  );

  return { loaded, loader, scrollRef, refresh };
}
