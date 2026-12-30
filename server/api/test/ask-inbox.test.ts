import { randomBytes, webcrypto } from "node:crypto";
import {
  ASK_INBOX_EVENT_TYPE,
  buildAskInboxAad,
  buildAskInboxAnswerAad,
  parseAskInboxSyncReceipt,
  type AskInboxConflictError,
  type AskInboxCreateRequest,
  type AskInboxItem,
  type AskInboxKeySlotInput,
  type AskInboxKeysUpsertResponse,
  type AskInboxListResponse,
} from "@sikemux/protocol/ask-inbox";
import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  it,
} from "vitest";

import { sweepAskInbox } from "../src/ask-inbox/sweeper.ts";
import type { Database } from "../src/db.ts";
import { bodySha256, requestMessage } from "../src/devices/signature.ts";
import type { ServerExtension } from "../src/extension.ts";
import {
  caller,
  emptyTables,
  hostAuthorization,
  migratedDatabase,
  registered,
  signText,
  type TestDevice,
} from "./accounts.ts";
import {
  clientPeer,
  hostPeer,
  runApi,
  webPeer,
  type Peer,
  type Running,
} from "./live.ts";
import { body, log, testApp } from "./support.ts";
import { sessionToken } from "./tokens.ts";

const ALICE = "user_askAlice";
const BOB = "user_askBob";

const signedDeviceRequests = new Set<string>();
function deviceAuthorization(
  device: TestDevice,
  method: string,
  path: string,
  content = "",
): string {
  const sha = bodySha256(new TextEncoder().encode(content));
  let second = Math.floor(Date.now() / 1000);
  let header: string;
  do {
    const time = String(second--);
    const message = requestMessage("device", method, path, time, sha);
    header = `SikemuxDevice ${device.key}.${time}.${signText(device, message)}`;
  } while (signedDeviceRequests.has(header));
  signedDeviceRequests.add(header);
  return header;
}

function makeWrappedDek(version: 1 | 2 | 3, tagByte: number): string {
  const length =
    version === 1
      ? 32 + 12 + 16 + 32
      : version === 2
        ? 32 + 32 + 12 + 16 + 32
        : 1 + 32 + 32 + 1088 + 12 + 16 + 32;
  const bytes = randomBytes(length);
  if (version === 3) {
    bytes[0] = 0x03;
    bytes[1] = tagByte;
  } else {
    bytes[0] = tagByte;
  }
  return bytes.toString("base64url");
}

async function sealAskJson(
  dek: Uint8Array,
  aad: string,
  payload: unknown,
): Promise<{ ciphertext: string; nonce: string }> {
  const nonce = randomBytes(12);
  const key = await webcrypto.subtle.importKey(
    "raw",
    dek,
    { name: "AES-GCM" },
    false,
    ["encrypt"],
  );
  const plaintext = new TextEncoder().encode(JSON.stringify(payload));
  const encrypted = await webcrypto.subtle.encrypt(
    {
      name: "AES-GCM",
      iv: nonce,
      additionalData: new TextEncoder().encode(aad),
    },
    key,
    plaintext,
  );
  return {
    ciphertext: Buffer.from(encrypted).toString("base64url"),
    nonce: nonce.toString("base64url"),
  };
}

async function openAskJson(
  dek: Uint8Array,
  aad: string,
  ciphertext: string,
  nonce: string,
): Promise<unknown> {
  const key = await webcrypto.subtle.importKey(
    "raw",
    dek,
    { name: "AES-GCM" },
    false,
    ["decrypt"],
  );
  const decrypted = await webcrypto.subtle.decrypt(
    {
      name: "AES-GCM",
      iv: Buffer.from(nonce, "base64url"),
      additionalData: new TextEncoder().encode(aad),
    },
    key,
    Buffer.from(ciphertext, "base64url"),
  );
  return JSON.parse(new TextDecoder().decode(decrypted)) as unknown;
}

function futureIso(offsetMs: number): string {
  return new Date(Date.now() + offsetMs).toISOString();
}

async function hostRequest(
  app: ReturnType<typeof testApp>,
  host: TestDevice,
  method: string,
  path: string,
  json?: unknown,
): Promise<Response> {
  const payload = json === undefined ? "" : JSON.stringify(json);
  return app.request(path, {
    method,
    headers: {
      authorization: hostAuthorization(host, method, path, payload),
      ...(json === undefined ? {} : { "content-type": "application/json" }),
    },
    ...(json === undefined ? {} : { body: payload }),
  });
}

async function deviceRequest(
  app: ReturnType<typeof testApp>,
  device: TestDevice,
  method: string,
  path: string,
  json?: unknown,
): Promise<Response> {
  const payload = json === undefined ? "" : JSON.stringify(json);
  return app.request(path, {
    method,
    headers: {
      authorization: deviceAuthorization(device, method, path, payload),
      ...(json === undefined ? {} : { "content-type": "application/json" }),
    },
    ...(json === undefined ? {} : { body: payload }),
  });
}

let database: Database;
let drop: () => Promise<void>;
let app: ReturnType<typeof testApp>;
let api: Running | undefined;
const peers: Peer[] = [];

beforeAll(async () => {
  ({ database, drop } = await migratedDatabase());
});

beforeEach(async () => {
  await emptyTables(database);
  app = testApp(database);
});

afterEach(async () => {
  for (const peer of peers.splice(0)) peer.close();
  await api?.stop();
  api = undefined;
});

afterAll(() => drop());

