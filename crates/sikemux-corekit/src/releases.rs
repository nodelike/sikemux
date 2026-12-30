//! What a release says about itself: its notes, baked into the build or read from the GitHub
//! release, and who made it, read from the commits since the previous release on the same
//! channel, or since the build whose notes the person last read. What GitHub answered is kept
//! on disk. Avatars are fetched here too, because the window only draws images handed to it
//! as `data:` URLs.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use semver::Version;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tokio::task::JoinSet;

use crate::http::{client, data_url, fetch_bounded, fetch_image};
use sikemux_view::updates::{Contributor, ReleaseCredits};

const REPO_API: &str = "https://api.github.com/repos/nodelike/sikemux";
const REPO_WEB: &str = "https://github.com/nodelike/sikemux";
const AVATAR_ORIGIN: &str = "https://avatars.githubusercontent.com/";
const FETCH_TIMEOUT: Duration = Duration::from_secs(10);
/// GitHub lists at most this many commits in one page of a comparison.
const COMMITS_PER_PAGE: usize = 100;
/// The modal draws avatars at 30 points, so 64 pixels stays sharp on a retina screen.
const AVATAR_PIXELS: u32 = 64;
const MAX_AVATAR_BYTES: usize = 64 * 1024;
const MAX_INLINE_AVATARS: usize = 24;
const MAX_AVATARS: usize = 64;
const MAX_CHANGES_BYTES: usize = 2 * 1024 * 1024;
const MAX_MANIFEST_HOPS: usize = 16;
const MANIFEST_START: &str = "<!-- sikemux-release-manifest";
const MANIFEST_END: &str = "-->";
/// The notes of the release this was built as, and multi-release history/manifest written
/// by `scripts/release-history.mjs` just before the release build.
const BAKED_NOTES: &str = include_str!("../../../RELEASE_NOTES.md");
const BAKED_CHANGES: &str = include_str!("../../../RELEASE_CHANGES.md");
const CACHE_FILE: &str = "release-notes-v2.json";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseNotes {
    pub version: String,
    pub notes: Option<String>,
    pub date: Option<String>,
    pub commits: Option<u32>,
    pub compare: Option<String>,
    pub contributors: Vec<Contributor>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub avatars: HashMap<String, String>,
    /// Nothing GitHub holds would add to it.
    #[serde(default)]
    pub complete: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HistoryManifest {
    v: u32,
    #[serde(default)]
    base: String,
    #[serde(default)]
    base_aliases: Vec<String>,
    target: String,
    #[serde(default)]
    credits_complete: bool,
    #[serde(default)]
    people: Vec<ManifestPerson>,
    #[serde(default)]
    avatars: HashMap<String, String>,
    #[serde(default)]
    releases: Vec<ManifestRelease>,
}

#[derive(Clone, Deserialize)]
struct ManifestPerson {
    login: String,
    name: String,
    avatar: String,
}

#[derive(Deserialize)]
struct ManifestRelease {
    tag: String,
    #[serde(default)]
    aliases: Vec<String>,
    #[serde(default)]
    date: Option<String>,
    #[serde(default)]
    stable: bool,
    commits: u32,
    #[serde(default)]
    contributors: Vec<(usize, u32)>,
}

struct HistorySegment {
    tag: String,
    version: Version,
    aliases: Vec<String>,
    date: Option<String>,
    stable: bool,
    commits: u32,
    contributors: Vec<(usize, u32)>,
    changes: Vec<String>,
}

struct BundledHistory {
    base: String,
    base_version: Option<Version>,
    base_aliases: Vec<String>,
    target: String,
    credits_complete: bool,
    people: Vec<ManifestPerson>,
    avatars: HashMap<String, String>,
    segments: Vec<HistorySegment>,
}

#[derive(Deserialize)]
struct GithubRelease {
    body: Option<String>,
    published_at: Option<String>,
}

#[derive(Deserialize)]
struct GithubRef {
    #[serde(rename = "ref")]
    name: String,
}

#[derive(Deserialize)]
struct Comparison {
    total_commits: u32,
    #[serde(default)]
    commits: Vec<ComparedCommit>,
}

#[derive(Deserialize)]
struct ComparedCommit {
    author: Option<Account>,
    commit: CommitDetail,
}

#[derive(Deserialize)]
struct Account {
    login: String,
    avatar_url: String,
    #[serde(rename = "type")]
    kind: String,
}

#[derive(Deserialize)]
struct CommitDetail {
    author: Option<ReleaseCommitAuthor>,
}

#[derive(Deserialize)]
struct ReleaseCommitAuthor {
    name: String,
}

struct ReleaseManifest {
    notes: Option<String>,
    date: Option<String>,
    credits: Option<ReleaseCredits>,
}

fn parse_release_tag(tag: &str) -> Option<Version> {
    Version::parse(tag.strip_prefix('v')?).ok()
}

fn is_valid_avatar_data(url: &str, data: &str) -> bool {
    if !url.starts_with(AVATAR_ORIGIN) || data.len() > MAX_AVATAR_BYTES {
        return false;
    }
    ["png", "jpeg", "gif", "webp"]
        .iter()
        .find_map(|kind| data.strip_prefix(&format!("data:image/{kind};base64,")))
        .is_some_and(|payload| !payload.is_empty())
}

fn bounded_inline_avatars<'a>(
    raw: &HashMap<String, String>,
    priority_urls: impl Iterator<Item = &'a str>,
) -> HashMap<String, String> {
    let mut kept = HashMap::new();
    for url in priority_urls {
        if kept.len() >= MAX_INLINE_AVATARS {
            return kept;
        }
        if let Some(data) = raw.get(url) {
            if is_valid_avatar_data(url, data) {
                kept.insert(url.to_owned(), data.clone());
            }
        }
    }
    for (url, data) in raw {
        if kept.len() >= MAX_INLINE_AVATARS {
            break;
        }
        if !kept.contains_key(url) && is_valid_avatar_data(url, data) {
            kept.insert(url.clone(), data.clone());
        }
    }
    kept
}

