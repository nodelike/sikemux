#!/usr/bin/env node
// Generates RELEASE_CHANGES.md containing multi-release user-facing changelog sections
// plus a compact embedded JSON manifest (per-release commit counts, dates, contributor
// tallies, and inline 64px avatars) so What's new opens in 0ms with zero GitHub calls
// across single-release and multi-release jumps on every host.
//
// Usage: node scripts/release-history.mjs <version> [commit] [--nightly|--stable] [--offline] [--max-stables N]
import { execFileSync } from "node:child_process";
import { realpathSync } from "node:fs";
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { extractNotes } from "./release-notes.mjs";

const REPO_API = "https://api.github.com/repos/nodelike/sikemux";
const AVATAR_ORIGIN = "https://avatars.githubusercontent.com/";
const DEFAULT_MAX_STABLES = 8;
const BUNDLED_AVATARS = 24;
const AVATAR_PIXELS = 64;
const MAX_AVATAR_BYTES = 48 * 1024;
const MAX_TOTAL_AVATAR_BYTES = 96 * 1024;
const MANIFEST_START = "<!-- sikemux-release-manifest";
const MANIFEST_END = "-->";

function fail(message) {
  console.error(`release-history: ${message}`);
  process.exit(1);
}

function parseSemver(text) {
  const clean = text.startsWith("v") ? text.slice(1) : text;
  const match = /^(\d+)\.(\d+)\.(\d+)(?:-([0-9A-Za-z.-]+))?(?:\+.*)?$/.exec(
    clean,
  );
  if (!match) return null;
  return {
    core: match.slice(1, 4).map(Number),
    pre: match[4] ? match[4].split(".") : [],
  };
}

function compareIdentifiers(a, b) {
  const numeric = /^\d+$/;
  if (numeric.test(a) && numeric.test(b)) return Number(a) - Number(b);
  if (numeric.test(a)) return -1;
  if (numeric.test(b)) return 1;
  return a < b ? -1 : a > b ? 1 : 0;
}

function compareSemver(a, b) {
  for (let i = 0; i < 3; i++) {
    if (a.core[i] !== b.core[i]) return a.core[i] - b.core[i];
  }
  if (!a.pre.length && !b.pre.length) return 0;
  if (!a.pre.length) return 1;
  if (!b.pre.length) return -1;
  for (let i = 0; i < Math.min(a.pre.length, b.pre.length); i++) {
    const order = compareIdentifiers(a.pre[i], b.pre[i]);
    if (order) return order;
  }
  return a.pre.length - b.pre.length;
}

function isStableTag(tag) {
  return /^v\d+\.\d+\.\d+$/.test(tag);
}

function isReleaseTag(tag) {
  return /^v\d+\.\d+\.\d+(?:-nightly\.\d+)?$/.test(tag);
}

function toUtcIso(dateStr) {
  if (!dateStr) return null;
  const parsed = new Date(dateStr);
  if (Number.isNaN(parsed.getTime())) return null;
  return parsed.toISOString().replace(/\.\d{3}Z$/, "Z");
}

function git(args, { allowFail = false } = {}) {
  try {
    return execFileSync("git", args, {
      encoding: "utf8",
      maxBuffer: 256 * 1024 * 1024,
      stdio: ["ignore", "pipe", "pipe"],
    });
  } catch (error) {
    if (allowFail) return null;
    throw error;
  }
}

function readReleaseTags() {
  const raw = git([
    "for-each-ref",
    "--format=%(refname:short)%00%(objectname)%00%(*objectname)%00%(creatordate:iso-strict)",
    "refs/tags/v*",
  ]);
  const tags = [];
  for (const line of raw.split("\n")) {
    if (!line) continue;
    const [tag, obj, peeled, date] = line.split("\0");
    if (!isReleaseTag(tag)) continue;
    const version = parseSemver(tag);
    if (!version) continue;
    tags.push({
      tag,
      version,
      stable: isStableTag(tag),
      sha: peeled || obj,
      date: toUtcIso(date),
    });
  }
  tags.sort((a, b) => compareSemver(a.version, b.version));
  return tags;
}

