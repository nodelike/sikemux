import type { ShareLink } from "./link";

/** Unseals what the host sealed for a share's viewers, and seals what they ask it. */
export interface ShareCipher {
    /** The text inside, or null when it was not sealed with this share's key. */
    open(sealed: string): Promise<string | null>;
    seal(text: string): Promise<string>;
    /** What shows the server this viewer holds the link, without giving it the key. */
    viewerProof(): Promise<string>;
}

export const NONCE_BYTES = 12;
export const CHUNK_PLAIN_BYTES = 1024 * 1024;
export const CHUNK_TAG_BYTES = 16;
const NONCE_PREFIX_BYTES = 4;

export interface ChunkCipherRange {
    firstChunk: number;
    lastChunk: number;
    cipherStart: number;
    cipherEnd: number;
}

export interface ChunkedAssetCipher {
    encryptChunk(chunkIndex: number, isFinal: boolean, plain: Uint8Array): Promise<Uint8Array<ArrayBuffer>>;
    decryptChunk(chunkIndex: number, isFinal: boolean, cipher: Uint8Array): Promise<Uint8Array<ArrayBuffer> | null>;
    decryptRange(
        plainSize: number,
        chunkSize: number,
        start: number,
        end: number,
        cipherSlice: Uint8Array,
    ): Promise<Uint8Array<ArrayBuffer> | null>;
}

export function chunkCount(plainSize: number, chunkSize = CHUNK_PLAIN_BYTES): number {
    return plainSize === 0 ? 1 : Math.ceil(plainSize / chunkSize);
}

export function chunkedCipherSize(plainSize: number, chunkSize = CHUNK_PLAIN_BYTES): number {
    return plainSize + chunkCount(plainSize, chunkSize) * CHUNK_TAG_BYTES;
}

export function chunkCipherRange(
    plainSize: number,
    chunkSize: number,
    start: number,
    end: number,
): ChunkCipherRange | null {
    if (plainSize <= 0 || chunkSize <= 0 || start < 0 || start > end || end >= plainSize) return null;
    const totalChunks = chunkCount(plainSize, chunkSize);
    const totalCipher = chunkedCipherSize(plainSize, chunkSize);
    const cipherChunkBytes = chunkSize + CHUNK_TAG_BYTES;
    const firstChunk = Math.floor(start / chunkSize);
    const lastChunk = Math.floor(end / chunkSize);
    const cipherStart = firstChunk * cipherChunkBytes;
    const cipherEnd =
        lastChunk + 1 === totalChunks ? totalCipher - 1 : (lastChunk + 1) * cipherChunkBytes - 1;
    return { firstChunk, lastChunk, cipherStart, cipherEnd };
}

export function assetChunkCipher(link: ShareLink, assetId: string): ChunkedAssetCipher {
    const encoder = new TextEncoder();
    const derivedPromise = (async () => {
        const baseKey = await crypto.subtle.importKey("raw", fromBase64Url(link.key), "HKDF", false, ["deriveBits"]);
        const bits = await crypto.subtle.deriveBits(
            {
                name: "HKDF",
                hash: "SHA-256",
                salt: encoder.encode(`sikemux-share-asset|v2|${link.id}`),
                info: encoder.encode(assetId),
            },
            baseKey,
            (32 + NONCE_PREFIX_BYTES) * 8,
        );
        const derived = new Uint8Array(bits);
        const key = await crypto.subtle.importKey("raw", derived.subarray(0, 32), "AES-GCM", false, [
            "encrypt",
            "decrypt",
        ]);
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
        encoder.encode(`sikemux-share-chunk|v2|${link.id}|${assetId}|${chunkIndex}|${isFinal ? 1 : 0}`);

    const decryptChunk = async (
        chunkIndex: number,
        isFinal: boolean,
        cipher: Uint8Array,
    ): Promise<Uint8Array<ArrayBuffer> | null> => {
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
                const plainChunk = await decryptChunk(
                    chunkIndex,
                    isFinal,
                    cipherSlice.subarray(cipherOffset, cipherOffset + chunkCipherLen),
                );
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

/** AES-256-GCM through the browser's own crypto, for the web app. */
export function webCipher(link: ShareLink): ShareCipher {
    const aad = new TextEncoder().encode(shareAad(link.id));
    const key = crypto.subtle.importKey("raw", fromBase64Url(link.key), "AES-GCM", false, ["encrypt", "decrypt"]);
    return {
        async open(sealed) {
            try {
                const bytes = fromBase64Url(sealed);
                const iv = bytes.subarray(0, NONCE_BYTES);
                const plain = await crypto.subtle.decrypt({ name: "AES-GCM", iv, additionalData: aad }, await key, bytes.subarray(NONCE_BYTES));
                return new TextDecoder().decode(plain);
            } catch {
                return null;
            }
        },
        async seal(text) {
            const iv = crypto.getRandomValues(new Uint8Array(NONCE_BYTES));
            const sealed = await crypto.subtle.encrypt({ name: "AES-GCM", iv, additionalData: aad }, await key, new TextEncoder().encode(text));
            const out = new Uint8Array(NONCE_BYTES + sealed.byteLength);
            out.set(iv);
            out.set(new Uint8Array(sealed), NONCE_BYTES);
            return toBase64Url(out);
        },
        async viewerProof() {
            const hmac = await crypto.subtle.importKey("raw", fromBase64Url(link.key), { name: "HMAC", hash: "SHA-256" }, false, ["sign"]);
            const proof = await crypto.subtle.sign("HMAC", hmac, new TextEncoder().encode(viewerProofText(link.id)));
            return toBase64Url(new Uint8Array(proof));
        },
    };
}