/// The manifest is not signed, so only links back to this repository and inline images are kept.
pub fn bundled_credits(manifest: &serde_json::Value) -> Option<ReleaseCredits> {
    let mut credits = ReleaseCredits::deserialize(manifest.get("credits")?).ok()?;
    if !credits.compare.starts_with(&format!("{REPO_WEB}/compare/")) {
        return None;
    }
    credits
        .contributors
        .retain(|person| person.avatar.starts_with(AVATAR_ORIGIN));
    credits.avatars = bounded_inline_avatars(
        &credits.avatars,
        credits
            .contributors
            .iter()
            .map(|person| person.avatar.as_str()),
    );
    Some(credits)
}

fn parse_manifest(raw: &serde_json::Value, version: &str) -> Option<ReleaseManifest> {
    if raw
        .get("version")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|listed| listed.trim_start_matches('v') != version)
    {
        return None;
    }
    let notes = raw
        .get("notes")
        .and_then(serde_json::Value::as_str)
        .filter(|body| !body.trim().is_empty())
        .map(str::to_owned);
    let date = raw
        .get("pub_date")
        .and_then(serde_json::Value::as_str)
        .filter(|date| !date.trim().is_empty())
        .map(str::to_owned);
    let credits = bundled_credits(raw);
    Some(ReleaseManifest {
        notes,
        date,
        credits,
    })
}

fn compare_bounds(compare: &str) -> Option<(&str, &str)> {
    compare
        .strip_prefix(&format!("{REPO_WEB}/compare/"))?
        .split_once("...")
}

fn credits_cover(credits: &ReleaseCredits, tag: &str, since: Option<&str>) -> bool {
    let Some((from, to)) = compare_bounds(&credits.compare) else {
        return false;
    };
    if to != tag {
        return false;
    }
    match since {
        Some(since) => from == format!("v{since}"),
        None => !from.is_empty(),
    }
}

/// Combines contiguous per-release manifest credits from `from` to `to` into one range.
fn merge_credits_chain(from: &str, to: &str, hops: &[ReleaseCredits]) -> Option<ReleaseCredits> {
    if hops.is_empty() {
        return None;
    }
    let mut expected = from;
    let mut total_commits = 0u32;
    let mut people: Vec<Contributor> = Vec::new();
    for hop in hops {
        let (start, end) = compare_bounds(&hop.compare)?;
        if start != expected {
            return None;
        }
        expected = end;
        total_commits = total_commits.saturating_add(hop.commits);
        for person in &hop.contributors {
            match people
                .iter_mut()
                .find(|existing| existing.login == person.login)
            {
                Some(existing) => {
                    existing.commits = existing.commits.saturating_add(person.commits);
                    existing.name = person.name.clone();
                    existing.avatar = person.avatar.clone();
                }
                None => people.push(person.clone()),
            }
        }
    }
    if expected != to {
        return None;
    }
    people.sort_by_key(|person| std::cmp::Reverse(person.commits));
    Some(ReleaseCredits {
        commits: total_commits,
        compare: format!("{REPO_WEB}/compare/{from}...{to}"),
        contributors: people,
        avatars: HashMap::new(),
    })
}

/// Whether `candidate` is a valid semantic version strictly older than `target`.
pub fn is_older_version(candidate: &str, target: &str) -> bool {
    match (Version::parse(candidate), Version::parse(target)) {
        (Ok(a), Ok(b)) => a < b,
        _ => false,
    }
}

/// Whether `candidate` is equal to or newer than `target` (falling back to exact string match
/// when either version is not a semantic version).
pub fn is_same_or_newer_version(candidate: &str, target: &str) -> bool {
    match (Version::parse(candidate), Version::parse(target)) {
        (Ok(a), Ok(b)) => a >= b,
        _ => !candidate.is_empty() && candidate == target,
    }
}

/// Monotonic semantic-version maximum used so cross-host sync never regresses `lastSeenVersion`.
pub fn max_version(a: &str, b: &str) -> String {
    match (Version::parse(a), Version::parse(b)) {
        (Ok(va), Ok(vb)) => if va >= vb { a } else { b }.to_owned(),
        (Ok(_), Err(_)) => a.to_owned(),
        (Err(_), Ok(_)) => b.to_owned(),
        (Err(_), Err(_)) => a.max(b).to_owned(),
    }
}

fn baked_history() -> Option<&'static BundledHistory> {
    static PARSED: OnceLock<Option<BundledHistory>> = OnceLock::new();
    PARSED
        .get_or_init(|| parse_bundled_history(BAKED_CHANGES))
        .as_ref()
}