async function createSampleAsk(
  targetApp: ReturnType<typeof testApp>,
  params: {
    userId: string;
    originHost: TestDevice;
    askId?: string;
    orgId?: string;
    keySlots: AskInboxKeySlotInput[];
    expiresAt?: string;
    status?: "open" | "snoozed";
    snoozedUntil?: string;
    secretText?: string;
  },
) {
  const askId = params.askId ?? `question-${randomBytes(8).toString("hex")}`;
  const dek = randomBytes(32);
  const aad = buildAskInboxAad({
    userId: params.userId,
    askId,
    originHostId: params.originHost.key,
    version: 1,
  });
  const secretText =
    params.secretText ?? "SUPER_SECRET_DEPLOY_PROMPT_DO_NOT_STORE_PLAINTEXT";
  const sealed = await sealAskJson(dek, aad, {
    title: "Production rollout gate",
    question: secretText,
    choices: ["Ship to prod", "Hold release"],
  });
  const reqBody: AskInboxCreateRequest = {
    askId,
    originHostId: params.originHost.key,
    originAgentId: "agent-chief-01",
    ...(params.orgId ? { orgId: params.orgId } : {}),
    ...(params.status ? { status: params.status } : {}),
    ...(params.snoozedUntil ? { snoozedUntil: params.snoozedUntil } : {}),
    expiresAt: params.expiresAt ?? futureIso(24 * 60 * 60 * 1000),
    ciphertext: sealed.ciphertext,
    nonce: sealed.nonce,
    aad,
    keySlots: params.keySlots,
  };
  const response = await hostRequest(
    targetApp,
    params.originHost,
    "POST",
    "/v1/ask-inbox",
    reqBody,
  );
  return { response, askId, dek, aad, secretText, reqBody };
}

describe("ask-inbox E2EE zero-plaintext storage and validation", () => {
  it("stores only AES-256-GCM ciphertext and rejects plaintext ask fields", async () => {
    const mac = await registered(app, ALICE, "host");
    const phone = await registered(app, ALICE, "client");
    const secretQuestion = "TOP_SECRET_PRODUCTION_CREDENTIALS_APPROVAL";
    const secretAnswer = "APPROVED_WITH_SECRET_NOTE_98765";

    const created = await createSampleAsk(app, {
      userId: ALICE,
      originHost: mac,
      secretText: secretQuestion,
      keySlots: [
        {
          recipientDeviceId: mac.key,
          envelopeVersion: 3,
          wrappedDek: makeWrappedDek(3, 0x11),
        },
        {
          recipientDeviceId: phone.key,
          envelopeVersion: 1,
          wrappedDek: makeWrappedDek(1, 0x22),
        },
      ],
    });
    expect(created.response.status).toBe(201);
    const item = (await body(
      created.response,
      "AskInboxItem",
    )) satisfies AskInboxItem;
    expect(item.version).toBe(1);
    expect(item.status).toBe("open");
    expect(item.keySlots).toHaveLength(2);

    // Decrypt ciphertext round-trip using DEK + canonical AAD.
    const opened = await openAskJson(
      created.dek,
      item.aad,
      item.ciphertext,
      item.nonce,
    );
    expect(opened).toMatchObject({ question: secretQuestion });

    // Answer with E2EE payload from phone.
    const answerAad = buildAskInboxAnswerAad({
      userId: ALICE,
      askId: created.askId,
      originHostId: mac.key,
      version: 1,
      answeredByDeviceId: phone.key,
    });
    const sealedAnswer = await sealAskJson(created.dek, answerAad, {
      choice: "Ship to prod",
      note: secretAnswer,
    });
    const answerRes = await deviceRequest(
      app,
      phone,
      "PATCH",
      `/v1/ask-inbox/${created.askId}`,
      {
        expectedVersion: 1,
        status: "answered",
        answerCiphertext: sealedAnswer.ciphertext,
        answerNonce: sealedAnswer.nonce,
        answerAad,
      },
    );
    expect(answerRes.status).toBe(200);
    const answered = await body(answerRes, "AskInboxItem");
    expect(answered.version).toBe(2);
    expect(answered.status).toBe("answered");
    expect(answered.answeredByDeviceId).toBe(phone.key);
    expect(answered.answeredAt).not.toBeNull();
    expect(answered.answerAad).toBe(answerAad);
    expect(answered.answerCiphertext).toBe(sealedAnswer.ciphertext);
    expect(answered.answerNonce).toBe(sealedAnswer.nonce);
    expect(
      await openAskJson(
        created.dek,
        answered.answerAad ?? "",
        answered.answerCiphertext ?? "",
        answered.answerNonce ?? "",
      ),
    ).toEqual({ choice: "Ship to prod", note: secretAnswer });

    // Verify raw Postgres ask_inbox, ask_inbox_keys, and events contain zero plaintext.
    const { rows: inboxRows } = await database.pool.query(
      "select * from ask_inbox where user_id = $1 and ask_id = $2",
      [ALICE, created.askId],
    );
    const { rows: eventRows } = await database.pool.query(
      "select * from events where user_id = $1",
      [ALICE],
    );
    const rawDump = JSON.stringify({ inboxRows, eventRows });
    expect(rawDump).not.toContain(secretQuestion);
    expect(rawDump).not.toContain(secretAnswer);
    expect(rawDump).not.toContain("Ship to prod");

    // Reject stray plaintext properties on POST.
    const badPlaintext = await hostRequest(app, mac, "POST", "/v1/ask-inbox", {
      ...created.reqBody,
      askId: "question-plaintext-reject",
      question: "Should never pass schema validation",
    });
    expect(badPlaintext.status).toBe(400);

    // Reject invalid v3 envelope missing 0x03 prefix.
    const badEnvelope = await hostRequest(app, mac, "POST", "/v1/ask-inbox", {
      ...created.reqBody,
      askId: "question-bad-envelope",
      keySlots: [
        {
          recipientDeviceId: mac.key,
          envelopeVersion: 3,
          wrappedDek: makeWrappedDek(1, 0x01),
        },
      ],
    });
    expect(badEnvelope.status).toBe(400);

    // Reject answering without encrypted answer fields.
    const ask2 = await createSampleAsk(app, {
      userId: ALICE,
      originHost: mac,
      keySlots: [
        {
          recipientDeviceId: phone.key,
          envelopeVersion: 1,
          wrappedDek: makeWrappedDek(1, 0x33),
        },
      ],
    });
    expect(ask2.response.status).toBe(201);
    const noCipherAnswer = await deviceRequest(
      app,
      phone,
      "PATCH",
      `/v1/ask-inbox/${ask2.askId}`,
      { expectedVersion: 1, status: "answered" },
    );
    expect(noCipherAnswer.status).toBe(400);
  });
});

