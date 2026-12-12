import {
  assetChunkCipher,
  CHUNK_PLAIN_BYTES,
  chunkCipherRange,
  chunkCount,
  chunkedCipherSize,
  type ChunkedAssetCipher,
} from "@shared/share/cipher";
import type { ShareLink } from "@shared/share/link";

import { config } from "../config.ts";
import {
  decodeBase64Bytes,
  parseDeliverableItems,
  parseInlineAssets,
  type InlineShareAsset,
  type SharedDeliverableItem,
} from "./deliverable.ts";

export type {
  InlineShareAsset,
  SharedDeliverableItem,
  SharedDeliverableKind,
  SharedDeliverableMeta,
} from "./deliverable.ts";

export interface ShareAssetEntry {
  id: string;
  mime: string;
  size: number;
}

export interface SealedPage {
  version: 1 | 2 | 3;
  title: string;
  html: string;
  chunkSize: number;
  assets: Record<string, ShareAssetEntry>;
  kind?: string;
  items?: SharedDeliverableItem[];
  inlineAssets?: Record<string, InlineShareAsset>;
}

const ASSET_URL_REFRESH_BUFFER_MS = 60_000;
const CHUNK_CACHE_MAX_BYTES = 8 * 1024 * 1024;
const STREAM_PREFETCH_CONCURRENCY = 3;

export const ASSET_MSG = {
  stream: "sikemux-asset-stream",
  range: "sikemux-asset-range",
  chunk: "sikemux-asset-chunk",
  done: "sikemux-asset-done",
  rangeOk: "sikemux-asset-range-ok",
  error: "sikemux-asset-error",
} as const;

function parseAssetMap(
  rawAssets: unknown,
): Record<string, ShareAssetEntry> | null {
  if (!rawAssets || typeof rawAssets !== "object" || Array.isArray(rawAssets))
    return null;
  const assets: Record<string, ShareAssetEntry> = {};
  for (const [ref, raw] of Object.entries(
    rawAssets as Record<string, unknown>,
  )) {
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) return null;
    const item = raw as Record<string, unknown>;
    if (
      typeof item.id !== "string" ||
      typeof item.mime !== "string" ||
      typeof item.size !== "number" ||
      !Number.isSafeInteger(item.size) ||
      item.size < 0
    )
      return null;
    assets[ref] = { id: item.id, mime: item.mime, size: item.size };
  }
  return assets;
}

export function parseSealedPage(value: unknown): SealedPage | null {
  if (!value || typeof value !== "object" || Array.isArray(value)) return null;
  const page = value as Record<string, unknown>;
  if (typeof page.title !== "string") return null;

  if (page.version === 3) {
    const chunkSize =
      typeof page.chunkSize === "number" &&
      Number.isSafeInteger(page.chunkSize) &&
      page.chunkSize > 0
        ? page.chunkSize
        : CHUNK_PLAIN_BYTES;
    const assets = page.assets === undefined ? {} : parseAssetMap(page.assets);
    if (!assets) return null;
    const inlineAssets = parseInlineAssets(page.inlineAssets);
    if (!inlineAssets) return null;
    const items = parseDeliverableItems(page.items);
    if (!items) return null;
    const html = typeof page.html === "string" ? page.html : "";
    const kind = typeof page.kind === "string" ? page.kind : undefined;
    return {
      version: 3,
      title: page.title,
      html,
      chunkSize,
      assets,
      kind,
      items,
      inlineAssets:
        Object.keys(inlineAssets).length > 0 ? inlineAssets : undefined,
    };
  }

  if (typeof page.html !== "string") return null;
  if (page.version !== 2) {
    return {
      version: 1,
      title: page.title,
      html: page.html,
      chunkSize: CHUNK_PLAIN_BYTES,
      assets: {},
    };
  }
  const chunkSize =
    typeof page.chunkSize === "number" &&
    Number.isSafeInteger(page.chunkSize) &&
    page.chunkSize > 0
      ? page.chunkSize
      : CHUNK_PLAIN_BYTES;
  const assets = parseAssetMap(page.assets);
  if (!assets) return null;
  return {
    version: 2,
    title: page.title,
    html: page.html,
    chunkSize,
    assets,
  };
}

