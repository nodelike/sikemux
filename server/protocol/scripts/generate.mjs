// Writes the generated protocol files, or with --check fails when any of them is stale.
import { mkdir, readdir, readFile, writeFile } from "node:fs/promises";
import { dirname, join, relative, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import prettier from "prettier";

import {
  bundle,
  client,
  collect,
  HEADER,
  kotlin,
  reachable,
  rust,
  SchemaError,
  swift,
  typescript,
} from "./generator.mjs";

const protocol = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const repo = resolve(protocol, "../..");
const check = process.argv.includes("--check");

async function readJson(path) {
  return JSON.parse(await readFile(path, "utf8"));
}

async function format(text, path) {
  const options = await prettier.resolveConfig(path);
  return prettier.format(text, { ...options, filepath: path });
}

/**
 * The definitions the phone's Rust names, generated into sikemux-wire. Every other one goes in
 * sikemux-core, so a change to it leaves the phone's native code, and its over-the-air updates,
 * alone. Those fixtures go in fixtures-core, which the core's own contract test reads.
 */
const PHONE_RUST = new Set([
  "AppVersion",
  "ChannelVersions",
  "DeviceKey",
  "JoinTicket",
  "MinimumVersions",
  "Network",
  "Relay",
  "RevokeReason",
]);
/**
 * Fields of PHONE_RUST definitions the phone does not act on. Leaving them out keeps its native code,
 * and so its over-the-air updates, as they are; the core reads them with its own types.
 */
const PHONE_RUST_OMITS = { Network: ["flags"] };
/**
 * The definitions the iPhone app reads and sends, generated into Swift with everything they refer
 * to. Its own names for other things, in SWIFT_RENAMED, take the Wire prefix here.
 */
const PHONE_SWIFT = [
  "Account",
  "AccountDeletionRequest",
  "Challenge",
  "Device",
  "DeviceList",
  "DeviceRegistration",
  "ApiError",
  "FoldCatch",
  "FoldCatchRequest",
  "FoldIntent",
  "FoldPreview",
  "FoldSecret",
  "FoldStart",
  "JoinRequest",
  "JoinTicket",
  "LiveAck",
  "LiveCloseCode",
  "LiveHello",
  "LivePong",
  "LiveServerMessage",
  "Network",
  "PendingHost",
  "PushTokenRegistration",
  "PushTokenState",
  "ReviewAccount",
  "ReviewSignIn",
  "ReviewSignInRequest",
  "ShareClientMessage",
  "ShareCloseCode",
  "ShareServerMessage",
  "StashAdd",
  "StashItem",
  "StashList",
  "StashSeen",
  "StashUpdate",
];
const SWIFT_RENAMED = new Set([
  "Account",
  "AccountStatus",
  "Device",
  "Network",
  "ShareAsk",
  "ShareFrame",
]);
/** Definitions sikemux-wire carries, which the app already has in Wire.generated.swift. */
const SWIFT_FROM_THE_WIRE = new Set(["RevokeReason"]);
/** What the share extension sends as well as the app, in a file both compile; the app's own file leaves them out. */
const SHARED_SWIFT = ["StashTarget", "StashAdd", "ApiError"];
/**
 * The definitions the native Android app reads and sends, split by feature package so each
 * package owns its server protocol models without hand-written copies.
 */
const ANDROID_AUTH = [
  "Account",
  "AccountDeletionRequest",
  "ApiError",
  "Challenge",
  "Device",
  "DeviceList",
  "DeviceRegistration",
  "FoldCatch",
  "FoldCatchRequest",
  "FoldIntent",
  "FoldPreview",
  "FoldSecret",
  "FoldStart",
  "JoinRequest",
  "JoinTicket",
  "PendingHost",
];
const ANDROID_LIVE = [
  "LiveAck",
  "LiveCloseCode",
  "LiveHello",
  "LivePong",
  "LiveServerMessage",
];
const ANDROID_SHARE = [
  "ShareClientMessage",
  "ShareCloseCode",
  "ShareServerMessage",
];
const ANDROID_STASH = [
  "StashAdd",
  "StashItem",
  "StashList",
  "StashSeen",
  "StashTarget",
  "StashUpdate",
];
const ANDROID_RENAMED = {
  Account: "WireAccount",
  Channel: "ReleaseChannel",
  Device: "WireDevice",
  Platform: "DevicePlatform",
  ShareAsk: "WireShareAsk",
  ShareFrame: "WireShareFrame",
};
const ANDROID_GEN =
  "mobile/android/app/src/generated/java/com/nodelike/sikemux";
const FROM_THE_WIRE = "\nuse sikemux_wire::accounts::protocol::*;\n";
const SERVER_ONLY = new Set([
  "cloud-state.json",
  "ask-inbox.json",
  "work-ledger.json",
]);
const CORE_ONLY = new Map([
  ["share.json", { module: "share.rs", imports: FROM_THE_WIRE }],
  [
    "host.json",
    { module: "host.rs", imports: `\nuse super::protocol::*;${FROM_THE_WIRE}` },
  ],
  [
    "hooks.json",
    {
      module: "hooks.rs",
      imports: `\nuse super::triggers::{TriggerId, TriggerKind, TriggerTargetKind};${FROM_THE_WIRE}`,
    },
  ],
  [
    "triggers.json",
    {
      module: "triggers.rs",
      imports: `\nuse super::hooks::*;${FROM_THE_WIRE}`,
    },
  ],
  ["vault.json", { module: "vault.rs", imports: FROM_THE_WIRE }],
  [
    "orgvault.json",
    {
      module: "orgvault.rs",
      imports: `\nuse super::protocol::{OrgMemberId, OrgRole};\nuse super::vault::*;${FROM_THE_WIRE}`,
    },
  ],
]);

const schemaDir = join(protocol, "schema");
const documents = {};
for (const file of (await readdir(schemaDir))
  .filter((name) => name.endsWith(".json"))
  .sort()) {
  documents[file] = await readJson(join(schemaDir, file));
}

let definitions;
let outputs;
try {
  definitions = collect(documents);
  const routes = await readJson(join(protocol, "routes.json"));
  const schemaModule =
    HEADER +
    `export const schema = ${JSON.stringify(bundle(definitions))} as const;\n`;
  outputs = {
    [join(protocol, "generated/types.ts")]: typescript(definitions),
    [join(protocol, "generated/schema.ts")]: schemaModule,
    [join(protocol, "generated/client.ts")]: client(routes),
    [join(repo, "mobile/ios/Sikemux/Account/Protocol.generated.swift")]: swift(
      definitions,
      {
        roots: PHONE_SWIFT,
        renamed: SWIFT_RENAMED,
        provided: new Set([
          ...SWIFT_FROM_THE_WIRE,
          ...reachable(definitions, SHARED_SWIFT),
          "DeviceKey",
        ]),
      },
    ),
    [join(repo, "mobile/ios/Shared/Stash/Stash.generated.swift")]: swift(
      definitions,
      { roots: SHARED_SWIFT },
    ),
    [join(repo, ANDROID_GEN, "auth/AccountProtocol.generated.kt")]: kotlin(
      definitions,
      {
        packageName: "com.nodelike.sikemux.auth",
        roots: ANDROID_AUTH,
        renamed: ANDROID_RENAMED,
      },
    ),
    [join(repo, ANDROID_GEN, "auth/LiveProtocol.generated.kt")]: kotlin(
      definitions,
      {
        packageName: "com.nodelike.sikemux.auth",
        roots: ANDROID_LIVE,
        renamed: ANDROID_RENAMED,
        provided: new Set([
          ...reachable(definitions, ANDROID_AUTH),
          "RevokeReason",
        ]),
        imports: ["com.nodelike.sikemux.core.RevokeReason"],
      },
    ),
    [join(repo, ANDROID_GEN, "share/ShareProtocol.generated.kt")]: kotlin(
      definitions,
      {
        packageName: "com.nodelike.sikemux.share",
        roots: ANDROID_SHARE,
        renamed: ANDROID_RENAMED,
        provided: new Set(["DeviceKey"]),
        imports: ["com.nodelike.sikemux.auth.DeviceKey"],
      },
    ),
    [join(repo, ANDROID_GEN, "stash/StashProtocol.generated.kt")]: kotlin(
      definitions,
      {
        packageName: "com.nodelike.sikemux.stash",
        roots: ANDROID_STASH,
        renamed: ANDROID_RENAMED,
        provided: new Set(["DeviceKey"]),
        imports: ["com.nodelike.sikemux.auth.DeviceKey"],
      },
    ),
    [join(repo, "crates/sikemux-wire/src/accounts/protocol.rs")]: rust(
      definitions,
      {
        include: (definition) => PHONE_RUST.has(definition.name),
        omit: PHONE_RUST_OMITS,
      },
    ),
    [join(repo, "crates/sikemux-accounts/src/protocol.rs")]: rust(definitions, {
      include: (definition) =>
        !PHONE_RUST.has(definition.name) &&
        !CORE_ONLY.has(definition.file) &&
        !SERVER_ONLY.has(definition.file),
      imports: FROM_THE_WIRE,
    }),
  };
  for (const [file, { module, imports }] of CORE_ONLY)
    outputs[join(repo, "crates/sikemux-accounts/src", module)] = rust(
      definitions,
      {
        include: (definition) => definition.file === file,
        imports,
      },
    );
} catch (error) {
  if (!(error instanceof SchemaError)) throw error;
  console.error(`The protocol schema is not valid: ${error.message}`);
  process.exit(1);
}

const stale = [];
for (const [path, raw] of Object.entries(outputs)) {
  const text = /\.(rs|swift|kt)$/.test(path) ? raw : await format(raw, path);
  const current = await readFile(path, "utf8").catch(() => null);
  if (current === text) continue;
  stale.push(relative(repo, path));
  if (!check) {
    await mkdir(dirname(path), { recursive: true });
    await writeFile(path, text);
  }
}

if (check && stale.length) {
  console.error(
    `These files do not match server/protocol/schema:\n  ${stale.join("\n  ")}\nRun pnpm protocol:generate in server/.`,
  );
  process.exit(1);
}
console.log(
  stale.length
    ? `Wrote ${stale.join(", ")}`
    : "The generated protocol files are up to date.",
);