describe("ask-inbox per-device wrapped DEK slot isolation and key rotation", () => {
  it("isolates wrapped DEK slots per non-origin device and supports adding/rotating slots", async () => {
    const originHost = await registered(app, ALICE, "host");
    const secondHost = await registered(app, ALICE, "host");
    const phoneA = await registered(app, ALICE, "client", {
      sessionId: "sess_phone_a",
    });
    const phoneB = await registered(app, ALICE, "client", {
      sessionId: "sess_phone_b",
    });
    const bobHost = await registered(app, BOB, "host");

    const slotOrigin = makeWrappedDek(3, 0x01);
    const slotSecondHost = makeWrappedDek(2, 0x02);
    const slotPhoneA = makeWrappedDek(1, 0x03);

    const created = await createSampleAsk(app, {
      userId: ALICE,
      originHost,
      askId: "question-shared-id",
      keySlots: [
        {
          recipientDeviceId: originHost.key,
          envelopeVersion: 3,
          wrappedDek: slotOrigin,
        },
        {
          recipientDeviceId: secondHost.key,
          envelopeVersion: 2,
          wrappedDek: slotSecondHost,
        },
        {
          recipientDeviceId: phoneA.key,
          envelopeVersion: 1,
          wrappedDek: slotPhoneA,
        },
      ],
    });
    expect(created.response.status).toBe(201);

    // Origin host sees ALL 3 slots on GET list and GET single.
    const originList = await body(
      await hostRequest(app, originHost, "GET", "/v1/ask-inbox"),
      "AskInboxListResponse",
    );
    expect(originList.items).toHaveLength(1);
    expect(
      originList.items[0]?.keySlots.map((s) => s.recipientDeviceId).sort(),
    ).toEqual([originHost.key, secondHost.key, phoneA.key].sort());

    // phoneA sees ONLY phoneA's slot (never originHost or secondHost).
    const phoneAList = await body(
      await deviceRequest(app, phoneA, "GET", "/v1/ask-inbox"),
      "AskInboxListResponse",
    );
    expect(phoneAList.items[0]?.keySlots).toHaveLength(1);
    expect(phoneAList.items[0]?.keySlots[0]?.recipientDeviceId).toBe(
      phoneA.key,
    );
    expect(phoneAList.items[0]?.keySlots[0]?.wrappedDek).toBe(slotPhoneA);

    // secondHost (non-origin host) sees ONLY secondHost's slot.
    const secondHostGet = await body(
      await hostRequest(
        app,
        secondHost,
        "GET",
        `/v1/ask-inbox/${created.askId}`,
      ),
      "AskInboxItem",
    );
    expect(secondHostGet.keySlots).toHaveLength(1);
    expect(secondHostGet.keySlots[0]?.recipientDeviceId).toBe(secondHost.key);
    expect(secondHostGet.keySlots[0]?.wrappedDek).toBe(slotSecondHost);

    // phoneB (newly paired, not yet wrapped) sees ZERO slots and cannot wrap keys for others.
    const phoneBGet = await body(
      await deviceRequest(app, phoneB, "GET", `/v1/ask-inbox/${created.askId}`),
      "AskInboxItem",
    );
    expect(phoneBGet.keySlots).toEqual([]);

    const unauthWrap = await deviceRequest(
      app,
      phoneB,
      "POST",
      `/v1/ask-inbox/${created.askId}/keys`,
      {
        keySlots: [
          {
            recipientDeviceId: phoneB.key,
            envelopeVersion: 1,
            wrappedDek: makeWrappedDek(1, 0x09),
          },
        ],
      },
    );
    expect(unauthWrap.status).toBe(403);

    // Session caller with ?deviceId=phoneA gets ONLY phoneA's slot; Bob's deviceId is 403.
    const aliceSession = await sessionToken(ALICE);
    const sessionScoped = await body(
      await caller(app)(`/v1/ask-inbox?deviceId=${phoneA.key}`, aliceSession),
      "AskInboxListResponse",
    );
    expect(sessionScoped.items[0]?.keySlots).toHaveLength(1);
    expect(sessionScoped.items[0]?.keySlots[0]?.recipientDeviceId).toBe(
      phoneA.key,
    );
    const sessionWrongDevice = await caller(app)(
      `/v1/ask-inbox?deviceId=${bobHost.key}`,
      aliceSession,
    );
    expect(sessionWrongDevice.status).toBe(403);

    // originHost adds slot for phoneB and rotates phoneA's slot.
    const rotatedPhoneA = makeWrappedDek(1, 0x44);
    const newPhoneB = makeWrappedDek(1, 0x55);
    const wrapRes = await hostRequest(
      app,
      originHost,
      "POST",
      `/v1/ask-inbox/${created.askId}/keys`,
      {
        keySlots: [
          {
            recipientDeviceId: phoneA.key,
            envelopeVersion: 1,
            wrappedDek: rotatedPhoneA,
          },
          {
            recipientDeviceId: phoneB.key,
            envelopeVersion: 1,
            wrappedDek: newPhoneB,
          },
        ],
      },
    );
    expect(wrapRes.status).toBe(200);
    const wrapBody = (await body(
      wrapRes,
      "AskInboxKeysUpsertResponse",
    )) satisfies AskInboxKeysUpsertResponse;
    expect(wrapBody.addedDeviceIds).toEqual([phoneB.key]);
    expect(wrapBody.updatedDeviceIds).toEqual([phoneA.key]);
    expect(wrapBody.keySlots).toHaveLength(4);

    // phoneB now receives ONLY its own slot.
    const phoneBAfter = await body(
      await deviceRequest(app, phoneB, "GET", `/v1/ask-inbox/${created.askId}`),
      "AskInboxItem",
    );
    expect(phoneBAfter.keySlots).toHaveLength(1);
    expect(phoneBAfter.keySlots[0]?.recipientDeviceId).toBe(phoneB.key);
    expect(phoneBAfter.keySlots[0]?.wrappedDek).toBe(newPhoneB);

    // Cross-user isolation: Bob cannot read Alice's ask and can create the same askId without oracle.
    const bobRead = await hostRequest(
      app,
      bobHost,
      "GET",
      `/v1/ask-inbox/${created.askId}`,
    );
    expect(bobRead.status).toBe(404);

    const bobCreateSameId = await createSampleAsk(app, {
      userId: BOB,
      originHost: bobHost,
      askId: created.askId,
      keySlots: [
        {
          recipientDeviceId: bobHost.key,
          envelopeVersion: 1,
          wrappedDek: makeWrappedDek(1, 0x77),
        },
      ],
    });
    expect(bobCreateSameId.response.status).toBe(201);
  });
});