const RESOURCE_ATTR_TAG = /<(video|audio|source|track|img)\b([^>]*?)>/gi;
const ATTR_PAIR = /\b([a-z][a-z0-9-]*)\s*=\s*(?:"([^"]*)"|'([^']*)')/gi;

/**
 * Rewrites static HTML `src` / `poster` attributes referencing chunked manifest assets into
 * `data-sikemux-src` / `data-sikemux-poster` before loading into the opaque `srcDoc` iframe so the
 * browser never issues doomed relative-path requests.
 */
export function rewriteAssetAttributes(
  html: string,
  assets: Record<string, ShareAssetEntry>,
): string {
  if (Object.keys(assets).length === 0) return html;
  return html.replace(
    RESOURCE_ATTR_TAG,
    (whole, tag: string, attrs: string) => {
      let changed = false;
      const rewritten = attrs.replace(
        ATTR_PAIR,
        (
          attrMatch,
          name: string,
          dq: string | undefined,
          sq: string | undefined,
        ) => {
          const lower = name.toLowerCase();
          if (lower !== "src" && lower !== "poster") return attrMatch;
          const value = dq ?? sq ?? "";
          if (!Object.prototype.hasOwnProperty.call(assets, value))
            return attrMatch;
          changed = true;
          const quote = dq !== undefined ? '"' : "'";
          return `data-sikemux-${lower}=${quote}${value}${quote}`;
        },
      );
      return changed ? `<${tag}${rewritten}>` : whole;
    },
  );
}

async function readPrefixBytes(
  body: ReadableStream<Uint8Array>,
  limit: number,
): Promise<Uint8Array> {
  const reader = body.getReader();
  const chunks: Uint8Array[] = [];
  let total = 0;
  try {
    while (total < limit) {
      const { done, value } = await reader.read();
      if (done || !value) break;
      const take = Math.min(value.byteLength, limit - total);
      chunks.push(take === value.byteLength ? value : value.subarray(0, take));
      total += take;
    }
  } finally {
    await reader.cancel().catch(() => {});
  }
  const out = new Uint8Array(total);
  let offset = 0;
  for (const chunk of chunks) {
    out.set(chunk, offset);
    offset += chunk.byteLength;
  }
  return out;
}

export class ChunkedAssetLoader {
  private readonly link: ShareLink;
  private readonly proof: string;
  private readonly page: SealedPage;
  private readonly ciphers = new Map<string, ChunkedAssetCipher>();
  private readonly urls = new Map<string, { url: string; expiresAt: number }>();
  private readonly pendingUrls = new Map<string, Promise<string>>();
  private readonly chunkCache = new Map<string, Uint8Array>();
  private chunkCacheBytes = 0;

  constructor(link: ShareLink, proof: string, page: SealedPage) {
    this.link = link;
    this.proof = proof;
    this.page = page;
  }

  getEntry(ref: string): ShareAssetEntry | null {
    if (Object.prototype.hasOwnProperty.call(this.page.assets, ref)) {
      return this.page.assets[ref] ?? null;
    }
    const inline = this.getInline(ref);
    if (inline) {
      return { id: ref, mime: inline.mime, size: inline.size };
    }
    return null;
  }

  getInline(ref: string): InlineShareAsset | null {
    const inline = this.page.inlineAssets;
    if (!inline || !Object.prototype.hasOwnProperty.call(inline, ref))
      return null;
    return inline[ref] ?? null;
  }

  private cipherFor(assetId: string): ChunkedAssetCipher {
    let cipher = this.ciphers.get(assetId);
    if (!cipher) {
      cipher = assetChunkCipher(this.link, assetId);
      this.ciphers.set(assetId, cipher);
    }
    return cipher;
  }

  private cacheGet(assetId: string, chunkIndex: number): Uint8Array | null {
    const key = `${assetId}:${chunkIndex}`;
    const hit = this.chunkCache.get(key);
    if (!hit) return null;
    this.chunkCache.delete(key);
    this.chunkCache.set(key, hit);
    return hit;
  }