fn parse_bundled_history(changes: &str) -> Option<BundledHistory> {
    let (markdown, after_start) = changes.split_once(MANIFEST_START)?;
    let (_, after_line) = after_start.split_once('\n')?;
    let (json_block, _) = after_line.rsplit_once(MANIFEST_END)?;
    let raw: serde_json::Value = serde_json::from_slice(json_block.trim().as_bytes()).ok()?;
    let manifest: HistoryManifest = serde_json::from_value(raw).ok()?;
    if manifest.v != 1
        || manifest.releases.is_empty()
        || parse_release_tag(&manifest.target).is_none()
        || manifest.releases.last()?.tag != manifest.target
    {
        return None;
    }
    let base_version = if manifest.base.is_empty() {
        None
    } else {
        Some(parse_release_tag(&manifest.base)?)
    };

    let mut bullets_by_tag: HashMap<&str, Vec<String>> = HashMap::new();
    if let Some((_, shipped)) = shipped_since_stable(markdown) {
        for entry in shipped {
            bullets_by_tag.insert(
                entry.tag,
                entry.changes.into_iter().map(str::to_owned).collect(),
            );
        }
    }

    let mut segments = Vec::with_capacity(manifest.releases.len());
    for release in manifest.releases {
        let version = parse_release_tag(&release.tag)?;
        let aliases = release
            .aliases
            .into_iter()
            .filter(|alias| parse_release_tag(alias).is_some())
            .collect();
        let changes = bullets_by_tag
            .remove(release.tag.as_str())
            .unwrap_or_default();
        segments.push(HistorySegment {
            tag: release.tag,
            version,
            aliases,
            date: release.date,
            stable: release.stable,
            commits: release.commits,
            contributors: release.contributors,
            changes,
        });
    }

    let avatars = bounded_inline_avatars(
        &manifest.avatars,
        manifest.people.iter().map(|person| person.avatar.as_str()),
    );
    let base_aliases = manifest
        .base_aliases
        .into_iter()
        .filter(|alias| parse_release_tag(alias).is_some())
        .collect();
    Some(BundledHistory {
        base: manifest.base,
        base_version,
        base_aliases,
        target: manifest.target,
        credits_complete: manifest.credits_complete,
        people: manifest.people,
        avatars,
        segments,
    })
}

fn own_baked_notes<'a>(notes: &'a str, tag: &str) -> Option<&'a str> {
    (notes.lines().next() == Some(format!("# Sikemux {tag}").as_str())).then_some(notes)
}

fn resolve_from_history(
    history: &BundledHistory,
    own_notes: Option<&str>,
    version: &str,
    since: Option<&str>,
) -> Option<ReleaseNotes> {
    let tag = format!("v{version}");
    if history.target != tag {
        return None;
    }
    let target_seg = history.segments.last()?;
    let len = history.segments.len();

    let prev_stable_idx = history
        .segments
        .get(..len.saturating_sub(1))
        .unwrap_or_default()
        .iter()
        .rposition(|seg| seg.stable);

    let (effective_from, slice, prefer_own_notes): (String, &[HistorySegment], bool) = match since {
        None => {
            if target_seg.stable {
                match prev_stable_idx.and_then(|idx| {
                    Some((
                        history.segments.get(idx)?.tag.clone(),
                        history.segments.get(idx + 1..)?,
                    ))
                }) {
                    Some((from, slice)) => (from, slice, true),
                    None => (history.base.clone(), &history.segments[..], true),
                }
            } else {
                let from = len
                    .checked_sub(2)
                    .and_then(|idx| history.segments.get(idx))
                    .map_or_else(|| history.base.clone(), |seg| seg.tag.clone());
                let slice = history
                    .segments
                    .get(len.saturating_sub(1)..)
                    .unwrap_or_default();
                (from, slice, true)
            }
        }
        Some(from_ver) => {
            let from_tag = format!("v{from_ver}");
            let from_semver = Version::parse(from_ver).ok()?;
            let exact = history
                .segments
                .iter()
                .position(|seg| seg.tag == from_tag || seg.aliases.iter().any(|a| a == &from_tag));
            if let Some(idx) = exact {
                let slice = history.segments.get(idx + 1..).unwrap_or_default();
                let single_stable_hop = target_seg.stable
                    && prev_stable_idx.is_some_and(|prev| prev == idx)
                    && history.segments.get(idx).is_some_and(|seg| seg.stable);
                (from_tag, slice, single_stable_hop)
            } else if !history.base.is_empty()
                && (history.base == from_tag || history.base_aliases.iter().any(|a| a == &from_tag))
            {
                let single_stable_hop = target_seg.stable && prev_stable_idx.is_none();
                (from_tag, &history.segments[..], single_stable_hop)
            } else if history
                .base_version
                .as_ref()
                .is_some_and(|base| from_semver > *base)
            {
                match history
                    .segments
                    .iter()
                    .rposition(|seg| seg.version <= from_semver)
                    .and_then(|idx| {
                        Some((
                            history.segments.get(idx)?.tag.clone(),
                            history.segments.get(idx + 1..)?,
                        ))
                    }) {
                    Some((from, slice)) => (from, slice, false),
                    None => (history.base.clone(), &history.segments[..], false),
                }
            } else {
                // Clamp both changelog and credits to the bundled base so the left rail,
                // compare link, and right-pane notes can never disagree.
                (history.base.clone(), &history.segments[..], false)
            }
        }
    };

    let own = own_notes
        .filter(|text| !text.trim().is_empty())
        .map(str::to_owned);
    let notes = if prefer_own_notes {
        own.or_else(|| format_range_notes(&effective_from, slice))
    } else {
        format_range_notes(&effective_from, slice)
    };

    let total_commits: u32 = slice
        .iter()
        .fold(0u32, |acc, seg| acc.saturating_add(seg.commits));
    let mut counts: HashMap<usize, u32> = HashMap::new();
    for seg in slice {
        for &(person_idx, count) in &seg.contributors {
            if person_idx < history.people.len() {
                *counts.entry(person_idx).or_default() = counts
                    .get(&person_idx)
                    .copied()
                    .unwrap_or(0)
                    .saturating_add(count);
            }
        }
    }
    let mut contributors: Vec<Contributor> = counts
        .into_iter()
        .filter_map(|(idx, commits)| {
            let person = history.people.get(idx)?;
            if !person.avatar.starts_with(AVATAR_ORIGIN) {
                return None;
            }
            Some(Contributor {
                login: person.login.clone(),
                name: person.name.clone(),
                commits,
                avatar: person.avatar.clone(),
            })
        })
        .collect();
    contributors.sort_by(|a, b| {
        b.commits
            .cmp(&a.commits)
            .then_with(|| a.login.cmp(&b.login))
    });

    let mut avatars = HashMap::new();
    for person in &contributors {
        if let Some(data) = history.avatars.get(&person.avatar) {
            avatars.insert(person.avatar.clone(), data.clone());
        }
    }
    remember_avatars(&avatars);

    let compare = (!effective_from.is_empty())
        .then(|| format!("{REPO_WEB}/compare/{effective_from}...{tag}"));
    let complete = history.credits_complete && (!slice.is_empty() || total_commits == 0);

    Some(ReleaseNotes {
        version: version.to_owned(),
        notes,
        date: target_seg.date.clone(),
        commits: Some(total_commits),
        compare,
        contributors,
        avatars,
        complete,
    })
}

