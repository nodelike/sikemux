import type {
  ApiError,
  ErrorCode,
  ExternalRequestAction,
  ExternalRequestAgentState,
  ExternalRequestAuthorRole,
  ExternalRequestEntryAction,
  ExternalRequestForward,
  ExternalRequestForwardResult,
  ExternalRequestPolicy,
  ExternalRequestRespond,
  ExternalRequestRespondResult,
  ExternalRequestResponseAction,
  ExternalRequestStatus,
  ExternalRequestUploadInfo,
  ExternalRequestUploadInput,
  ExternalRequestView,
  ExternalRequestViewer,
  LockoutReason,
} from "@sikemux/protocol";

import {
  sha256Hex,
  toStandardBase64,
  webCipher,
  type ShareCipher,
} from "../../../../shared/share/cipher.ts";
import {
  attachRequestKey,
  parseRequestLink,
  parseRequestToken,
  type RequestLink,
} from "../../../../shared/share/link.ts";
import {
  randomRequestId,
  requestCipher,
  type RequestCipher,
  type SealedRequestEntry,
} from "../../../../shared/share/requestCipher.ts";

export {
  attachRequestKey,
  parseRequestLink,
  parseRequestToken,
  randomRequestId,
  requestCipher,
  type RequestCipher,
  type RequestLink,
};

export const MAX_REQUEST_PLAINTEXT_DOWNLOAD_BYTES = 10 * 1024 * 1024;
export const MAX_REQUEST_DOWNLOAD_BYTES =
  MAX_REQUEST_PLAINTEXT_DOWNLOAD_BYTES + 28;

export interface RequestFetchOptions {
  passcode?: string;
  bearerToken?: string;
  signal?: AbortSignal;
  fetchImpl?: typeof fetch;
  /** Optional upper bound on downloaded bytes (defaults to 10 MiB plaintext / 10 MiB + 28 B encrypted). */
  maxBytes?: number;
}

export class ExternalRequestClientError extends Error {
  readonly status: number;
  readonly code: ErrorCode | "network_error";
  readonly requestId: string | undefined;
  readonly retryAfterSeconds: number | undefined;
  readonly lockedUntil: string | undefined;
  readonly lockoutReason: LockoutReason | undefined;

  constructor(params: {
    status: number;
    code: ErrorCode | "network_error";
    message: string;
    requestId?: string | undefined;
    retryAfterSeconds?: number | undefined;
    lockedUntil?: string | undefined;
    lockoutReason?: LockoutReason | undefined;
  }) {
    super(params.message);
    this.name = "ExternalRequestClientError";
    this.status = params.status;
    this.code = params.code;
    this.requestId = params.requestId;
    this.retryAfterSeconds = params.retryAfterSeconds;
    this.lockedUntil = params.lockedUntil;
    this.lockoutReason = params.lockoutReason;
  }
}

export interface DecryptedExternalRequestUpload {
  id: string;
  responseId?: string;
  authorRole: ExternalRequestAuthorRole;
  filename: string;
  contentType: string;
  size: number;
  sha256: string;
  /** Wire ciphertext SHA-256 when `encrypted` is true. */
  cipherSha256?: string;
  encrypted: boolean;
  uploadedAt: string;
  decryptionError?: boolean;
}

export interface DecryptedExternalRequestEntry {
  id: string;
  requestId?: string;
  action: ExternalRequestEntryAction;
  authorRole: ExternalRequestAuthorRole;
  isAgent: boolean;
  actorName?: string;
  text?: string;
  forwardedToLabel?: string;
  note?: string;
  fileUpdateLabel?: string;
  pageId?: string;
  pageRevision?: string;
  uploads: DecryptedExternalRequestUpload[];
  respondedAt: string;
  decryptionError?: boolean;
}

export interface DecryptedExternalRequestDelegationHop {
  requestId: string;
  responseId?: string;
  fromLabel?: string;
  toLabel: string;
  note?: string;
  forwardedAt: string;
  decryptionError?: boolean;
}

export interface DecryptedExternalRequestAgentStatus {
  state: ExternalRequestAgentState;
  actorName?: string;
  label?: string;
  updatedAt: string;
  decryptionError?: boolean;
}

