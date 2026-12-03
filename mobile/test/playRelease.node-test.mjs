import assert from "node:assert/strict";
import test from "node:test";

import {
  FIRST_ROLLOUT,
  releaseNotes,
  track,
  trackRelease,
  widened,
} from "../scripts/play-release.mjs";

test("sends a nightly to testers at once and a stable release to a share of production phones", () => {
  assert.equal(track("0.5.0-nightly.3"), "alpha");
  assert.deepEqual(
    {
      status: trackRelease("0.5.0-nightly.3", 50003, "notes").status,
      versionCodes: trackRelease("0.5.0-nightly.3", 50003, "notes")
        .versionCodes,
    },
    { status: "completed", versionCodes: ["50003"] },
  );
  assert.equal(track("0.5.0"), "production");
  const stable = trackRelease("0.5.0", 50099, "notes");
  assert.equal(stable.status, "inProgress");
  assert.equal(stable.userFraction, FIRST_ROLLOUT);
  assert.ok(FIRST_ROLLOUT < 1);
});

test("widens the release rolling out, and finishes it at every phone", () => {
  const done = { name: "0.4.0", status: "completed", versionCodes: ["40099"] };
  const rolling = {
    name: "0.5.0",
    status: "inProgress",
    userFraction: 0.1,
    versionCodes: ["50099"],
  };
  assert.deepEqual(widened([done, rolling], 0.5), [
    done,
    { ...rolling, userFraction: 0.5 },
  ]);
  assert.deepEqual(JSON.parse(JSON.stringify(widened([done, rolling], 1))), [
    { name: "0.5.0", status: "completed", versionCodes: ["50099"] },
  ]);
});

test("refuses to narrow a rollout, a share outside 0 to 1, or a track with nothing rolling out", () => {
  const rolling = {
    name: "0.5.0",
    status: "inProgress",
    userFraction: 0.5,
    versionCodes: ["50099"],
  };
  assert.throws(() => widened([rolling], 0.2), /already reaches/);
  assert.throws(() => widened([rolling], 2), /between 0 and 1/);
  assert.throws(() => widened([rolling], Number.NaN), /between 0 and 1/);
  assert.throws(
    () => widened([{ ...rolling, status: "completed" }], 0.8),
    /No production release/,
  );
});

test("takes notes only for the version being released, in plain text", () => {
  assert.equal(
    releaseNotes("0.5.0", "# 0.5.0\n\nFaster sign-in."),
    "Faster sign-in.",
  );
  assert.throws(
    () => releaseNotes("0.5.1", "# 0.5.0\n\nFaster sign-in."),
    /not 0.5.1/,
  );
  assert.throws(
    () => releaseNotes("0.5.0", "# 0.5.0\n\n**Faster** sign-in."),
    /plain text/,
  );
});
