import {
    ID_BYTES,
    KEY_BYTES,
    importAesGcmKey,
    openBytesWithAad,
    openTextWithAad,
    randomBase64Url,
    sealBytesWithAad,
    sealTextWithAad,
    webCipher,
    type ShareCipher,
} from "./cipher.ts";

export type RequestCipherRole = "recipient" | "sender";

export interface SealedRequestPreview {
    title: string;
    senderLabel?: string;
}

export interface SealedRequestOpening {
    title: string;
    summary?: string;
    question?: string;
    senderLabel?: string;
    recipientLabel?: string;
}

export interface SealedRequestEntry {
    actorName?: string;
    text?: string;
    forwardedToLabel?: string;
    note?: string;
    fileUpdateLabel?: string;
}

export interface SealedRequestUploadMeta {
    filename: string;
    contentType: string;
    size: number;
    sha256: string;
}

export interface SealedRequestAgentStatus {
    actorName?: string;
    label?: string;
}

export interface RequestCipher {
    readonly rootRequestId: string;
    readonly key: string;
    /** Reuses the same `#key` to open an attached `/p/<pageId>` artifact. */
    pageCipher(pageId: string): ShareCipher;
    sealPreview(payload: SealedRequestPreview, iv?: Uint8Array<ArrayBuffer>): Promise<string>;
    openPreview(sealed: string): Promise<SealedRequestPreview | null>;
    sealOpening(payload: SealedRequestOpening, iv?: Uint8Array<ArrayBuffer>): Promise<string>;
    openOpening(sealed: string): Promise<SealedRequestOpening | null>;
    sealEntry(
        entryId: string,
        role: RequestCipherRole,
        payload: SealedRequestEntry,
        iv?: Uint8Array<ArrayBuffer>,
    ): Promise<string>;
    openEntry(entryId: string, role: RequestCipherRole, sealed: string): Promise<SealedRequestEntry | null>;
    sealUploadMeta(
        uploadId: string,
        role: RequestCipherRole,
        meta: SealedRequestUploadMeta,
        iv?: Uint8Array<ArrayBuffer>,
    ): Promise<string>;
    openUploadMeta(uploadId: string, role: RequestCipherRole, sealed: string): Promise<SealedRequestUploadMeta | null>;
    sealUploadBytes(
        uploadId: string,
        role: RequestCipherRole,
        plainBytes: Uint8Array,
        iv?: Uint8Array<ArrayBuffer>,
    ): Promise<Uint8Array<ArrayBuffer>>;
    openUploadBytes(uploadId: string, role: RequestCipherRole, cipherBytes: Uint8Array): Promise<Uint8Array<ArrayBuffer> | null>;
    sealAgentStatus(payload: SealedRequestAgentStatus, iv?: Uint8Array<ArrayBuffer>): Promise<string>;
    openAgentStatus(sealed: string): Promise<SealedRequestAgentStatus | null>;
}

const REQUEST_AAD_PREFIX = "sikemux-request|v1";

export function requestPreviewAad(rootRequestId: string): string {
    return `${REQUEST_AAD_PREFIX}|${rootRequestId}|preview`;
}

export function requestOpeningAad(rootRequestId: string): string {
    return `${REQUEST_AAD_PREFIX}|${rootRequestId}|opening`;
}

export function requestEntryAad(rootRequestId: string, entryId: string, role: RequestCipherRole): string {
    return `${REQUEST_AAD_PREFIX}|${rootRequestId}|entry|${entryId}|${role}`;
}

export function requestUploadMetaAad(rootRequestId: string, uploadId: string, role: RequestCipherRole): string {
    return `${REQUEST_AAD_PREFIX}|${rootRequestId}|upload-meta|${uploadId}|${role}`;
}

export function requestUploadBytesAad(rootRequestId: string, uploadId: string, role: RequestCipherRole): string {
    return `${REQUEST_AAD_PREFIX}|${rootRequestId}|upload|${uploadId}|${role}`;
}

export function requestStatusAad(rootRequestId: string): string {
    return `${REQUEST_AAD_PREFIX}|${rootRequestId}|status|sender`;
}

export function randomRequestId(): string {
    return randomBase64Url(ID_BYTES);
}

export function randomRequestKey(): string {
    return randomBase64Url(KEY_BYTES);
}

function parseJsonObject(raw: string | null): Record<string, unknown> | null {
    if (raw === null) return null;
    try {
        const parsed: unknown = JSON.parse(raw);
        if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return null;
        return parsed as Record<string, unknown>;
    } catch {
        return null;
    }
}

function optStr(obj: Record<string, unknown>, key: string): string | undefined {
    const val = obj[key];
    return typeof val === "string" && val.length > 0 ? val : undefined;
}