export interface DecryptedExternalRequestView {
  id: string;
  rootRequestId: string;
  e2ee: boolean;
  locked: boolean;
  status: ExternalRequestStatus;
  title: string;
  summary?: string;
  question?: string;
  senderLabel?: string;
  recipientLabel?: string;
  passcodeRequired: boolean;
  lockedUntil?: string;
  retryAfterSeconds?: number;
  expiresAt: string;
  createdAt?: string;
  pageId?: string;
  pageRevision?: string;
  pageUpdatedAt?: string;
  agentStatus?: DecryptedExternalRequestAgentStatus;
  allowedActions?: ExternalRequestAction[];
  responsePolicy?: ExternalRequestPolicy;
  canRespond?: boolean;
  canForward?: boolean;
  maxUploadBytes?: number;
  maxUploads?: number;
  remainingUploads?: number;
  forwardDepth?: number;
  maxForwardDepth?: number;
  delegationChain?: DecryptedExternalRequestDelegationHop[];
  responses?: DecryptedExternalRequestEntry[];
  uploads?: DecryptedExternalRequestUpload[];
  viewer?: ExternalRequestViewer;
  decryptionError?: boolean;
}

export interface LocalRequestAttachment {
  filename: string;
  contentType: string;
  bytes: Uint8Array;
}

export interface SubmitRequestResponseInput {
  action: ExternalRequestResponseAction;
  actorName?: string;
  text?: string;
  files?: readonly LocalRequestAttachment[];
  passcode?: string;
  e2ee: boolean;
  signal?: AbortSignal;
  fetchImpl?: typeof fetch;
}

export interface ForwardRequestLinkInput {
  recipientLabel: string;
  actorName?: string;
  note?: string;
  passcode?: string;
  newPasscode?: string;
  e2ee: boolean;
  signal?: AbortSignal;
  fetchImpl?: typeof fetch;
}

export interface ForwardedRequestLinkResult extends ExternalRequestForwardResult {
  /** Forwarded link with the `#key` fragment attached locally (never sent to server). */
  shareUrl: string;
}

function normalizeOrigin(apiOrigin: string): string {
  return apiOrigin.replace(/\/+$/, "");
}

async function parseErrorResponse(
  res: Response,
): Promise<ExternalRequestClientError> {
  const retryHeader = res.headers.get("retry-after");
  const headerSeconds =
    retryHeader && /^\d+$/.test(retryHeader.trim())
      ? Number.parseInt(retryHeader.trim(), 10)
      : undefined;

  let parsed: ApiError | null = null;
  try {
    const raw: unknown = await res.json();
    if (raw && typeof raw === "object" && "error" in raw) {
      parsed = raw as ApiError;
    }
  } catch {
    /* non-JSON body */
  }

  const err = parsed?.error;
  const retryAfterSeconds = err?.retryAfterSeconds ?? headerSeconds;
  const lockedUntil =
    err?.lockedUntil ??
    (retryAfterSeconds !== undefined
      ? new Date(Date.now() + retryAfterSeconds * 1000).toISOString()
      : undefined);

  return new ExternalRequestClientError({
    status: res.status,
    code: err?.code ?? "internal",
    message: err?.message ?? `Request failed with HTTP ${res.status}.`,
    requestId: err?.requestId,
    retryAfterSeconds,
    lockedUntil,
    lockoutReason: err?.lockoutReason,
  });
}

function requestHeaders(
  options: {
    passcode?: string | undefined;
    bearerToken?: string | undefined;
    json?: boolean | undefined;
  } = {},
): Record<string, string> {
  const headers: Record<string, string> = {};
  if (options.json) headers["content-type"] = "application/json";
  if (options.passcode) headers["x-request-passcode"] = options.passcode;
  if (options.bearerToken)
    headers.authorization = `Bearer ${options.bearerToken}`;
  return headers;
}