  private cachePut(assetId: string, chunkIndex: number, data: Uint8Array) {
    if (data.byteLength > CHUNK_CACHE_MAX_BYTES) return;
    const key = `${assetId}:${chunkIndex}`;
    const prev = this.chunkCache.get(key);
    if (prev) {
      this.chunkCacheBytes -= prev.byteLength;
      this.chunkCache.delete(key);
    }
    while (
      this.chunkCacheBytes + data.byteLength > CHUNK_CACHE_MAX_BYTES &&
      this.chunkCache.size > 0
    ) {
      const oldest = this.chunkCache.entries().next().value as
        [string, Uint8Array] | undefined;
      if (!oldest) break;
      this.chunkCache.delete(oldest[0]);
      this.chunkCacheBytes -= oldest[1].byteLength;
    }
    this.chunkCache.set(key, data);
    this.chunkCacheBytes += data.byteLength;
  }

  private async presignedUrl(
    assetId: string,
    forceRefresh: boolean,
    signal?: AbortSignal,
  ): Promise<string> {
    if (!forceRefresh) {
      const cached = this.urls.get(assetId);
      if (cached && cached.expiresAt - Date.now() > ASSET_URL_REFRESH_BUFFER_MS)
        return cached.url;
    } else {
      this.urls.delete(assetId);
    }
    const inFlight = this.pendingUrls.get(assetId);
    if (inFlight && !forceRefresh) return inFlight;

    const task = (async () => {
      const response = await fetch(
        `${config.apiUrl}/v1/pages/${this.link.id}/assets/${encodeURIComponent(assetId)}`,
        {
          cache: "no-store",
          signal,
          headers: {
            "x-page-proof": this.proof,
          },
        },
      );
      if (!response.ok)
        throw new Error(`Could not sign asset URL (${response.status}).`);
      const payload = (await response.json()) as {
        url?: unknown;
        expiresAt?: unknown;
      };
      if (typeof payload.url !== "string")
        throw new Error("Server returned an invalid asset URL.");
      const expiresAt =
        typeof payload.expiresAt === "number"
          ? payload.expiresAt
          : Date.now() + 300_000;
      this.urls.set(assetId, { url: payload.url, expiresAt });
      return payload.url;
    })().finally(() => {
      this.pendingUrls.delete(assetId);
    });
    this.pendingUrls.set(assetId, task);
    return task;
  }

  private async fetchCipherSlice(
    assetId: string,
    cipherStart: number,
    cipherEnd: number,
    singleObject: boolean,
    signal?: AbortSignal,
  ): Promise<Uint8Array> {
    for (let attempt = 0; attempt < 2; attempt += 1) {
      const url = await this.presignedUrl(assetId, attempt > 0, signal);
      const response = await fetch(url, {
        cache: "no-store",
        signal,
        ...(singleObject
          ? {}
          : { headers: { Range: `bytes=${cipherStart}-${cipherEnd}` } }),
      });
      if (response.status === 403 && attempt === 0) continue;
      if (!response.ok)
        throw new Error(`Asset fetch failed (${response.status}).`);
      const expectedLen = cipherEnd - cipherStart + 1;
      if (response.status === 206 || singleObject) {
        const bytes = new Uint8Array(await response.arrayBuffer());
        if (bytes.byteLength !== expectedLen)
          throw new Error("Asset chunk length mismatch.");
        return bytes;
      }
      if (!response.body) {
        const full = new Uint8Array(await response.arrayBuffer());
        return full.subarray(cipherStart, cipherEnd + 1);
      }
      const prefix = await readPrefixBytes(response.body, cipherEnd + 1);
      if (prefix.byteLength < cipherEnd + 1)
        throw new Error("Asset response truncated.");
      return prefix.subarray(cipherStart, cipherEnd + 1);
    }
    throw new Error("Asset fetch failed.");
  }

  async readChunk(
    entry: ShareAssetEntry,
    chunkIndex: number,
    signal?: AbortSignal,
  ): Promise<Uint8Array<ArrayBuffer>> {
    const cached = this.cacheGet(entry.id, chunkIndex);
    if (cached) return new Uint8Array(cached);

    const chunkSize = this.page.chunkSize;
    const totalChunks = chunkCount(entry.size, chunkSize);
    const totalCipher = chunkedCipherSize(entry.size, chunkSize);
    const cipherChunkBytes = chunkSize + 16;
    const isFinal = chunkIndex + 1 === totalChunks;
    const cipherStart = chunkIndex * cipherChunkBytes;
    const cipherEnd = isFinal
      ? totalCipher - 1
      : (chunkIndex + 1) * cipherChunkBytes - 1;

    const cipherBytes = await this.fetchCipherSlice(
      entry.id,
      cipherStart,
      cipherEnd,
      totalChunks === 1,
      signal,
    );
    const plain = await this.cipherFor(entry.id).decryptChunk(
      chunkIndex,
      isFinal,
      cipherBytes,
    );
    if (!plain) throw new Error("Asset chunk failed authentication.");
    this.cachePut(entry.id, chunkIndex, new Uint8Array(plain));
    return plain;
  }