describe("ask-inbox atomic CAS and concurrent answer conflict resolution", () => {
  it("resolves simultaneous phone + Mac answer attempts atomically with one 200 and one 409 Conflict", async () => {
    const originHost = await registered(app, ALICE, "host");
    const secondHost = await registered(app, ALICE, "host");
    const phone = await registered(app, ALICE, "client");

    const created = await createSampleAsk(app, {
      userId: ALICE,
      originHost,
      keySlots: [
        {
          recipientDeviceId: originHost.key,
          envelopeVersion: 1,
          wrappedDek: makeWrappedDek(1, 0x10),
        },
        {
          recipientDeviceId: secondHost.key,
          envelopeVersion: 1,
          wrappedDek: makeWrappedDek(1, 0x11),
        },
        {
          recipientDeviceId: phone.key,
          envelopeVersion: 1,
          wrappedDek: makeWrappedDek(1, 0x12),
        },
      ],
    });
    expect(created.response.status).toBe(201);

    const phoneAad = buildAskInboxAnswerAad({
      userId: ALICE,
      askId: created.askId,
      originHostId: originHost.key,
      version: 1,
      answeredByDeviceId: phone.key,
    });
    const hostAad = buildAskInboxAnswerAad({
      userId: ALICE,
      askId: created.askId,
      originHostId: originHost.key,
      version: 1,
      answeredByDeviceId: secondHost.key,
    });
    const [phoneSealed, hostSealed] = await Promise.all([
      sealAskJson(created.dek, phoneAad, { choice: "Phone answer" }),
      sealAskJson(created.dek, hostAad, { choice: "Mac answer" }),
    ]);

    // Fire both answer transitions concurrently with expectedVersion: 1.
    const [resPhone, resHost] = await Promise.all([
      deviceRequest(app, phone, "PATCH", `/v1/ask-inbox/${created.askId}`, {
        expectedVersion: 1,
        status: "answered",
        answerCiphertext: phoneSealed.ciphertext,
        answerNonce: phoneSealed.nonce,
        answerAad: phoneAad,
      }),
      hostRequest(app, secondHost, "PATCH", `/v1/ask-inbox/${created.askId}`, {
        expectedVersion: 1,
        status: "answered",
        answerCiphertext: hostSealed.ciphertext,
        answerNonce: hostSealed.nonce,
        answerAad: hostAad,
      }),
    ]);

    const statuses = [resPhone.status, resHost.status].sort();
    expect(statuses).toEqual([200, 409]);

    const winnerRes = resPhone.status === 200 ? resPhone : resHost;
    const loserRes = resPhone.status === 409 ? resPhone : resHost;

    const winnerItem = await body(winnerRes, "AskInboxItem");
    const conflictPayload = (await body(
      loserRes,
      "AskInboxConflictError",
    )) satisfies AskInboxConflictError;

    expect(winnerItem.version).toBe(2);
    expect(winnerItem.status).toBe("answered");
    expect(winnerItem.closeReason).toBe("user_answered");
    expect(conflictPayload.error.code).toBe("conflict");
    expect(conflictPayload.conflict).toMatchObject({
      askId: created.askId,
      expectedVersion: 1,
      currentVersion: 2,
      currentStatus: "answered",
      closeReason: "user_answered",
      answeredByDeviceId: winnerItem.answeredByDeviceId,
    });

    // Any further transition on a terminal ask also returns 409.
    const afterTerminal = await hostRequest(
      app,
      originHost,
      "PATCH",
      `/v1/ask-inbox/${created.askId}`,
      { expectedVersion: 2, status: "withdrawn" },
    );
    expect(afterTerminal.status).toBe(409);
  });

  it("supports snooze, unsnooze, origin-host edit, withdraw, cursor pagination, and since sync", async () => {
    const originHost = await registered(app, ALICE, "host");
    const phone = await registered(app, ALICE, "client");

    const askA = await createSampleAsk(app, {
      userId: ALICE,
      originHost,
      askId: "question-a",
      keySlots: [
        {
          recipientDeviceId: originHost.key,
          envelopeVersion: 1,
          wrappedDek: makeWrappedDek(1, 0x01),
        },
        {
          recipientDeviceId: phone.key,
          envelopeVersion: 1,
          wrappedDek: makeWrappedDek(1, 0x02),
        },
      ],
    });
    const askB = await createSampleAsk(app, {
      userId: ALICE,
      originHost,
      askId: "question-b",
      keySlots: [
        {
          recipientDeviceId: originHost.key,
          envelopeVersion: 1,
          wrappedDek: makeWrappedDek(1, 0x03),
        },
      ],
    });
    expect(askA.response.status).toBe(201);
    expect(askB.response.status).toBe(201);

    // Snooze askA (v1 -> v2).
    const snoozeUntil = futureIso(60 * 60 * 1000);
    const snoozed = await body(
      await deviceRequest(app, phone, "PATCH", `/v1/ask-inbox/${askA.askId}`, {
        expectedVersion: 1,
        status: "snoozed",
        snoozedUntil: snoozeUntil,
      }),
      "AskInboxItem",
    );
    expect(snoozed.version).toBe(2);
    expect(snoozed.status).toBe("snoozed");
    expect(snoozed.snoozedUntil).not.toBeNull();

    // Phone cannot edit ciphertext (403).
    const phoneEdit = await deviceRequest(
      app,
      phone,
      "PATCH",
      `/v1/ask-inbox/${askA.askId}`,
      {
        expectedVersion: 2,
        ciphertext: askA.reqBody.ciphertext,
        nonce: askA.reqBody.nonce,
        aad: askA.reqBody.aad,
      },
    );
    expect(phoneEdit.status).toBe(403);

    // Origin host unsnoozes + edits ciphertext (v2 -> v3).
    const v3Aad = buildAskInboxAad({
      userId: ALICE,
      askId: askA.askId,
      originHostId: originHost.key,
      version: 3,
    });
    const v3Sealed = await sealAskJson(askA.dek, v3Aad, {
      question: "Updated prompt",
    });
    const edited = await body(
      await hostRequest(
        app,
        originHost,
        "PATCH",
        `/v1/ask-inbox/${askA.askId}`,
        {
          expectedVersion: 2,
          status: "open",
          ciphertext: v3Sealed.ciphertext,
          nonce: v3Sealed.nonce,
          aad: v3Aad,
        },
      ),
      "AskInboxItem",
    );
    expect(edited.version).toBe(3);
    expect(edited.status).toBe("open");
    expect(edited.snoozedUntil).toBeNull();

    // Pagination with limit=1 across the 2 active asks.
    const page1 = (await body(
      await hostRequest(app, originHost, "GET", "/v1/ask-inbox?limit=1"),
      "AskInboxListResponse",
    )) satisfies AskInboxListResponse;
    expect(page1.items).toHaveLength(1);
    const nextCursor = page1.nextCursor;
    expect(nextCursor).not.toBeNull();
    if (!nextCursor) throw new Error("expected nextCursor");

    const page2 = await body(
      await hostRequest(
        app,
        originHost,
        "GET",
        `/v1/ask-inbox?limit=1&cursor=${encodeURIComponent(nextCursor)}`,
      ),
      "AskInboxListResponse",
    );
    expect(page2.items).toHaveLength(1);
    expect(page2.items[0]?.askId).not.toBe(page1.items[0]?.askId);
    expect(page2.nextCursor).toBeNull();

    // Withdraw askA (v3 -> v4) and confirm default list hides terminal while ?since= returns it.
    const beforeWithdraw = new Date(Date.now() - 1000).toISOString();
    const withdrawn = await body(
      await hostRequest(
        app,
        originHost,
        "PATCH",
        `/v1/ask-inbox/${askA.askId}`,
        {
          expectedVersion: 3,
          status: "withdrawn",
        },
      ),
      "AskInboxItem",
    );
    expect(withdrawn.version).toBe(4);
    expect(withdrawn.status).toBe("withdrawn");
    expect(withdrawn.closeReason).toBe("user_withdrawn");

    const activeOnly = await body(
      await hostRequest(app, originHost, "GET", "/v1/ask-inbox"),
      "AskInboxListResponse",
    );
    expect(activeOnly.items.map((i) => i.askId)).toEqual([askB.askId]);

    const sinceSync = await body(
      await hostRequest(
        app,
        originHost,
        "GET",
        `/v1/ask-inbox?since=${encodeURIComponent(beforeWithdraw)}`,
      ),
      "AskInboxListResponse",
    );
    expect(sinceSync.items.map((i) => i.askId)).toContain(askA.askId);
  });
});

