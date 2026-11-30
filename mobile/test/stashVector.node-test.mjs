import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";

const vector = JSON.parse(
  readFileSync(
    new URL("../../server/protocol/vectors/stash.json", import.meta.url),
    "utf8",
  ),
);
const rules = readFileSync(
  new URL("../ios/Shared/Stash/StashRules.swift", import.meta.url),
  "utf8",
);

test("sends the stash upload headers the vector says", () => {
  for (const header of Object.values(vector.headers)) {
    assert.ok(rules.includes(`"${header}"`), `missing header ${header}`);
  }
});

test("keeps to the stash upload limits the vector says", () => {
  const bytes = /mostBytes: Int64 = (\d+) \* 1024 \* 1024/.exec(rules)?.[1];
  assert.equal(Number(bytes) * 1024 * 1024, vector.maxFileBytes);
  assert.ok(rules.includes(`mostText = ${vector.maxText}`));
});