  async readRange(
    ref: string,
    start: number,
    end: number,
    signal?: AbortSignal,
  ): Promise<Uint8Array<ArrayBuffer>> {
    const inline = this.getInline(ref);
    if (inline) {
      const full = decodeBase64Bytes(inline.base64);
      if (full.byteLength === 0) return new Uint8Array(0);
      const clampedStart = Math.max(0, Math.min(start, full.byteLength - 1));
      const clampedEnd = Math.max(
        clampedStart,
        Math.min(end, full.byteLength - 1),
      );
      return full.slice(clampedStart, clampedEnd + 1);
    }
    const entry = this.getEntry(ref);
    if (!entry) throw new Error("Unknown asset.");
    if (entry.size === 0) return new Uint8Array(0);
    const clampedStart = Math.max(0, Math.min(start, entry.size - 1));
    const clampedEnd = Math.max(clampedStart, Math.min(end, entry.size - 1));
    const range = chunkCipherRange(
      entry.size,
      this.page.chunkSize,
      clampedStart,
      clampedEnd,
    );
    if (!range) throw new Error("Invalid byte range.");

    const out = new Uint8Array(clampedEnd - clampedStart + 1);
    let outOffset = 0;
    for (let idx = range.firstChunk; idx <= range.lastChunk; idx += 1) {
      const plainChunk = await this.readChunk(entry, idx, signal);
      const chunkStart = idx * this.page.chunkSize;
      const sliceStart = Math.max(0, clampedStart - chunkStart);
      const sliceEnd = Math.min(
        plainChunk.byteLength,
        clampedEnd + 1 - chunkStart,
      );
      out.set(plainChunk.subarray(sliceStart, sliceEnd), outOffset);
      outOffset += sliceEnd - sliceStart;
    }
    return out;
  }

  /**
   * Streams every decrypted chunk of `ref` in order using bounded prefetch concurrency, never
   * accumulating the entire file in the parent window.
   */
  async streamAsset(
    ref: string,
    onChunk: (
      chunkIndex: number,
      totalChunks: number,
      bytes: Uint8Array<ArrayBuffer>,
    ) => void,
    signal?: AbortSignal,
  ): Promise<void> {
    const inline = this.getInline(ref);
    if (inline) {
      if (signal?.aborted) return;
      onChunk(0, 1, decodeBase64Bytes(inline.base64));
      return;
    }
    const entry = this.getEntry(ref);
    if (!entry) throw new Error("Unknown asset.");
    const totalChunks = chunkCount(entry.size, this.page.chunkSize);
    const inFlight = new Map<number, Promise<Uint8Array<ArrayBuffer>>>();
    let nextFetch = 0;

    const schedule = () => {
      while (
        nextFetch < totalChunks &&
        inFlight.size < STREAM_PREFETCH_CONCURRENCY
      ) {
        const idx = nextFetch;
        nextFetch += 1;
        inFlight.set(idx, this.readChunk(entry, idx, signal));
      }
    };

    schedule();
    for (let idx = 0; idx < totalChunks; idx += 1) {
      const promise = inFlight.get(idx);
      if (!promise) throw new Error("Chunk scheduler error.");
      const bytes = await promise;
      inFlight.delete(idx);
      if (signal?.aborted) return;
      onChunk(idx, totalChunks, bytes);
      schedule();
    }
  }

  /**
   * Decrypts and assembles a complete asset (chunked R2 or inline fallback) into a single buffer.
   */
  async readAll(
    ref: string,
    signal?: AbortSignal,
  ): Promise<Uint8Array<ArrayBuffer>> {
    const inline = this.getInline(ref);
    if (inline) return decodeBase64Bytes(inline.base64);
    const entry = this.getEntry(ref);
    if (!entry) throw new Error("Unknown asset.");
    if (entry.size === 0) return new Uint8Array(0);
    const out = new Uint8Array(new ArrayBuffer(entry.size));
    let offset = 0;
    await this.streamAsset(
      ref,
      (_idx, _total, bytes) => {
        out.set(bytes, offset);
        offset += bytes.byteLength;
      },
      signal,
    );
    return offset === out.byteLength ? out : out.slice(0, offset);
  }