function readCommits(range) {
  // Single pass over the window: sha, parents, author name, author email, subject, body, files.
  const raw = git([
    "log",
    "--reverse",
    "--no-renames",
    "--name-only",
    "--format=%x01%H%x00%P%x00%an%x00%ae%x00%s%x00%b%x00",
    range,
  ]);
  const commits = [];
  for (const entry of raw.split("\x01").slice(1)) {
    const [sha, parentsRaw, authorName, authorEmail, subject, body, filesRaw] =
      entry.split("\0");
    const parents = parentsRaw
      ? parentsRaw.trim().split(" ").filter(Boolean)
      : [];
    const files = filesRaw ? filesRaw.split("\n").filter(Boolean) : [];
    commits.push({
      sha,
      parents,
      isMerge: parents.length > 1,
      authorName: (authorName || "").trim(),
      authorEmail: (authorEmail || "").trim().toLowerCase(),
      subject: subject || "",
      body: body || "",
      files,
    });
  }
  return commits;
}

async function getJson(url) {
  const headers = {
    accept: "application/vnd.github+json",
    "user-agent": "sikemux-release",
  };
  if (process.env.GH_TOKEN)
    headers.authorization = `Bearer ${process.env.GH_TOKEN}`;
  const response = await fetch(url, {
    headers,
    signal: AbortSignal.timeout(20_000),
  });
  if (!response.ok) throw new Error(`${url} answered ${response.status}`);
  return response.json();
}

function imageType(bytes) {
  if (bytes.subarray(0, 8).equals(Buffer.from("\x89PNG\r\n\x1a\n", "latin1")))
    return "image/png";
  if (bytes.subarray(0, 3).equals(Buffer.from([0xff, 0xd8, 0xff])))
    return "image/jpeg";
  if (bytes.subarray(0, 4).toString("latin1") === "GIF8") return "image/gif";
  if (
    bytes.subarray(0, 4).toString("latin1") === "RIFF" &&
    bytes.subarray(8, 12).toString("latin1") === "WEBP"
  )
    return "image/webp";
  return null;
}

async function fetchAvatar(url) {
  if (!url || !url.startsWith(AVATAR_ORIGIN)) return null;
  const sized = `${url}${url.includes("?") ? "&" : "?"}s=${AVATAR_PIXELS}`;
  try {
    const response = await fetch(sized, {
      signal: AbortSignal.timeout(15_000),
    });
    if (!response.ok) return null;
    const bytes = Buffer.from(await response.arrayBuffer());
    if (bytes.length > MAX_AVATAR_BYTES) return null;
    const type = imageType(bytes);
    if (!type) return null;
    return {
      rawBytes: bytes.length,
      dataUrl: `data:${type};base64,${bytes.toString("base64")}`,
    };
  } catch {
    return null;
  }
}

async function mapLimit(items, limit, fn) {
  const results = new Array(items.length);
  let next = 0;
  const worker = async () => {
    while (next < items.length) {
      const i = next++;
      try {
        results[i] = { status: "fulfilled", value: await fn(items[i], i) };
      } catch (reason) {
        results[i] = { status: "rejected", reason };
      }
    }
  };
  await Promise.all(
    Array.from({ length: Math.min(limit, items.length) }, worker),
  );
  return results;
}

/**
 * Resolves unique author emails across the entire bundled window to GitHub accounts
 * (one API request per unique email) and fetches compact inline 64px avatars.
 */
