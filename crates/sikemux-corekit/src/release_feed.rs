//! The feeds that name each channel's newest release, and the key every
//! release is signed with. The core reads them to update the app it runs in,
//! and root reads them to update a host's core.

use std::collections::HashMap;
use std::io::Write;
use std::path::Path;
use std::time::Duration;

use base64::Engine;
use futures_util::StreamExt;
use minisign_verify::PublicKey;
use semver::Version;
use serde::Deserialize;
use serde_json::Value;

use sikemux_release::{Channel, Update, LARGEST_FILE};
use sikemux_view::prefs::UpdateChannel;

const STABLE_FEED: &str =
    "https://github.com/nodelike/sikemux/releases/latest/download/latest.json";
const NIGHTLY_FEED: &str =
    "https://github.com/nodelike/sikemux/releases/download/nightly/latest.json";
const STAFF_FEED: &str = "https://github.com/nodelike/sikemux/releases/download/staff/latest.json";
const CHECK_TIMEOUT: Duration = Duration::from_secs(30);
/// The release scripts check updates against the key the app's Cargo.toml
/// names, so the core reads the same one.
const APP_MANIFEST: &str = include_str!("../../../app/Cargo.toml");

#[derive(Deserialize)]
pub struct Feed {
    pub version: String,
    pub notes: Option<String>,
    pub pub_date: Option<String>,
    pub platforms: HashMap<String, Asset>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct AssetFile {
    pub signature: String,
    pub url: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Asset {
    pub signature: String,
    pub url: String,
    #[serde(default)]
    pub zst: Option<AssetFile>,
}

impl Asset {
    pub fn zst_asset(&self) -> Option<Self> {
        self.zst.as_ref().map(|zst| Self {
            signature: zst.signature.clone(),
            url: zst.url.clone(),
            zst: None,
        })
    }
}

/// Validates that an update download URL points to HTTPS on GitHub Releases (or its
/// GitHub-hosted asset CDN) without embedded credentials.
pub fn validate_asset_url(raw: &str) -> Result<url::Url, String> {
    let parsed = url::Url::parse(raw).map_err(|error| format!("invalid update URL: {error}"))?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("update URL must not contain credentials".into());
    }
    if parsed.scheme() != "https" {
        return Err(format!("update URL must use https: {}", parsed.scheme()));
    }
    let host = parsed.host_str().unwrap_or_default();
    if host == "github.com" {
        if parsed.path().starts_with("/nodelike/sikemux/releases/") {
            return Ok(parsed);
        }
        return Err(format!(
            "update URL on github.com must point to nodelike/sikemux releases: {}",
            parsed.path()
        ));
    }
    if host.ends_with(".githubusercontent.com") {
        return Ok(parsed);
    }
    Err(format!("update URL host is not allowed: {host}"))
}

fn validate_loopback_test_url(raw: &str) -> Result<(), String> {
    let parsed = url::Url::parse(raw).map_err(|error| format!("invalid update URL: {error}"))?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("update URL must not contain credentials".into());
    }
    if parsed.scheme() == "http" && matches!(parsed.host_str(), Some("127.0.0.1" | "[::1]")) {
        return Ok(());
    }
    Err(format!(
        "loopback test fetch only accepts http://127.0.0.1 or http://[::1]: {raw}"
    ))
}

/// A feed's newest release, and the feed as it was, which carries the
/// release's credits.
pub struct Newest {
    pub version: Version,
    pub feed: Feed,
    pub raw: Value,
}

/// What the app on this machine is called in a feed's platforms.
pub fn platform() -> String {
    let system = match std::env::consts::OS {
        "macos" => "darwin",
        other => other,
    };
    format!("{system}-{}", std::env::consts::ARCH)
}

/// What a host's core on this machine is called in a feed's platforms.
pub fn host_platform() -> String {
    format!("host-{}", platform())
}

/// What the native Linux tarball for this machine is called in a feed's platforms.
pub fn linux_tar_platform() -> String {
    format!("linux-tar-{}", std::env::consts::ARCH)
}

fn feeds(channel: UpdateChannel) -> &'static [&'static str] {
    match channel {
        UpdateChannel::Stable => &[STABLE_FEED],
        // A stable release can overtake the newest nightly, so nightly follows both.
        UpdateChannel::Nightly => &[NIGHTLY_FEED, STABLE_FEED],
        // Staff read nightly too, so a staff feed that falls behind never holds them back.
        UpdateChannel::Staff => &[STAFF_FEED, NIGHTLY_FEED, STABLE_FEED],
    }
}