async function decryptUploadInfo(
  upload: ExternalRequestUploadInfo,
  cipher: RequestCipher | null,
): Promise<DecryptedExternalRequestUpload> {
  const authorRole: ExternalRequestAuthorRole =
    upload.authorRole ?? "recipient";
  const encrypted = upload.encrypted === true;
  if (!encrypted || !upload.metaSealed) {
    return {
      id: upload.id,
      ...(upload.responseId !== undefined
        ? { responseId: upload.responseId }
        : {}),
      authorRole,
      filename: upload.filename,
      contentType: upload.contentType,
      size: upload.size,
      sha256: upload.sha256,
      encrypted,
      uploadedAt: upload.uploadedAt,
    };
  }
  const opened = cipher
    ? await cipher.openUploadMeta(upload.id, authorRole, upload.metaSealed)
    : null;
  if (!opened) {
    return {
      id: upload.id,
      ...(upload.responseId !== undefined
        ? { responseId: upload.responseId }
        : {}),
      authorRole,
      filename: upload.filename,
      contentType: upload.contentType,
      size: upload.size,
      sha256: upload.sha256,
      encrypted: true,
      uploadedAt: upload.uploadedAt,
      decryptionError: true,
    };
  }
  return {
    id: upload.id,
    ...(upload.responseId !== undefined
      ? { responseId: upload.responseId }
      : {}),
    authorRole,
    filename: opened.filename,
    contentType: opened.contentType,
    size: opened.size,
    sha256: opened.sha256,
    cipherSha256: upload.sha256,
    encrypted: true,
    uploadedAt: upload.uploadedAt,
  };
}