fn format_range_notes(effective_from: &str, slice: &[HistorySegment]) -> Option<String> {
    if slice.is_empty() {
        return None;
    }
    type ReleaseLineGroup<'a> = ((u64, u64, u64), Vec<&'a HistorySegment>);
    let mut groups: Vec<ReleaseLineGroup<'_>> = Vec::new();
    for seg in slice {
        let core = (seg.version.major, seg.version.minor, seg.version.patch);
        match groups.last_mut() {
            Some((last_core, segs)) if *last_core == core => segs.push(seg),
            _ => groups.push((core, vec![seg])),
        }
    }

    if groups.len() == 1 {
        let mut seen = HashSet::new();
        let mut bullets = Vec::new();
        for seg in slice {
            for change in &seg.changes {
                if seen.insert(change.as_str()) {
                    bullets.push(format!("- {change}"));
                }
            }
        }
        if bullets.is_empty() {
            return None;
        }
        let heading = effective_from.trim_start_matches('v');
        let heading = if heading.is_empty() {
            "Changes".to_owned()
        } else {
            format!("New since {heading}")
        };
        return Some(format!("## {heading}\n\n{}\n", bullets.join("\n")));
    }

    let from_clean = effective_from.trim_start_matches('v');
    let from_semver = Version::parse(from_clean).ok();
    let mut sections = Vec::new();
    for (idx, (core, segs)) in groups.iter().enumerate().rev() {
        let mut seen = HashSet::new();
        let mut bullets = Vec::new();
        for seg in segs {
            for change in &seg.changes {
                if seen.insert(change.as_str()) {
                    bullets.push(format!("- {change}"));
                }
            }
        }
        if bullets.is_empty() {
            continue;
        }
        let last_seg = segs.last().copied()?;
        let base_label = if last_seg.stable {
            last_seg.tag.clone()
        } else if let Some(stable) = segs.iter().rev().find(|s| s.stable) {
            stable.tag.clone()
        } else {
            last_seg.tag.clone()
        };
        let label = if idx == 0
            && from_semver
                .as_ref()
                .is_some_and(|v| !v.pre.is_empty() && (v.major, v.minor, v.patch) == *core)
        {
            format!("{base_label} (since {from_clean})")
        } else {
            base_label
        };
        sections.push(format!("## {label}\n\n{}", bullets.join("\n")));
    }

    if sections.is_empty() {
        return None;
    }
    Some(format!("{}\n", sections.join("\n\n")))
}

/// The notes this host holds without asking anyone: instant bundled history when the build
/// carries a complete manifest, else cached notes on disk, else partial baked notes.
pub fn held_notes(
    version: String,
    since: Option<String>,
    dir: Option<&Path>,
) -> Result<ReleaseNotes, String> {
    let (_, since) = range(&version, since)?;
    let tag = format!("v{version}");
    let bundled = baked_history().and_then(|history| {
        resolve_from_history(
            history,
            own_baked_notes(BAKED_NOTES, &tag),
            &version,
            since.as_deref(),
        )
    });
    if let Some(notes) = bundled.as_ref().filter(|notes| notes.complete) {
        return Ok(notes.clone());
    }
    if let Some(known) = dir.and_then(|dir| cached_notes(dir, &cache_key(&version, &since))) {
        remember_avatars(&known.avatars);
        return Ok(known);
    }
    if let Some(partial) = bundled {
        return Ok(partial);
    }
    baked_notes(BAKED_NOTES, BAKED_CHANGES, &version, since.as_deref())
        .ok_or_else(|| format!("this build holds no notes for v{version}"))
}

