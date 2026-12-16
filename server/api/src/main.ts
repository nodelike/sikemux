import { fileURLToPath } from "node:url";

import type { Level } from "pino";

import { purgeAccounts, pruneHistory } from "./account/purge.ts";
import { purgeTakenSignatures } from "./auth.ts";
import { PaddleApi } from "./billing/paddle-api.ts";
import { setUpPaddle } from "./billing/paddle-setup.ts";
import {
  loadConfig,
  loadMigrationConfig,
  loadPaddleSetupConfig,
  loadPurgeConfig,
} from "./config.ts";
import { openDatabase, type Database } from "./db.ts";
import { createLogger } from "./log.ts";
import { migrate, readMigrations } from "./migrations.ts";
import { flushSentry, startSentry } from "./sentry.ts";
import { startServer } from "./server.ts";
import { checkStashFiles, StashFiles } from "./stash/files.ts";
import { R2Client } from "./storage/r2.ts";
import { purgeHookDeliveries } from "./hooks/purge.ts";
import { purgePages } from "./pages/store.ts";
import { purgeStash } from "./stash/purge.ts";
import { purgeVaultUses } from "./vault/purge.ts";
import { purgeModRemovals } from "./mods/purge.ts";
import {
  setTeamAudience,
  setTeamVaults,
  TEAM_AUDIENCES,
  TEAM_VAULTS,
} from "./billing/team-audience.ts";

function startLogging(level: Level) {
  const log = createLogger(level);
  process.on("unhandledRejection", (error) => {
    log.fatal({ err: error }, "an unhandled rejection");
    void flushSentry().finally(() => process.exit(1));
  });
  return log;
}

type Log = ReturnType<typeof startLogging>;

/** Opens the database for a command that runs and exits: any failure is logged and fails the process. */
async function withDatabase(
  { databaseUrl, logLevel }: { databaseUrl: string; logLevel: Level },
  failed: string,
  run: (database: Database, log: Log) => Promise<void>,
) {
  const log = startLogging(logLevel);
  const database = openDatabase(databaseUrl, log);
  try {
    await run(database, log);
  } catch (error) {
    log.fatal({ err: error }, failed);
    process.exitCode = 1;
  } finally {
    await database.close();
  }
}

const COMMANDS: Record<string, () => void | Promise<void>> = {
  async serve() {
    const config = loadConfig(process.env);
    await startServer(config, startLogging(config.logLevel));
  },
  migrate: () =>
    withDatabase(
      loadMigrationConfig(process.env),
      "migrating failed",
      async (database, log) => {
        const migrations = await readMigrations(
          fileURLToPath(new URL("../migrations", import.meta.url)),
        );
        const applied = await migrate(database.pool, migrations, log);
        log.info(
          { applied: applied.length, total: migrations.length },
          "the database is up to date",
        );
      },
    ),
  purge() {
    const config = loadPurgeConfig(process.env);
    const r2 = config.r2 ? new R2Client(config.r2) : null;
    const stashTarget =
      config.stashDir || r2 ? { dir: config.stashDir, r2 } : null;
    return withDatabase(config, "purging failed", async (database, log) => {
      await purgeAccounts(database.db, log);
      await pruneHistory(database.db, log);
      await purgePages(database.db, log);
      await purgeStash(database.db, stashTarget, log);
      await purgeHookDeliveries(database.db, log);
      await purgeVaultUses(database.db, log);
      await purgeModRemovals(database.db, log);
      await purgeTakenSignatures(database.db, log);
    });
  },
  "team-audience"() {
    const audience = TEAM_AUDIENCES.find((known) => known === process.argv[3]);
    if (!audience) {
      startLogging("info").fatal(
        `usage: team-audience <${TEAM_AUDIENCES.join("|")}>`,
      );
      process.exitCode = 2;
      return;
    }
    return withDatabase(
      loadMigrationConfig(process.env),
      "setting who Team is open to failed",
      ({ db }, log) => setTeamAudience(db, audience, log),
    );
  },
  "team-vaults"() {
    const vaults = TEAM_VAULTS.find((known) => known === process.argv[3]);
    if (!vaults) {
      startLogging("info").fatal(
        `usage: team-vaults <${TEAM_VAULTS.join("|")}>`,
      );
      process.exitCode = 2;
      return;
    }
    return withDatabase(
      loadMigrationConfig(process.env),
      "setting whether orgs' vaults are open failed",
      ({ db }, log) => setTeamVaults(db, vaults, log),
    );
  },
  async "paddle-setup"() {
    const config = loadPaddleSetupConfig(process.env);
    const log = startLogging(config.logLevel);
    try {
      await setUpPaddle(new PaddleApi(config.paddleKey, log), config, log);
    } catch (error) {
      log.fatal({ err: error }, "setting up Paddle failed");
      process.exitCode = 1;
    }
  },
  async "check-stash"() {
    const log = startLogging("info");
    const [dir, ...ids] = process.argv.slice(3);
    const key = process.env.STASH_KEY?.trim() ?? "";
    if (!dir || !/^[0-9a-f]{64}$/.test(key)) {
      log.fatal("usage: STASH_KEY=<hex> check-stash <folder> <item id>...");
      process.exitCode = 2;
    } else {
      const files = new StashFiles({ dir, key: Buffer.from(key, "hex") });
      if (await checkStashFiles(files, ids, log))
        log.info({ files: ids.length }, "the stashed files decrypt");
      else process.exitCode = 1;
    }
  },
};

startSentry(process.env);
const command = process.argv[2] ?? "serve";
const run = COMMANDS[command];
if (run) {
  await run();
  if (command !== "serve") await flushSentry();
} else {
  startLogging("info").fatal(
    { command },
    `unknown command; use ${Object.keys(COMMANDS).join(", ")}`,
  );
  process.exitCode = 2;
}
