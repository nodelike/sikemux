import { describe, expect, it } from "vitest";

import {
  ASK_INBOX_EVENT_TYPE,
  ASK_INBOX_STORE_COMPAT_VERSIONS,
  buildAskInboxAad,
  buildAskInboxAnswerAad,
  findForbiddenPlaintextFields,
  isAskInboxActive,
  isAskInboxTerminal,
  isValidAskInboxEnvelopeFormat,
  parseAskInboxSyncReceipt,
} from "../src/ask-inbox.ts";
import type { AccountEvent } from "../src/index.ts";

function fakeEnvelope(bytes: Uint8Array): string {
  return Buffer.from(bytes).toString("base64url");
}

describe("ask-inbox protocol helpers", () => {
  it("builds deterministic canonical AAD strings for ask and answer ciphertexts", () => {
    const hostKey = "a".repeat(64);
    const deviceKey = "b".repeat(64);
    expect(
      buildAskInboxAad({
        userId: "user_1",
        askId: "question-1",
        originHostId: hostKey,
        version: 1,
      }),
    ).toBe(`sikemux-ask-inbox-v1|user_1|question-1|${hostKey}|1`);

    expect(
      buildAskInboxAnswerAad({
        userId: "user_1",
        askId: "question-1",
        originHostId: hostKey,
        version: 2,
        answeredByDeviceId: deviceKey,
      }),
    ).toBe(`sikemux-ask-answer-v1|user_1|question-1|${hostKey}|2|${deviceKey}`);
  });

  it("validates sikemux-crypto v1, v2, and hybrid v3 wrapped DEK envelope formats", () => {
    const v1Valid = fakeEnvelope(new Uint8Array(32 + 12 + 16 + 32));
    const v1TooShort = fakeEnvelope(new Uint8Array(30));
    expect(isValidAskInboxEnvelopeFormat(v1Valid, 1)).toBe(true);
    expect(isValidAskInboxEnvelopeFormat(v1TooShort, 1)).toBe(false);

    const v2Valid = fakeEnvelope(new Uint8Array(32 + 32 + 12 + 16 + 32));
    const v2TooShort = fakeEnvelope(new Uint8Array(32 + 12 + 16 + 31));
    expect(isValidAskInboxEnvelopeFormat(v2Valid, 2)).toBe(true);
    expect(isValidAskInboxEnvelopeFormat(v2TooShort, 2)).toBe(false);

    const v3Bytes = new Uint8Array(1 + 32 + 32 + 1088 + 12 + 16 + 32);
    v3Bytes[0] = 0x03;
    expect(isValidAskInboxEnvelopeFormat(fakeEnvelope(v3Bytes), 3)).toBe(true);

    const v3BadHeader = new Uint8Array(v3Bytes);
    v3BadHeader[0] = 0x02;
    expect(isValidAskInboxEnvelopeFormat(fakeEnvelope(v3BadHeader), 3)).toBe(
      false,
    );
    expect(isValidAskInboxEnvelopeFormat(v1Valid, 3)).toBe(false);
    expect(isValidAskInboxEnvelopeFormat(v1Valid, 4)).toBe(false);
  });

  it("parses ask_inbox.changed AccountEvent live sync receipts and ignores others", () => {
    const event: AccountEvent = {
      id: 42,
      type: ASK_INBOX_EVENT_TYPE,
      at: "2026-12-31T04:00:00.000Z",
      askId: "question-42",
      askVersion: 3,
      askStatus: "answered",
    };
    expect(parseAskInboxSyncReceipt(event)).toEqual({
      eventId: 42,
      type: "ask_inbox.changed",
      askId: "question-42",
      version: 3,
      status: "answered",
      at: "2026-12-31T04:00:00.000Z",
    });

    expect(
      parseAskInboxSyncReceipt({
        id: 43,
        type: "vault.changed",
        at: "2026-12-31T04:00:00.000Z",
      }),
    ).toBeNull();

    expect(
      parseAskInboxSyncReceipt({
        id: 44,
        type: ASK_INBOX_EVENT_TYPE,
        at: "2026-12-31T04:00:00.000Z",
        askId: "question-44",
      }),
    ).toBeNull();
  });

  it("classifies active vs terminal statuses, plaintext field guard, and store compat versions", () => {
    expect(isAskInboxActive("open")).toBe(true);
    expect(isAskInboxActive("snoozed")).toBe(true);
    expect(isAskInboxActive("answered")).toBe(false);
    expect(isAskInboxTerminal("answered")).toBe(true);
    expect(isAskInboxTerminal("withdrawn")).toBe(true);
    expect(isAskInboxTerminal("expired")).toBe(true);
    expect(isAskInboxTerminal("open")).toBe(false);

    expect(
      findForbiddenPlaintextFields({
        askId: "q1",
        question: "Deploy now?",
        choices: ["Yes", "No"],
      }),
    ).toEqual(["question", "choices"]);

    expect(ASK_INBOX_STORE_COMPAT_VERSIONS).toEqual(["0.2.0", "0.2.4"]);
  });
});
