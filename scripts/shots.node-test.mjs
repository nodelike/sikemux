import assert from "node:assert/strict";
import { execFileSync, spawn, spawnSync } from "node:child_process";
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";

import { removeTempDir } from "./lib/shots-cache.mjs";
import {
  fetchCommitArgs,
  guardCheckout,
  hasCommit,
  isShallowRepo,
  SAFE_SHOOTER,
} from "./lib/shots-checkout.mjs";
import { prepareSideDir, writeComparison } from "./lib/shots-compare.mjs";
import { filmEnv } from "./lib/shots-env.mjs";

// On 22 Nov a teammate ran the shots.mjs of its own branch, behind the fix, and the throwaway core
// it started opened Google's Antigravity sign-in page in the person's browser.
const BEHIND = "cb54989c916b80fa05becb607c8b02efbd2b51a8";

function git(cwd, ...args) {
  return execFileSync("git", args, { cwd, encoding: "utf8" });
}

function oldShooter() {
  const path = `${BEHIND}:scripts/shots.mjs`;
  try {
    return git(import.meta.dirname, "show", path);
  } catch {
    const depth = isShallowRepo(import.meta.dirname) ? ["--depth=1"] : [];
    git(
      import.meta.dirname,
      "fetch",
      "--quiet",
      "--no-tags",
      ...depth,
      "origin",
      BEHIND,
    );
    return git(import.meta.dirname, "show", path);
  }
}

