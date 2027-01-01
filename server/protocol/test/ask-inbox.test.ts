import { describe, expect, it } from "vitest";

import {
  ASK_INBOX_EVENT_TYPE,
  ASK_INBOX_STORE_COMPAT_VERSIONS,
  ASK_INBOX_WRAP_V1_BYTES,
  ASK_INBOX_WRAP_V2_BYTES,
  ASK_INBOX_WRAP_V3_BYTES,
  buildAskInboxAad,
  buildAskInboxAnswerAad,
  findForbiddenPlaintextFields,
  isAskInboxActive,
  isAskInboxTerminal,
  isValidAskInboxAnswerAad,
  isValidAskInboxEnvelopeFormat,
  isValidAskInboxItemAad,
  parseAskInboxSyncReceipt,
} from "../src/ask-inbox.ts";
import type { AccountEvent } from "../src/index.ts";

function fakeEnvelope(bytes: Uint8Array): string {
  return Buffer.from(bytes).toString("base64url");
}

describe("ask-inbox protocol helpers", () => {
  it("builds deterministic canonical AAD strings with orgId binding and rejects separators", () => {
    const hostKey = "a".repeat(64);
    const deviceKey = "b".repeat(64);
    expect(
      buildAskInboxAad({
        userId: "user_1",
        askId: "question-1",
        originHostId: hostKey,
        version: 1,
      }),
    ).toBe(`sikemux-ask-inbox-v1|user_1||question-1|${hostKey}|1`);

    expect(
      buildAskInboxAad({
        userId: "user_1",
        orgId: "org_abc",
        askId: "question-1",
        originHostId: hostKey,
        version: 2,
      }),
    ).toBe(`sikemux-ask-inbox-v1|user_1|org_abc|question-1|${hostKey}|2`);

    expect(
      buildAskInboxAnswerAad({
        userId: "user_1",
        orgId: "org_abc",
        askId: "question-1",
        originHostId: hostKey,
        version: 3,
        answeredByDeviceId: deviceKey,
      }),
    ).toBe(
      `sikemux-ask-answer-v1|user_1|org_abc|question-1|${hostKey}|3|${deviceKey}`,
    );

    expect(
      buildAskInboxAnswerAad({
        userId: "user_1",
        orgId: null,
        askId: "question-1",
        originHostId: hostKey,
        version: 2,
        answeredByDeviceId: "session",
      }),
    ).toBe(`sikemux-ask-answer-v1|user_1||question-1|${hostKey}|2|session`);

    expect(() =>
      buildAskInboxAad({
        userId: "user|injected",
        askId: "question-1",
        originHostId: hostKey,
        version: 1,
      }),
    ).toThrow(RangeError);

    expect(() =>
      buildAskInboxAad({
        userId: "user_1",
        orgId: "org|evil",
        askId: "question-1",
        originHostId: hostKey,
        version: 1,
      }),
    ).toThrow(RangeError);
  });

  it("verifies item and answer AADs including snooze/unsnooze lifecycle version bumps", () => {
    const hostKey = "a".repeat(64);
    const deviceKey = "b".repeat(64);
    const bodyAadV1 = buildAskInboxAad({
      userId: "user_1",
      orgId: "org_1",
      askId: "question-1",
      originHostId: hostKey,
      version: 1,
    });

    // Valid at creation (v1) and after snooze/unsnooze (v2, v3) without re-encryption.
    expect(
      isValidAskInboxItemAad({
        userId: "user_1",
        orgId: "org_1",
        askId: "question-1",
        originHostId: hostKey,
        version: 1,
        aad: bodyAadV1,
      }),
    ).toBe(true);
    expect(
      isValidAskInboxItemAad({
        userId: "user_1",
        orgId: "org_1",
        askId: "question-1",
        originHostId: hostKey,
        version: 3,
        aad: bodyAadV1,
      }),
    ).toBe(true);

    // Rejects mismatched orgId or body version greater than item.version.
    expect(
      isValidAskInboxItemAad({
        userId: "user_1",
        orgId: null,
        askId: "question-1",
        originHostId: hostKey,
        version: 1,
        aad: bodyAadV1,
      }),
    ).toBe(false);
    expect(
      isValidAskInboxItemAad({
        userId: "user_1",
        orgId: "org_1",
        askId: "question-1",
        originHostId: hostKey,
        version: 1,
        aad: buildAskInboxAad({
          userId: "user_1",
          orgId: "org_1",
          askId: "question-1",
          originHostId: hostKey,
          version: 2,
        }),
      }),
    ).toBe(false);

    const answerAad = buildAskInboxAnswerAad({
      userId: "user_1",
      orgId: "org_1",
      askId: "question-1",
      originHostId: hostKey,
      version: 4,
      answeredByDeviceId: deviceKey,
    });
    expect(
      isValidAskInboxAnswerAad({
        userId: "user_1",
        orgId: "org_1",
        askId: "question-1",
        originHostId: hostKey,
        version: 4,
        answeredByDeviceId: deviceKey,
        answerAad,
      }),
    ).toBe(true);
    expect(
      isValidAskInboxAnswerAad({
        userId: "user_1",
        orgId: "org_1",
        askId: "question-1",
        originHostId: hostKey,
        version: 4,
        answeredByDeviceId: null,
        answerAad,
      }),
    ).toBe(false);
  });

  it("enforces exact sikemux-crypto v1 (92 B), v2 (124 B), and v3 (1213 B) canonical base64url envelopes", () => {
    expect(ASK_INBOX_WRAP_V1_BYTES).toBe(92);
    expect(ASK_INBOX_WRAP_V2_BYTES).toBe(124);
    expect(ASK_INBOX_WRAP_V3_BYTES).toBe(1213);

    const v1Valid = fakeEnvelope(new Uint8Array(92));
    expect(isValidAskInboxEnvelopeFormat(v1Valid, 1)).toBe(true);
    expect(
      isValidAskInboxEnvelopeFormat(fakeEnvelope(new Uint8Array(91)), 1),
    ).toBe(false);
    expect(
      isValidAskInboxEnvelopeFormat(fakeEnvelope(new Uint8Array(93)), 1),
    ).toBe(false);
    // Reject non-canonical trailing unused bits (last char 'B' has bit 0 set on remainder 3).
    const v1NonCanonical = `${v1Valid.slice(0, -1)}B`;
    expect(isValidAskInboxEnvelopeFormat(v1NonCanonical, 1)).toBe(false);

    const v2Valid = fakeEnvelope(new Uint8Array(124));
    expect(isValidAskInboxEnvelopeFormat(v2Valid, 2)).toBe(true);
    expect(
      isValidAskInboxEnvelopeFormat(fakeEnvelope(new Uint8Array(123)), 2),
    ).toBe(false);
    expect(
      isValidAskInboxEnvelopeFormat(fakeEnvelope(new Uint8Array(125)), 2),
    ).toBe(false);
    // Reject non-canonical trailing unused bits (remainder 2 -> lower 4 bits must be 0).
    const v2NonCanonical = `${v2Valid.slice(0, -1)}B`;
    expect(isValidAskInboxEnvelopeFormat(v2NonCanonical, 2)).toBe(false);

    const v3Bytes = new Uint8Array(1213);
    v3Bytes[0] = 0x03;
    expect(isValidAskInboxEnvelopeFormat(fakeEnvelope(v3Bytes), 3)).toBe(true);

    const v3TooShort = new Uint8Array(1212);
    v3TooShort[0] = 0x03;
    expect(isValidAskInboxEnvelopeFormat(fakeEnvelope(v3TooShort), 3)).toBe(
      false,
    );
    const v3TooLong = new Uint8Array(1214);
    v3TooLong[0] = 0x03;
    expect(isValidAskInboxEnvelopeFormat(fakeEnvelope(v3TooLong), 3)).toBe(
      false,
    );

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
