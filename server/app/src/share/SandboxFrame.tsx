import { useEffect, useRef, type RefObject } from "react";

import {
  ASSET_MSG,
  assetBridgeScript,
  type ChunkedAssetLoader,
  rewriteAssetAttributes,
  type ShareAssetEntry,
} from "./chunkedAssets.ts";

const SCROLL_MESSAGE = "sikemux-page-scroll";

export interface ScrollPos {
  x: number;
  y: number;
}

/**
 * The page's scripts run, but may fetch nothing: with no allow-same-origin the frame has an origin
 * of its own, and local assets are already inlined as data:/blob: so remote tracking is blocked.
 */
const FRAME_POLICY = `<meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'unsafe-inline' 'wasm-unsafe-eval'; style-src 'unsafe-inline'; img-src data: blob:; font-src data: blob:; media-src data: blob:; connect-src 'none'; form-action 'none'; frame-src 'none'; object-src 'none'; base-uri 'none'">`;
const FALLBACK_VIEWPORT = `<meta name="viewport" content="width=device-width, initial-scale=1">`;

function hasViewportMeta(html: string): boolean {
  return /<meta\b[^>]*\bname\s*=\s*(?:"viewport"|'viewport'|viewport(?=[\s/>]))/i.test(
    html.slice(0, 8192),
  );
}

function scrollBridge(scroll: ScrollPos): string {
  const x = Math.max(0, Math.round(scroll.x));
  const y = Math.max(0, Math.round(scroll.y));
  return `<script>(function(){var sx=${x},sy=${y},moved=false,raf=0;function send(){raf=0;try{parent.postMessage({type:"${SCROLL_MESSAGE}",x:Math.round(scrollX),y:Math.round(scrollY)},"*")}catch(e){}}addEventListener("scroll",function(){moved=true;if(!raf)raf=requestAnimationFrame(send)},{passive:true});if(sx||sy){function restore(){if(!moved)scrollTo(sx,sy)}addEventListener("DOMContentLoaded",restore,{once:true});addEventListener("load",restore,{once:true})}})();</script>`;
}

export function framedHtml(
  page: string,
  assets: Record<string, ShareAssetEntry>,
  scroll: ScrollPos,
): string {
  const hasAssets = Object.keys(assets).length > 0;
  const html = hasAssets ? rewriteAssetAttributes(page, assets) : page;
  const bridge = hasAssets ? assetBridgeScript(assets) : "";
  const doctype = /^\s*<!doctype[^>]*>/i.exec(html)?.[0] ?? "";
  const viewport = hasViewportMeta(html) ? "" : FALLBACK_VIEWPORT;
  return (
    doctype +
    FRAME_POLICY +
    viewport +
    scrollBridge(scroll) +
    bridge +
    html.slice(doctype.length)
  );
}

function errorMessage(error: unknown, fallback: string): string {
  return error instanceof Error ? error.message : fallback;
}

/**
 * Shared HTML in a sandboxed frame. It remembers where the reader scrolled, and hands the frame
 * the share's assets on request, decrypted here so the frame never sees a key.
 */
export function SandboxFrame({
  srcDoc,
  title,
  loader,
  scrollRef,
}: {
  srcDoc: string;
  title: string;
  /** Present when the page asks for chunked or inline assets. */
  loader: ChunkedAssetLoader | null;
  scrollRef?: RefObject<ScrollPos>;
}) {
  const iframeRef = useRef<HTMLIFrameElement | null>(null);

  useEffect(() => {
    function onMessage(event: MessageEvent) {
      if (!scrollRef || event.source !== iframeRef.current?.contentWindow)
        return;
      const data = event.data as {
        type?: unknown;
        x?: unknown;
        y?: unknown;
      } | null;
      if (
        data?.type !== SCROLL_MESSAGE ||
        typeof data.x !== "number" ||
        typeof data.y !== "number" ||
        !Number.isFinite(data.x) ||
        !Number.isFinite(data.y)
      )
        return;
      scrollRef.current = {
        x: Math.max(0, Math.round(data.x)),
        y: Math.max(0, Math.round(data.y)),
      };
    }
    window.addEventListener("message", onMessage);
    return () => window.removeEventListener("message", onMessage);
  }, [scrollRef]);

  useEffect(() => {
    if (!loader) return;
    const assets = loader;
    const abort = new AbortController();

    function onAssetMessage(event: MessageEvent) {
      const target = iframeRef.current?.contentWindow;
      if (!target || event.source !== target) return;
      const data = event.data as {
        type?: unknown;
        reqId?: unknown;
        ref?: unknown;
        start?: unknown;
        end?: unknown;
      } | null;
      if (
        !data ||
        typeof data.reqId !== "number" ||
        typeof data.ref !== "string"
      )
        return;
      const { reqId, ref } = data;
      const fail = (error: unknown, fallback: string) => {
        if (!abort.signal.aborted)
          target.postMessage(
            {
              type: ASSET_MSG.error,
              reqId,
              message: errorMessage(error, fallback),
            },
            "*",
          );
      };

      if (data.type === ASSET_MSG.stream) {
        void assets
          .streamAsset(
            ref,
            (chunkIndex, totalChunks, bytes) => {
              if (abort.signal.aborted) return;
              target.postMessage(
                {
                  type: ASSET_MSG.chunk,
                  reqId,
                  chunkIndex,
                  totalChunks,
                  bytes: bytes.buffer,
                },
                "*",
                [bytes.buffer],
              );
            },
            abort.signal,
          )
          .then(() => {
            if (!abort.signal.aborted)
              target.postMessage({ type: ASSET_MSG.done, reqId }, "*");
          })
          .catch((error: unknown) => fail(error, "asset failed"));
      } else if (
        data.type === ASSET_MSG.range &&
        typeof data.start === "number" &&
        typeof data.end === "number"
      ) {
        void assets
          .readRange(ref, data.start, data.end, abort.signal)
          .then((bytes) => {
            if (abort.signal.aborted) return;
            target.postMessage(
              { type: ASSET_MSG.rangeOk, reqId, bytes: bytes.buffer },
              "*",
              [bytes.buffer],
            );
          })
          .catch((error: unknown) => fail(error, "range failed"));
      }
    }

    window.addEventListener("message", onAssetMessage);
    return () => {
      abort.abort();
      window.removeEventListener("message", onAssetMessage);
    };
  }, [loader, srcDoc]);

  return (
    <iframe
      ref={iframeRef}
      className="shared-page-frame"
      title={title}
      sandbox="allow-scripts"
      srcDoc={srcDoc}
    />
  );
}