/**
 * End-to-end encryption cipher for `/r/<token>#<key>` approval threads and attachments.
 * Reuses the exact same WebCrypto AES-256-GCM primitives as `/p/<id>#<key>` with domain- and
 * role-bound AAD so ciphertexts cannot be swapped across threads, entries, uploads, or roles.
 */
export function requestCipher(rootRequestId: string, key: string): RequestCipher {
    const keyPromise = importAesGcmKey(key);

    return {
        rootRequestId,
        key,
        pageCipher(pageId) {
            return webCipher({ id: pageId, key });
        },
        async sealPreview(payload, iv) {
            return sealTextWithAad(await keyPromise, requestPreviewAad(rootRequestId), JSON.stringify(payload), iv);
        },
        async openPreview(sealed) {
            const obj = parseJsonObject(await openTextWithAad(await keyPromise, requestPreviewAad(rootRequestId), sealed));
            if (!obj || typeof obj.title !== "string") return null;
            const senderLabel = optStr(obj, "senderLabel");
            return { title: obj.title, ...(senderLabel ? { senderLabel } : {}) };
        },
        async sealOpening(payload, iv) {
            return sealTextWithAad(await keyPromise, requestOpeningAad(rootRequestId), JSON.stringify(payload), iv);
        },
        async openOpening(sealed) {
            const obj = parseJsonObject(await openTextWithAad(await keyPromise, requestOpeningAad(rootRequestId), sealed));
            if (!obj || typeof obj.title !== "string") return null;
            const summary = optStr(obj, "summary");
            const question = optStr(obj, "question");
            const senderLabel = optStr(obj, "senderLabel");
            const recipientLabel = optStr(obj, "recipientLabel");
            return {
                title: obj.title,
                ...(summary ? { summary } : {}),
                ...(question ? { question } : {}),
                ...(senderLabel ? { senderLabel } : {}),
                ...(recipientLabel ? { recipientLabel } : {}),
            };
        },
        async sealEntry(entryId, role, payload, iv) {
            return sealTextWithAad(await keyPromise, requestEntryAad(rootRequestId, entryId, role), JSON.stringify(payload), iv);
        },
        async openEntry(entryId, role, sealed) {
            const obj = parseJsonObject(await openTextWithAad(await keyPromise, requestEntryAad(rootRequestId, entryId, role), sealed));
            if (!obj) return null;
            const actorName = optStr(obj, "actorName");
            const text = optStr(obj, "text");
            const forwardedToLabel = optStr(obj, "forwardedToLabel");
            const note = optStr(obj, "note");
            const fileUpdateLabel = optStr(obj, "fileUpdateLabel");
            return {
                ...(actorName ? { actorName } : {}),
                ...(text ? { text } : {}),
                ...(forwardedToLabel ? { forwardedToLabel } : {}),
                ...(note ? { note } : {}),
                ...(fileUpdateLabel ? { fileUpdateLabel } : {}),
            };
        },
        async sealUploadMeta(uploadId, role, meta, iv) {
            return sealTextWithAad(await keyPromise, requestUploadMetaAad(rootRequestId, uploadId, role), JSON.stringify(meta), iv);
        },
        async openUploadMeta(uploadId, role, sealed) {
            const obj = parseJsonObject(await openTextWithAad(await keyPromise, requestUploadMetaAad(rootRequestId, uploadId, role), sealed));
            if (
                !obj ||
                typeof obj.filename !== "string" ||
                typeof obj.contentType !== "string" ||
                typeof obj.size !== "number" ||
                !Number.isFinite(obj.size) ||
                obj.size < 0 ||
                typeof obj.sha256 !== "string"
            ) {
                return null;
            }
            return {
                filename: obj.filename,
                contentType: obj.contentType,
                size: obj.size,
                sha256: obj.sha256,
            };
        },
        async sealUploadBytes(uploadId, role, plainBytes, iv) {
            return sealBytesWithAad(await keyPromise, requestUploadBytesAad(rootRequestId, uploadId, role), plainBytes, iv);
        },
        async openUploadBytes(uploadId, role, cipherBytes) {
            return openBytesWithAad(await keyPromise, requestUploadBytesAad(rootRequestId, uploadId, role), cipherBytes);
        },
        async sealAgentStatus(payload, iv) {
            return sealTextWithAad(await keyPromise, requestStatusAad(rootRequestId), JSON.stringify(payload), iv);
        },
        async openAgentStatus(sealed) {
            const obj = parseJsonObject(await openTextWithAad(await keyPromise, requestStatusAad(rootRequestId), sealed));
            if (!obj) return null;
            const actorName = optStr(obj, "actorName");
            const label = optStr(obj, "label");
            return {
                ...(actorName ? { actorName } : {}),
                ...(label ? { label } : {}),
            };
        },
    };
}
