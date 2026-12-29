import { useAppAuth, useAuthConfig } from "../auth/context.tsx";
import { restoreStashedPageKeyHref } from "../auth/oidcPayload.ts";
import { fromBase64Url, webCipher } from "@shared/share/cipher";
import { parsePageLink, type ShareLink } from "@shared/share/link";
import { lazy, Suspense, useEffect, useMemo, useRef, useState } from "react";

import { config } from "../config.ts";
import { DEFAULT_PALETTE, wearPicked } from "../chat/themes/bus.ts";
import {
  ChunkedAssetLoader,
  parseSealedPage,
  type SealedPage,
} from "./chunkedAssets.ts";
import { ReaderBar } from "./ReaderBar.tsx";
import { framedHtml, SandboxFrame, type ScrollPos } from "./SandboxFrame.tsx";
import { homeAction, ShareGate } from "./ShareGate.tsx";
import "../chat/styles.css";
import "../chat/styles/share.css";

const UniversalReader = lazy(() => import("./reader/UniversalReader.tsx"));

type Shown = {
  scroll: ScrollPos;
  page: SealedPage;
  proof: string;
  srcDoc: string;
  generation: number;
};

type Loaded =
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
 * A page someone shared, at `/p/<id>#<key>`: their HTML in a sandboxed frame under one thin bar
 * (self-hosted servers show no bar),
 * or, for a v3 share, its files in the universal reader.
 * Anyone with the link can view it without signing in. The key after `#` never leaves the browser.
 * Returning to the tab checks for a newer version with ETag.
 */
export default function SharedPage() {
  const { isSignedIn } = useAppAuth();
  const selfHosted = useAuthConfig().provider === "oidc";
  const link = useMemo(() => parsePageLink(restoreStashedPageKeyHref()), []);
  const [loaded, setLoaded] = useState<Loaded>({ kind: "loading" });
  const etagRef = useRef<string | null>(null);
  const scrollRef = useRef<ScrollPos>({ x: 0, y: 0 });
  const checkingRef = useRef(false);
  const generationRef = useRef(0);

  useEffect(() => {
    wearPicked(DEFAULT_PALETTE);
  }, []);

  useEffect(() => {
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
    };
  }, [link]);

  useEffect(() => {
    if (!link) return;
    const shareLink = link;
    let active = true;
    function refresh() {
      if (
        document.visibilityState === "hidden" ||
        checkingRef.current ||
        !etagRef.current
      )
        return;
      checkingRef.current = true;
      void fetchPage(shareLink, etagRef.current)
        .catch((): FetchResult => ({ kind: "failed" }))
        .then((result) => {
          if (!active) return;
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
    }
    function onVisibility() {
      if (document.visibilityState === "visible") refresh();
    }
    window.addEventListener("focus", refresh);
    document.addEventListener("visibilitychange", onVisibility);
    return () => {
      active = false;
      window.removeEventListener("focus", refresh);
      document.removeEventListener("visibilitychange", onVisibility);
    };
  }, [link]);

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

  const title = loaded.kind === "page" ? loaded.page.title.trim() : "";
  useEffect(() => {
    document.title = title ? `${title} · Sikemux` : "Shared artifact · Sikemux";
  }, [title]);
  if (!link)
    return (
      <ShareGate
        title="This link is missing part of itself"
        lede="Ask whoever shared it to send the whole link, including the part after #."
        icon="link"
        tone="failed"
        action={homeAction(Boolean(isSignedIn))}
      />
    );

  if (loaded.kind === "loading")
    return (
      <ShareGate
        title="Opening the shared artifact…"
        icon="file"
        tone="waiting"
        foot={false}
      />
    );

  if (loaded.kind === "failed")
    return (
      <ShareGate
        title="The artifact didn’t load"
        lede="Something went wrong fetching it. Reload the page, or ask whoever shared it if this keeps happening."
        icon="file"
        tone="failed"
        action={{ label: "Reload", onClick: () => location.reload() }}
      />
    );

  if (loaded.kind === "gone")
    return (
      <ShareGate
        title="This artifact isn’t shared any more"
        lede="The sharer stopped sharing it. Ask whoever shared it for a new link."
        icon="file"
        tone="waiting"
        action={homeAction(Boolean(isSignedIn))}
      />
    );

  if (loaded.page.version === 3)
    return (
      <Suspense
        fallback={
          <div className="shared-page">
            {selfHosted ? null : <ReaderBar title={title} />}
          </div>
        }
      >
        <UniversalReader
          key={loaded.generation}
          link={link}
          proof={loaded.proof}
          page={loaded.page}
          scrollRef={scrollRef}
          scroll={loaded.scroll}
        />
      </Suspense>
    );

  return (
    <div className="shared-page">
      {selfHosted ? null : <ReaderBar title={title} />}
      <SandboxFrame
        srcDoc={loaded.srcDoc}
        title={title || "Shared artifact"}
        loader={loader}
        scrollRef={scrollRef}
      />
    </div>
  );
}