describe("ServerExtension.inboxAccess enforcement", () => {
  it("enforces deny/allow policy on create, read, list org filtering, and answer", async () => {
    const blockedOrg = "org_revoked_123";
    const allowedOrg = "org_active_456";
    let denyCreate = false;
    let denyAnswer = false;
    let denyBlockedOrg = false;

    const extension: ServerExtension = {
      inboxAccess: {
        async authorize(_db, params) {
          if (denyCreate && params.action === "create") {
            return {
              allowed: false,
              status: 403,
              code: "org_access_denied",
              message: "Org policy blocks creating asks.",
            };
          }
          if (denyAnswer && params.action === "answer") {
            return {
              allowed: false,
              status: 403,
              code: "device_pending_approval",
              message: "Device must be approved before answering org asks.",
            };
          }
          if (denyBlockedOrg && params.orgId === blockedOrg) {
            return {
              allowed: false,
              status: 403,
              code: "org_access_denied",
              message: "Membership revoked for this org.",
            };
          }
          return { allowed: true };
        },
      },
    };

    const eeApp = testApp(database, undefined, { extension });
    const mac = await registered(eeApp, ALICE, "host");
    const phone = await registered(eeApp, ALICE, "client");
    const slot = [
      {
        recipientDeviceId: mac.key,
        envelopeVersion: 1,
        wrappedDek: makeWrappedDek(1, 0x21),
      },
      {
        recipientDeviceId: phone.key,
        envelopeVersion: 1,
        wrappedDek: makeWrappedDek(1, 0x22),
      },
    ];

    // Deny create.
    denyCreate = true;
    const deniedCreate = await createSampleAsk(eeApp, {
      userId: ALICE,
      originHost: mac,
      orgId: blockedOrg,
      keySlots: slot,
    });
    expect(deniedCreate.response.status).toBe(403);
    const deniedErr = await body(deniedCreate.response, "ApiError");
    expect(deniedErr.error.code).toBe("org_access_denied");
    denyCreate = false;

    // Create personal, allowed org, and blocked org asks.
    const personalAsk = await createSampleAsk(eeApp, {
      userId: ALICE,
      originHost: mac,
      keySlots: slot,
    });
    const allowedOrgAsk = await createSampleAsk(eeApp, {
      userId: ALICE,
      originHost: mac,
      orgId: allowedOrg,
      keySlots: slot,
    });
    const blockedOrgAsk = await createSampleAsk(eeApp, {
      userId: ALICE,
      originHost: mac,
      orgId: blockedOrg,
      keySlots: slot,
    });
    expect(personalAsk.response.status).toBe(201);
    expect(allowedOrgAsk.response.status).toBe(201);
    expect(blockedOrgAsk.response.status).toBe(201);

    // Revoke blockedOrg membership -> single GET is 403 and list filters it out.
    denyBlockedOrg = true;
    const directRead = await deviceRequest(
      eeApp,
      phone,
      "GET",
      `/v1/ask-inbox/${blockedOrgAsk.askId}`,
    );
    expect(directRead.status).toBe(403);

    const listRes = await body(
      await deviceRequest(eeApp, phone, "GET", "/v1/ask-inbox"),
      "AskInboxListResponse",
    );
    const listedIds = listRes.items.map((i) => i.askId).sort();
    expect(listedIds).toEqual([personalAsk.askId, allowedOrgAsk.askId].sort());
    expect(listedIds).not.toContain(blockedOrgAsk.askId);

    // Deny answer on unapproved device.
    denyAnswer = true;
    const answerAad = buildAskInboxAnswerAad({
      userId: ALICE,
      askId: allowedOrgAsk.askId,
      originHostId: mac.key,
      version: 1,
      answeredByDeviceId: phone.key,
    });
    const sealedAnswer = await sealAskJson(allowedOrgAsk.dek, answerAad, {
      choice: "Approve",
    });
    const deniedAns = await deviceRequest(
      eeApp,
      phone,
      "PATCH",
      `/v1/ask-inbox/${allowedOrgAsk.askId}`,
      {
        expectedVersion: 1,
        status: "answered",
        answerCiphertext: sealedAnswer.ciphertext,
        answerNonce: sealedAnswer.nonce,
        answerAad,
      },
    );
    expect(deniedAns.status).toBe(403);
    const deniedAnsBody = await body(deniedAns, "ApiError");
    expect(deniedAnsBody.error.code).toBe("device_pending_approval");

    // Verify ask remained untouched at version 1, then allow and verify answer succeeds.
    denyAnswer = false;
    const allowedAns = await deviceRequest(
      eeApp,
      phone,
      "PATCH",
      `/v1/ask-inbox/${allowedOrgAsk.askId}`,
      {
        expectedVersion: 1,
        status: "answered",
        answerCiphertext: sealedAnswer.ciphertext,
        answerNonce: sealedAnswer.nonce,
        answerAad,
      },
    );
    expect(allowedAns.status).toBe(200);
    const finalItem = await body(allowedAns, "AskInboxItem");
    expect(finalItem.version).toBe(2);
    expect(finalItem.status).toBe("answered");
  });
});