async fn read_feed(url: &'static str) -> Result<Newest, String> {
    let client = crate::http::client().map_err(|error| error.to_string())?;
    let raw: Value = client
        .get(url)
        .header("Accept", "application/json")
        .timeout(CHECK_TIMEOUT)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|error| error.to_string())?
        .json()
        .await
        .map_err(|error| error.to_string())?;
    let feed: Feed = serde_json::from_value(raw.clone()).map_err(|error| error.to_string())?;
    for asset in feed.platforms.values() {
        validate_asset_url(&asset.url)?;
        if let Some(zst) = &asset.zst {
            validate_asset_url(&zst.url)?;
        }
    }
    let version = Version::parse(feed.version.trim_start_matches('v'))
        .map_err(|error| format!("the feed's version: {error}"))?;
    Ok(Newest { version, feed, raw })
}

/// The newest release on `channel`. One feed that does not answer must not
/// hide a release the other one offers; it is an error only when none answers.
pub async fn newest(channel: UpdateChannel) -> Result<Newest, String> {
    let reads: Vec<_> = feeds(channel)
        .iter()
        .map(|url| sikemux_base::runtime::spawn_task_value(read_feed(url)))
        .collect();
    let mut newest: Option<Newest> = None;
    let mut failure = None;
    for read in reads {
        match read
            .await
            .map_err(|error| error.to_string())
            .and_then(|read| read)
        {
            Ok(read)
                if newest
                    .as_ref()
                    .is_none_or(|best| read.version > best.version) =>
            {
                newest = Some(read);
            }
            Ok(_) => {}
            Err(error) => {
                failure.get_or_insert(error);
            }
        }
    }
    newest.ok_or_else(|| failure.unwrap_or_else(|| "no feed answered".into()))
}

pub fn release_key() -> Result<PublicKey, String> {
    let manifest: toml::Value = toml::from_str(APP_MANIFEST).map_err(|error| error.to_string())?;
    let encoded = manifest
        .get("package")
        .and_then(|package| package.get("metadata"))
        .and_then(|metadata| metadata.get("sikemux"))
        .and_then(|app| app.get("updater-key"))
        .and_then(toml::Value::as_str)
        .ok_or("the app's Cargo.toml has no update key")?;
    let text = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .map_err(|error| error.to_string())?;
    PublicKey::decode(&String::from_utf8_lossy(&text)).map_err(|error| error.to_string())
}

/// The releases `channel` may install. Staff and nightly both take stable ones, such as a
/// candidate on the staff feed.
pub fn takes(channel: UpdateChannel) -> Channel {
    match channel {
        UpdateChannel::Stable => Channel::Stable,
        UpdateChannel::Nightly | UpdateChannel::Staff => Channel::Nightly,
    }
}

/// Downloads `asset` to `to` once its signature says it was made for `update`, checking the file
/// against that signature as it comes, and reports each step as bytes done of the whole. A slow
/// download runs as long as it keeps coming; the client stops one that goes quiet.
pub async fn fetch_verified(
    update: &Update,
    asset: &Asset,
    key: &PublicKey,
    to: &Path,
    progress: impl FnMut(u64, Option<u64>),
) -> Result<(), String> {
    validate_asset_url(&asset.url)?;
    fetch_verified_inner(update, asset, key, to, progress).await
}

/// Integration-test helper for local loopback HTTP signature fixtures (`tests/update_signatures.rs`).
/// Production callers must use [`fetch_verified`], which enforces strict HTTPS GitHub Release URLs.
#[doc(hidden)]
pub async fn fetch_verified_loopback_for_test(
    update: &Update,
    asset: &Asset,
    key: &PublicKey,
    to: &Path,
    progress: impl FnMut(u64, Option<u64>),
) -> Result<(), String> {
    validate_loopback_test_url(&asset.url)?;
    fetch_verified_inner(update, asset, key, to, progress).await
}