async function resolvePeople(commits, { offline }) {
  const sampleByEmail = new Map();
  for (const commit of commits) {
    if (!commit.authorEmail) continue;
    if (!sampleByEmail.has(commit.authorEmail)) {
      sampleByEmail.set(commit.authorEmail, {
        sha: commit.sha,
        name: commit.authorName,
        email: commit.authorEmail,
        totalCommits: 1,
      });
    } else {
      sampleByEmail.get(commit.authorEmail).totalCommits += 1;
    }
  }

  const samples = [...sampleByEmail.values()];
  if (offline || samples.length === 0) {
    return {
      creditsComplete: false,
      people: [],
      emailToPerson: new Map(),
      nameToPerson: new Map(),
      avatars: {},
    };
  }

  let lookupsFailed = false;
  const accountByEmail = new Map();
  const results = await mapLimit(samples, 8, async (sample) => {
    const data = await getJson(`${REPO_API}/commits/${sample.sha}`);
    return { email: sample.email, name: sample.name, account: data.author };
  });
  for (const result of results) {
    if (result.status === "fulfilled") {
      accountByEmail.set(result.value.email, result.value);
    } else {
      lookupsFailed = true;
    }
  }

  if (lookupsFailed && accountByEmail.size === 0) {
    return {
      creditsComplete: false,
      people: [],
      emailToPerson: new Map(),
      nameToPerson: new Map(),
      avatars: {},
    };
  }

  const peopleByLogin = new Map();
  const people = [];
  const emailToPerson = new Map();
  const strangers = [];

  for (const sample of samples) {
    const resolved = accountByEmail.get(sample.email);
    if (!resolved || !resolved.account) {
      strangers.push(sample);
      continue;
    }
    const account = resolved.account;
    if (account.type !== "User") continue;
    let index = peopleByLogin.get(account.login);
    if (index === undefined) {
      index = people.length;
      peopleByLogin.set(account.login, index);
      people.push({
        login: account.login,
        name: sample.name || account.login,
        avatar: account.avatar_url,
        totalCommits: sample.totalCommits,
      });
    } else {
      people[index].totalCommits += sample.totalCommits;
    }
    emailToPerson.set(sample.email, index);
  }

  const nameToPerson = new Map();
  people.forEach((person, index) => {
    if (person.name) nameToPerson.set(person.name, index);
    if (person.login) nameToPerson.set(person.login, index);
  });

  for (const stranger of strangers) {
    const match =
      nameToPerson.get(stranger.name) ??
      people.findIndex(
        (person) =>
          person.name === stranger.name || person.login === stranger.name,
      );
    if (match >= 0) {
      emailToPerson.set(stranger.email, match);
      people[match].totalCommits += stranger.totalCommits;
    }
  }

  // Sort top contributors for avatar bundling priority without invalidating indices.
  const rankedIndices = people
    .map((person, index) => ({ index, totalCommits: person.totalCommits }))
    .sort((a, b) => b.totalCommits - a.totalCommits)
    .slice(0, BUNDLED_AVATARS)
    .map((entry) => entry.index);

  const fetchedAvatars = await Promise.all(
    rankedIndices.map(async (index) => ({
      url: people[index].avatar,
      result: await fetchAvatar(people[index].avatar),
    })),
  );
  const avatars = {};
  let totalAvatarRawBytes = 0;
  for (const { url, result } of fetchedAvatars) {
    if (!result) continue;
    if (totalAvatarRawBytes + result.rawBytes > MAX_TOTAL_AVATAR_BYTES)
      continue;
    avatars[url] = result.dataUrl;
    totalAvatarRawBytes += result.rawBytes;
  }

  return {
    creditsComplete: !lookupsFailed,
    people: people.map(({ login, name, avatar }) => ({ login, name, avatar })),
    emailToPerson,
    nameToPerson,
    avatars,
  };
}

