//! What decides whether an install reports its use, and who it reports as.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use aws_lc_rs::hmac;
use aws_lc_rs::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};

/// Duration of one rotating account-hash epoch (7 days). Crossing an epoch boundary rotates the
/// HMAC key so outbound events cannot track an individual across epochs.
pub const USAGE_EPOCH_SECONDS: u64 = 7 * 86_400;
const EPOCH_KEY_FILE: &str = "usage-epoch.json";
const SHED_CONFIG_FILE: &str = "shed.json";
const EPOCH_HASH_DOMAIN: &str = "sikemux-usage-v2";

/// What was installed: the desktop app, or the core alone on a host with no screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Install {
    App,
    Host,
}

impl Install {
    pub fn name(self) -> &'static str {
        match self {
            Install::App => "app",
            Install::Host => "host",
        }
    }

    /// Built by the release workflow, which sets `SIKEMUX_USAGE_REPORTING` to
    /// the kind's name. Only such a build reports usage or updates itself.
    pub fn published(self) -> bool {
        !cfg!(debug_assertions) && option_env!("SIKEMUX_USAGE_REPORTING") == Some(self.name())
    }
}

/// Telemetry hard-off switch: `TELEMETRY_DISABLED=1`, `SIKEMUX_TELEMETRY=off`,
/// `DO_NOT_TRACK=1`, or `CI=1` turns off all outbound usage/crash/GIF reporting.
pub fn do_not_track() -> bool {
    do_not_track_with(|name| std::env::var_os(name).map(|v| v.to_string_lossy().into_owned()))
}

fn do_not_track_with(mut lookup: impl FnMut(&str) -> Option<String>) -> bool {
    let is_falsy = |value: &str| matches!(value, "" | "0" | "false" | "no" | "off" | "disabled");
    let opt_out = ["TELEMETRY_DISABLED", "DO_NOT_TRACK", "CI"]
        .into_iter()
        .any(|name| {
            lookup(name).is_some_and(|raw| {
                let value = raw.trim().to_ascii_lowercase();
                !is_falsy(&value)
            })
        });
    if opt_out {
        return true;
    }
    lookup("SIKEMUX_TELEMETRY").is_some_and(|raw| {
        let value = raw.trim().to_ascii_lowercase();
        !value.is_empty() && is_falsy(&value)
    })
}

/// Explicit opt-in env flag for headless hosts (`SIKEMUX_USAGE_OPT_IN=1|true|yes|on`).
pub fn headless_usage_opt_in() -> bool {
    headless_usage_opt_in_with(|name| {
        std::env::var_os(name).map(|v| v.to_string_lossy().into_owned())
    })
}

fn headless_usage_opt_in_with(mut lookup: impl FnMut(&str) -> Option<String>) -> bool {
    lookup("SIKEMUX_USAGE_OPT_IN").is_some_and(|raw| {
        matches!(
            raw.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )
    })
}

/// Where an install stands on reporting its use and its crashes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sharing {
    On,
    /// The person has not been shown the choice yet.
    Unasked,
    Off,
}

impl Sharing {
    /// Desktop app installs preserve personal onboarding opt-in semantics; headless (`Install::Host`)
    /// installs default to `Sharing::Off` unless explicitly opted in (`explicit_opt_in = onboarded`).
    pub fn of(install: Install, shares: bool, onboarded: bool, signed_in: bool) -> Self {
        Self::of_with_policy(
            install,
            match install {
                Install::App => Some(shares),
                Install::Host => (shares && onboarded).then_some(true),
            },
            onboarded,
            signed_in,
            false,
            None,
        )
    }