describe("ask-inbox live sync receipt broadcast over /v1/live", () => {
  it("broadcasts ask_inbox.changed receipts to connected hosts, phones, and web sessions", async () => {
    api = await runApi(database);
    const originHost = await registered(api.app, ALICE, "host");
    const secondHost = await registered(api.app, ALICE, "host");
    const phone = await registered(api.app, ALICE, "client");

    const liveHost = await hostPeer(api.url, secondHost);
    const livePhone = await clientPeer(api.url, phone, ALICE);
    const liveWeb = await webPeer(api.url, ALICE);
    peers.push(liveHost, livePhone, liveWeb);

    await Promise.all([
      liveHost.until("ready"),
      livePhone.until("ready"),
      liveWeb.until("ready"),
    ]);

    const created = await createSampleAsk(
      api.app as ReturnType<typeof testApp>,
      {
        userId: ALICE,
        originHost,
        keySlots: [
          {
            recipientDeviceId: originHost.key,
            envelopeVersion: 1,
            wrappedDek: makeWrappedDek(1, 0x31),
          },
          {
            recipientDeviceId: secondHost.key,
            envelopeVersion: 1,
            wrappedDek: makeWrappedDek(1, 0x32),
          },
          {
            recipientDeviceId: phone.key,
            envelopeVersion: 1,
            wrappedDek: makeWrappedDek(1, 0x33),
          },
        ],
      },
    );
    expect(created.response.status).toBe(201);

    // Every connected peer receives the open receipt.
    const [hostOpen, phoneOpen, webOpen] = await Promise.all([
      liveHost.until("events"),
      livePhone.until("events"),
      liveWeb.until("events"),
    ]);
    for (const frame of [hostOpen, phoneOpen, webOpen]) {
      const receipt = frame.events
        .map(parseAskInboxSyncReceipt)
        .find((r) => r !== null);
      expect(receipt).toMatchObject({
        type: ASK_INBOX_EVENT_TYPE,
        askId: created.askId,
        version: 1,
        status: "open",
      });
    }

    // Answer from phone -> every connected peer receives the answered receipt (version 2).
    const answerAad = buildAskInboxAnswerAad({
      userId: ALICE,
      askId: created.askId,
      originHostId: originHost.key,
      version: 1,
      answeredByDeviceId: phone.key,
    });
    const sealedAnswer = await sealAskJson(created.dek, answerAad, {
      choice: "Yes",
    });
    const answerRes = await deviceRequest(
      api.app as ReturnType<typeof testApp>,
      phone,
      "PATCH",
      `/v1/ask-inbox/${created.askId}`,
      {
        expectedVersion: 1,
        status: "answered",
        answerCiphertext: sealedAnswer.ciphertext,
        answerNonce: sealedAnswer.nonce,
        answerAad,
      },
    );
    expect(answerRes.status).toBe(200);

    const [hostAns, phoneAns, webAns] = await Promise.all([
      liveHost.until("events"),
      livePhone.until("events"),
      liveWeb.until("events"),
    ]);
    for (const frame of [hostAns, phoneAns, webAns]) {
      const receipt = frame.events
        .map(parseAskInboxSyncReceipt)
        .find((r) => r !== null);
      expect(receipt).toMatchObject({
        type: ASK_INBOX_EVENT_TYPE,
        askId: created.askId,
        version: 2,
        status: "answered",
      });
    }
  });
});