/** Decrypts a raw `ExternalRequestView` payload locally using the `#key` fragment (never sent to server). */
export async function decryptExternalRequestView(
  view: ExternalRequestView,
  key: string | null,
): Promise<DecryptedExternalRequestView> {
  const rootRequestId = view.rootRequestId ?? view.id;
  const e2ee = view.e2ee === true;
  const cipher = key ? requestCipher(rootRequestId, key) : null;

  if (view.locked) {
    let title = view.title;
    let senderLabel = view.senderLabel;
    let decryptionError = false;
    if (view.previewSealed) {
      const opened = cipher
        ? await cipher.openPreview(view.previewSealed)
        : null;
      if (opened) {
        title = opened.title;
        senderLabel = opened.senderLabel ?? senderLabel;
      } else if (e2ee) {
        decryptionError = true;
      }
    } else if (e2ee && !title) {
      decryptionError = !cipher;
    }
    return {
      id: view.id,
      rootRequestId,
      e2ee,
      locked: true,
      status: view.status,
      title,
      ...(senderLabel !== undefined ? { senderLabel } : {}),
      passcodeRequired: view.passcodeRequired,
      ...(view.lockedUntil !== undefined
        ? { lockedUntil: view.lockedUntil }
        : {}),
      ...(view.retryAfterSeconds !== undefined
        ? { retryAfterSeconds: view.retryAfterSeconds }
        : {}),
      expiresAt: view.expiresAt,
      ...(view.createdAt !== undefined ? { createdAt: view.createdAt } : {}),
      ...(view.viewer !== undefined ? { viewer: view.viewer } : {}),
      ...(decryptionError ? { decryptionError: true } : {}),
    };
  }

  let title = view.title;
  let summary = view.summary;
  let question = view.question;
  let senderLabel = view.senderLabel;
  let recipientLabel = view.recipientLabel;
  let decryptionError = false;

  if (e2ee) {
    const opened =
      cipher && view.payloadSealed
        ? await cipher.openOpening(view.payloadSealed)
        : null;
    if (opened) {
      title = opened.title;
      summary = opened.summary;
      question = opened.question;
      senderLabel = opened.senderLabel;
      recipientLabel = opened.recipientLabel;
    } else {
      decryptionError = true;
    }
  } else if (cipher && view.payloadSealed) {
    const opened = await cipher.openOpening(view.payloadSealed);
    if (opened) {
      title = opened.title;
      summary = opened.summary ?? summary;
      question = opened.question ?? question;
      senderLabel = opened.senderLabel ?? senderLabel;
      recipientLabel = opened.recipientLabel ?? recipientLabel;
    }
  }

  const decryptedUploads = await Promise.all(
    (view.uploads ?? []).map((u) => decryptUploadInfo(u, cipher)),
  );
  const uploadById = new Map(decryptedUploads.map((u) => [u.id, u]));

  const decryptedResponses: DecryptedExternalRequestEntry[] = await Promise.all(
    (view.responses ?? []).map(async (entry) => {
      const authorRole: ExternalRequestAuthorRole =
        entry.authorRole ?? "recipient";
      const attachedRaw = entry.uploads ?? (entry.upload ? [entry.upload] : []);
      const attached = await Promise.all(
        attachedRaw.map(async (u) => {
          const cached = uploadById.get(u.id);
          return cached ?? decryptUploadInfo(u, cipher);
        }),
      );

      let actorName = entry.actorName;
      let text = entry.comment;
      let forwardedToLabel = entry.forwardedToLabel;
      let note: string | undefined;
      let fileUpdateLabel: string | undefined;
      let entryDecryptErr = false;

      if (entry.payloadSealed) {
        const opened = cipher
          ? await cipher.openEntry(entry.id, authorRole, entry.payloadSealed)
          : null;
        if (opened) {
          actorName = opened.actorName ?? actorName;
          text = opened.text ?? opened.note ?? text;
          forwardedToLabel = opened.forwardedToLabel ?? forwardedToLabel;
          note = opened.note;
          fileUpdateLabel = opened.fileUpdateLabel;
        } else {
          entryDecryptErr = true;
        }
      }

      return {
        id: entry.id,
        ...(entry.requestId !== undefined
          ? { requestId: entry.requestId }
          : {}),
        action: entry.action,
        authorRole,
        isAgent: entry.isAgent === true,
        ...(actorName !== undefined ? { actorName } : {}),
        ...(text !== undefined ? { text } : {}),
        ...(forwardedToLabel !== undefined ? { forwardedToLabel } : {}),
        ...(note !== undefined ? { note } : {}),
        ...(fileUpdateLabel !== undefined ? { fileUpdateLabel } : {}),
        ...(entry.pageId !== undefined ? { pageId: entry.pageId } : {}),
        ...(entry.pageRevision !== undefined
          ? { pageRevision: entry.pageRevision }
          : {}),
        uploads: attached,
        respondedAt: entry.respondedAt,
        ...(entryDecryptErr ? { decryptionError: true } : {}),
      };
    }),
  );

  const decryptedChain: DecryptedExternalRequestDelegationHop[] =
    await Promise.all(
      (view.delegationChain ?? []).map(async (hop) => {
        let fromLabel = hop.fromLabel;
        let toLabel = hop.toLabel;
        let note = hop.note;
        let hopDecryptErr = false;
        if (hop.payloadSealed && hop.responseId) {
          const opened = cipher
            ? await cipher.openEntry(
                hop.responseId,
                "recipient",
                hop.payloadSealed,
              )
            : null;
          if (opened) {
            fromLabel = opened.actorName ?? fromLabel;
            toLabel = opened.forwardedToLabel ?? toLabel;
            note = opened.note ?? opened.text ?? note;
          } else {
            hopDecryptErr = true;
          }
        }
        return {
          requestId: hop.requestId,
          ...(hop.responseId !== undefined
            ? { responseId: hop.responseId }
            : {}),
          ...(fromLabel !== undefined ? { fromLabel } : {}),
          toLabel,
          ...(note !== undefined ? { note } : {}),
          forwardedAt: hop.forwardedAt,
          ...(hopDecryptErr ? { decryptionError: true } : {}),
        };
      }),
    );

  let agentStatus: DecryptedExternalRequestAgentStatus | undefined;
  if (view.agentStatus) {
    let label = view.agentStatus.label;
    let actorName: string | undefined;
    let statusDecryptErr = false;
    if (view.agentStatus.payloadSealed) {
      const opened = cipher
        ? await cipher.openAgentStatus(view.agentStatus.payloadSealed)
        : null;
      if (opened) {
        actorName = opened.actorName;
        label = opened.label ?? label;
      } else {
        statusDecryptErr = true;
      }
    }
    agentStatus = {
      state: view.agentStatus.state,
      ...(actorName !== undefined ? { actorName } : {}),
      ...(label !== undefined ? { label } : {}),
      updatedAt: view.agentStatus.updatedAt,
      ...(statusDecryptErr ? { decryptionError: true } : {}),
    };
  }

  return {
    id: view.id,
    rootRequestId,
    e2ee,
    locked: false,
    status: view.status,
    title,
    ...(summary !== undefined ? { summary } : {}),
    ...(question !== undefined ? { question } : {}),
    ...(senderLabel !== undefined ? { senderLabel } : {}),
    ...(recipientLabel !== undefined ? { recipientLabel } : {}),
    passcodeRequired: view.passcodeRequired,
    expiresAt: view.expiresAt,
    ...(view.createdAt !== undefined ? { createdAt: view.createdAt } : {}),
    ...(view.pageId !== undefined ? { pageId: view.pageId } : {}),
    ...(view.pageRevision !== undefined
      ? { pageRevision: view.pageRevision }
      : {}),
    ...(view.pageUpdatedAt !== undefined
      ? { pageUpdatedAt: view.pageUpdatedAt }
      : {}),
    ...(agentStatus !== undefined ? { agentStatus } : {}),
    ...(view.allowedActions !== undefined
      ? { allowedActions: view.allowedActions }
      : {}),
    ...(view.responsePolicy !== undefined
      ? { responsePolicy: view.responsePolicy }
      : {}),
    ...(view.canRespond !== undefined ? { canRespond: view.canRespond } : {}),
    ...(view.canForward !== undefined ? { canForward: view.canForward } : {}),
    ...(view.maxUploadBytes !== undefined
      ? { maxUploadBytes: view.maxUploadBytes }
      : {}),
    ...(view.maxUploads !== undefined ? { maxUploads: view.maxUploads } : {}),
    ...(view.remainingUploads !== undefined
      ? { remainingUploads: view.remainingUploads }
      : {}),
    ...(view.forwardDepth !== undefined
      ? { forwardDepth: view.forwardDepth }
      : {}),
    ...(view.maxForwardDepth !== undefined
      ? { maxForwardDepth: view.maxForwardDepth }
      : {}),
    delegationChain: decryptedChain,
    responses: decryptedResponses,
    uploads: decryptedUploads,
    ...(view.viewer !== undefined ? { viewer: view.viewer } : {}),
    ...(decryptionError ? { decryptionError: true } : {}),
  };
}