    /// Policy-aware sharing decision shared by desktop app, headless host, and `HostMode::OrgShed`.
    ///
    /// - `do_not_track()` always forces `Sharing::Off`.
    /// - `org_allows_outbound == Some(false)` always forces `Sharing::Off` (fail-closed org override).
    /// - `org_shed == true` defaults `Sharing::Off` and only allows `Sharing::On` when
    ///   `org_allows_outbound == Some(true)` AND explicit opt-in is true.
    /// - `Install::Host` defaults `Sharing::Off` unless explicitly opted in (`explicit_shares == Some(true)`
    ///   or `SIKEMUX_USAGE_OPT_IN=1`) and signed in.
    /// - `Install::App` preserves personal desktop opt-in semantics when no org policy overrides.
    pub fn of_with_policy(
        install: Install,
        explicit_shares: Option<bool>,
        onboarded: bool,
        signed_in: bool,
        org_shed: bool,
        org_allows_outbound: Option<bool>,
    ) -> Self {
        Self::of_with_env(
            install,
            explicit_shares,
            onboarded,
            signed_in,
            org_shed,
            org_allows_outbound,
            |name| std::env::var_os(name).map(|v| v.to_string_lossy().into_owned()),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn of_with_env(
        install: Install,
        explicit_shares: Option<bool>,
        onboarded: bool,
        signed_in: bool,
        org_shed: bool,
        org_allows_outbound: Option<bool>,
        mut lookup: impl FnMut(&str) -> Option<String>,
    ) -> Self {
        if do_not_track_with(&mut lookup) {
            return Sharing::Off;
        }
        if org_allows_outbound == Some(false) {
            return Sharing::Off;
        }
        if org_shed {
            let opted_in = explicit_shares == Some(true) || headless_usage_opt_in_with(&mut lookup);
            return if org_allows_outbound == Some(true) && opted_in && signed_in {
                Sharing::On
            } else {
                Sharing::Off
            };
        }
        match install {
            Install::App => {
                let shares = explicit_shares.unwrap_or(true);
                match (shares, onboarded) {
                    (false, _) => Sharing::Off,
                    (true, false) => Sharing::Unasked,
                    (true, true) => Sharing::On,
                }
            }
            Install::Host => {
                let opted_in =
                    explicit_shares == Some(true) || headless_usage_opt_in_with(&mut lookup);
                if opted_in && signed_in {
                    Sharing::On
                } else {
                    Sharing::Off
                }
            }
        }
    }

    /// As the core's files say, read without the core.
    pub fn saved(install: Install, data_dir: &Path, socket: Option<&Path>) -> Self {
        Self::saved_with_env(install, data_dir, socket, |name| {
            std::env::var_os(name).map(|v| v.to_string_lossy().into_owned())
        })
    }

    fn saved_with_env(
        install: Install,
        data_dir: &Path,
        socket: Option<&Path>,
        lookup: impl FnMut(&str) -> Option<String>,
    ) -> Self {
        let org_shed = data_dir.join(SHED_CONFIG_FILE).is_file();
        if org_shed {
            // Without a live verified org policy evaluation, org sheds fail closed.
            return Sharing::Off;
        }
        #[derive(Default, Deserialize)]
        #[serde(rename_all = "camelCase", default)]
        struct Saved {
            share_usage_data: Option<bool>,
            onboarding_complete: bool,
        }
        let saved = match std::fs::read(data_dir.join("preferences.json")) {
            Ok(bytes) => match serde_json::from_slice::<serde_json::Value>(&bytes)
                .and_then(serde_json::from_value::<Saved>)
            {
                Ok(saved) => saved,
                Err(_) => return Sharing::Off,
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Saved::default(),
            Err(_) => return Sharing::Off,
        };
        Self::of_with_env(
            install,
            saved.share_usage_data,
            saved.onboarding_complete,
            install == Install::Host && socket.and_then(signed_in_account).is_some(),
            false,
            None,
            lookup,
        )
    }
}

/// Where the core at `socket` keeps what it knows of its devices and its account.
pub fn remote_file(socket: &Path) -> PathBuf {
    let mut path = socket.as_os_str().to_owned();
    path.push(".remote.json");
    PathBuf::from(path)
}

/// The account the core at `socket` was last signed in to, read without the core.
fn signed_in_account(socket: &Path) -> Option<String> {
    let file: serde_json::Value =
        serde_json::from_slice(&std::fs::read(remote_file(socket)).ok()?).ok()?;
    file.get("owner")?.as_str().map(str::to_owned)
}

/// The person the core at `socket` is signed in as, named as the usage ping names them.
pub fn signed_in_user(socket: &Path) -> Option<String> {
    let account = signed_in_account(socket)?;
    match socket.parent() {
        Some(dir) => Some(account_hash_in(dir, &account)),
        None => Some(account_hash(&account)),
    }
}

/// Current UTC epoch index (`unix_secs / USAGE_EPOCH_SECONDS`).
pub fn current_usage_epoch() -> u64 {
    usage_epoch_of(SystemTime::now())
}

/// UTC epoch index for `now`.
pub fn usage_epoch_of(now: SystemTime) -> u64 {
    now.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() / USAGE_EPOCH_SECONDS
}

/// Deterministic rotating per-epoch HMAC-SHA256 account identifier.
///
/// Mixing both the epoch index and a per-epoch rotated secret ensures an observer cannot link
/// identifiers for the same account across epoch boundaries.
pub fn account_hash_for_epoch(account: &str, epoch: u64, epoch_key: &[u8]) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA256, epoch_key);
    let message = format!("{EPOCH_HASH_DOMAIN}|epoch:{epoch}|{account}");
    let tag = hmac::sign(&key, message.as_bytes());
    hex::encode(tag.as_ref())
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredEpochKey {
    epoch: u64,
    key_hex: String,
}

fn generate_epoch_key() -> [u8; 32] {
    let mut key = [0u8; 32];
    if SystemRandom::new().fill(&mut key).is_err() {
        let u1 = uuid::Uuid::new_v4();
        let u2 = uuid::Uuid::new_v4();
        key[..16].copy_from_slice(u1.as_bytes());
        key[16..].copy_from_slice(u2.as_bytes());
    }
    key
}

fn process_epoch_key(epoch: u64) -> [u8; 32] {
    static PROCESS_KEY: OnceLock<Mutex<(u64, [u8; 32])>> = OnceLock::new();
    let guard = PROCESS_KEY.get_or_init(|| Mutex::new((epoch, generate_epoch_key())));
    let mut state = guard.lock().unwrap_or_else(|e| e.into_inner());
    if state.0 != epoch {
        *state = (epoch, generate_epoch_key());
    }
    state.1
}

fn load_or_rotate_epoch_key(data_dir: &Path, epoch: u64) -> [u8; 32] {
    let path = data_dir.join(EPOCH_KEY_FILE);
    if let Ok(bytes) = std::fs::read(&path) {
        if let Ok(stored) = sikemux_base::json::from_slice::<StoredEpochKey>(&bytes) {
            if stored.epoch == epoch {
                if let Ok(decoded) = hex::decode(stored.key_hex.trim()) {
                    if let Ok(arr) = <[u8; 32]>::try_from(decoded.as_slice()) {
                        return arr;
                    }
                }
            }
        }
    }
    let key = generate_epoch_key();
    let stored = StoredEpochKey {
        epoch,
        key_hex: hex::encode(key),
    };
    if let Ok(bytes) = serde_json::to_vec(&stored) {
        let _ = sikemux_process::files::write_atomic(&path, &bytes, true);
    }
    key
}

/// An account as the usage ping names it, keyed by a rotating per-epoch HMAC stored in `data_dir`.
pub fn account_hash_in(data_dir: &Path, account: &str) -> String {
    let epoch = current_usage_epoch();
    let key = load_or_rotate_epoch_key(data_dir, epoch);
    account_hash_for_epoch(account, epoch, &key)
}

/// An account as the usage ping names it when no `data_dir` is available: keyed by an
/// in-memory per-epoch HMAC secret that rotates automatically each epoch.
pub fn account_hash(account: &str) -> String {
    let epoch = current_usage_epoch();
    let key = process_epoch_key(epoch);
    account_hash_for_epoch(account, epoch, &key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn telemetry_hard_off_flags_disable_tracking() {
        assert!(!do_not_track_with(|_| None));
        assert!(do_not_track_with(
            |k| (k == "TELEMETRY_DISABLED").then(|| "1".into())
        ));
        assert!(do_not_track_with(
            |k| (k == "TELEMETRY_DISABLED").then(|| "true".into())
        ));
        assert!(!do_not_track_with(
            |k| (k == "TELEMETRY_DISABLED").then(|| "0".into())
        ));
        assert!(do_not_track_with(
            |k| (k == "SIKEMUX_TELEMETRY").then(|| "off".into())
        ));
        assert!(do_not_track_with(
            |k| (k == "SIKEMUX_TELEMETRY").then(|| "false".into())
        ));
        assert!(!do_not_track_with(
            |k| (k == "SIKEMUX_TELEMETRY").then(|| "on".into())
        ));
        assert!(do_not_track_with(
            |k| (k == "DO_NOT_TRACK").then(|| "1".into())
        ));
    }

    #[test]
    fn headless_and_org_shed_default_off_while_personal_desktop_preserves_opt_in() {
        let clean_env = |_: &str| None;
        // Headless host defaults Off even when signed in without explicit opt-in.
        assert_eq!(Sharing::of(Install::Host, true, false, true), Sharing::Off);
        assert_eq!(
            Sharing::of_with_env(Install::Host, None, false, true, false, None, clean_env),
            Sharing::Off
        );
        // Explicit opt-in on personal headless host enables sharing.
        assert_eq!(
            Sharing::of_with_env(
                Install::Host,
                Some(true),
                false,
                true,
                false,
                None,
                clean_env
            ),
            Sharing::On
        );
        // CI / DO_NOT_TRACK env always forces Off even when opted in.
        assert_eq!(
            Sharing::of_with_env(Install::Host, Some(true), false, true, false, None, |k| (k
                == "CI")
                .then(|| "true".into()),),
            Sharing::Off
        );
        // OrgShed defaults Off even with explicit local opt-in unless org policy allows outbound.
        assert_eq!(
            Sharing::of_with_env(Install::Host, Some(true), true, true, true, None, clean_env),
            Sharing::Off
        );
        assert_eq!(
            Sharing::of_with_env(
                Install::Host,
                Some(true),
                true,
                true,
                true,
                Some(false),
                clean_env
            ),
            Sharing::Off
        );
        assert_eq!(
            Sharing::of_with_env(
                Install::Host,
                Some(true),
                true,
                true,
                true,
                Some(true),
                clean_env
            ),
            Sharing::On
        );
        // Personal desktop app preserves Unasked -> On/Off onboarding opt-in semantics.
        assert_eq!(
            Sharing::of_with_env(Install::App, None, false, false, false, None, clean_env),
            Sharing::Unasked
        );
        assert_eq!(
            Sharing::of_with_env(Install::App, None, true, false, false, None, clean_env),
            Sharing::On
        );
        assert_eq!(
            Sharing::of_with_env(
                Install::App,
                Some(false),
                true,
                false,
                false,
                None,
                clean_env
            ),
            Sharing::Off
        );
        // Org policy fail-closed overrides personal desktop opt-in.
        assert_eq!(
            Sharing::of_with_env(
                Install::App,
                Some(true),
                true,
                true,
                false,
                Some(false),
                clean_env
            ),
            Sharing::Off
        );
    }

    #[test]
    fn saved_defaults_off_for_headless_and_org_shed_directories() {
        let clean_env = |_: &str| None;
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("core.sock");
        std::fs::write(remote_file(&socket), br#"{"owner":"user-1"}"#).unwrap();

        // Headless host with no preferences.json defaults Off.
        assert_eq!(
            Sharing::saved_with_env(Install::Host, dir.path(), Some(&socket), clean_env),
            Sharing::Off
        );
        // Desktop app with no preferences.json is Unasked (preserves onboarding flow).
        assert_eq!(
            Sharing::saved_with_env(Install::App, dir.path(), Some(&socket), clean_env),
            Sharing::Unasked
        );
        // Org shed (shed.json present) always fails closed to Off on disk.
        std::fs::write(dir.path().join(SHED_CONFIG_FILE), br#"{"orgId":"org-1"}"#).unwrap();
        std::fs::write(
            dir.path().join("preferences.json"),
            br#"{"shareUsageData":true,"onboardingComplete":true}"#,
        )
        .unwrap();
        assert_eq!(
            Sharing::saved_with_env(Install::App, dir.path(), Some(&socket), clean_env),
            Sharing::Off
        );
        assert_eq!(
            Sharing::saved_with_env(Install::Host, dir.path(), Some(&socket), clean_env),
            Sharing::Off
        );
    }

    #[test]
    fn account_hash_rotates_across_epochs_and_is_stable_within_epoch() {
        let key_a = [0x11u8; 32];
        let key_b = [0x22u8; 32];
        let e1 = account_hash_for_epoch("user-42", 100, &key_a);
        let e1_again = account_hash_for_epoch("user-42", 100, &key_a);
        let e2_same_key = account_hash_for_epoch("user-42", 101, &key_a);
        let e2_new_key = account_hash_for_epoch("user-42", 101, &key_b);

        assert_eq!(e1, e1_again);
        assert_eq!(e1.len(), 64);
        assert!(!e1.contains("user-42"));
        assert_ne!(e1, e2_same_key);
        assert_ne!(e1, e2_new_key);

        let dir = tempfile::tempdir().unwrap();
        let persisted_1 = account_hash_in(dir.path(), "user-42");
        let persisted_2 = account_hash_in(dir.path(), "user-42");
        assert_eq!(persisted_1, persisted_2);
        // Rotating the stored epoch forces a fresh key and unlinkable hash.
        std::fs::write(
            dir.path().join(EPOCH_KEY_FILE),
            serde_json::to_vec(&StoredEpochKey {
                epoch: 1,
                key_hex: hex::encode([0x99u8; 32]),
            })
            .unwrap(),
        )
        .unwrap();
        let rotated = account_hash_in(dir.path(), "user-42");
        assert_ne!(persisted_1, rotated);
    }
}