fn range(version: &str, since: Option<String>) -> Result<(Version, Option<String>), String> {
    let parsed = Version::parse(version)
        .map_err(|_| "a release version must be a semantic version".to_owned())?;
    let since = since
        .map(|since| match Version::parse(&since) {
            Ok(read) if read < parsed => Ok(Some(since)),
            Ok(_) => Ok(None),
            Err(_) => Err("a release version must be a semantic version".to_owned()),
        })
        .transpose()?
        .flatten();
    Ok((parsed, since))
}

fn cache_key(version: &str, since: &Option<String>) -> String {
    match since {
        Some(since) => format!("{since}...{version}"),
        None => version.to_owned(),
    }
}

/// The changes `scripts/release-history.mjs` (or legacy `stamp-nightly.sh`) lists per release.
struct Shipped<'a> {
    tag: &'a str,
    commits: u32,
    changes: Vec<&'a str>,
}

/// The base release's tag, and what each release since it shipped, oldest first.
fn shipped_since_stable(changes: &str) -> Option<(&str, Vec<Shipped<'_>>)> {
    let markdown = changes
        .split_once(MANIFEST_START)
        .map_or(changes, |(before, _)| before);
    let mut lines = markdown.lines();
    let base = lines.next()?.strip_prefix("# Changes since ")?;
    let mut shipped: Vec<Shipped> = Vec::new();
    for line in lines {
        if let Some(heading) = line.strip_prefix("## ") {
            let (tag, commits) = heading.split_once(" · ")?;
            shipped.push(Shipped {
                tag,
                commits: commits.strip_suffix(" commits")?.parse().ok()?,
                changes: Vec::new(),
            });
        } else if let Some(change) = line.strip_prefix("- ") {
            shipped.last_mut()?.changes.push(change);
        }
    }
    Some((base, shipped))
}

fn shipped_after<'a, 'b>(
    from: &str,
    base: &str,
    shipped: &'b [Shipped<'a>],
) -> Option<&'b [Shipped<'a>]> {
    match shipped.iter().position(|it| it.tag == from) {
        Some(at) => shipped.get(at + 1..),
        None => (from == base).then_some(shipped),
    }
}

/// What a legacy `RELEASE_CHANGES.md` says changed since `since`, together with the effective
/// base version (clamped to `base` when `since` predates `base` so text and credits stay aligned).
fn listed_since<'a>(
    changes: &'a str,
    tag: &str,
    since: &'a str,
) -> Option<(&'a str, Option<String>)> {
    let (base, shipped) = shipped_since_stable(changes)?;
    if shipped.last()?.tag != tag {
        return None;
    }
    Some(match shipped_after(&format!("v{since}"), base, &shipped) {
        Some(later) => (since, new_since(since, later)),
        None => {
            let clamped = base.trim_start_matches('v');
            (clamped, new_since(clamped, &shipped))
        }
    })
}

fn baked_notes(
    notes: &str,
    changes: &str,
    version: &str,
    since: Option<&str>,
) -> Option<ReleaseNotes> {
    let tag = format!("v{version}");
    if let Some(history) = parse_bundled_history(changes) {
        if let Some(resolved) =
            resolve_from_history(&history, own_baked_notes(notes, &tag), version, since)
        {
            return Some(resolved);
        }
    }
    let own = notes.lines().next() == Some(format!("# Sikemux {tag}").as_str());
    let ranges = shipped_since_stable(changes)
        .filter(|(_, shipped)| shipped.last().is_some_and(|last| last.tag == tag));
    let (notes, credits) = match (since, ranges) {
        (Some(since), Some((base, shipped))) => {
            let from = format!("v{since}");
            let later = shipped_after(&from, base, &shipped)?;
            let commits = later
                .iter()
                .fold(0u32, |acc, it| acc.saturating_add(it.commits));
            (new_since(since, later), Some((from, commits)))
        }
        (Some(_), None) => return None,
        (None, _) if !own => return None,
        (None, ranges) => {
            let credits = ranges.and_then(|(base, shipped)| {
                let (own, before) = shipped.split_last()?;
                let from = before.last().map_or(base, |it| it.tag);
                Some((from.to_owned(), own.commits))
            });
            (Some(notes.to_owned()), credits)
        }
    };
    let (compare, commits) = credits
        .map(|(from, commits)| (format!("{REPO_WEB}/compare/{from}...{tag}"), commits))
        .unzip();
    Some(ReleaseNotes {
        version: version.to_owned(),
        notes,
        date: None,
        commits,
        compare,
        contributors: Vec::new(),
        avatars: HashMap::new(),
        complete: false,
    })
}

fn range_commits(changes: &str, tag: &str, since: &str) -> Option<(String, u32)> {
    let (base, shipped) = shipped_since_stable(changes)?;
    if shipped.last()?.tag != tag {
        return None;
    }
    let from = format!("v{since}");
    let later = shipped_after(&from, base, &shipped)?;
    let commits = later
        .iter()
        .fold(0u32, |acc, it| acc.saturating_add(it.commits));
    Some((format!("{REPO_WEB}/compare/{from}...{tag}"), commits))
}

/// The notes of one published release, and everyone who committed to it. Checks the build's
/// bundled history first (0ms, zero network), then disk cache, then the release's static
/// `RELEASE_CHANGES.md` / `latest.json` assets before falling back to GitHub's REST API.
pub async fn release_notes(
    version: String,
    since: Option<String>,
    dir: Option<&Path>,
) -> Result<ReleaseNotes, String> {
    release_notes_from(version, since, dir, REPO_WEB, REPO_API).await
}