async fn fetch_verified_inner(
    update: &Update,
    asset: &Asset,
    key: &PublicKey,
    to: &Path,
    mut progress: impl FnMut(u64, Option<u64>),
) -> Result<(), String> {
    let signature = update.signature(&asset.signature)?;
    let mut check = signature.check(key)?;
    let client = crate::http::client().map_err(|error| error.to_string())?;
    let response = client
        .get(&asset.url)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|error| format!("download: {error}"))?;
    let total = response.content_length();
    let too_big = || "the download is larger than any release would be".to_owned();
    if total.is_some_and(|total| total > LARGEST_FILE) {
        return Err(too_big());
    }
    let mut file = std::fs::File::create(to).map_err(|error| error.to_string())?;
    let mut done = 0u64;
    let mut body = response.bytes_stream();
    while let Some(chunk) = body.next().await {
        let chunk = chunk.map_err(|error| format!("download: {error}"))?;
        done += chunk.len() as u64;
        if done > LARGEST_FILE {
            return Err(too_big());
        }
        check.update(&chunk);
        file.write_all(&chunk).map_err(|error| error.to_string())?;
        progress(done, total);
    }
    file.flush().map_err(|error| error.to_string())?;
    check.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dual_publish_manifest_parses_zst_and_remains_backwards_compatible() {
        let json = serde_json::json!({
            "version": "0.6.11-nightly.200",
            "notes": "Test release",
            "pub_date": "2026-12-30T00:00:00Z",
            "platforms": {
                "darwin-aarch64": {
                    "signature": "gz-sig",
                    "url": "https://github.com/nodelike/sikemux/releases/download/v0.6.11-nightly.200/Sikemux.app.tar.gz",
                    "zst": {
                        "signature": "zst-sig",
                        "url": "https://github.com/nodelike/sikemux/releases/download/v0.6.11-nightly.200/Sikemux.app.tar.zst"
                    }
                }
            }
        });

        let feed: Feed = serde_json::from_value(json.clone()).unwrap();
        let mac = feed.platforms.get("darwin-aarch64").unwrap();
        assert_eq!(mac.signature, "gz-sig");
        assert!(mac.url.ends_with("Sikemux.app.tar.gz"));
        let zst = mac.zst_asset().unwrap();
        assert_eq!(zst.signature, "zst-sig");
        assert!(zst.url.ends_with("Sikemux.app.tar.zst"));
        assert!(zst.zst.is_none());

        // Older installed clients only know `signature` + `url` and must ignore `zst`.
        #[derive(Deserialize)]
        struct LegacyAsset {
            signature: String,
            url: String,
        }
        #[derive(Deserialize)]
        struct LegacyFeed {
            platforms: HashMap<String, LegacyAsset>,
        }
        let legacy: LegacyFeed = serde_json::from_value(json).unwrap();
        let legacy_mac = legacy.platforms.get("darwin-aarch64").unwrap();
        assert_eq!(legacy_mac.signature, "gz-sig");
        assert!(legacy_mac.url.ends_with("Sikemux.app.tar.gz"));
    }

    #[test]
    fn manifest_without_zst_falls_back_cleanly() {
        let json = serde_json::json!({
            "version": "0.6.10",
            "platforms": {
                "darwin-aarch64": {
                    "signature": "gz-sig",
                    "url": "https://github.com/nodelike/sikemux/releases/download/v0.6.10/Sikemux.app.tar.gz"
                }
            }
        });
        let feed: Feed = serde_json::from_value(json).unwrap();
        let mac = feed.platforms.get("darwin-aarch64").unwrap();
        assert!(mac.zst.is_none());
        assert!(mac.zst_asset().is_none());
    }

    #[test]
    fn asset_url_validation_applies_strictly_to_gz_and_zst() {
        for good in [
            "https://github.com/nodelike/sikemux/releases/download/v0.6.11/Sikemux.app.tar.gz",
            "https://github.com/nodelike/sikemux/releases/download/v0.6.11/Sikemux.app.tar.zst",
            "https://objects.githubusercontent.com/github-production-release-asset/123",
            "https://release-assets.githubusercontent.com/asset.tar.zst",
        ] {
            assert!(validate_asset_url(good).is_ok(), "should allow {good}");
        }
        for bad in [
            "http://github.com/nodelike/sikemux/releases/download/v0.6.11/Sikemux.app.tar.zst",
            "file:///tmp/Sikemux.app.tar.zst",
            "https://evil.example/Sikemux.app.tar.zst",
            "https://evilgithub.com/nodelike/sikemux/releases/download/v0.6.11/Sikemux.app.tar.zst",
            "https://evilgithubusercontent.com/asset.tar.zst",
            "https://github.com/other/repo/releases/download/v0.6.11/Sikemux.app.tar.zst",
            "https://github.com/nodelike/sikemux/releases/../../other/repo/Sikemux.app.tar.zst",
            "https://user:pass@github.com/nodelike/sikemux/releases/download/v0.6.11/Sikemux.app.tar.zst",
            "not-a-url",
        ] {
            assert!(validate_asset_url(bad).is_err(), "should reject {bad}");
        }
    }
}