/** Fetches `GET /v1/requests/:token` and decrypts all `#key`-sealed thread content locally. */
export async function fetchExternalRequest(
  apiOrigin: string,
  link: { token: string; key: string | null },
  options: RequestFetchOptions = {},
): Promise<DecryptedExternalRequestView> {
  const fetcher = options.fetchImpl ?? fetch;
  const res = await fetcher(
    `${normalizeOrigin(apiOrigin)}/v1/requests/${encodeURIComponent(link.token)}`,
    {
      method: "GET",
      headers: requestHeaders({
        passcode: options.passcode,
        bearerToken: options.bearerToken,
      }),
      ...(options.signal !== undefined ? { signal: options.signal } : {}),
    },
  );
  if (!res.ok) throw await parseErrorResponse(res);
  const raw = (await res.json()) as ExternalRequestView;
  return decryptExternalRequestView(raw, link.key);
}

/**
 * Encrypts a recipient response (`approve`, `request_changes`, `reply`, or `upload`) and any
 * attached files locally with `#key`, then submits them atomically to `POST /v1/requests/:token/respond`.
 */
export async function submitExternalRequestResponse(
  apiOrigin: string,
  link: { token: string; key: string | null },
  rootRequestId: string,
  input: SubmitRequestResponseInput,
): Promise<ExternalRequestRespondResult> {
  const fetcher = input.fetchImpl ?? fetch;
  const files = input.files ?? [];
  const responseId = randomRequestId();

  let body: ExternalRequestRespond;
  if (input.e2ee) {
    if (!link.key) {
      throw new ExternalRequestClientError({
        status: 400,
        code: "bad_request",
        message: "Missing #key fragment required to encrypt this response.",
      });
    }
    const cipher = requestCipher(rootRequestId, link.key);
    const entryPayload: SealedRequestEntry = {};
    const actor = input.actorName?.trim();
    const text = input.text?.trim();
    if (actor) entryPayload.actorName = actor;
    if (text) entryPayload.text = text;

    const payloadSealed =
      actor || text
        ? await cipher.sealEntry(responseId, "recipient", entryPayload)
        : undefined;

    const uploads: ExternalRequestUploadInput[] = await Promise.all(
      files.map(async (file) => {
        const uploadId = randomRequestId();
        const plainSha = await sha256Hex(file.bytes);
        const [metaSealed, cipherBytes] = await Promise.all([
          cipher.sealUploadMeta(uploadId, "recipient", {
            filename: file.filename,
            contentType: file.contentType || "application/octet-stream",
            size: file.bytes.byteLength,
            sha256: plainSha,
          }),
          cipher.sealUploadBytes(uploadId, "recipient", file.bytes),
        ]);
        const cipherSha = await sha256Hex(cipherBytes);
        return {
          id: uploadId,
          encrypted: true,
          metaSealed,
          size: cipherBytes.byteLength,
          sha256: cipherSha,
          contentBase64: toStandardBase64(cipherBytes),
        };
      }),
    );

    body = {
      id: responseId,
      action: input.action,
      ...(payloadSealed ? { payloadSealed } : {}),
      ...(uploads.length > 0 ? { uploads } : {}),
    };
  } else {
    const uploads: ExternalRequestUploadInput[] = await Promise.all(
      files.map(async (file) => ({
        id: randomRequestId(),
        filename: file.filename,
        contentType: file.contentType || "application/octet-stream",
        size: file.bytes.byteLength,
        sha256: await sha256Hex(file.bytes),
        contentBase64: toStandardBase64(file.bytes),
      })),
    );
    body = {
      id: responseId,
      action: input.action,
      ...(input.actorName?.trim() ? { actorName: input.actorName.trim() } : {}),
      ...(input.text?.trim() ? { comment: input.text.trim() } : {}),
      ...(uploads.length > 0 ? { uploads } : {}),
    };
  }

  const res = await fetcher(
    `${normalizeOrigin(apiOrigin)}/v1/requests/${encodeURIComponent(link.token)}/respond`,
    {
      method: "POST",
      headers: requestHeaders({ passcode: input.passcode, json: true }),
      body: JSON.stringify(body),
      ...(input.signal !== undefined ? { signal: input.signal } : {}),
    },
  );
  if (!res.ok) throw await parseErrorResponse(res);
  return (await res.json()) as ExternalRequestRespondResult;
}