async fn release_notes_from(
    version: String,
    since: Option<String>,
    dir: Option<&Path>,
    web: &str,
    api: &str,
) -> Result<ReleaseNotes, String> {
    let (parsed, since) = range(&version, since)?;
    let tag = format!("v{version}");
    if let Some(notes) = baked_history()
        .and_then(|history| {
            resolve_from_history(
                history,
                own_baked_notes(BAKED_NOTES, &tag),
                &version,
                since.as_deref(),
            )
        })
        .filter(|notes| notes.complete)
    {
        return Ok(notes);
    }
    let key = cache_key(&version, &since);
    if let Some(known) = dir.and_then(|dir| cached_notes(dir, &key)) {
        remember_avatars(&known.avatars);
        return Ok(known);
    }
    let (manifest, changes) =
        tokio::join!(fetch_manifest(web, &tag, &version), changes_of(web, &tag),);
    let manifest = manifest.ok();
    let changes = changes.ok();
    if let Some(credits) = manifest
        .as_ref()
        .and_then(|manifest| manifest.credits.as_ref())
    {
        remember_avatars(&credits.avatars);
    }
    let bundled_resolved = changes
        .as_deref()
        .and_then(parse_bundled_history)
        .and_then(|history| {
            let own = manifest
                .as_ref()
                .and_then(|manifest| manifest.notes.as_deref());
            resolve_from_history(&history, own, &version, since.as_deref())
        });
    if let Some(mut resolved) = bundled_resolved.as_ref().filter(|n| n.complete).cloned() {
        if resolved.date.is_none() {
            resolved.date = manifest.as_ref().and_then(|m| m.date.clone());
        }
        if let Some(dir) = dir.filter(|_| resolved.compare.is_some()) {
            remember_notes(dir, &key, &resolved);
        }
        return Ok(resolved);
    }
    let partial_history = bundled_resolved;
    let listed = if partial_history.is_none() {
        since
            .as_deref()
            .zip(changes.as_deref())
            .and_then(|(since, changes)| listed_since(changes, &tag, since))
    } else {
        None
    };
    let effective_since: Option<String> = if let Some(partial) = partial_history.as_ref() {
        partial
            .compare
            .as_deref()
            .and_then(compare_bounds)
            .map(|(from, _)| from.trim_start_matches('v').to_owned())
            .or_else(|| since.clone())
    } else {
        match (&since, &listed) {
            (Some(_), Some((clamped, _))) => Some((*clamped).to_owned()),
            (other, _) => other.clone(),
        }
    };
    let listed_body = listed.map(|(_, body)| body);
    let (own_notes, date, credits) = match manifest {
        Some(manifest) => {
            let credits = match (manifest.credits, effective_since.as_deref()) {
                (Some(credits), since) if credits_cover(&credits, &tag, since) => Some(credits),
                (Some(last), Some(since)) => {
                    match manifest_chain_credits(web, changes.as_deref(), since, &tag, &last).await
                    {
                        Some(merged) => Some(merged),
                        None => credits_between(api, &format!("v{since}"), &tag).await,
                    }
                }
                (_, Some(since)) => credits_between(api, &format!("v{since}"), &tag).await,
                (_, None) => match previous_tag(api, &parsed).await {
                    Some(previous) => credits_between(api, &previous, &tag).await,
                    None => None,
                },
            };
            (manifest.notes, manifest.date, credits)
        }
        None => {
            let release_url = format!("{api}/releases/tags/{tag}");
            let (release, credits) = tokio::join!(get_json::<GithubRelease>(&release_url), async {
                let previous = match &effective_since {
                    Some(since) => format!("v{since}"),
                    None => previous_tag(api, &parsed).await?,
                };
                credits_between(api, &previous, &tag).await
            });
            match release {
                Ok(release) => (
                    release.body.filter(|body| !body.trim().is_empty()),
                    release.published_at,
                    credits,
                ),
                Err(_) if partial_history.is_some() => (None, None, credits),
                Err(error) => return Err(format!("GitHub has no release {tag}: {error}")),
            }
        }
    };
    let (partial_notes, partial_date, partial_range) = match partial_history {
        Some(partial) => (
            Some(partial.notes),
            partial.date,
            partial.compare.zip(partial.commits),
        ),
        None => (None, None, None),
    };
    let notes = match partial_notes {
        Some(Some(body)) => Some(body),
        Some(None) if since.is_some() => None,
        Some(None) => own_notes,
        None => listed_body.unwrap_or(own_notes),
    };
    let date = date.or(partial_date);
    let fallback_range = credits
        .is_none()
        .then(|| {
            partial_range.or_else(|| {
                effective_since
                    .as_deref()
                    .zip(changes.as_deref())
                    .and_then(|(since, changes)| range_commits(changes, &tag, since))
            })
        })
        .flatten();
    let (commits, compare, contributors, avatars, complete) = match credits {
        Some(credits) => (
            Some(credits.commits),
            Some(credits.compare),
            credits.contributors,
            credits.avatars,
            true,
        ),
        None => match fallback_range {
            Some((compare, commits)) => (
                Some(commits),
                Some(compare),
                Vec::new(),
                HashMap::new(),
                false,
            ),
            None => (None, None, Vec::new(), HashMap::new(), false),
        },
    };
    let notes = ReleaseNotes {
        version,
        notes,
        date,
        commits,
        compare,
        contributors,
        avatars,
        complete,
    };
    if let Some(dir) = dir.filter(|_| notes.complete && notes.compare.is_some()) {
        remember_notes(dir, &key, &notes);
    }
    Ok(notes)
}

