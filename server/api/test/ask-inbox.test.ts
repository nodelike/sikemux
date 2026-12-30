import { randomBytes, webcrypto } from "node:crypto";
import {
  ASK_INBOX_EVENT_TYPE,
  buildAskInboxAad,
  buildAskInboxAnswerAad,
  isValidAskInboxItemAad,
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
import type {
  AskInboxAccessInput,
  AskInboxAction,
  ServerExtension,
} from "../src/extension.ts";
import { Presence } from "../src/live/hub.ts";
import { LAST_SEEN_HEARTBEAT_MS } from "../src/live/socket.ts";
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
    orgId: params.orgId ?? null,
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
      version: 2,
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
      version: 2,
      answeredByDeviceId: phone.key,
    });
    const hostAad = buildAskInboxAnswerAad({
      userId: ALICE,
      askId: created.askId,
      originHostId: originHost.key,
      version: 2,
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

    // Snoozed item retains body AAD from v1 while version is 2.
    expect(isValidAskInboxItemAad(snoozed)).toBe(true);

    // Mixing unsnooze and ciphertext edit in one PATCH is rejected (400).
    const v3Aad = buildAskInboxAad({
      userId: ALICE,
      askId: askA.askId,
      originHostId: originHost.key,
      version: 3,
    });
    const v3Sealed = await sealAskJson(askA.dek, v3Aad, {
      question: "Updated prompt",
    });
    const mixedPatch = await hostRequest(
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
    );
    expect(mixedPatch.status).toBe(400);

    // Phone unsnoozes askA cleanly (v2 -> v3); body AAD from v1 remains valid.
    const unsnoozed = await body(
      await deviceRequest(app, phone, "PATCH", `/v1/ask-inbox/${askA.askId}`, {
        expectedVersion: 2,
        status: "open",
      }),
      "AskInboxItem",
    );
    expect(unsnoozed.version).toBe(3);
    expect(unsnoozed.status).toBe("open");
    expect(unsnoozed.snoozedUntil).toBeNull();
    expect(isValidAskInboxItemAad(unsnoozed)).toBe(true);

    // Origin host edits ciphertext (v3 -> v4) with canonical v4 AAD.
    const v4Aad = buildAskInboxAad({
      userId: ALICE,
      askId: askA.askId,
      originHostId: originHost.key,
      version: 4,
    });
    const v4Sealed = await sealAskJson(askA.dek, v4Aad, {
      question: "Updated prompt",
    });
    const edited = await body(
      await hostRequest(
        app,
        originHost,
        "PATCH",
        `/v1/ask-inbox/${askA.askId}`,
        {
          expectedVersion: 3,
          ciphertext: v4Sealed.ciphertext,
          nonce: v4Sealed.nonce,
          aad: v4Aad,
        },
      ),
      "AskInboxItem",
    );
    expect(edited.version).toBe(4);
    expect(edited.status).toBe("open");
    expect(edited.snoozedUntil).toBeNull();
    expect(isValidAskInboxItemAad(edited)).toBe(true);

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

    // Withdraw askA (v4 -> v5) and confirm default list hides terminal while ?since= returns it.
    const beforeWithdraw = new Date(Date.now() - 1000).toISOString();
    const withdrawn = await body(
      await hostRequest(
        app,
        originHost,
        "PATCH",
        `/v1/ask-inbox/${askA.askId}`,
        {
          expectedVersion: 4,
          status: "withdrawn",
        },
      ),
      "AskInboxItem",
    );
    expect(withdrawn.version).toBe(5);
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
      orgId: allowedOrg,
      askId: allowedOrgAsk.askId,
      originHostId: mac.key,
      version: 2,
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

  it("passes validated requestedDeviceId on session reads so revoked devices cannot fetch org wrapped DEKs", async () => {
    const orgId = "org_revoked_device_4598";
    let revokedDeviceKey = "";
    let denyGlobally = false;
    const seenReadInputs: AskInboxAccessInput[] = [];

    const extension: ServerExtension = {
      inboxAccess: {
        async authorize(_db, params) {
          if (params.action === "read") {
            seenReadInputs.push(params);
            if (denyGlobally && params.requestedDeviceId === revokedDeviceKey) {
              return {
                allowed: false,
                status: 403,
                code: "device_pending_approval",
                message: "Requested device is revoked or pending approval.",
              };
            }
            if (
              params.orgId === orgId &&
              params.requestedDeviceId === revokedDeviceKey
            ) {
              return {
                allowed: false,
                status: 403,
                code: "org_access_denied",
                message: "Requested device is revoked for this organization.",
              };
            }
          }
          return { allowed: true };
        },
      },
    };

    const eeApp = testApp(database, undefined, { extension });
    const mac = await registered(eeApp, ALICE, "host");
    const approvedPhone = await registered(eeApp, ALICE, "client");
    const revokedPhone = await registered(eeApp, ALICE, "client");
    revokedDeviceKey = revokedPhone.key;

    const slots: AskInboxKeySlotInput[] = [
      {
        recipientDeviceId: mac.key,
        envelopeVersion: 1,
        wrappedDek: makeWrappedDek(1, 0x31),
      },
      {
        recipientDeviceId: approvedPhone.key,
        envelopeVersion: 1,
        wrappedDek: makeWrappedDek(1, 0x32),
      },
      {
        recipientDeviceId: revokedPhone.key,
        envelopeVersion: 1,
        wrappedDek: makeWrappedDek(1, 0x33),
      },
    ];

    const personalAsk = await createSampleAsk(eeApp, {
      userId: ALICE,
      originHost: mac,
      keySlots: slots,
    });
    const orgAsk = await createSampleAsk(eeApp, {
      userId: ALICE,
      originHost: mac,
      orgId,
      keySlots: slots,
    });
    expect(personalAsk.response.status).toBe(201);
    expect(orgAsk.response.status).toBe(201);

    const aliceSession = await sessionToken(ALICE);

    // 1. Mixed list on session with ?deviceId=<revokedPhone>: passes requestedDeviceId,
    // filters out the org ask, and still returns the personal ask with revokedPhone's slot.
    seenReadInputs.length = 0;
    const mixedRevokedList = await body(
      await caller(eeApp)(
        `/v1/ask-inbox?deviceId=${revokedPhone.key}`,
        aliceSession,
      ),
      "AskInboxListResponse",
    );
    expect(mixedRevokedList.items.map((i) => i.askId)).toEqual([
      personalAsk.askId,
    ]);
    expect(mixedRevokedList.items[0]?.keySlots).toHaveLength(1);
    expect(mixedRevokedList.items[0]?.keySlots[0]?.recipientDeviceId).toBe(
      revokedPhone.key,
    );
    expect(seenReadInputs.length).toBeGreaterThanOrEqual(3);
    for (const input of seenReadInputs) {
      expect(input.via).toBe("session");
      expect(input.deviceKey).toBeNull();
      expect(input.requestedDeviceId).toBe(revokedPhone.key);
    }
    expect(seenReadInputs.some((i) => i.orgId === orgId)).toBe(true);

    // 2. Org-filtered list on session with ?orgId=<orgId>&deviceId=<revokedPhone> -> 403.
    seenReadInputs.length = 0;
    const orgListDenied = await caller(eeApp)(
      `/v1/ask-inbox?orgId=${orgId}&deviceId=${revokedPhone.key}`,
      aliceSession,
    );
    expect(orgListDenied.status).toBe(403);
    const orgListErr = await body(orgListDenied, "ApiError");
    expect(orgListErr.error.code).toBe("org_access_denied");
    expect(seenReadInputs).toHaveLength(1);
    expect(seenReadInputs[0]).toMatchObject({
      via: "session",
      deviceKey: null,
      orgId,
      requestedDeviceId: revokedPhone.key,
    });

    // 3. Single-ask GET on session with ?deviceId=<revokedPhone> denies org ask (403)
    // and still allows personal ask (200).
    seenReadInputs.length = 0;
    const orgSingleDenied = await caller(eeApp)(
      `/v1/ask-inbox/${orgAsk.askId}?deviceId=${revokedPhone.key}`,
      aliceSession,
    );
    expect(orgSingleDenied.status).toBe(403);
    expect(seenReadInputs).toHaveLength(1);
    expect(seenReadInputs[0]).toMatchObject({
      via: "session",
      deviceKey: null,
      askId: orgAsk.askId,
      orgId,
      requestedDeviceId: revokedPhone.key,
    });

    const personalSingleAllowed = await body(
      await caller(eeApp)(
        `/v1/ask-inbox/${personalAsk.askId}?deviceId=${revokedPhone.key}`,
        aliceSession,
      ),
      "AskInboxItem",
    );
    expect(personalSingleAllowed.askId).toBe(personalAsk.askId);
    expect(personalSingleAllowed.keySlots).toHaveLength(1);
    expect(personalSingleAllowed.keySlots[0]?.recipientDeviceId).toBe(
      revokedPhone.key,
    );

    // 4. Global device denial on unfiltered list -> 403 from pre-query check.
    denyGlobally = true;
    const globalDenied = await caller(eeApp)(
      `/v1/ask-inbox?deviceId=${revokedPhone.key}`,
      aliceSession,
    );
    expect(globalDenied.status).toBe(403);
    const globalErr = await body(globalDenied, "ApiError");
    expect(globalErr.error.code).toBe("device_pending_approval");
    denyGlobally = false;

    // 5. Approved device on session receives both asks with only its wrapped DEK slot.
    seenReadInputs.length = 0;
    const approvedList = await body(
      await caller(eeApp)(
        `/v1/ask-inbox?deviceId=${approvedPhone.key}`,
        aliceSession,
      ),
      "AskInboxListResponse",
    );
    expect(approvedList.items.map((i) => i.askId).sort()).toEqual(
      [personalAsk.askId, orgAsk.askId].sort(),
    );
    for (const item of approvedList.items) {
      expect(item.keySlots).toHaveLength(1);
      expect(item.keySlots[0]?.recipientDeviceId).toBe(approvedPhone.key);
    }
    for (const input of seenReadInputs) {
      expect(input.requestedDeviceId).toBe(approvedPhone.key);
    }

    // 6. Session without deviceId omits requestedDeviceId and returns empty keySlots.
    seenReadInputs.length = 0;
    const sessionNoDevice = await body(
      await caller(eeApp)("/v1/ask-inbox", aliceSession),
      "AskInboxListResponse",
    );
    expect(sessionNoDevice.items.map((i) => i.askId).sort()).toEqual(
      [personalAsk.askId, orgAsk.askId].sort(),
    );
    for (const item of sessionNoDevice.items) {
      expect(item.keySlots).toEqual([]);
    }
    for (const input of seenReadInputs) {
      expect(input.requestedDeviceId).toBeUndefined();
    }

    // 7. Signed device callers ignore ?deviceId and do not pass requestedDeviceId.
    seenReadInputs.length = 0;
    const signedDeviceList = await body(
      await deviceRequest(
        eeApp,
        approvedPhone,
        "GET",
        `/v1/ask-inbox?deviceId=${revokedPhone.key}`,
      ),
      "AskInboxListResponse",
    );
    expect(signedDeviceList.items.map((i) => i.askId).sort()).toEqual(
      [personalAsk.askId, orgAsk.askId].sort(),
    );
    for (const item of signedDeviceList.items) {
      expect(item.keySlots).toHaveLength(1);
      expect(item.keySlots[0]?.recipientDeviceId).toBe(approvedPhone.key);
    }
    for (const input of seenReadInputs) {
      expect(input.deviceKey).toBe(approvedPhone.key);
      expect(input.requestedDeviceId).toBeUndefined();
    }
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
      version: 2,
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
      version: 2,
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
      presence: {
        online: (key) => key === staleHost.key,
        onlineHostKeys: () => [staleHost.key],
        mayBeOnline: (key) => key === staleHost.key,
      },
    });
    expect(onlinePass.staleHostExpired).toBe(0);
    expect(onlinePass.snoozedWoken).toBe(1);
    expect(onlinePass.ttlExpired).toBe(1);
    expect(onlinePass.terminalPurged).toBe(1);

    // Now with staleHost offline, Tier 2 expires staleAsk cleanly.
    const offlinePass = await sweepAskInbox(database.db, log, {
      presence: {
        online: () => false,
        onlineHostKeys: () => [],
        mayBeOnline: () => false,
      },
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

describe("ask-inbox Tier 2 security, crypto, and SQL audit regressions", () => {
  it("P0-1: validates canonical aad and answerAad server-side across create, upsert, edit, and answer", async () => {
    const originHost = await registered(app, ALICE, "host");
    const phone = await registered(app, ALICE, "client");
    const slots: AskInboxKeySlotInput[] = [
      {
        recipientDeviceId: originHost.key,
        envelopeVersion: 1,
        wrappedDek: makeWrappedDek(1, 0x61),
      },
      {
        recipientDeviceId: phone.key,
        envelopeVersion: 1,
        wrappedDek: makeWrappedDek(1, 0x62),
      },
    ];

    const dek = randomBytes(32);
    const askId = "question-aad-check";
    const orgId = "org_aad_1";
    const validAadV1 = buildAskInboxAad({
      userId: ALICE,
      orgId,
      askId,
      originHostId: originHost.key,
      version: 1,
    });
    const sealed = await sealAskJson(dek, validAadV1, { question: "ok" });

    // Arbitrary / plaintext-smuggling aad on POST create is rejected (400).
    const smuggledAad = await hostRequest(
      app,
      originHost,
      "POST",
      "/v1/ask-inbox",
      {
        askId,
        originHostId: originHost.key,
        originAgentId: "agent-1",
        orgId,
        expiresAt: futureIso(60 * 60 * 1000),
        ciphertext: sealed.ciphertext,
        nonce: sealed.nonce,
        aad: "plaintext-smuggled-secret-prompt",
        keySlots: slots,
      },
    );
    expect(smuggledAad.status).toBe(400);

    // Wrong orgId or wrong version in aad on POST create is rejected (400).
    const wrongOrgAad = await hostRequest(
      app,
      originHost,
      "POST",
      "/v1/ask-inbox",
      {
        askId,
        originHostId: originHost.key,
        originAgentId: "agent-1",
        orgId,
        expiresAt: futureIso(60 * 60 * 1000),
        ciphertext: sealed.ciphertext,
        nonce: sealed.nonce,
        aad: buildAskInboxAad({
          userId: ALICE,
          orgId: null,
          askId,
          originHostId: originHost.key,
          version: 1,
        }),
        keySlots: slots,
      },
    );
    expect(wrongOrgAad.status).toBe(400);

    // Valid canonical aad succeeds (201).
    const okCreate = await hostRequest(
      app,
      originHost,
      "POST",
      "/v1/ask-inbox",
      {
        askId,
        originHostId: originHost.key,
        originAgentId: "agent-1",
        orgId,
        expiresAt: futureIso(60 * 60 * 1000),
        ciphertext: sealed.ciphertext,
        nonce: sealed.nonce,
        aad: validAadV1,
        keySlots: slots,
      },
    );
    expect(okCreate.status).toBe(201);

    // Wrong version in aad on PATCH edit is rejected (400); exact version 2 succeeds.
    const badEditAad = await hostRequest(
      app,
      originHost,
      "PATCH",
      `/v1/ask-inbox/${askId}`,
      {
        expectedVersion: 1,
        ciphertext: sealed.ciphertext,
        nonce: sealed.nonce,
        aad: validAadV1,
      },
    );
    expect(badEditAad.status).toBe(400);

    const validAadV2 = buildAskInboxAad({
      userId: ALICE,
      orgId,
      askId,
      originHostId: originHost.key,
      version: 2,
    });
    const sealedV2 = await sealAskJson(dek, validAadV2, { question: "v2" });
    const okEdit = await hostRequest(
      app,
      originHost,
      "PATCH",
      `/v1/ask-inbox/${askId}`,
      {
        expectedVersion: 1,
        ciphertext: sealedV2.ciphertext,
        nonce: sealedV2.nonce,
        aad: validAadV2,
      },
    );
    expect(okEdit.status).toBe(200);

    // Arbitrary or wrong-version or wrong-responder answerAad is rejected (400).
    const badAnswerAad = await deviceRequest(
      app,
      phone,
      "PATCH",
      `/v1/ask-inbox/${askId}`,
      {
        expectedVersion: 2,
        status: "answered",
        answerCiphertext: sealedV2.ciphertext,
        answerNonce: sealedV2.nonce,
        answerAad: "smuggled-answer-plaintext",
      },
    );
    expect(badAnswerAad.status).toBe(400);

    const staleVersionAnswerAad = await deviceRequest(
      app,
      phone,
      "PATCH",
      `/v1/ask-inbox/${askId}`,
      {
        expectedVersion: 2,
        status: "answered",
        answerCiphertext: sealedV2.ciphertext,
        answerNonce: sealedV2.nonce,
        answerAad: buildAskInboxAnswerAad({
          userId: ALICE,
          orgId,
          askId,
          originHostId: originHost.key,
          version: 2,
          answeredByDeviceId: phone.key,
        }),
      },
    );
    expect(staleVersionAnswerAad.status).toBe(400);

    const validAnswerAad = buildAskInboxAnswerAad({
      userId: ALICE,
      orgId,
      askId,
      originHostId: originHost.key,
      version: 3,
      answeredByDeviceId: phone.key,
    });
    const sealedAns = await sealAskJson(dek, validAnswerAad, { ok: true });
    const okAns = await deviceRequest(
      app,
      phone,
      "PATCH",
      `/v1/ask-inbox/${askId}`,
      {
        expectedVersion: 2,
        status: "answered",
        answerCiphertext: sealedAns.ciphertext,
        answerNonce: sealedAns.nonce,
        answerAad: validAnswerAad,
      },
    );
    expect(okAns.status).toBe(200);
  });

  it("P0-2: prevents orgId mutation and org laundering on POST upsert", async () => {
    const orgA = "org_alpha";
    const orgB = "org_beta";
    let revokeOrgA = false;
    const seenOrgs: (string | null | undefined)[] = [];

    const extension: ServerExtension = {
      inboxAccess: {
        async authorize(_db, params) {
          seenOrgs.push(params.orgId);
          if (revokeOrgA && params.orgId === orgA) {
            return {
              allowed: false,
              status: 403,
              code: "org_access_denied",
              message: "Org A revoked.",
            };
          }
          return { allowed: true };
        },
      },
    };

    const eeApp = testApp(database, undefined, { extension });
    const host = await registered(eeApp, ALICE, "host");
    const slots: AskInboxKeySlotInput[] = [
      {
        recipientDeviceId: host.key,
        envelopeVersion: 1,
        wrappedDek: makeWrappedDek(1, 0x63),
      },
    ];

    const created = await createSampleAsk(eeApp, {
      userId: ALICE,
      originHost: host,
      orgId: orgA,
      keySlots: slots,
    });
    expect(created.response.status).toBe(201);

    // Attempt to launder orgA -> null or orgA -> orgB via POST upsert is rejected (403).
    revokeOrgA = true;
    const launderToNull = await hostRequest(
      eeApp,
      host,
      "POST",
      "/v1/ask-inbox",
      {
        askId: created.askId,
        originHostId: host.key,
        originAgentId: "agent-chief-01",
        expectedVersion: 1,
        expiresAt: futureIso(60 * 60 * 1000),
        ciphertext: created.reqBody.ciphertext,
        nonce: created.reqBody.nonce,
        aad: buildAskInboxAad({
          userId: ALICE,
          orgId: null,
          askId: created.askId,
          originHostId: host.key,
          version: 2,
        }),
        keySlots: slots,
      },
    );
    expect(launderToNull.status).toBe(403);

    const launderToOrgB = await hostRequest(
      eeApp,
      host,
      "POST",
      "/v1/ask-inbox",
      {
        askId: created.askId,
        originHostId: host.key,
        originAgentId: "agent-chief-01",
        orgId: orgB,
        expectedVersion: 1,
        expiresAt: futureIso(60 * 60 * 1000),
        ciphertext: created.reqBody.ciphertext,
        nonce: created.reqBody.nonce,
        aad: buildAskInboxAad({
          userId: ALICE,
          orgId: orgB,
          askId: created.askId,
          originHostId: host.key,
          version: 2,
        }),
        keySlots: slots,
      },
    );
    expect(launderToOrgB.status).toBe(403);

    // Even keeping orgA fails because inboxAccess checks current.org_id (orgA).
    const sameOrgRevoked = await hostRequest(
      eeApp,
      host,
      "POST",
      "/v1/ask-inbox",
      {
        askId: created.askId,
        originHostId: host.key,
        originAgentId: "agent-chief-01",
        orgId: orgA,
        expectedVersion: 1,
        expiresAt: futureIso(60 * 60 * 1000),
        ciphertext: created.reqBody.ciphertext,
        nonce: created.reqBody.nonce,
        aad: buildAskInboxAad({
          userId: ALICE,
          orgId: orgA,
          askId: created.askId,
          originHostId: host.key,
          version: 2,
        }),
        keySlots: slots,
      },
    );
    expect(sameOrgRevoked.status).toBe(403);
    expect(seenOrgs).toContain(orgA);

    // DB row still has org_id = orgA at version 1.
    const { rows } = await database.pool.query<{
      org_id: string | null;
      version: number;
    }>("select org_id, version from ask_inbox where ask_id = $1", [
      created.askId,
    ]);
    expect(rows[0]).toEqual({ org_id: orgA, version: 1 });
  });

  it("P0-3: enforces origin-host ownership on PATCH and prevents non-origin key slot overwrite", async () => {
    const originHost = await registered(app, ALICE, "host");
    const secondHost = await registered(app, ALICE, "host");
    const phoneA = await registered(app, ALICE, "client");
    const phoneB = await registered(app, ALICE, "client");

    const origPhoneADek = makeWrappedDek(1, 0x71);
    const created = await createSampleAsk(app, {
      userId: ALICE,
      originHost,
      keySlots: [
        {
          recipientDeviceId: originHost.key,
          envelopeVersion: 1,
          wrappedDek: makeWrappedDek(1, 0x70),
        },
        {
          recipientDeviceId: secondHost.key,
          envelopeVersion: 1,
          wrappedDek: makeWrappedDek(1, 0x72),
        },
        {
          recipientDeviceId: phoneA.key,
          envelopeVersion: 1,
          wrappedDek: origPhoneADek,
        },
      ],
    });
    expect(created.response.status).toBe(201);

    // Non-origin device/host CANNOT withdraw, expire, edit expiry, or replace keySlots via PATCH.
    for (const payload of [
      { expectedVersion: 1, status: "withdrawn" },
      { expectedVersion: 1, status: "expired" },
      { expectedVersion: 1, expiresAt: futureIso(48 * 60 * 60 * 1000) },
      {
        expectedVersion: 1,
        keySlots: [
          {
            recipientDeviceId: phoneB.key,
            envelopeVersion: 1,
            wrappedDek: makeWrappedDek(1, 0x73),
          },
        ],
      },
    ]) {
      const rPhone = await deviceRequest(
        app,
        phoneA,
        "PATCH",
        `/v1/ask-inbox/${created.askId}`,
        payload,
      );
      expect(rPhone.status).toBe(403);
      const rSecond = await hostRequest(
        app,
        secondHost,
        "PATCH",
        `/v1/ask-inbox/${created.askId}`,
        payload,
      );
      expect(rSecond.status).toBe(403);
    }

    // In POST /:id/keys, non-origin slot holder (secondHost) CAN insert missing slot for phoneB...
    const newPhoneBDek = makeWrappedDek(1, 0x74);
    const addMissing = await hostRequest(
      app,
      secondHost,
      "POST",
      `/v1/ask-inbox/${created.askId}/keys`,
      {
        keySlots: [
          {
            recipientDeviceId: phoneB.key,
            envelopeVersion: 1,
            wrappedDek: newPhoneBDek,
          },
        ],
      },
    );
    expect(addMissing.status).toBe(200);

    // ...but CANNOT overwrite phoneA's existing slot (403), and phoneA's slot remains unchanged!
    const overwriteAttempt = await hostRequest(
      app,
      secondHost,
      "POST",
      `/v1/ask-inbox/${created.askId}/keys`,
      {
        keySlots: [
          {
            recipientDeviceId: phoneA.key,
            envelopeVersion: 1,
            wrappedDek: makeWrappedDek(1, 0x7f),
          },
        ],
      },
    );
    expect(overwriteAttempt.status).toBe(403);

    const phoneASlot = await body(
      await deviceRequest(app, phoneA, "GET", `/v1/ask-inbox/${created.askId}`),
      "AskInboxItem",
    );
    expect(phoneASlot.keySlots[0]?.wrappedDek).toBe(origPhoneADek);
  });

  it("P0-4: restricts session callers from create, key wrapping, edits, spoofing answeredByDeviceId, and allSlots dumps", async () => {
    const originHost = await registered(app, ALICE, "host");
    const phone = await registered(app, ALICE, "client");
    const aliceSession = await sessionToken(ALICE);

    const created = await createSampleAsk(app, {
      userId: ALICE,
      originHost,
      keySlots: [
        {
          recipientDeviceId: originHost.key,
          envelopeVersion: 1,
          wrappedDek: makeWrappedDek(1, 0x81),
        },
        {
          recipientDeviceId: phone.key,
          envelopeVersion: 1,
          wrappedDek: makeWrappedDek(1, 0x82),
        },
      ],
    });
    expect(created.response.status).toBe(201);

    // Session CANNOT POST /v1/ask-inbox (forging originHostId).
    const sessionCreate = await caller(app)("/v1/ask-inbox", aliceSession, {
      method: "POST",
      json: {
        ...created.reqBody,
        askId: "question-forged-session",
        aad: buildAskInboxAad({
          userId: ALICE,
          askId: "question-forged-session",
          originHostId: originHost.key,
          version: 1,
        }),
      },
    });
    expect(sessionCreate.status).toBe(403);

    // Session CANNOT POST /:id/keys.
    const sessionKeys = await caller(app)(
      `/v1/ask-inbox/${created.askId}/keys`,
      aliceSession,
      {
        method: "POST",
        json: {
          keySlots: [
            {
              recipientDeviceId: phone.key,
              envelopeVersion: 1,
              wrappedDek: makeWrappedDek(1, 0x83),
            },
          ],
        },
      },
    );
    expect(sessionKeys.status).toBe(403);

    // Session GET without deviceId returns keySlots: [] (never allSlots).
    const sessionNoDevice = await body(
      await caller(app)(`/v1/ask-inbox/${created.askId}`, aliceSession),
      "AskInboxItem",
    );
    expect(sessionNoDevice.keySlots).toEqual([]);

    // Session GET with ?deviceId=originHost.key returns ONLY originHost's single slot (never allSlots).
    const sessionOriginDevice = await body(
      await caller(app)(
        `/v1/ask-inbox/${created.askId}?deviceId=${originHost.key}`,
        aliceSession,
      ),
      "AskInboxItem",
    );
    expect(sessionOriginDevice.keySlots).toHaveLength(1);
    expect(sessionOriginDevice.keySlots[0]?.recipientDeviceId).toBe(
      originHost.key,
    );

    // Session CANNOT withdraw or edit ciphertext (403).
    const sessionWithdraw = await caller(app)(
      `/v1/ask-inbox/${created.askId}`,
      aliceSession,
      {
        method: "PATCH",
        json: { expectedVersion: 1, status: "withdrawn" },
      },
    );
    expect(sessionWithdraw.status).toBe(403);

    // Session CAN snooze and unsnooze.
    const sessionSnooze = await caller(app)(
      `/v1/ask-inbox/${created.askId}`,
      aliceSession,
      {
        method: "PATCH",
        json: {
          expectedVersion: 1,
          status: "snoozed",
          snoozedUntil: futureIso(10 * 60 * 1000),
        },
      },
    );
    expect(sessionSnooze.status).toBe(200);

    const sessionUnsnooze = await caller(app)(
      `/v1/ask-inbox/${created.askId}`,
      aliceSession,
      {
        method: "PATCH",
        json: { expectedVersion: 2, status: "open" },
      },
    );
    expect(sessionUnsnooze.status).toBe(200);

    // Session CANNOT spoof answeredByDeviceId on answer (403).
    const spoofAad = buildAskInboxAnswerAad({
      userId: ALICE,
      askId: created.askId,
      originHostId: originHost.key,
      version: 4,
      answeredByDeviceId: phone.key,
    });
    const spoofSealed = await sealAskJson(created.dek, spoofAad, { ok: 1 });
    const sessionSpoof = await caller(app)(
      `/v1/ask-inbox/${created.askId}`,
      aliceSession,
      {
        method: "PATCH",
        json: {
          expectedVersion: 3,
          status: "answered",
          answeredByDeviceId: phone.key,
          answerCiphertext: spoofSealed.ciphertext,
          answerNonce: spoofSealed.nonce,
          answerAad: spoofAad,
        },
      },
    );
    expect(sessionSpoof.status).toBe(403);

    // Session CAN answer with answeredByDeviceId omitted ("session" in answerAad).
    const sessionAnsAad = buildAskInboxAnswerAad({
      userId: ALICE,
      askId: created.askId,
      originHostId: originHost.key,
      version: 4,
      answeredByDeviceId: "session",
    });
    const sessionAnsSealed = await sealAskJson(created.dek, sessionAnsAad, {
      choice: "Web OK",
    });
    const sessionAns = await caller(app)(
      `/v1/ask-inbox/${created.askId}`,
      aliceSession,
      {
        method: "PATCH",
        json: {
          expectedVersion: 3,
          status: "answered",
          answerCiphertext: sessionAnsSealed.ciphertext,
          answerNonce: sessionAnsSealed.nonce,
          answerAad: sessionAnsAad,
        },
      },
    );
    expect(sessionAns.status).toBe(200);
    const ansItem = await body(sessionAns, "AskInboxItem");
    expect(ansItem.answeredByDeviceId).toBeNull();
    expect(ansItem.version).toBe(4);
  });

  it("P0-5: duplicate POST create returns 409 Conflict (same host) or 403 (other host) without Postgres 25P02", async () => {
    const hostA = await registered(app, ALICE, "host");
    const hostB = await registered(app, ALICE, "host");
    const slots: AskInboxKeySlotInput[] = [
      {
        recipientDeviceId: hostA.key,
        envelopeVersion: 1,
        wrappedDek: makeWrappedDek(1, 0x91),
      },
    ];

    const first = await createSampleAsk(app, {
      userId: ALICE,
      originHost: hostA,
      askId: "question-dup-create",
      keySlots: slots,
    });
    expect(first.response.status).toBe(201);

    // Same host re-sending POST without expectedVersion gets clean 409 Conflict (not 500 25P02).
    const dupSameHost = await hostRequest(
      app,
      hostA,
      "POST",
      "/v1/ask-inbox",
      first.reqBody,
    );
    expect(dupSameHost.status).toBe(409);
    const conflict = await body(dupSameHost, "AskInboxConflictError");
    expect(conflict.conflict.askId).toBe("question-dup-create");
    expect(conflict.conflict.expectedVersion).toBe(0);
    expect(conflict.conflict.currentVersion).toBe(1);

    // Different host trying to create the same askId gets 403 Forbidden.
    const dupOtherHost = await createSampleAsk(app, {
      userId: ALICE,
      originHost: hostB,
      askId: "question-dup-create",
      keySlots: [
        {
          recipientDeviceId: hostB.key,
          envelopeVersion: 1,
          wrappedDek: makeWrappedDek(1, 0x92),
        },
      ],
    });
    expect(dupOtherHost.response.status).toBe(403);
  });

  it("P1-1: rejects non-exact wrappedDek envelope sizes and non-canonical base64url", async () => {
    const host = await registered(app, ALICE, "host");

    const v1TooLong = randomBytes(93).toString("base64url");
    const resTooLong = await createSampleAsk(app, {
      userId: ALICE,
      originHost: host,
      keySlots: [
        {
          recipientDeviceId: host.key,
          envelopeVersion: 1,
          wrappedDek: v1TooLong,
        },
      ],
    });
    expect(resTooLong.response.status).toBe(400);

    const v1Valid = new Uint8Array(92);
    const v1NonCanonical = `${Buffer.from(v1Valid).toString("base64url").slice(0, -1)}B`;
    const resNonCanonical = await createSampleAsk(app, {
      userId: ALICE,
      originHost: host,
      keySlots: [
        {
          recipientDeviceId: host.key,
          envelopeVersion: 1,
          wrappedDek: v1NonCanonical,
        },
      ],
    });
    expect(resNonCanonical.response.status).toBe(400);
  });

  it("P1-2 & P1-3: authorizes unsnooze/edit/add_keys distinctly and keys list cache by (orgId, originHostId) including null org", async () => {
    const actionsSeen: {
      action: AskInboxAction;
      orgId: string | null | undefined;
      originHostId: string | undefined;
    }[] = [];
    let blockedHostKey = "";

    const extension: ServerExtension = {
      inboxAccess: {
        async authorize(_db, params) {
          actionsSeen.push({
            action: params.action,
            orgId: params.orgId,
            originHostId: params.originHostId,
          });
          if (
            params.action === "read" &&
            params.originHostId === blockedHostKey
          ) {
            return {
              allowed: false,
              status: 403,
              code: "forbidden",
              message: "Host access denied.",
            };
          }
          return { allowed: true };
        },
      },
    };

    const eeApp = testApp(database, undefined, { extension });
    const hostA = await registered(eeApp, ALICE, "host");
    const hostB = await registered(eeApp, ALICE, "host");
    const phone = await registered(eeApp, ALICE, "client");
    blockedHostKey = hostB.key;

    const askA = await createSampleAsk(eeApp, {
      userId: ALICE,
      originHost: hostA,
      status: "snoozed",
      snoozedUntil: futureIso(60 * 60 * 1000),
      keySlots: [
        {
          recipientDeviceId: hostA.key,
          envelopeVersion: 1,
          wrappedDek: makeWrappedDek(1, 0xa1),
        },
        {
          recipientDeviceId: phone.key,
          envelopeVersion: 1,
          wrappedDek: makeWrappedDek(1, 0xa2),
        },
      ],
    });
    const askB = await createSampleAsk(eeApp, {
      userId: ALICE,
      originHost: hostB,
      keySlots: [
        {
          recipientDeviceId: hostB.key,
          envelopeVersion: 1,
          wrappedDek: makeWrappedDek(1, 0xa3),
        },
        {
          recipientDeviceId: phone.key,
          envelopeVersion: 1,
          wrappedDek: makeWrappedDek(1, 0xa4),
        },
      ],
    });
    expect(askA.response.status).toBe(201);
    expect(askB.response.status).toBe(201);

    // P1-3: personal asks (orgId === null) from hostA vs hostB must be evaluated separately.
    const listed = await body(
      await deviceRequest(eeApp, phone, "GET", "/v1/ask-inbox"),
      "AskInboxListResponse",
    );
    expect(listed.items.map((i) => i.askId)).toEqual([askA.askId]);

    // P1-2: unsnooze must pass action === "unsnooze" to inboxAccess.
    actionsSeen.length = 0;
    const unsnoozeRes = await deviceRequest(
      eeApp,
      phone,
      "PATCH",
      `/v1/ask-inbox/${askA.askId}`,
      { expectedVersion: 1, status: "open" },
    );
    expect(unsnoozeRes.status).toBe(200);
    expect(actionsSeen.map((a) => a.action)).toEqual(["unsnooze"]);

    // P1-2: combined expiresAt + keySlots edit authorizes BOTH "edit" and "add_keys".
    actionsSeen.length = 0;
    const combinedEdit = await hostRequest(
      eeApp,
      hostA,
      "PATCH",
      `/v1/ask-inbox/${askA.askId}`,
      {
        expectedVersion: 2,
        expiresAt: futureIso(48 * 60 * 60 * 1000),
        keySlots: [
          {
            recipientDeviceId: phone.key,
            envelopeVersion: 1,
            wrappedDek: makeWrappedDek(1, 0xa5),
          },
        ],
      },
    );
    expect(combinedEdit.status).toBe(200);
    expect(actionsSeen.map((a) => a.action)).toEqual(["edit", "add_keys"]);
  });

  it("P1-4 & P1-5: sweeper avoids online-host batch starvation, respects Presence.mayBeOnline, and wakes/expires atomically", async () => {
    expect(LAST_SEEN_HEARTBEAT_MS).toBe(15 * 60_000);

    const onlineHost = await registered(app, ALICE, "host");
    const offlineHost = await registered(app, ALICE, "host");

    const onlineAsk = await createSampleAsk(app, {
      userId: ALICE,
      originHost: onlineHost,
      askId: "question-aaa-online",
      keySlots: [
        {
          recipientDeviceId: onlineHost.key,
          envelopeVersion: 1,
          wrappedDek: makeWrappedDek(1, 0xb1),
        },
      ],
    });
    const offlineAsk = await createSampleAsk(app, {
      userId: ALICE,
      originHost: offlineHost,
      askId: "question-zzz-offline",
      keySlots: [
        {
          recipientDeviceId: offlineHost.key,
          envelopeVersion: 1,
          wrappedDek: makeWrappedDek(1, 0xb2),
        },
      ],
    });
    // Also create a snoozed ask whose expires_at ALSO elapsed (hard TTL must win over snooze wake).
    const snoozedAndExpired = await createSampleAsk(app, {
      userId: ALICE,
      originHost: onlineHost,
      askId: "question-snoozed-and-ttl",
      status: "snoozed",
      snoozedUntil: futureIso(5 * 60 * 1000),
      expiresAt: futureIso(10 * 60 * 1000),
      keySlots: [
        {
          recipientDeviceId: onlineHost.key,
          envelopeVersion: 1,
          wrappedDek: makeWrappedDek(1, 0xb3),
        },
      ],
    });
    expect(onlineAsk.response.status).toBe(201);
    expect(offlineAsk.response.status).toBe(201);
    expect(snoozedAndExpired.response.status).toBe(201);

    // Make onlineHost look older than offlineHost so without SQL exclusion batchLimit=1 would starve offlineHost.
    await database.pool.query(
      "update devices set last_seen_at = now() - interval '48 hours' where key = $1",
      [onlineHost.key],
    );
    await database.pool.query(
      "update devices set last_seen_at = now() - interval '26 hours' where key = $1",
      [offlineHost.key],
    );
    await database.pool.query(
      "update ask_inbox set snoozed_until = now() - interval '2 minutes', expires_at = now() - interval '1 minute' where ask_id = $1",
      [snoozedAndExpired.askId],
    );

    // Real Presence instance during startup reconnect window protects BOTH hosts.
    const freshPresence = new Presence({ reconnectMs: 60_000, seenMs: 60_000 });
    const now = new Date();
    freshPresence.attach(
      {
        online: (k) => k === onlineHost.key,
        onlineHostKeys: () => [onlineHost.key],
      },
      now.getTime(),
    );
    const startupSweep = await sweepAskInbox(database.db, log, {
      now,
      batchLimit: 1,
      presence: freshPresence,
    });
    expect(startupSweep.staleHostExpired).toBe(0);
    // Snoozed + expired ask was NOT woken; Tier 3a hard TTL expired it cleanly.
    expect(startupSweep.snoozedWoken).toBe(0);
    expect(startupSweep.ttlExpired).toBe(1);

    // After reconnect window passes, batchLimit=1 excludes onlineHost in SQL and immediately expires offlineHost.
    const steadyPresence = new Presence({ reconnectMs: 0, seenMs: 60_000 });
    const paddedOnlineHosts = [
      ...Array.from({ length: 500 }, (_, i) => `online_pad_${i}`),
      onlineHost.key,
    ];
    steadyPresence.attach(
      {
        online: (k) => k === onlineHost.key,
        onlineHostKeys: () => paddedOnlineHosts,
      },
      now.getTime() - 10_000,
    );
    const steadySweep = await sweepAskInbox(database.db, log, {
      now,
      batchLimit: 1,
      presence: steadyPresence,
    });
    expect(steadySweep.staleHostExpired).toBe(1);

    const onlineAfter = await body(
      await hostRequest(
        app,
        onlineHost,
        "GET",
        `/v1/ask-inbox/${onlineAsk.askId}`,
      ),
      "AskInboxItem",
    );
    const offlineAfter = await body(
      await hostRequest(
        app,
        offlineHost,
        "GET",
        `/v1/ask-inbox/${offlineAsk.askId}`,
      ),
      "AskInboxItem",
    );
    expect(onlineAfter.status).toBe("open");
    expect(offlineAfter.status).toBe("expired");
    expect(offlineAfter.closeReason).toBe("host_stale");
  });

  it("P1-6 & P2-2: handles just-elapsed expiresAt cleanly (409 on active, 200 on withdraw) and enforces bounds/closeReason invariants", async () => {
    const originHost = await registered(app, ALICE, "host");
    const phone = await registered(app, ALICE, "client");
    const slots: AskInboxKeySlotInput[] = [
      {
        recipientDeviceId: originHost.key,
        envelopeVersion: 1,
        wrappedDek: makeWrappedDek(1, 0xc1),
      },
      {
        recipientDeviceId: phone.key,
        envelopeVersion: 1,
        wrappedDek: makeWrappedDek(1, 0xc2),
      },
    ];

    const askActive = await createSampleAsk(app, {
      userId: ALICE,
      originHost,
      askId: "question-just-elapsed-active",
      keySlots: slots,
    });
    const askWithdraw = await createSampleAsk(app, {
      userId: ALICE,
      originHost,
      askId: "question-just-elapsed-withdraw",
      keySlots: slots,
    });
    expect(askActive.response.status).toBe(201);
    expect(askWithdraw.response.status).toBe(201);

    // P2-2: empty no-op PATCH is rejected (400).
    const noopPatch = await hostRequest(
      app,
      originHost,
      "PATCH",
      `/v1/ask-inbox/${askActive.askId}`,
      { expectedVersion: 1 },
    );
    expect(noopPatch.status).toBe(400);

    // P2-2: closeReason on non-terminal or mismatched terminal status is rejected (400).
    const badSnoozeReason = await deviceRequest(
      app,
      phone,
      "PATCH",
      `/v1/ask-inbox/${askActive.askId}`,
      {
        expectedVersion: 1,
        status: "snoozed",
        snoozedUntil: futureIso(5 * 60 * 1000),
        closeReason: "user_withdrawn",
      },
    );
    expect(badSnoozeReason.status).toBe(400);

    const badWithdrawReason = await hostRequest(
      app,
      originHost,
      "PATCH",
      `/v1/ask-inbox/${askActive.askId}`,
      {
        expectedVersion: 1,
        status: "withdrawn",
        closeReason: "user_answered",
      },
    );
    expect(badWithdrawReason.status).toBe(400);

    // P2-2: query parameter maxLength bounds rejected with 400.
    const longCursor = await hostRequest(
      app,
      originHost,
      "GET",
      `/v1/ask-inbox?cursor=${"a".repeat(513)}`,
    );
    expect(longCursor.status).toBe(400);
    const longStatus = await hostRequest(
      app,
      originHost,
      "GET",
      `/v1/ask-inbox?status=${"a".repeat(65)}`,
    );
    expect(longStatus.status).toBe(400);
    const longOrg = await hostRequest(
      app,
      originHost,
      "GET",
      `/v1/ask-inbox?orgId=${"a".repeat(129)}`,
    );
    expect(longOrg.status).toBe(400);

    // P1-6: backdate both asks' expires_at by 5 seconds before sweeper runs.
    await database.pool.query(
      "update ask_inbox set expires_at = now() - interval '5 seconds' where ask_id in ($1, $2)",
      [askActive.askId, askWithdraw.askId],
    );

    // Answering an elapsed ask returns 409 Conflict (with expired state), NOT 400.
    const ansAad = buildAskInboxAnswerAad({
      userId: ALICE,
      askId: askActive.askId,
      originHostId: originHost.key,
      version: 2,
      answeredByDeviceId: phone.key,
    });
    const ansSealed = await sealAskJson(askActive.dek, ansAad, { ok: true });
    const elapsedAns = await deviceRequest(
      app,
      phone,
      "PATCH",
      `/v1/ask-inbox/${askActive.askId}`,
      {
        expectedVersion: 1,
        status: "answered",
        answerCiphertext: ansSealed.ciphertext,
        answerNonce: ansSealed.nonce,
        answerAad: ansAad,
      },
    );
    expect(elapsedAns.status).toBe(409);
    const elapsedConflict = await body(elapsedAns, "AskInboxConflictError");
    expect(elapsedConflict.conflict.currentStatus).toBe("expired");
    expect(elapsedConflict.conflict.closeReason).toBe("ttl_expired");
    expect(elapsedConflict.conflict.currentVersion).toBe(2);

    // Origin host withdrawing a just-elapsed ask succeeds cleanly (200).
    const elapsedWithdraw = await hostRequest(
      app,
      originHost,
      "PATCH",
      `/v1/ask-inbox/${askWithdraw.askId}`,
      { expectedVersion: 1, status: "withdrawn" },
    );
    expect(elapsedWithdraw.status).toBe(200);
    const withdrawnItem = await body(elapsedWithdraw, "AskInboxItem");
    expect(withdrawnItem.status).toBe("withdrawn");
    expect(withdrawnItem.closeReason).toBe("user_withdrawn");

    // P2-2: adding a 129th key slot to an ask is rejected (400).
    const extraDevices: string[] = [];
    for (let i = 0; i < 127; i += 1) {
      extraDevices.push(randomBytes(32).toString("hex"));
    }
    for (let i = 0; i < 126; i += 1) {
      const devKey = extraDevices[i] ?? "";
      await database.pool.query(
        "insert into ask_inbox_keys (user_id, ask_id, recipient_device_id, recipient_role, envelope_version, wrapped_dek) values ($1, $2, $3, 'client', 1, $4)",
        [ALICE, askWithdraw.askId, devKey, makeWrappedDek(1, 0xc3)],
      );
    }
    // Register the 129th device on Alice's account and try to add its slot.
    const extraPhone = await registered(app, ALICE, "client");
    const overflowSlots = await hostRequest(
      app,
      originHost,
      "POST",
      `/v1/ask-inbox/${askWithdraw.askId}/keys`,
      {
        keySlots: [
          {
            recipientDeviceId: extraPhone.key,
            envelopeVersion: 1,
            wrappedDek: makeWrappedDek(1, 0xc4),
          },
        ],
      },
    );
    expect(overflowSlots.status).toBe(400);
  });

  it("Re-audit P1-1 & P1-3: LiveSocket pong invokes onPong to refresh devices.last_seen_at and Hub.onlineHostKeys excludes non-hosts", async () => {
    api = await runApi(database, {
      lastSeenHeartbeatMs: 60,
      lastSeenFlushMs: 0,
    });
    const host = await registered(api.app, ALICE, "host");
    const phone = await registered(api.app, ALICE, "client");

    const liveHost = await hostPeer(api.url, host);
    const livePhone = await clientPeer(api.url, phone, ALICE);
    const liveWeb = await webPeer(api.url, ALICE);
    peers.push(liveHost, livePhone, liveWeb);

    await Promise.all([
      liveHost.until("ready"),
      livePhone.until("ready"),
      liveWeb.until("ready"),
    ]);

    // P1-3: Hub.onlineHostKeys() includes only connected hosts, never phones or web sessions.
    expect(api.live.hub.onlineHostKeys()).toEqual([host.key]);

    await api.live.flush();
    const initialRow = await database.pool.query<{ last_seen_at: Date }>(
      "select last_seen_at from devices where key = $1",
      [host.key],
    );
    const t0 = initialRow.rows[0]?.last_seen_at;
    expect(t0).toBeInstanceOf(Date);

    // Immediate pong inside the 60ms heartbeat throttle does not advance last_seen_at.
    liveHost.send({ type: "pong" });
    liveWeb.send({ type: "pong" });
    await new Promise((resolve) => setTimeout(resolve, 15));
    await api.live.flush();
    const throttledRow = await database.pool.query<{ last_seen_at: Date }>(
      "select last_seen_at from devices where key = $1",
      [host.key],
    );
    expect(throttledRow.rows[0]?.last_seen_at.getTime()).toBe(t0?.getTime());

    // After the heartbeat interval elapses, pong triggers ChallengedSocket -> LiveSocket.onPong -> lastSeen.touch.
    await new Promise((resolve) => setTimeout(resolve, 80));
    liveHost.send({ type: "pong" });
    await new Promise((resolve) => setTimeout(resolve, 30));
    await api.live.flush();
    const refreshedRow = await database.pool.query<{ last_seen_at: Date }>(
      "select last_seen_at from devices where key = $1",
      [host.key],
    );
    const t1 = refreshedRow.rows[0]?.last_seen_at;
    expect(t1).toBeInstanceOf(Date);
    if (!t0 || !t1) throw new Error("expected last_seen_at timestamps");
    expect(t1.getTime()).toBeGreaterThan(t0.getTime());
  });

  it("Re-audit P1-2: concurrent PATCH CAS races return 409 Conflict instead of 400 or 403", async () => {
    const originHost = await registered(app, ALICE, "host");
    const phone = await registered(app, ALICE, "client");
    const slots: AskInboxKeySlotInput[] = [
      {
        recipientDeviceId: originHost.key,
        envelopeVersion: 1,
        wrappedDek: makeWrappedDek(1, 0xd1),
      },
      {
        recipientDeviceId: phone.key,
        envelopeVersion: 1,
        wrappedDek: makeWrappedDek(1, 0xd2),
      },
    ];

    // Race 1a: Origin host edits ciphertext/expiresAt after phone answered -> 409 Conflict.
    const ask1a = await createSampleAsk(app, {
      userId: ALICE,
      originHost,
      askId: "question-race-1a",
      keySlots: slots,
    });
    const ansAad1a = buildAskInboxAnswerAad({
      userId: ALICE,
      askId: ask1a.askId,
      originHostId: originHost.key,
      version: 2,
      answeredByDeviceId: phone.key,
    });
    const ans1a = await sealAskJson(ask1a.dek, ansAad1a, { choice: "Yes" });
    expect(
      (
        await deviceRequest(
          app,
          phone,
          "PATCH",
          `/v1/ask-inbox/${ask1a.askId}`,
          {
            expectedVersion: 1,
            status: "answered",
            answerCiphertext: ans1a.ciphertext,
            answerNonce: ans1a.nonce,
            answerAad: ansAad1a,
          },
        )
      ).status,
    ).toBe(200);

    const editAad1a = buildAskInboxAad({
      userId: ALICE,
      askId: ask1a.askId,
      originHostId: originHost.key,
      version: 2,
    });
    const edited1a = await sealAskJson(ask1a.dek, editAad1a, {
      question: "Updated prompt",
    });
    const staleEditRes = await hostRequest(
      app,
      originHost,
      "PATCH",
      `/v1/ask-inbox/${ask1a.askId}`,
      {
        expectedVersion: 1,
        ciphertext: edited1a.ciphertext,
        nonce: edited1a.nonce,
        aad: editAad1a,
      },
    );
    expect(staleEditRes.status).toBe(409);
    const staleEditConflict = await body(staleEditRes, "AskInboxConflictError");
    expect(staleEditConflict.conflict).toMatchObject({
      askId: ask1a.askId,
      expectedVersion: 1,
      currentVersion: 2,
      currentStatus: "answered",
    });

    // Race 1b: Origin host edits expiresAt after sweeper expired -> 409 Conflict.
    const ask1b = await createSampleAsk(app, {
      userId: ALICE,
      originHost,
      askId: "question-race-1b",
      keySlots: slots,
    });
    await database.pool.query(
      "update ask_inbox set expires_at = now() - interval '1 minute' where ask_id = $1",
      [ask1b.askId],
    );
    const sweep1b = await sweepAskInbox(database.db, log);
    expect(sweep1b.ttlExpired).toBe(1);

    const staleExpiryRes = await hostRequest(
      app,
      originHost,
      "PATCH",
      `/v1/ask-inbox/${ask1b.askId}`,
      {
        expectedVersion: 1,
        expiresAt: futureIso(60 * 60 * 1000),
      },
    );
    expect(staleExpiryRes.status).toBe(409);
    const staleExpiryConflict = await body(
      staleExpiryRes,
      "AskInboxConflictError",
    );
    expect(staleExpiryConflict.conflict).toMatchObject({
      askId: ask1b.askId,
      expectedVersion: 1,
      currentVersion: 2,
      currentStatus: "expired",
    });

    // Race 2: Phone sends unsnooze (status: "open") after sweeper woke or another device answered -> 409 Conflict.
    const ask2 = await createSampleAsk(app, {
      userId: ALICE,
      originHost,
      askId: "question-race-2",
      keySlots: slots,
    });
    // Matching-version status: "open" on an already-open ask is still 400.
    const noopOpenRes = await deviceRequest(
      app,
      phone,
      "PATCH",
      `/v1/ask-inbox/${ask2.askId}`,
      { expectedVersion: 1, status: "open" },
    );
    expect(noopOpenRes.status).toBe(400);

    // Snooze to v2, then let sweeper wake to v3.
    expect(
      (
        await deviceRequest(
          app,
          phone,
          "PATCH",
          `/v1/ask-inbox/${ask2.askId}`,
          {
            expectedVersion: 1,
            status: "snoozed",
            snoozedUntil: futureIso(5 * 60 * 1000),
          },
        )
      ).status,
    ).toBe(200);
    await database.pool.query(
      "update ask_inbox set snoozed_until = now() - interval '1 minute' where ask_id = $1",
      [ask2.askId],
    );
    const sweep2 = await sweepAskInbox(database.db, log);
    expect(sweep2.snoozedWoken).toBe(1);

    const staleUnsnoozeRes = await deviceRequest(
      app,
      phone,
      "PATCH",
      `/v1/ask-inbox/${ask2.askId}`,
      { expectedVersion: 2, status: "open" },
    );
    expect(staleUnsnoozeRes.status).toBe(409);
    const staleUnsnoozeConflict = await body(
      staleUnsnoozeRes,
      "AskInboxConflictError",
    );
    expect(staleUnsnoozeConflict.conflict).toMatchObject({
      askId: ask2.askId,
      expectedVersion: 2,
      currentVersion: 3,
      currentStatus: "open",
    });

    // Race 3: Phone sends snoozedUntil reschedule after unsnooze, after answer, or after withdraw -> 409 Conflict (never 400 or 403).
    // Matching-version snoozedUntil without status: "snoozed" on an open ask is still 400.
    const badSnoozedUntilOpen = await deviceRequest(
      app,
      phone,
      "PATCH",
      `/v1/ask-inbox/${ask2.askId}`,
      { expectedVersion: 3, snoozedUntil: futureIso(10 * 60 * 1000) },
    );
    expect(badSnoozedUntilOpen.status).toBe(400);

    // Stale snoozedUntil (expectedVersion 2 vs current v3 open) -> 409 Conflict.
    const staleRescheduleAfterWake = await deviceRequest(
      app,
      phone,
      "PATCH",
      `/v1/ask-inbox/${ask2.askId}`,
      { expectedVersion: 2, snoozedUntil: futureIso(10 * 60 * 1000) },
    );
    expect(staleRescheduleAfterWake.status).toBe(409);
    const wakeConflict = await body(
      staleRescheduleAfterWake,
      "AskInboxConflictError",
    );
    expect(wakeConflict.conflict).toMatchObject({
      askId: ask2.askId,
      expectedVersion: 2,
      currentVersion: 3,
      currentStatus: "open",
    });

    // Origin host withdraws ask2 to v4; phone's stale snoozedUntil gets 409 Conflict (not 403).
    expect(
      (
        await hostRequest(
          app,
          originHost,
          "PATCH",
          `/v1/ask-inbox/${ask2.askId}`,
          { expectedVersion: 3, status: "withdrawn" },
        )
      ).status,
    ).toBe(200);
    const staleRescheduleAfterWithdraw = await deviceRequest(
      app,
      phone,
      "PATCH",
      `/v1/ask-inbox/${ask2.askId}`,
      { expectedVersion: 2, snoozedUntil: futureIso(10 * 60 * 1000) },
    );
    expect(staleRescheduleAfterWithdraw.status).toBe(409);
    const withdrawConflict = await body(
      staleRescheduleAfterWithdraw,
      "AskInboxConflictError",
    );
    expect(withdrawConflict.conflict).toMatchObject({
      askId: ask2.askId,
      expectedVersion: 2,
      currentVersion: 4,
      currentStatus: "withdrawn",
    });
  });

  it("Re-audit P2-1: concurrent POST /:id/keys serializes via FOR UPDATE and enforces the 128-slot cap", async () => {
    const originHost = await registered(app, ALICE, "host");
    const phoneA = await registered(app, ALICE, "client");
    const phoneB = await registered(app, ALICE, "client");

    const ask = await createSampleAsk(app, {
      userId: ALICE,
      originHost,
      askId: "question-concurrent-key-cap",
      keySlots: [
        {
          recipientDeviceId: originHost.key,
          envelopeVersion: 1,
          wrappedDek: makeWrappedDek(1, 0xe1),
        },
      ],
    });
    expect(ask.response.status).toBe(201);

    // Pre-populate 126 more slots so total is 127 (1 remaining before cap of 128).
    for (let i = 0; i < 126; i += 1) {
      const devKey = randomBytes(32).toString("hex");
      await database.pool.query(
        "insert into ask_inbox_keys (user_id, ask_id, recipient_device_id, recipient_role, envelope_version, wrapped_dek) values ($1, $2, $3, 'client', 1, $4)",
        [ALICE, ask.askId, devKey, makeWrappedDek(1, 0xe2)],
      );
    }

    const [resA, resB] = await Promise.all([
      hostRequest(app, originHost, "POST", `/v1/ask-inbox/${ask.askId}/keys`, {
        keySlots: [
          {
            recipientDeviceId: phoneA.key,
            envelopeVersion: 1,
            wrappedDek: makeWrappedDek(1, 0xe3),
          },
        ],
      }),
      hostRequest(app, originHost, "POST", `/v1/ask-inbox/${ask.askId}/keys`, {
        keySlots: [
          {
            recipientDeviceId: phoneB.key,
            envelopeVersion: 1,
            wrappedDek: makeWrappedDek(1, 0xe4),
          },
        ],
      }),
    ]);

    const statuses = [resA.status, resB.status].sort((a, b) => a - b);
    expect(statuses).toEqual([200, 400]);

    const countRow = await database.pool.query<{ count: string }>(
      "select count(*)::text as count from ask_inbox_keys where user_id = $1 and ask_id = $2",
      [ALICE, ask.askId],
    );
    expect(Number(countRow.rows[0]?.count ?? 0)).toBe(128);
  });
});