describe("ask-inbox 3-tier ghost-host sweeper", () => {
  it("Tier 1: immediately expires open/snoozed asks on host revocation and cleans revoked device key slots", async () => {
    const doomedHost = await registered(app, ALICE, "host");
    const survivingHost = await registered(app, ALICE, "host");
    const phone = await registered(app, ALICE, "client");

    const openAsk = await createSampleAsk(app, {
      userId: ALICE,
      originHost: doomedHost,
      askId: "question-revoked-open",
      keySlots: [
        {
          recipientDeviceId: doomedHost.key,
          envelopeVersion: 1,
          wrappedDek: makeWrappedDek(1, 0x41),
        },
        {
          recipientDeviceId: phone.key,
          envelopeVersion: 1,
          wrappedDek: makeWrappedDek(1, 0x42),
        },
      ],
    });
    const answeredAsk = await createSampleAsk(app, {
      userId: ALICE,
      originHost: doomedHost,
      askId: "question-revoked-answered",
      keySlots: [
        {
          recipientDeviceId: doomedHost.key,
          envelopeVersion: 1,
          wrappedDek: makeWrappedDek(1, 0x43),
        },
        {
          recipientDeviceId: phone.key,
          envelopeVersion: 1,
          wrappedDek: makeWrappedDek(1, 0x44),
        },
      ],
    });
    const otherHostAsk = await createSampleAsk(app, {
      userId: ALICE,
      originHost: survivingHost,
      askId: "question-surviving-host",
      keySlots: [
        {
          recipientDeviceId: doomedHost.key,
          envelopeVersion: 1,
          wrappedDek: makeWrappedDek(1, 0x45),
        },
        {
          recipientDeviceId: survivingHost.key,
          envelopeVersion: 1,
          wrappedDek: makeWrappedDek(1, 0x46),
        },
      ],
    });
    expect(openAsk.response.status).toBe(201);
    expect(answeredAsk.response.status).toBe(201);
    expect(otherHostAsk.response.status).toBe(201);

    // Mark answeredAsk as answered before revoking doomedHost.
    const ansAad = buildAskInboxAnswerAad({
      userId: ALICE,
      askId: answeredAsk.askId,
      originHostId: doomedHost.key,
      version: 1,
      answeredByDeviceId: phone.key,
    });
    const ansSealed = await sealAskJson(answeredAsk.dek, ansAad, { ok: true });
    expect(
      (
        await deviceRequest(
          app,
          phone,
          "PATCH",
          `/v1/ask-inbox/${answeredAsk.askId}`,
          {
            expectedVersion: 1,
            status: "answered",
            answerCiphertext: ansSealed.ciphertext,
            answerNonce: ansSealed.nonce,
            answerAad: ansAad,
          },
        )
      ).status,
    ).toBe(200);

    // Revoke doomedHost via DELETE /v1/devices/:key.
    const delRes = await caller(app)(
      `/v1/devices/${doomedHost.key}`,
      await sessionToken(ALICE, { claims: { sid: "sess_web" } }),
      { method: "DELETE" },
    );
    expect(delRes.status).toBe(204);

    // openAsk is immediately expired with closeReason = host_revoked and version = 2.
    const openAfter = await body(
      await deviceRequest(app, phone, "GET", `/v1/ask-inbox/${openAsk.askId}`),
      "AskInboxItem",
    );
    expect(openAfter.status).toBe("expired");
    expect(openAfter.closeReason).toBe("host_revoked");
    expect(openAfter.version).toBe(2);

    // answeredAsk stayed answered; survivingHost's ask stayed open.
    const answeredAfter = await body(
      await deviceRequest(
        app,
        phone,
        "GET",
        `/v1/ask-inbox/${answeredAsk.askId}`,
      ),
      "AskInboxItem",
    );
    expect(answeredAfter.status).toBe("answered");

    const survivingAfter = await body(
      await hostRequest(
        app,
        survivingHost,
        "GET",
        `/v1/ask-inbox/${otherHostAsk.askId}`,
      ),
      "AskInboxItem",
    );
    expect(survivingAfter.status).toBe("open");
    // Revoked host's wrapped DEK slot was purged for key hygiene.
    expect(survivingAfter.keySlots.map((s) => s.recipientDeviceId)).toEqual([
      survivingHost.key,
    ]);

    // Sync receipt for host_revoked expiration was appended to events.
    const { rows: receiptEvents } = await database.pool.query<{
      subject: string;
      meta: Record<string, unknown>;
    }>(
      "select subject, meta from events where user_id = $1 and type = 'ask_inbox.changed' and subject = $2 order by id desc limit 1",
      [ALICE, openAsk.askId],
    );
    expect(receiptEvents[0]?.meta).toMatchObject({
      askVersion: 2,
      askStatus: "expired",
      closeReason: "host_revoked",
    });
  });

  it("Tier 2 & Tier 3: expires stale offline hosts, wakes due snoozes, enforces hard TTL, and purges aged terminal asks", async () => {
    const staleHost = await registered(app, ALICE, "host");
    const freshHost = await registered(app, ALICE, "host");
    const phone = await registered(app, ALICE, "client");

    const staleAsk = await createSampleAsk(app, {
      userId: ALICE,
      originHost: staleHost,
      askId: "question-stale-host",
      keySlots: [
        {
          recipientDeviceId: staleHost.key,
          envelopeVersion: 1,
          wrappedDek: makeWrappedDek(1, 0x51),
        },
        {
          recipientDeviceId: phone.key,
          envelopeVersion: 1,
          wrappedDek: makeWrappedDek(1, 0x52),
        },
      ],
    });
    const freshAsk = await createSampleAsk(app, {
      userId: ALICE,
      originHost: freshHost,
      askId: "question-fresh-host",
      keySlots: [
        {
          recipientDeviceId: freshHost.key,
          envelopeVersion: 1,
          wrappedDek: makeWrappedDek(1, 0x53),
        },
      ],
    });
    const snoozedAsk = await createSampleAsk(app, {
      userId: ALICE,
      originHost: freshHost,
      askId: "question-due-snooze",
      status: "snoozed",
      snoozedUntil: futureIso(5 * 60 * 1000),
      keySlots: [
        {
          recipientDeviceId: freshHost.key,
          envelopeVersion: 1,
          wrappedDek: makeWrappedDek(1, 0x54),
        },
      ],
    });
    const ttlAsk = await createSampleAsk(app, {
      userId: ALICE,
      originHost: freshHost,
      askId: "question-hard-ttl",
      expiresAt: futureIso(10 * 60 * 1000),
      keySlots: [
        {
          recipientDeviceId: freshHost.key,
          envelopeVersion: 1,
          wrappedDek: makeWrappedDek(1, 0x55),
        },
      ],
    });
    const oldTerminalAsk = await createSampleAsk(app, {
      userId: ALICE,
      originHost: freshHost,
      askId: "question-old-terminal",
      keySlots: [
        {
          recipientDeviceId: freshHost.key,
          envelopeVersion: 1,
          wrappedDek: makeWrappedDek(1, 0x56),
        },
      ],
    });
    expect(staleAsk.response.status).toBe(201);
    expect(freshAsk.response.status).toBe(201);
    expect(snoozedAsk.response.status).toBe(201);
    expect(ttlAsk.response.status).toBe(201);
    expect(oldTerminalAsk.response.status).toBe(201);

    // Withdraw oldTerminalAsk and backdate its updated_at past 30-day retention.
    expect(
      (
        await hostRequest(
          app,
          freshHost,
          "PATCH",
          `/v1/ask-inbox/${oldTerminalAsk.askId}`,
          { expectedVersion: 1, status: "withdrawn" },
        )
      ).status,
    ).toBe(200);
    await database.pool.query(
      "update ask_inbox set updated_at = now() - interval '35 days' where ask_id = $1",
      [oldTerminalAsk.askId],
    );

    // Backdate staleHost last_seen_at by 26h, freshHost by 1h, snoozedAsk snoozed_until by 1m, ttlAsk expires_at by 1m.
    await database.pool.query(
      "update devices set last_seen_at = now() - interval '26 hours' where key = $1",
      [staleHost.key],
    );
    await database.pool.query(
      "update devices set last_seen_at = now() - interval '1 hour' where key = $1",
      [freshHost.key],
    );
    await database.pool.query(
      "update ask_inbox set snoozed_until = now() - interval '1 minute' where ask_id = $1",
      [snoozedAsk.askId],
    );
    await database.pool.query(
      "update ask_inbox set expires_at = now() - interval '1 minute' where ask_id = $1",
      [ttlAsk.askId],
    );

    // If presence says staleHost is actively connected, Tier 2 must NOT expire it.
    const onlinePass = await sweepAskInbox(database.db, log, {
      presence: { online: (key) => key === staleHost.key },
    });
    expect(onlinePass.staleHostExpired).toBe(0);
    expect(onlinePass.snoozedWoken).toBe(1);
    expect(onlinePass.ttlExpired).toBe(1);
    expect(onlinePass.terminalPurged).toBe(1);

    // Now with staleHost offline, Tier 2 expires staleAsk cleanly.
    const offlinePass = await sweepAskInbox(database.db, log, {
      presence: { online: () => false },
    });
    expect(offlinePass.staleHostExpired).toBe(1);
    expect(offlinePass.revokedHostExpired).toBe(0);

    const staleItem = await body(
      await deviceRequest(app, phone, "GET", `/v1/ask-inbox/${staleAsk.askId}`),
      "AskInboxItem",
    );
    expect(staleItem.status).toBe("expired");
    expect(staleItem.closeReason).toBe("host_stale");
    expect(staleItem.version).toBe(2);

    const wokenItem = await body(
      await hostRequest(
        app,
        freshHost,
        "GET",
        `/v1/ask-inbox/${snoozedAsk.askId}`,
      ),
      "AskInboxItem",
    );
    expect(wokenItem.status).toBe("open");
    expect(wokenItem.snoozedUntil).toBeNull();
    expect(wokenItem.version).toBe(2);

    const ttlItem = await body(
      await hostRequest(app, freshHost, "GET", `/v1/ask-inbox/${ttlAsk.askId}`),
      "AskInboxItem",
    );
    expect(ttlItem.status).toBe("expired");
    expect(ttlItem.closeReason).toBe("ttl_expired");

    const freshItem = await body(
      await hostRequest(
        app,
        freshHost,
        "GET",
        `/v1/ask-inbox/${freshAsk.askId}`,
      ),
      "AskInboxItem",
    );
    expect(freshItem.status).toBe("open");

    // Old terminal ask and its key slots were purged from Postgres.
    const purgedRes = await hostRequest(
      app,
      freshHost,
      "GET",
      `/v1/ask-inbox/${oldTerminalAsk.askId}`,
    );
    expect(purgedRes.status).toBe(404);
    const { rows: orphanedKeys } = await database.pool.query(
      "select * from ask_inbox_keys where ask_id = $1",
      [oldTerminalAsk.askId],
    );
    expect(orphanedKeys).toEqual([]);
  });
});