async fn fetch_manifest(web: &str, tag: &str, version: &str) -> Result<ReleaseManifest, String> {
    let url = format!("{web}/releases/download/{tag}/latest.json");
    let raw: serde_json::Value = get_json(&url).await?;
    parse_manifest(&raw, version).ok_or_else(|| format!("manifest {tag} did not match v{version}"))
}

async fn manifest_chain_credits(
    web: &str,
    changes: Option<&str>,
    since: &str,
    tag: &str,
    last: &ReleaseCredits,
) -> Option<ReleaseCredits> {
    let (base, shipped) = shipped_since_stable(changes?)?;
    if shipped.last()?.tag != tag {
        return None;
    }
    let from = format!("v{since}");
    let later = shipped_after(&from, base, &shipped)?;
    if later.len() < 2 || later.len() > MAX_MANIFEST_HOPS {
        return None;
    }
    let (_, earlier) = later.split_last()?;
    let earlier_tags: Vec<String> = earlier.iter().map(|entry| entry.tag.to_owned()).collect();
    let mut fetching = JoinSet::new();
    for (index, hop_tag) in earlier_tags.into_iter().enumerate() {
        let web = web.to_owned();
        fetching.spawn(async move {
            let version = hop_tag.trim_start_matches('v').to_owned();
            (index, fetch_manifest(&web, &hop_tag, &version).await.ok())
        });
    }
    let mut fetched = Vec::with_capacity(later.len() - 1);
    while let Some(joined) = fetching.join_next().await {
        let (index, manifest) = joined.ok()?;
        let credits = manifest?.credits?;
        remember_avatars(&credits.avatars);
        fetched.push((index, credits));
    }
    fetched.sort_by_key(|(index, _)| *index);
    let mut hops: Vec<ReleaseCredits> = fetched.into_iter().map(|(_, credits)| credits).collect();
    hops.push(last.clone());
    merge_credits_chain(&from, tag, &hops)
}

fn new_since(since: &str, shipped: &[Shipped<'_>]) -> Option<String> {
    let listed: Vec<String> = shipped
        .iter()
        .flat_map(|it| &it.changes)
        .map(|change| format!("- {change}"))
        .collect();
    if listed.is_empty() {
        return None;
    }
    Some(format!("## New since {since}\n\n{}\n", listed.join("\n")))
}

/// The list published with a nightly, unless this build is that nightly.
async fn changes_of(web: &str, tag: &str) -> Result<String, String> {
    let baked = shipped_since_stable(BAKED_CHANGES);
    if baked.is_some_and(|(_, shipped)| shipped.last().is_some_and(|last| last.tag == tag)) {
        return Ok(BAKED_CHANGES.to_owned());
    }
    let url = format!("{web}/releases/download/{tag}/RELEASE_CHANGES.md");
    let request = client()
        .map_err(|error| error.to_string())?
        .get(&url)
        .timeout(FETCH_TIMEOUT)
        .header(reqwest::header::ACCEPT, "application/vnd.github+json");
    let bytes = fetch_bounded(request, MAX_CHANGES_BYTES)
        .await
        .ok_or_else(|| format!("release changes {tag} could not be fetched or exceeded limit"))?;
    String::from_utf8(bytes).map_err(|error| error.to_string())
}

async fn previous_tag(api: &str, version: &Version) -> Option<String> {
    let refs: Vec<GithubRef> = get_json(&format!("{api}/git/matching-refs/tags/v"))
        .await
        .ok()?;
    let tags = refs
        .iter()
        .filter_map(|reference| reference.name.strip_prefix("refs/tags/"));
    previous_release(version, tags)
}

/// A nightly follows whatever shipped last; a stable release follows the last stable one.
fn previous_release<'a>(version: &Version, tags: impl Iterator<Item = &'a str>) -> Option<String> {
    tags.filter_map(|tag| {
        let candidate = Version::parse(tag.strip_prefix('v')?).ok()?;
        let comparable = !version.pre.is_empty() || candidate.pre.is_empty();
        (comparable && candidate < *version).then_some((candidate, tag))
    })
    .max_by(|(a, _), (b, _)| a.cmp(b))
    .map(|(_, tag)| tag.to_owned())
}

async fn credits_between(api: &str, previous: &str, tag: &str) -> Option<ReleaseCredits> {
    let page_url = |page: usize| {
        format!("{api}/compare/{previous}...{tag}?per_page={COMMITS_PER_PAGE}&page={page}")
    };
    let first: Comparison = get_json(&page_url(1)).await.ok()?;
    let total = first.total_commits;
    let mut commits = first.commits;
    let pages = (total as usize).div_ceil(COMMITS_PER_PAGE);
    let mut fetching = JoinSet::new();
    for page in 2..=pages {
        let url = page_url(page);
        fetching.spawn(async move { (page, get_json::<Comparison>(&url).await) });
    }
    let mut rest = Vec::new();
    while let Some(joined) = fetching.join_next().await {
        let (page, comparison) = joined.ok()?;
        rest.push((page, comparison.ok()?.commits));
    }
    rest.sort_by_key(|(page, _)| *page);
    commits.extend(rest.into_iter().flat_map(|(_, page)| page));
    Some(ReleaseCredits {
        commits: total,
        compare: format!("{REPO_WEB}/compare/{previous}...{tag}"),
        contributors: tally(commits),
        avatars: HashMap::new(),
    })
}

