import type { ShareLink } from "./link";

/** Unseals what the host sealed for a share's viewers, and seals what they ask it. */
export interface ShareCipher {
    /** The text inside, or null when it was not sealed with this share's key. */
    open(sealed: string): Promise<string | null>;
    seal(text: string): Promise<string>;
    /** What shows the server this viewer holds the link, without giving it the key. */
    viewerProof(): Promise<string>;
}

export const KEY_BYTES = 32;
export const ID_BYTES = 16;
export const NONCE_BYTES = 12;
export const CHUNK_PLAIN_BYTES = 1024 * 1024;
export const CHUNK_TAG_BYTES = 16;
const NONCE_PREFIX_BYTES = 4;

const textEncoder = new TextEncoder();
const textDecoder = new TextDecoder();

export interface ChunkCipherRange {
    firstChunk: number;
    lastChunk: number;
    cipherStart: number;
    cipherEnd: number;
}

export interface ChunkedAssetCipher {
    encryptChunk(chunkIndex: number, isFinal: boolean, plain: Uint8Array): Promise<Uint8Array<ArrayBuffer>>;
    decryptChunk(chunkIndex: number, isFinal: boolean, cipher: Uint8Array): Promise<Uint8Array<ArrayBuffer> | null>;
    decryptRange(plainSize: number, chunkSize: number, start: number, end: number, cipherSlice: Uint8Array): Promise<Uint8Array<ArrayBuffer> | null>;
}

export function chunkCount(plainSize: number, chunkSize = CHUNK_PLAIN_BYTES): number {
    return plainSize === 0 ? 1 : Math.ceil(plainSize / chunkSize);
}

export function chunkedCipherSize(plainSize: number, chunkSize = CHUNK_PLAIN_BYTES): number {
    return plainSize + chunkCount(plainSize, chunkSize) * CHUNK_TAG_BYTES;
}

export function chunkCipherRange(plainSize: number, chunkSize: number, start: number, end: number): ChunkCipherRange | null {
    if (plainSize <= 0 || chunkSize <= 0 || start < 0 || start > end || end >= plainSize) return null;
    const totalChunks = chunkCount(plainSize, chunkSize);
    const totalCipher = chunkedCipherSize(plainSize, chunkSize);
    const cipherChunkBytes = chunkSize + CHUNK_TAG_BYTES;
    const firstChunk = Math.floor(start / chunkSize);
    const lastChunk = Math.floor(end / chunkSize);
    const cipherStart = firstChunk * cipherChunkBytes;
    const cipherEnd = lastChunk + 1 === totalChunks ? totalCipher - 1 : (lastChunk + 1) * cipherChunkBytes - 1;
    return { firstChunk, lastChunk, cipherStart, cipherEnd };
}