export async function buildReleaseHistory({
  version,
  commit = "HEAD",
  nightly = version.includes("-"),
  offline = false,
  maxStables = DEFAULT_MAX_STABLES,
} = {}) {
  const cleanVersion = version.startsWith("v") ? version.slice(1) : version;
  const targetVersion = parseSemver(cleanVersion);
  if (!targetVersion) fail(`${version} is not a semantic version`);
  const targetTag = `v${cleanVersion}`;
  const targetSha = git(["rev-parse", `${commit}^{commit}`]).trim();
  const targetCommitDate = toUtcIso(
    git(["show", "-s", "--format=%cI", targetSha]).trim(),
  );

  const allTags = readReleaseTags();
  const olderStables = allTags.filter(
    (entry) => entry.stable && compareSemver(entry.version, targetVersion) < 0,
  );
  const olderAny = allTags.filter(
    (entry) => compareSemver(entry.version, targetVersion) < 0,
  );

  const baseEntry =
    olderStables.length > 0
      ? olderStables[Math.max(0, olderStables.length - maxStables)]
      : (olderAny[0] ?? null);

  let baseSha = null;
  let baseTag = null;
  let baseDate = null;
  if (baseEntry) {
    const mb = git(["merge-base", targetSha, baseEntry.sha], {
      allowFail: true,
    })?.trim();
    if (mb) {
      baseSha = mb;
      baseTag = baseEntry.tag;
      baseDate = baseEntry.date;
    }
  }

  const range = baseSha ? `${baseSha}..${targetSha}` : targetSha;
  const allCommits = readCommits(range);
  const commitBySha = new Map();
  allCommits.forEach((c, idx) => commitBySha.set(c.sha, { commit: c, idx }));

  // Build ordered milestone anchors inside (baseSha, targetSha] (plus baseSha itself).
  const byAnchor = new Map();
  const addTagAtAnchor = (sha, tagInfo) => {
    const list = byAnchor.get(sha) ?? [];
    if (!list.some((item) => item.tag === tagInfo.tag)) list.push(tagInfo);
    byAnchor.set(sha, list);
  };

  if (baseEntry && baseSha) {
    addTagAtAnchor(baseSha, baseEntry);
  }

  for (const entry of olderAny) {
    if (baseEntry && compareSemver(entry.version, baseEntry.version) < 0)
      continue;
    let anchorSha = null;
    if (entry.sha === baseSha || commitBySha.has(entry.sha)) {
      anchorSha = entry.sha;
    } else if (entry.stable) {
      const mb = git(["merge-base", targetSha, entry.sha], {
        allowFail: true,
      })?.trim();
      if (mb && (mb === baseSha || commitBySha.has(mb))) {
        anchorSha = mb;
      }
    }
    if (anchorSha) addTagAtAnchor(anchorSha, entry);
  }

  const existingTargetTag = allTags.find((entry) => entry.tag === targetTag);
  const targetDate =
    existingTargetTag?.date ??
    targetCommitDate ??
    toUtcIso(new Date().toISOString());
  addTagAtAnchor(targetSha, {
    tag: targetTag,
    version: targetVersion,
    stable: !cleanVersion.includes("-"),
    sha: targetSha,
    date: targetDate,
    isTarget: true,
  });

  // Extract base aliases (tags sharing baseSha with baseTag).
  const baseAliases = [];
  if (baseSha && byAnchor.has(baseSha)) {
    for (const item of byAnchor.get(baseSha)) {
      if (item.tag !== baseTag && item.tag !== targetTag) {
        baseAliases.push(item.tag);
      }
    }
  }

  // Order non-base anchors by their primary tag's semver ascending (target always last).
  const milestones = [];
  for (const [sha, tagList] of byAnchor.entries()) {
    if (sha === baseSha && sha !== targetSha) continue;
    const isTarget = sha === targetSha;
    let primary;
    if (isTarget) {
      primary = tagList.find((t) => t.isTarget) ?? tagList[tagList.length - 1];
    } else {
      const stablesHere = tagList.filter((t) => t.stable);
      if (stablesHere.length > 0) {
        stablesHere.sort((a, b) => compareSemver(a.version, b.version));
        primary = stablesHere[stablesHere.length - 1];
      } else {
        tagList.sort((a, b) => compareSemver(a.version, b.version));
        primary = tagList[tagList.length - 1];
      }
    }
    const aliases = tagList
      .filter((t) => t.tag !== primary.tag)
      .map((t) => t.tag);
    milestones.push({
      sha,
      tag: primary.tag,
      version: primary.version,
      stable: primary.stable,
      date: primary.date,
      aliases,
      isTarget,
    });
  }
  milestones.sort((a, b) => {
    if (a.isTarget !== b.isTarget) return a.isTarget ? 1 : -1;
    return compareSemver(a.version, b.version);
  });

  // Graph-exact partition: assign every commit in baseSha..targetSha to the first
  // milestone (in semver order) that can reach it via parent edges.
  const assigned = new Set();
  const segments = [];
  for (const milestone of milestones) {
    const segCommits = [];
    const stack = [milestone.sha];
    while (stack.length > 0) {
      const sha = stack.pop();
      if (assigned.has(sha)) continue;
      const found = commitBySha.get(sha);
      if (!found) continue;
      assigned.add(sha);
      segCommits.push(found);
      for (const parent of found.commit.parents) {
        if (!assigned.has(parent) && commitBySha.has(parent)) {
          stack.push(parent);
        }
      }
    }
    // Preserve oldest-first commit ordering within each segment.
    segCommits.sort((a, b) => a.idx - b.idx);
    const commitsOnly = segCommits.map((item) => item.commit);
    const nonMerges = commitsOnly.filter((c) => !c.isMerge);
    const changes = extractNotes(nonMerges, { audience: "app", nightly });
    segments.push({
      ...milestone,
      commits: commitsOnly,
      changes,
    });
  }

  const { creditsComplete, people, emailToPerson, nameToPerson, avatars } =
    await resolvePeople(allCommits, { offline });

  const releaseEntries = segments.map((seg) => {
    const counts = new Map();
    if (people.length > 0) {
      for (const c of seg.commits) {
        const idx =
          emailToPerson.get(c.authorEmail) ?? nameToPerson.get(c.authorName);
        if (idx !== undefined) {
          counts.set(idx, (counts.get(idx) ?? 0) + 1);
        }
      }
    }
    const contributors = [...counts.entries()].sort((a, b) => b[1] - a[1]);
    const entry = {
      tag: seg.tag,
      commits: seg.commits.length,
    };
    if (seg.aliases.length > 0) entry.aliases = seg.aliases;
    if (seg.date) entry.date = seg.date;
    if (seg.stable) entry.stable = true;
    if (contributors.length > 0) entry.contributors = contributors;
    return entry;
  });

  const manifest = {
    v: 1,
    base: baseTag ?? "",
    ...(baseAliases.length > 0 ? { baseAliases } : {}),
    ...(baseDate ? { baseDate } : {}),
    target: targetTag,
    generatedAt: toUtcIso(new Date().toISOString()),
    creditsComplete,
    people,
    avatars,
    releases: releaseEntries,
  };

  // Render readable Markdown sections followed by the compact JSON manifest comment.
  const lines = [`# Changes since ${baseTag ?? "start"}`];
  for (const seg of segments) {
    lines.push("", `## ${seg.tag} · ${seg.commits.length} commits`, "");
    for (const bullet of seg.changes) {
      lines.push(`- ${bullet}`);
    }
  }
  const manifestJson = JSON.stringify(manifest).replaceAll("-->", "--\\u003e");
  lines.push("", MANIFEST_START, manifestJson, MANIFEST_END, "");
  return { markdown: lines.join("\n"), manifest };
}