  /** Decrypts a complete asset into a typed Blob ready for preview or download. */
  async readBlob(ref: string, signal?: AbortSignal): Promise<Blob> {
    const entry = this.getEntry(ref);
    if (!entry) throw new Error("Unknown asset.");
    const bytes = await this.readAll(ref, signal);
    return new Blob([bytes], { type: entry.mime });
  }
}

/**
 * Injected into the sandboxed iframe before author scripts so v2 chunked assets load lazily on
 * demand via `postMessage` without giving the iframe access to keys, tokens, or the network.
 */
export function assetBridgeScript(
  assets: Record<string, ShareAssetEntry>,
): string {
  const entries = Object.fromEntries(
    Object.entries(assets).map(([ref, entry]) => [
      ref,
      { mime: entry.mime, size: entry.size },
    ]),
  );
  const metaJson = JSON.stringify(entries).replace(/</g, "\\u003c");
  return `<style id="sikemux-share-media">@layer sikemux{[data-sikemux-loading]{opacity:.68;transition:opacity 180ms ease}video[data-sikemux-loading]{background:rgba(128,128,128,.12)}}</style><script>(function(){
var ASSETS=${metaJson};
if(!ASSETS||!Object.keys(ASSETS).length)return;
var nextId=1,streams=new Map(),ranges=new Map(),blobs=new Map(),blobInFlight=new Map(),videoLru=[],videoBytes=0;
var isCoarse=typeof matchMedia==="function"&&matchMedia("(pointer: coarse)").matches;
var VIDEO_BUDGET=isCoarse?64*1024*1024:256*1024*1024;
var MSE_MIN_BYTES=4*1024*1024;
var CHUNK_STEP=1024*1024;
var activeVideoLoads=0,videoQueue=[];
var MAX_VIDEO_LOADS=2;

function hasAsset(ref){return typeof ref==="string"&&Object.prototype.hasOwnProperty.call(ASSETS,ref);}
function normalizeRef(raw){
  if(typeof raw!=="string")return null;
  var clean=raw.trim();
  if(hasAsset(clean))return clean;
  var stripped=clean.replace(/^\\.\\//,"").split(/[?#]/)[0];
  return hasAsset(stripped)?stripped:null;
}

addEventListener("message",function(ev){
  var d=ev.data;
  if(!d||typeof d!=="object")return;
  if(d.type==="${ASSET_MSG.chunk}"){
    var s=streams.get(d.reqId);
    if(s&&d.bytes instanceof ArrayBuffer){s.chunks[d.chunkIndex]=new Uint8Array(d.bytes);}
  }else if(d.type==="${ASSET_MSG.done}"){
    var s2=streams.get(d.reqId);
    if(s2){streams.delete(d.reqId);s2.resolve(s2.chunks);}
  }else if(d.type==="${ASSET_MSG.rangeOk}"){
    var r=ranges.get(d.reqId);
    if(r){ranges.delete(d.reqId);r.resolve(new Uint8Array(d.bytes));}
  }else if(d.type==="${ASSET_MSG.error}"){
    var s3=streams.get(d.reqId);
    if(s3){streams.delete(d.reqId);s3.reject(new Error(d.message||"asset error"));}
    var r2=ranges.get(d.reqId);
    if(r2){ranges.delete(d.reqId);r2.reject(new Error(d.message||"asset error"));}
  }
});

function requestRange(ref,start,end){
  var reqId=nextId++;
  return new Promise(function(resolve,reject){
    ranges.set(reqId,{resolve:resolve,reject:reject});
    parent.postMessage({type:"${ASSET_MSG.range}",reqId:reqId,ref:ref,start:start,end:end},"*");
  });
}

function requestStreamChunks(ref){
  var reqId=nextId++;
  return new Promise(function(resolve,reject){
    streams.set(reqId,{chunks:[],resolve:resolve,reject:reject});
    parent.postMessage({type:"${ASSET_MSG.stream}",reqId:reqId,ref:ref},"*");
  });
}

function requestBlob(ref){
  var existing=blobs.get(ref);
  if(existing)return Promise.resolve(existing);
  var pending=blobInFlight.get(ref);
  if(pending)return pending;
  var p=requestStreamChunks(ref).then(function(chunks){
    var info=ASSETS[ref];
    var blob=new Blob(chunks,{type:info.mime||"application/octet-stream"});
    chunks.length=0;
    var url=URL.createObjectURL(blob);
    blobs.set(ref,url);
    blobInFlight.delete(ref);
    return url;
  },function(err){
    blobInFlight.delete(ref);
    throw err;
  });
  blobInFlight.set(ref,p);
  return p;
}

function hasMp4Box(bytes,fourcc){
  var a=fourcc.charCodeAt(0),b=fourcc.charCodeAt(1),c=fourcc.charCodeAt(2),d=fourcc.charCodeAt(3);
  for(var i=0;i+4<=bytes.length;i++){
    if(bytes[i]===a&&bytes[i+1]===b&&bytes[i+2]===c&&bytes[i+3]===d)return true;
  }
  return false;
}

function pickMseCodec(mime){
  var MS=window.MediaSource||window.ManagedMediaSource;
  if(!MS||typeof MS.isTypeSupported!=="function")return null;
  var candidates=mime==="video/webm"
    ?['video/webm; codecs="vp9, opus"','video/webm; codecs="vp8, vorbis"',"video/webm"]
    :['video/mp4; codecs="avc1.42E01E, mp4a.40.2"','video/mp4; codecs="avc1.640028, mp4a.40.2"',"video/mp4"];
  for(var i=0;i<candidates.length;i++){
    if(MS.isTypeSupported(candidates[i]))return {MS:MS,codec:candidates[i]};
  }
  return null;
}

function tryMseVideo(video,ref,info){
  if(info.size<=MSE_MIN_BYTES)return Promise.resolve(false);
  if(info.mime!=="video/mp4"&&info.mime!=="video/webm")return Promise.resolve(false);
  var picked=pickMseCodec(info.mime);
  if(!picked)return Promise.resolve(false);
  return requestRange(ref,0,Math.min(65535,info.size-1)).then(function(head){
    if(info.mime==="video/mp4"&&!hasMp4Box(head,"mvex"))return false;
    var MS=picked.MS;
    var ms=new MS();
    var isManaged=typeof window.ManagedMediaSource!=="undefined"&&MS===window.ManagedMediaSource;
    if(isManaged){video.disableRemotePlayback=true;video.srcObject=ms;}
    else{video.src=URL.createObjectURL(ms);}
    var offset=0,appending=false,closed=false,sb=null;
    function pump(){
      if(closed||appending||!sb||sb.updating||ms.readyState!=="open")return;
      if(offset>=info.size){
        try{ms.endOfStream();}catch(e){}
        closed=true;
        return;
      }
      var bufferedEnd=0;
      for(var i=0;i<sb.buffered.length;i++){
        if(sb.buffered.start(i)<=video.currentTime+1&&sb.buffered.end(i)>bufferedEnd){
          bufferedEnd=sb.buffered.end(i);
        }
      }
      if(offset>0&&bufferedEnd-video.currentTime>25)return;
      appending=true;
      var end=Math.min(offset+CHUNK_STEP-1,info.size-1);
      requestRange(ref,offset,end).then(function(chunk){
        if(closed||ms.readyState!=="open"){appending=false;return;}
        offset=end+1;
        try{sb.appendBuffer(chunk);}catch(e){closed=true;}
        appending=false;
      },function(){appending=false;closed=true;});
    }
    function trim(){
      if(closed||!sb||sb.updating||video.currentTime<35)return;
      try{
        if(sb.buffered.length>0&&sb.buffered.start(0)<video.currentTime-30){
          sb.remove(0,video.currentTime-30);
        }
      }catch(e){}
    }
    ms.addEventListener("sourceopen",function(){
      try{sb=ms.addSourceBuffer(picked.codec);}catch(e){closed=true;return;}
      sb.addEventListener("updateend",function(){trim();pump();});
      pump();
    },{once:true});
    video.addEventListener("timeupdate",pump);
    video.addEventListener("waiting",pump);
    video.removeAttribute("data-sikemux-loading");
    return true;
  }).catch(function(){return false;});
}

function evictVideosIfNeeded(keepRef){
  while(videoBytes>VIDEO_BUDGET&&videoLru.length>1){
    var idx=-1;
    for(var i=0;i<videoLru.length;i++){
      var item=videoLru[i];
      if(item.ref!==keepRef&&item.el.paused&&!item.visible){idx=i;break;}
    }
    if(idx===-1)break;
    var victim=videoLru.splice(idx,1)[0];
    videoBytes-=victim.size;
    var url=blobs.get(victim.ref);
    if(url){URL.revokeObjectURL(url);blobs.delete(victim.ref);}
    delete victim.el.dataset.sikemuxSrcBusy;
    victim.el.dataset.sikemuxResume=String(victim.el.currentTime||0);
    victim.el.removeAttribute("src");
    victim.el.setAttribute("data-sikemux-src",victim.ref);
    victim.el.load();
  }
}

function runVideoQueue(){
  while(activeVideoLoads<MAX_VIDEO_LOADS&&videoQueue.length>0){
    var job=videoQueue.shift();
    activeVideoLoads++;
    job().finally(function(){activeVideoLoads--;runVideoQueue();});
  }
}

function hydrateElement(el){
  var posterRef=el.getAttribute("data-sikemux-poster");
  if(posterRef&&hasAsset(posterRef)&&!el.dataset.sikemuxPosterBusy){
    el.dataset.sikemuxPosterBusy="1";
    requestBlob(posterRef).then(function(url){
      el.removeAttribute("data-sikemux-poster");
      el.setAttribute("poster",url);
    }).catch(function(){});
  }
  var srcRef=el.getAttribute("data-sikemux-src");
  if(!srcRef||!hasAsset(srcRef)||el.dataset.sikemuxSrcBusy)return;
  el.dataset.sikemuxSrcBusy="1";
  var tag=el.tagName;
  if(tag==="VIDEO"||tag==="AUDIO"){
    el.setAttribute("data-sikemux-loading","1");
    var info=ASSETS[srcRef];
    var run=function(){
      var mseCheck=tag==="VIDEO"?tryMseVideo(el,srcRef,info):Promise.resolve(false);
      return mseCheck.then(function(usedMse){
        if(usedMse){el.removeAttribute("data-sikemux-src");return;}
        return requestBlob(srcRef).then(function(url){
          el.removeAttribute("data-sikemux-src");
          el.removeAttribute("data-sikemux-loading");
          el.src=url;
          var resume=Number(el.dataset.sikemuxResume||0);
          if(resume>0){
            el.addEventListener("loadedmetadata",function(){try{el.currentTime=resume;}catch(e){}},{once:true});
            delete el.dataset.sikemuxResume;
          }
          if(tag==="VIDEO"){
            var existing=videoLru.find(function(it){return it.el===el;});
            if(!existing){videoLru.push({el:el,ref:srcRef,size:info.size,visible:true});videoBytes+=info.size;}
            evictVideosIfNeeded(srcRef);
          }
        });
      }).catch(function(){
        delete el.dataset.sikemuxSrcBusy;
        el.removeAttribute("data-sikemux-loading");
      });
    };
    videoQueue.push(run);
    runVideoQueue();
  }else if(tag==="SOURCE"){
    var parentMedia=el.parentElement;
    if(parentMedia)parentMedia.setAttribute("data-sikemux-loading","1");
    requestBlob(srcRef).then(function(url){
      el.removeAttribute("data-sikemux-src");
      el.setAttribute("src",url);
      if(parentMedia&&typeof parentMedia.load==="function"){
        parentMedia.removeAttribute("data-sikemux-loading");
        parentMedia.load();
      }
    }).catch(function(){
      delete el.dataset.sikemuxSrcBusy;
      if(parentMedia)parentMedia.removeAttribute("data-sikemux-loading");
    });
  }else{
    requestBlob(srcRef).then(function(url){
      el.removeAttribute("data-sikemux-src");
      el.setAttribute("src",url);
    }).catch(function(){delete el.dataset.sikemuxSrcBusy;});
  }
}

var io=typeof IntersectionObserver==="function"?new IntersectionObserver(function(entries){
  entries.forEach(function(entry){
    var el=entry.target;
    for(var i=0;i<videoLru.length;i++){if(videoLru[i].el===el)videoLru[i].visible=entry.isIntersecting;}
    if(entry.isIntersecting){
      hydrateElement(el);
      if(el.tagName!=="VIDEO")io.unobserve(el);
    }
  });
},{rootMargin:"350px"}):null;

function observeEl(el){
  if(!(el instanceof Element))return;
  if(el.hasAttribute("data-sikemux-src")||el.hasAttribute("data-sikemux-poster")){
    if(io)io.observe(el);else hydrateElement(el);
  }
}

function hydrateCssText(text,apply){
  var urlRe=/url\\(\\s*(['"]?)([^)'"\\s]+)\\1\\s*\\)/g;
  var refs=[],m;
  while((m=urlRe.exec(text))!==null){
    var ref=normalizeRef(m[2]);
    if(ref&&refs.indexOf(ref)===-1)refs.push(ref);
  }
  if(!refs.length)return;
  Promise.all(refs.map(function(ref){return requestBlob(ref).then(function(url){return [ref,url];});}))
    .then(function(pairs){
      var map=new Map(pairs);
      var next=text.replace(urlRe,function(whole,q,raw){
        var ref=normalizeRef(raw);
        var url=ref&&map.get(ref);
        return url?"url("+q+url+q+")":whole;
      });
      if(next!==text)apply(next);
    }).catch(function(){});
}

function scanTree(root){
  if(!root||!root.querySelectorAll)return;
  root.querySelectorAll("[data-sikemux-src],[data-sikemux-poster]").forEach(observeEl);
  root.querySelectorAll("style").forEach(function(st){
    if(st.id==="sikemux-share-media"||st.id==="sikemux-base")return;
    hydrateCssText(st.textContent||"",function(next){st.textContent=next;});
  });
  root.querySelectorAll("[style]").forEach(function(el){
    var s=el.getAttribute("style")||"";
    if(s.indexOf("url(")!==-1)hydrateCssText(s,function(next){el.setAttribute("style",next);});
  });
}

var origSetAttr=Element.prototype.setAttribute;
Element.prototype.setAttribute=function(name,value){
  var lower=String(name).toLowerCase();
  if((lower==="src"||lower==="poster")&&typeof value==="string"){
    var ref=normalizeRef(value);
    if(ref){
      origSetAttr.call(this,"data-sikemux-"+lower,ref);
      delete this.dataset[lower==="src"?"sikemuxSrcBusy":"sikemuxPosterBusy"];
      hydrateElement(this);
      return;
    }
  }
  return origSetAttr.call(this,name,value);
};

function wrapProp(proto,prop,attr){
  var desc=proto&&Object.getOwnPropertyDescriptor(proto,prop);
  if(!desc||!desc.set)return;
  Object.defineProperty(proto,prop,{
    configurable:true,
    enumerable:desc.enumerable,
    get:desc.get,
    set:function(v){
      var ref=normalizeRef(v);
      if(ref){this.setAttribute(attr,ref);return;}
      desc.set.call(this,v);
    }
  });
}
wrapProp(HTMLImageElement.prototype,"src","src");
wrapProp(HTMLMediaElement.prototype,"src","src");
wrapProp(HTMLSourceElement.prototype,"src","src");
wrapProp(HTMLVideoElement.prototype,"poster","poster");

var origFetch=window.fetch;
window.fetch=function(input,init){
  var raw=typeof input==="string"?input:input&&typeof input.url==="string"?input.url:"";
  var ref=normalizeRef(raw);
  if(ref){
    var info=ASSETS[ref];
    return requestStreamChunks(ref).then(function(chunks){
      var blob=new Blob(chunks,{type:info.mime||"application/octet-stream"});
      chunks.length=0;
      return new Response(blob,{status:200,headers:{"content-type":info.mime||"application/octet-stream"}});
    });
  }
  return origFetch.apply(window,arguments);
};

addEventListener("DOMContentLoaded",function(){
  scanTree(document);
  if(typeof MutationObserver==="function"&&document.documentElement){
    new MutationObserver(function(muts){
      muts.forEach(function(m){
        m.addedNodes.forEach(function(n){
          if(n instanceof Element){observeEl(n);scanTree(n);}
        });
      });
    }).observe(document.documentElement,{childList:true,subtree:true});
  }
},{once:true});
})();</script>`;
}