/**
 * Forwards an external request link to a new recipient, sealing the forward metadata under `#key`
 * and reattaching the `#key` fragment client-side onto the returned child URL.
 */
export async function forwardExternalRequestLink(
  apiOrigin: string,
  link: { token: string; key: string | null },
  rootRequestId: string,
  input: ForwardRequestLinkInput,
): Promise<ForwardedRequestLinkResult> {
  const fetcher = input.fetchImpl ?? fetch;
  const responseId = randomRequestId();

  let body: ExternalRequestForward;
  if (input.e2ee) {
    if (!link.key) {
      throw new ExternalRequestClientError({
        status: 400,
        code: "bad_request",
        message: "Missing #key fragment required to forward this link.",
      });
    }
    const cipher = requestCipher(rootRequestId, link.key);
    const recipientLabel = input.recipientLabel.trim();
    const actorName = input.actorName?.trim();
    const note = input.note?.trim();
    const payloadSealed = await cipher.sealEntry(responseId, "recipient", {
      forwardedToLabel: recipientLabel,
      ...(actorName ? { actorName } : {}),
      ...(note ? { note } : {}),
    });
    body = {
      responseId,
      payloadSealed,
      ...(input.newPasscode !== undefined
        ? { newPasscode: input.newPasscode }
        : {}),
    };
  } else {
    body = {
      responseId,
      recipientLabel: input.recipientLabel.trim(),
      ...(input.actorName?.trim() ? { actorName: input.actorName.trim() } : {}),
      ...(input.note?.trim() ? { note: input.note.trim() } : {}),
      ...(input.newPasscode !== undefined
        ? { newPasscode: input.newPasscode }
        : {}),
    };
  }

  const res = await fetcher(
    `${normalizeOrigin(apiOrigin)}/v1/requests/${encodeURIComponent(link.token)}/forward`,
    {
      method: "POST",
      headers: requestHeaders({ passcode: input.passcode, json: true }),
      body: JSON.stringify(body),
      ...(input.signal !== undefined ? { signal: input.signal } : {}),
    },
  );
  if (!res.ok) throw await parseErrorResponse(res);
  const result = (await res.json()) as ExternalRequestForwardResult;
  const shareUrl = link.key
    ? attachRequestKey(result.url, link.key)
    : result.url;
  return { ...result, shareUrl };
}