/// People ordered by how many commits they made, one entry per GitHub account. A commit
/// with no account behind it joins the person of the same name; bots credit nobody.
fn tally(commits: Vec<ComparedCommit>) -> Vec<Contributor> {
    let mut people: Vec<Contributor> = Vec::new();
    let mut strangers = Vec::new();
    for commit in commits {
        let name = commit
            .commit
            .author
            .map(|author| author.name.trim().to_owned())
            .filter(|name| !name.is_empty());
        let Some(account) = commit.author else {
            strangers.extend(name);
            continue;
        };
        if account.kind != "User" {
            continue;
        }
        match people
            .iter_mut()
            .find(|person| person.login == account.login)
        {
            Some(person) => person.commits += 1,
            None => people.push(Contributor {
                name: name.unwrap_or_else(|| account.login.clone()),
                login: account.login,
                commits: 1,
                avatar: account.avatar_url,
            }),
        }
    }
    for name in strangers {
        if let Some(person) = people
            .iter_mut()
            .find(|person| person.name == name || person.login == name)
        {
            person.commits += 1;
        }
    }
    people.sort_by_key(|person| std::cmp::Reverse(person.commits));
    people
}

async fn get(url: &str) -> Result<reqwest::Response, String> {
    let response = client()
        .map_err(|error| error.to_string())?
        .get(url)
        .timeout(FETCH_TIMEOUT)
        .header(reqwest::header::ACCEPT, "application/vnd.github+json")
        .send()
        .await
        .map_err(|error| error.to_string())?;
    if !response.status().is_success() {
        return Err(response.status().to_string());
    }
    Ok(response)
}

async fn get_json<T: DeserializeOwned>(url: &str) -> Result<T, String> {
    let bytes = get(url)
        .await?
        .bytes()
        .await
        .map_err(|error| error.to_string())?;
    serde_json::from_slice::<serde_json::Value>(&bytes)
        .and_then(serde_json::from_value)
        .map_err(|error| error.to_string())
}

fn read_cache(dir: &Path) -> HashMap<String, ReleaseNotes> {
    std::fs::read(dir.join(CACHE_FILE))
        .ok()
        .and_then(|bytes| {
            serde_json::from_slice::<serde_json::Value>(&bytes)
                .and_then(serde_json::from_value)
                .ok()
        })
        .unwrap_or_default()
}

fn cached_notes(dir: &Path, key: &str) -> Option<ReleaseNotes> {
    read_cache(dir).remove(key)
}

/// Keeps notes only for this release and newer ones, since older ones are never shown again.
fn remember_notes(dir: &Path, key: &str, notes: &ReleaseNotes) {
    let Ok(shown) = Version::parse(&notes.version) else {
        return;
    };
    let mut cache = read_cache(dir);
    cache.retain(|_, kept| Version::parse(&kept.version).is_ok_and(|kept| kept >= shown));
    cache.insert(key.to_owned(), notes.clone());
    let written = serde_json::to_vec(&cache)
        .map_err(std::io::Error::other)
        .and_then(|json| {
            let mut file = tempfile::NamedTempFile::new_in(dir)?;
            std::io::Write::write_all(&mut file, &json)?;
            file.persist(dir.join(CACHE_FILE))?;
            Ok(())
        });
    if let Err(error) = written {
        eprintln!("sikemux core: the release notes were not kept: {error}");
    }
}

/// Avatars keyed by the address GitHub gave. One that fails to load is left
/// out, and the modal draws the contributor's initial instead.
pub async fn release_avatars(urls: Vec<String>) -> HashMap<String, String> {
    let mut fetching = JoinSet::new();
    for url in urls
        .into_iter()
        .filter(|url| url.starts_with(AVATAR_ORIGIN))
        .take(MAX_AVATARS)
    {
        fetching.spawn(async move {
            if let Some(known) = cached_avatar(&url) {
                return (url, Some(known));
            }
            let data = fetch_avatar(&url).await;
            if let Some(data) = &data {
                remember_avatar(&url, data.clone());
            }
            (url, data)
        });
    }
    let mut found = HashMap::new();
    while let Some(Ok((url, data))) = fetching.join_next().await {
        if let Some(data) = data {
            found.insert(url, data);
        }
    }
    found
}

fn avatar_cache() -> &'static Mutex<HashMap<String, String>> {
    static CACHE: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

fn cached_avatar(url: &str) -> Option<String> {
    avatar_cache()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(url)
        .cloned()
}

fn remember_avatar(url: &str, data: String) {
    avatar_cache()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(url.to_owned(), data);
}

fn remember_avatars(avatars: &HashMap<String, String>) {
    if avatars.is_empty() {
        return;
    }
    let mut cache = avatar_cache()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    for (url, data) in avatars {
        cache.insert(url.clone(), data.clone());
    }
}

fn sized(url: &str) -> String {
    let separator = if url.contains('?') { '&' } else { '?' };
    format!("{url}{separator}s={AVATAR_PIXELS}")
}

async fn fetch_avatar(url: &str) -> Option<String> {
    let request = client().ok()?.get(sized(url)).timeout(FETCH_TIMEOUT);
    let (bytes, mime) = fetch_image(request, MAX_AVATAR_BYTES).await?;
    Some(data_url(mime, &bytes))
}

#[cfg(test)]
#[path = "releases_tests.rs"]
mod tests;