function canonicalPath(path) {
  try {
    return realpathSync(path);
  } catch {
    return resolve(path);
  }
}

const isCli =
  Boolean(process.argv[1]) &&
  canonicalPath(process.argv[1]) ===
    canonicalPath(fileURLToPath(import.meta.url));

if (isCli) {
  const args = process.argv.slice(2);
  let offline = process.env.SIKEMUX_RELEASE_HISTORY_OFFLINE === "1";
  let nightlyOverride = null;
  let maxStables = DEFAULT_MAX_STABLES;
  const positional = [];
  for (let i = 0; i < args.length; i++) {
    const arg = args[i];
    if (arg === "--offline") offline = true;
    else if (arg === "--nightly") nightlyOverride = true;
    else if (arg === "--stable") nightlyOverride = false;
    else if (arg === "--max-stables") {
      maxStables = Number(args[++i]);
      if (!Number.isInteger(maxStables) || maxStables < 1) {
        fail("--max-stables must be a positive integer");
      }
    } else if (arg.startsWith("--")) {
      fail(`unknown option: ${arg}`);
    } else {
      positional.push(arg);
    }
  }
  const [version, commit = "HEAD"] = positional;
  if (!version) {
    fail(
      "usage: release-history.mjs <version> [commit] [--nightly|--stable] [--offline] [--max-stables N]",
    );
  }
  const nightly =
    nightlyOverride !== null ? nightlyOverride : version.includes("-");
  const { markdown } = await buildReleaseHistory({
    version,
    commit,
    nightly,
    offline,
    maxStables,
  });
  process.stdout.write(markdown);
}