test(
  "a shots.mjs from a checkout behind the fix builds nothing",
  { skip: process.platform === "win32" },
  () => {
    const root = mkdtempSync(join(tmpdir(), "shots-behind-"));
    try {
      const behind = join(root, "behind");
      mkdirSync(join(behind, "scripts"), { recursive: true });
      writeFileSync(join(behind, "scripts/shots.mjs"), oldShooter());
      const identity = [
        "-c",
        "user.name=shots",
        "-c",
        "user.email=shots@localhost",
      ];
      git(behind, "init", "--quiet");
      git(behind, "add", "scripts/shots.mjs");
      git(behind, ...identity, "commit", "--quiet", "-m", "behind");

      const home = join(root, "home");
      const checkout = join(
        home,
        "Library/Caches/com.nodelike.sikemux/shots/checkout",
      );
      mkdirSync(join(checkout, ".."), { recursive: true });
      git(
        import.meta.dirname,
        "clone",
        "--quiet",
        "--shared",
        "--no-checkout",
        behind,
        checkout,
      );
      guardCheckout(checkout);

      const stand = join(root, "bin");
      const built = join(root, "built");
      mkdirSync(stand);
      writeFileSync(join(stand, "cargo"), `#!/bin/sh\ntouch "${built}"\n`, {
        mode: 0o755,
      });

      const shot = spawnSync(
        "node",
        [join(behind, "scripts/shots.mjs"), "mac", "HEAD", "context-handoff"],
        {
          cwd: behind,
          encoding: "utf8",
          env: {
            ...process.env,
            HOME: home,
            PATH: `${stand}:${process.env.PATH}`,
          },
        },
      );

      assert.notEqual(shot.status, 0);
      assert.match(shot.stderr, /older than main's/);
      assert.equal(existsSync(built), false, "the old shooter reached a build");
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  },
);

const SHOTS = join(import.meta.dirname, "shots.mjs");

test("--help documents --scene-file", () => {
  const result = spawnSync("node", [SHOTS, "--help"], { encoding: "utf8" });
  assert.equal(result.status, 0);
  assert.match(result.stdout, /--scene-file <path>/);
});

test("--scene-file validates path existence, platform, and duplicate names", () => {
  const missing = spawnSync(
    "node",
    [SHOTS, "mac", "HEAD", "--scene-file", "/nonexistent/scratch.film"],
    { encoding: "utf8" },
  );
  assert.equal(missing.status, 2);
  assert.match(missing.stderr, /--scene-file not found/);

  const wrongPlatform = spawnSync(
    "node",
    [SHOTS, "phone", "HEAD", "--scene-file", SHOTS],
    { encoding: "utf8" },
  );
  assert.equal(wrongPlatform.status, 2);
  assert.match(wrongPlatform.stderr, /only supported for mac/);

  const root = mkdtempSync(join(tmpdir(), "shots-scene-file-"));
  try {
    const scratch = join(root, "composer.film");
    writeFileSync(scratch, "snap 1\n");
    const dup = spawnSync(
      "node",
      [SHOTS, "mac", "HEAD", "composer", "--scene-file", scratch],
      { encoding: "utf8" },
    );
    assert.equal(dup.status, 2);
    assert.match(dup.stderr, /duplicate scene name: composer/);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test(
  "shots checkout fetches worktree commits even when the main repo is shallow",
  { skip: process.platform === "win32" },
  () => {
    const root = mkdtempSync(join(tmpdir(), "shots-shallow-"));
    const identity = [
      "-c",
      "user.name=shots",
      "-c",
      "user.email=shots@localhost",
    ];
    try {
      const origin = join(root, "origin");
      const main = join(root, "main");
      const wt = join(root, "wt");
      const checkout = join(root, "checkout");

      git(root, "init", "--quiet", "-b", "main", origin);
      writeFileSync(join(origin, "a.txt"), "1\n");
      git(origin, "add", "a.txt");
      git(origin, ...identity, "commit", "--quiet", "-m", "initial");

      git(origin, "checkout", "--quiet", "--orphan", "pr-assets");
      git(origin, "rm", "-rf", "--quiet", ".");
      writeFileSync(join(origin, "img1.png"), "x");
      git(origin, "add", "img1.png");
      git(origin, ...identity, "commit", "--quiet", "-m", "asset 1");
      writeFileSync(join(origin, "img2.png"), "y");
      git(origin, "add", "img2.png");
      git(origin, ...identity, "commit", "--quiet", "-m", "asset 2");
      git(origin, "checkout", "--quiet", "main");

      git(root, "clone", "--quiet", origin, main);
      assert.equal(isShallowRepo(main), false);

      // Poison main with a shallow fetch of pr-assets, matching the real bug.
      git(main, "fetch", "--quiet", "--depth=1", "origin", "pr-assets");
      assert.equal(isShallowRepo(main), true);

      git(
        root,
        "clone",
        "--quiet",
        "--shared",
        "--no-checkout",
        join(main, ".git"),
        checkout,
      );
      guardCheckout(checkout);

      git(main, "worktree", "add", "--quiet", "-b", "feat", wt);
      writeFileSync(join(wt, "a.txt"), "2\n");
      git(wt, "add", "a.txt");
      git(wt, ...identity, "commit", "--quiet", "-m", "branch commit");
      const branchCommit = git(wt, "rev-parse", "HEAD").trim();

      git(wt, "checkout", "--quiet", "--detach", branchCommit);
      writeFileSync(join(wt, "a.txt"), "3\n");
      git(wt, "add", "a.txt");
      git(wt, ...identity, "commit", "--quiet", "-m", "detached commit");
      const detachedCommit = git(wt, "rev-parse", "HEAD").trim();

      assert.equal(hasCommit(checkout, detachedCommit), false);
      git(checkout, ...fetchCommitArgs(wt, detachedCommit));
      assert.equal(hasCommit(checkout, detachedCommit), true);

      execFileSync(
        "git",
        ["checkout", "--quiet", "--force", "--detach", detachedCommit],
        { cwd: checkout, env: { ...process.env, ...SAFE_SHOOTER } },
      );
      assert.equal(git(checkout, "rev-parse", "HEAD").trim(), detachedCommit);
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  },
);

test("removeTempDir recovers from late writes during teardown (ENOTEMPTY race)", async () => {
  const dir = mkdtempSync(join(tmpdir(), "shots-enotempty-"));
  const home = join(dir, "run", "home");
  mkdirSync(home, { recursive: true });
  for (let i = 0; i < 40; i += 1) {
    writeFileSync(join(home, `f${i}`), "x");
  }
  const writer = spawn(process.execPath, [
    "-e",
    `
      const fs = require("node:fs");
      const target = ${JSON.stringify(join(home, ".zsh_history"))};
      const end = Date.now() + 150;
      while (Date.now() < end) {
        try { fs.writeFileSync(target, "cmd\\n"); } catch {}
      }
    `,
  ]);
  try {
    await new Promise((r) => setTimeout(r, 20));
    const warnings = [];
    const removed = removeTempDir(dir, {
      warn: (msg) => warnings.push(msg),
      maxPasses: 3,
      maxRetries: 5,
      retryDelay: 50,
    });
    assert.equal(removed, true);
    assert.equal(existsSync(dir), false);
    assert.deepEqual(warnings, []);
  } finally {
    writer.kill();
    rmSync(dir, { recursive: true, force: true });
  }
});

test(
  "zlogin disables zsh history saving in a throwaway HOME even after /etc/zshrc",
  { skip: process.platform === "win32" || !existsSync("/bin/zsh") },
  () => {
    const home = mkdtempSync(join(tmpdir(), "shots-zlogin-"));
    try {
      writeFileSync(join(home, ".zshrc"), 'PROMPT="%1~ > "\n');
      writeFileSync(join(home, ".zlogin"), "unset HISTFILE\nSAVEHIST=0\n");
      const res = spawnSync(
        "/bin/zsh",
        [
          "-i",
          "-l",
          "-c",
          "print -r -- HISTFILE=${HISTFILE:-} SAVEHIST=$SAVEHIST",
        ],
        {
          env: {
            PATH: process.env.PATH,
            HOME: home,
            HISTFILE: "/dev/null",
            SAVEHIST: "0",
          },
          encoding: "utf8",
          timeout: 5000,
        },
      );
      assert.equal(res.status, 0);
      assert.match(res.stdout, /HISTFILE= SAVEHIST=0/);
    } finally {
      rmSync(home, { recursive: true, force: true });
    }
  },
);

test("filmEnv strips host model, provider, XDG, and Sikemux env vars while isolating paths", () => {
  const work = "/tmp/sxshot-test";
  const env = filmEnv(work, {
    HOME: "/Users/alice",
    PATH: "/usr/bin:/bin",
    TMPDIR: "/tmp",
    SIKEMUX_SANDBOX_LOOPBACK_PORTS: "41001,41002",
    SIKEMUX_DATA_DIR: "/Users/alice/private-data",
    SIKEMUX_CORE_SOCKET: "/Users/alice/live.sock",
    SIKEMUX_API_URL: "https://internal.example",
    XDG_CONFIG_HOME: "/Users/alice/.config",
    XDG_DATA_HOME: "/Users/alice/.local/share",
    XDG_CACHE_HOME: "/Users/alice/.cache",
    ZDOTDIR: "/Users/alice/.zsh",
    GH_TOKEN: "ghp_secret",
    OLLAMA_HOST: "http://127.0.0.1:11434",
    OMLX_API_KEY: "omlx-secret",
    LMSTUDIO_API_TOKEN: "lms-secret",
    ANTHROPIC_API_KEY: "sk-ant-secret",
    CLAUDE_CONFIG_DIR: "/Users/alice/.claude",
    OPENAI_API_KEY: "sk-openai-secret",
    OPENROUTER_API_KEY: "sk-or-secret",
    GEMINI_API_KEY: "gem-secret",
    GOOGLE_API_KEY: "goog-secret",
    ZHIPU_API_KEY: "zhipu-secret",
    DEEPSEEK_API_KEY: "ds-secret",
  });

  assert.equal(env.HOME, "/Users/alice");
  assert.equal(env.PATH, "/usr/bin:/bin");
  assert.equal(env.TMPDIR, "/tmp");
  assert.equal(env.SIKEMUX_SANDBOX_LOOPBACK_PORTS, "41001,41002");

  assert.equal(env.SIKEMUX_CONFIG_DIR, join(work, "config"));
  assert.equal(env.XDG_CONFIG_HOME, join(work, "xdg/config"));
  assert.equal(env.XDG_DATA_HOME, join(work, "xdg/data"));
  assert.equal(env.XDG_CACHE_HOME, join(work, "xdg/cache"));
  assert.equal(env.XDG_STATE_HOME, join(work, "xdg/state"));
  assert.equal(env.SIKEMUX_DISABLE_LOCAL_MODEL_DISCOVERY, "1");
  assert.equal(env.HISTFILE, "/dev/null");
  assert.equal(env.SAVEHIST, "0");

  for (const key of [
    "SIKEMUX_DATA_DIR",
    "SIKEMUX_CORE_SOCKET",
    "SIKEMUX_API_URL",
    "ZDOTDIR",
    "GH_TOKEN",
    "OLLAMA_HOST",
    "OMLX_API_KEY",
    "LMSTUDIO_API_TOKEN",
    "ANTHROPIC_API_KEY",
    "CLAUDE_CONFIG_DIR",
    "OPENAI_API_KEY",
    "OPENROUTER_API_KEY",
    "GEMINI_API_KEY",
    "GOOGLE_API_KEY",
    "ZHIPU_API_KEY",
    "DEEPSEEK_API_KEY",
  ]) {
    assert.equal(key in env, false, `expected ${key} to be stripped`);
  }
});

test("prepareSideDir preserves before/ while clearing stale after/ and compare uses both", () => {
  const root = mkdtempSync(join(tmpdir(), "shots-before-"));
  try {
    const out = join(root, "out");
    const kept = join(root, "kept");
    mkdirSync(join(out, "before", "work-ask"), { recursive: true });
    mkdirSync(join(out, "after", "work-ask"), { recursive: true });
    mkdirSync(join(kept, "work-ask"), { recursive: true });
    mkdirSync(join(kept, "work-v2"), { recursive: true });

    writeFileSync(join(out, "before", "work-ask", "01.png"), "base-before");
    writeFileSync(join(out, "after", "work-ask", "stale.png"), "stale-after");
    writeFileSync(join(kept, "work-ask", "01.png"), "newer-kept");
    writeFileSync(join(kept, "work-v2", "01.png"), "kept-v2-before");

    prepareSideDir(out, "after");
    assert.equal(
      readFileSync(join(out, "before", "work-ask", "01.png"), "utf8"),
      "base-before",
    );
    assert.equal(
      existsSync(join(out, "after", "work-ask", "stale.png")),
      false,
    );

    mkdirSync(join(out, "after", "work-ask"), { recursive: true });
    mkdirSync(join(out, "after", "work-v2"), { recursive: true });
    writeFileSync(join(out, "after", "work-ask", "01.png"), "head-after");
    writeFileSync(join(out, "after", "work-v2", "01.png"), "head-v2-after");

    writeComparison({
      out,
      kept,
      title: "abc1234 Fix work ask",
      platform: "mac",
      macScenes: [
        { name: "work-ask", path: "/tmp/work-ask.film", external: true },
        { name: "work-v2", path: null, external: false },
      ],
    });

    // Pre-existing before/ survives for external --scene-file scenes too, and is not overwritten by kept.
    assert.equal(
      readFileSync(join(out, "before", "work-ask", "01.png"), "utf8"),
      "base-before",
    );
    // Scenes without a pre-existing before/<scene> still backfill from kept.
    assert.equal(
      readFileSync(join(out, "before", "work-v2", "01.png"), "utf8"),
      "kept-v2-before",
    );
    // External scenes do not overwrite kept; committed scenes do.
    assert.equal(
      readFileSync(join(kept, "work-ask", "01.png"), "utf8"),
      "newer-kept",
    );
    assert.equal(
      readFileSync(join(kept, "work-v2", "01.png"), "utf8"),
      "head-v2-after",
    );

    const html = readFileSync(join(out, "compare.html"), "utf8");
    assert.match(html, /<img src="before\/work-ask\/01\.png">/);
    assert.match(html, /<img src="after\/work-ask\/01\.png">/);
    assert.match(html, /<img src="before\/work-v2\/01\.png">/);
    assert.match(html, /<img src="after\/work-v2\/01\.png">/);
    assert.doesNotMatch(html, /No before:/);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});