async function readBoundedResponseBytes(
  res: Response,
  maxBytes: number,
): Promise<Uint8Array<ArrayBuffer>> {
  const lengthHeader = res.headers.get("content-length");
  if (lengthHeader !== null && /^\d+$/.test(lengthHeader.trim())) {
    const declared = Number.parseInt(lengthHeader.trim(), 10);
    if (declared > maxBytes) {
      await res.body?.cancel().catch(() => {});
      throw new ExternalRequestClientError({
        status: 413,
        code: "payload_too_large",
        message: `Attachment exceeds maximum download size of ${maxBytes} bytes.`,
      });
    }
  }

  if (!res.body) {
    const buf = await res.arrayBuffer();
    if (buf.byteLength > maxBytes) {
      throw new ExternalRequestClientError({
        status: 413,
        code: "payload_too_large",
        message: `Attachment exceeds maximum download size of ${maxBytes} bytes.`,
      });
    }
    return new Uint8Array(buf);
  }

  const reader = res.body.getReader();
  const chunks: Uint8Array[] = [];
  let total = 0;
  try {
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      if (!value || value.byteLength === 0) continue;
      total += value.byteLength;
      if (total > maxBytes) {
        await reader.cancel().catch(() => {});
        throw new ExternalRequestClientError({
          status: 413,
          code: "payload_too_large",
          message: `Attachment exceeds maximum download size of ${maxBytes} bytes.`,
        });
      }
      chunks.push(value);
    }
  } finally {
    reader.releaseLock();
  }

  const out = new Uint8Array(new ArrayBuffer(total));
  let offset = 0;
  for (const chunk of chunks) {
    out.set(chunk, offset);
    offset += chunk.byteLength;
  }
  return out;
}

/**
 * Downloads any file attached to the thread via `GET /v1/requests/:token/files/:uploadId`,
 * enforcing a bounded size cap and SHA-256 verification on both encrypted and unencrypted files.
 */
export async function downloadExternalRequestFile(
  apiOrigin: string,
  link: { token: string; key: string | null },
  rootRequestId: string,
  upload: Pick<
    DecryptedExternalRequestUpload,
    "id" | "authorRole" | "encrypted" | "sha256" | "filename" | "contentType"
  > & { cipherSha256?: string },
  options: RequestFetchOptions = {},
): Promise<{
  bytes: Uint8Array<ArrayBuffer>;
  filename: string;
  contentType: string;
}> {
  const fetcher = options.fetchImpl ?? fetch;
  const maxBytes =
    options.maxBytes ??
    (upload.encrypted
      ? MAX_REQUEST_DOWNLOAD_BYTES
      : MAX_REQUEST_PLAINTEXT_DOWNLOAD_BYTES);
  const res = await fetcher(
    `${normalizeOrigin(apiOrigin)}/v1/requests/${encodeURIComponent(link.token)}/files/${encodeURIComponent(upload.id)}`,
    {
      method: "GET",
      headers: requestHeaders({
        passcode: options.passcode,
        bearerToken: options.bearerToken,
      }),
      ...(options.signal !== undefined ? { signal: options.signal } : {}),
    },
  );
  if (!res.ok) throw await parseErrorResponse(res);
  const rawBytes = await readBoundedResponseBytes(res, maxBytes);

  if (!upload.encrypted) {
    const actualSha = await sha256Hex(rawBytes);
    if (!upload.sha256 || actualSha !== upload.sha256) {
      throw new ExternalRequestClientError({
        status: 400,
        code: "bad_request",
        message: "Downloaded attachment checksum did not match metadata.",
      });
    }
    return {
      bytes: rawBytes,
      filename: upload.filename,
      contentType: upload.contentType,
    };
  }
  if (upload.cipherSha256) {
    const actualCipherSha = await sha256Hex(rawBytes);
    if (actualCipherSha !== upload.cipherSha256) {
      throw new ExternalRequestClientError({
        status: 400,
        code: "bad_request",
        message: "Encrypted attachment checksum did not match server metadata.",
      });
    }
  }
  if (!link.key) {
    throw new ExternalRequestClientError({
      status: 400,
      code: "bad_request",
      message: "Missing #key fragment required to decrypt this file.",
    });
  }
  const cipher = requestCipher(rootRequestId, link.key);
  const plainBytes = await cipher.openUploadBytes(
    upload.id,
    upload.authorRole,
    rawBytes,
  );
  if (!plainBytes) {
    throw new ExternalRequestClientError({
      status: 400,
      code: "bad_request",
      message: "Could not decrypt this attachment with the link key.",
    });
  }
  const actualSha = await sha256Hex(plainBytes);
  if (!upload.sha256 || actualSha !== upload.sha256) {
    throw new ExternalRequestClientError({
      status: 400,
      code: "bad_request",
      message: "Decrypted attachment checksum did not match metadata.",
    });
  }
  return {
    bytes: plainBytes,
    filename: upload.filename,
    contentType: upload.contentType,
  };
}

/** Reuses the `/r/<token>#<key>` fragment key to open an attached `/p/<pageId>` artifact. */
export function openAttachedPageCipher(
  key: string,
  pageId: string,
): ShareCipher {
  return webCipher({ id: pageId, key });
}