export function assetChunkCipher(link: ShareLink, assetId: string): ChunkedAssetCipher {
    const derivedPromise = (async () => {
        const baseKey = await crypto.subtle.importKey("raw", fromBase64Url(link.key), "HKDF", false, ["deriveBits"]);
        const bits = await crypto.subtle.deriveBits(
            {
                name: "HKDF",
                hash: "SHA-256",
                salt: textEncoder.encode(`sikemux-share-asset|v2|${link.id}`),
                info: textEncoder.encode(assetId),
            },
            baseKey,
            (32 + NONCE_PREFIX_BYTES) * 8,
        );
        const derived = new Uint8Array(bits);
        const key = await crypto.subtle.importKey("raw", derived.subarray(0, 32), "AES-GCM", false, ["encrypt", "decrypt"]);
        const noncePrefix = derived.slice(32, 32 + NONCE_PREFIX_BYTES);
        return { key, noncePrefix };
    })();

    const makeNonce = (prefix: Uint8Array, chunkIndex: number): Uint8Array<ArrayBuffer> => {
        const nonce = new Uint8Array(NONCE_BYTES);
        nonce.set(prefix, 0);
        const view = new DataView(nonce.buffer, nonce.byteOffset, nonce.byteLength);
        view.setUint32(4, Math.floor(chunkIndex / 0x1_0000_0000), false);
        view.setUint32(8, chunkIndex >>> 0, false);
        return nonce;
    };

    const makeAad = (chunkIndex: number, isFinal: boolean): Uint8Array<ArrayBuffer> =>
        textEncoder.encode(`sikemux-share-chunk|v2|${link.id}|${assetId}|${chunkIndex}|${isFinal ? 1 : 0}`);

    const decryptChunk = async (chunkIndex: number, isFinal: boolean, cipher: Uint8Array): Promise<Uint8Array<ArrayBuffer> | null> => {
        if (cipher.byteLength < CHUNK_TAG_BYTES) return null;
        try {
            const { key, noncePrefix } = await derivedPromise;
            const cipherCopy = new Uint8Array(cipher);
            const plain = await crypto.subtle.decrypt(
                {
                    name: "AES-GCM",
                    iv: makeNonce(noncePrefix, chunkIndex),
                    additionalData: makeAad(chunkIndex, isFinal),
                },
                key,
                cipherCopy,
            );
            return new Uint8Array(plain);
        } catch {
            return null;
        }
    };

    return {
        async encryptChunk(chunkIndex, isFinal, plain) {
            const { key, noncePrefix } = await derivedPromise;
            const plainCopy = new Uint8Array(plain);
            const cipher = await crypto.subtle.encrypt(
                {
                    name: "AES-GCM",
                    iv: makeNonce(noncePrefix, chunkIndex),
                    additionalData: makeAad(chunkIndex, isFinal),
                },
                key,
                plainCopy,
            );
            return new Uint8Array(cipher);
        },
        decryptChunk,
        async decryptRange(plainSize, chunkSize, start, end, cipherSlice) {
            const range = chunkCipherRange(plainSize, chunkSize, start, end);
            if (!range) return null;
            if (cipherSlice.byteLength !== range.cipherEnd - range.cipherStart + 1) return null;
            const totalChunks = chunkCount(plainSize, chunkSize);
            const cipherChunkBytes = chunkSize + CHUNK_TAG_BYTES;
            const out = new Uint8Array(end - start + 1);
            let cipherOffset = 0;
            let outOffset = 0;
            for (let chunkIndex = range.firstChunk; chunkIndex <= range.lastChunk; chunkIndex += 1) {
                const isFinal = chunkIndex + 1 === totalChunks;
                const chunkCipherLen = isFinal ? cipherSlice.byteLength - cipherOffset : cipherChunkBytes;
                const plainChunk = await decryptChunk(chunkIndex, isFinal, cipherSlice.subarray(cipherOffset, cipherOffset + chunkCipherLen));
                if (!plainChunk) return null;
                cipherOffset += chunkCipherLen;
                const chunkPlainStart = chunkIndex * chunkSize;
                const sliceStart = Math.max(0, start - chunkPlainStart);
                const sliceEnd = Math.min(plainChunk.byteLength, end + 1 - chunkPlainStart);
                out.set(plainChunk.subarray(sliceStart, sliceEnd), outOffset);
                outOffset += sliceEnd - sliceStart;
            }
            return out;
        },
    };
}

/** What a share's proof is an HMAC of, keyed with the link's key; `server/protocol/vectors/share-viewer.json` pins it. */
export function viewerProofText(id: string): string {
    return `sikemux-share-viewer|v1|${id}`;
}

/** Binds every sealed text to its share, as the host does. */
export function shareAad(id: string): string {
    return `sikemux-share|v1|${id}`;
}

export function fromBase64Url(text: string): Uint8Array<ArrayBuffer> {
    const base64 = text.replace(/-/g, "+").replace(/_/g, "/");
    const binary = atob(base64 + "=".repeat((4 - (base64.length % 4)) % 4));
    const bytes = new Uint8Array(binary.length);
    for (let index = 0; index < binary.length; index += 1) bytes[index] = binary.charCodeAt(index);
    return bytes;
}

export function toBase64Url(bytes: Uint8Array): string {
    let binary = "";
    for (let index = 0; index < bytes.length; index += 0x8000) binary += String.fromCharCode(...bytes.subarray(index, index + 0x8000));
    return btoa(binary).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

export function toStandardBase64(bytes: Uint8Array): string {
    let binary = "";
    for (let index = 0; index < bytes.length; index += 0x8000) binary += String.fromCharCode(...bytes.subarray(index, index + 0x8000));
    return btoa(binary);
}

export function fromStandardBase64(text: string): Uint8Array<ArrayBuffer> {
    const binary = atob(text.replace(/\s+/g, ""));
    const bytes = new Uint8Array(binary.length);
    for (let index = 0; index < binary.length; index += 1) bytes[index] = binary.charCodeAt(index);
    return bytes;
}

export function randomBase64Url(byteLength: number): string {
    const bytes = crypto.getRandomValues(new Uint8Array(byteLength));
    return toBase64Url(bytes);
}

export async function sha256Hex(bytes: Uint8Array): Promise<string> {
    const copy = new Uint8Array(bytes);
    const digest = await crypto.subtle.digest("SHA-256", copy);
    return Array.from(new Uint8Array(digest), (byte) => byte.toString(16).padStart(2, "0")).join("");
}

export type WebCryptoKey = Awaited<ReturnType<typeof crypto.subtle.importKey>>;

/** Imports a 32-byte base64url `#key` for WebCrypto AES-256-GCM encryption and decryption. */
export async function importAesGcmKey(keyBase64Url: string): Promise<WebCryptoKey> {
    const raw = fromBase64Url(keyBase64Url);
    if (raw.byteLength !== KEY_BYTES) {
        throw new Error(`Expected a ${KEY_BYTES}-byte base64url key.`);
    }
    return crypto.subtle.importKey("raw", raw, "AES-GCM", false, ["encrypt", "decrypt"]);
}

/** Encrypts raw bytes with AES-256-GCM and a fresh 12-byte IV, prepending IV before ciphertext+tag. */
export async function sealBytesWithAad(
    key: WebCryptoKey,
    aad: string,
    plain: Uint8Array,
    iv: Uint8Array<ArrayBuffer> = crypto.getRandomValues(new Uint8Array(NONCE_BYTES)),
): Promise<Uint8Array<ArrayBuffer>> {
    if (iv.byteLength !== NONCE_BYTES) {
        throw new Error(`Expected a ${NONCE_BYTES}-byte IV.`);
    }
    const plainCopy = new Uint8Array(plain);
    const sealed = await crypto.subtle.encrypt(
        { name: "AES-GCM", iv, additionalData: textEncoder.encode(aad) },
        key,
        plainCopy,
    );
    const out = new Uint8Array(NONCE_BYTES + sealed.byteLength);
    out.set(iv);
    out.set(new Uint8Array(sealed), NONCE_BYTES);
    return out;
}

/** Decrypts `12B IV || ciphertext || 16B tag` under AES-256-GCM and AAD, returning null on any tamper or key mismatch. */
export async function openBytesWithAad(
    key: WebCryptoKey,
    aad: string,
    sealed: Uint8Array,
): Promise<Uint8Array<ArrayBuffer> | null> {
    if (sealed.byteLength < NONCE_BYTES + CHUNK_TAG_BYTES) return null;
    try {
        const iv = new Uint8Array(sealed.subarray(0, NONCE_BYTES));
        const body = new Uint8Array(sealed.subarray(NONCE_BYTES));
        const plain = await crypto.subtle.decrypt(
            { name: "AES-GCM", iv, additionalData: textEncoder.encode(aad) },
            key,
            body,
        );
        return new Uint8Array(plain);
    } catch {
        return null;
    }
}

/** Encrypts UTF-8 text into unpadded base64url `12B IV || ciphertext || 16B tag` bound to `aad`. */
export async function sealTextWithAad(
    key: WebCryptoKey,
    aad: string,
    text: string,
    iv?: Uint8Array<ArrayBuffer>,
): Promise<string> {
    const sealed = await sealBytesWithAad(key, aad, textEncoder.encode(text), iv);
    return toBase64Url(sealed);
}

/** Decrypts unpadded base64url `12B IV || ciphertext || 16B tag` bound to `aad`, or null on failure. */
export async function openTextWithAad(key: WebCryptoKey, aad: string, sealed: string): Promise<string | null> {
    try {
        const bytes = fromBase64Url(sealed);
        const plain = await openBytesWithAad(key, aad, bytes);
        return plain ? textDecoder.decode(plain) : null;
    } catch {
        return null;
    }
}

/** AES-256-GCM through the browser's own crypto, for the web app (`/s/` and `/p/`). */
export function webCipher(link: ShareLink): ShareCipher {
    const aad = shareAad(link.id);
    const keyPromise = importAesGcmKey(link.key);
    return {
        async open(sealed) {
            return openTextWithAad(await keyPromise, aad, sealed);
        },
        async seal(text) {
            return sealTextWithAad(await keyPromise, aad, text);
        },
        async viewerProof() {
            const hmac = await crypto.subtle.importKey("raw", fromBase64Url(link.key), { name: "HMAC", hash: "SHA-256" }, false, ["sign"]);
            const proof = await crypto.subtle.sign("HMAC", hmac, textEncoder.encode(viewerProofText(link.id)));
            return toBase64Url(new Uint8Array(proof));
        },
    };
}
