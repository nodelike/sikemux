// Profile discovery and identity/SSO-login surface.

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::Serialize;

use sikemux_plugin_api::{PluginContext, SignInStatus};
use sikemux_process::sync::Locked;

use crate::common::{classify_cli_err, run_aws_cli_async, Target};
use crate::error::{AwsError, AwsResult};

#[derive(Serialize, Clone, Copy, Debug)]
#[serde(rename_all = "snake_case")]
pub enum AwsKind {
    Sso,
    Role,
    CredentialProcess,
    Credentials,
}

#[derive(Serialize, Clone)]
pub struct AwsProfile {
    pub(crate) name: String,
    pub(crate) region: Option<String>,
    pub(crate) sso_start_url: Option<String>,
    pub(crate) sso_region: Option<String>,
    pub(crate) sso_account_id: Option<String>,
    pub(crate) sso_role_name: Option<String>,
    pub(crate) kind: AwsKind,
}

/// Where the AWS CLI looks, so the profiles listed are the ones it can use.
fn aws_file(variable: &str, default: &str) -> Option<PathBuf> {
    match sikemux_process::user_environment::var(variable).filter(|path| !path.is_empty()) {
        Some(path) => Some(sikemux_process::paths::expand_home(&path)),
        None => Some(sikemux_process::paths::home()?.join(".aws").join(default)),
    }
}

fn config_path() -> Option<PathBuf> {
    aws_file("AWS_CONFIG_FILE", "config")
}

fn credentials_path() -> Option<PathBuf> {
    aws_file("AWS_SHARED_CREDENTIALS_FILE", "credentials")
}

type IniBlocks = HashMap<String, HashMap<String, String>>;

/// Parses an INI-style AWS config with `[profile X]`, `[default]` and `[sso-session Y]`
/// blocks. Returns `(profile_blocks, sso_session_blocks)`.
fn parse_ini(content: &str) -> (IniBlocks, IniBlocks) {
    let mut profiles: HashMap<String, HashMap<String, String>> = HashMap::new();
    let mut sessions: HashMap<String, HashMap<String, String>> = HashMap::new();
    let mut current: Option<(bool, String)> = None;

    for raw in content.lines() {
        let line = raw.split(['#', ';']).next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            let body = rest.trim();
            if let Some(name) = body.strip_prefix("profile ") {
                current = Some((false, name.trim().to_string()));
            } else if let Some(name) = body.strip_prefix("sso-session ") {
                current = Some((true, name.trim().to_string()));
            } else if body == "default" {
                current = Some((false, "default".to_string()));
            } else {
                current = None;
            }
            continue;
        }
        let Some((ref is_session, ref key)) = current else {
            continue;
        };
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let k = k.trim().to_string();
        let v = v.trim().to_string();
        let bucket = if *is_session {
            sessions.entry(key.clone()).or_default()
        } else {
            profiles.entry(key.clone()).or_default()
        };
        bucket.insert(k, v);
    }
    (profiles, sessions)
}

fn classify(p: &HashMap<String, String>) -> AwsKind {
    if p.contains_key("sso_session") || p.contains_key("sso_start_url") {
        AwsKind::Sso
    } else if p.contains_key("role_arn") {
        AwsKind::Role
    } else if p.contains_key("credential_process") {
        AwsKind::CredentialProcess
    } else {
        AwsKind::Credentials
    }
}

/// Whether this computer looks set up for AWS at all, so agents elsewhere are not offered the tools.
pub(crate) fn aws_in_use() -> bool {
    use sikemux_process::user_environment::{find_executable, var};
    [config_path(), credentials_path()]
        .into_iter()
        .flatten()
        .any(|path| path.exists())
        || var("AWS_PROFILE").is_some()
        || var("AWS_ACCESS_KEY_ID").is_some()
        || find_executable(&crate::common::aws_bin()).is_some()
}

/// The profile and region a call runs as: the one asked for, else the one
/// agents start on, else `default`. Several others and no choice is an error
/// that lists them.
pub(crate) async fn resolve(ctx: &PluginContext, asked: Target) -> AwsResult<Target> {
    let known = profiles().await;
    let names = || known.iter().map(|p| p.name.clone()).collect::<Vec<_>>();
    let env = |name| sikemux_process::user_environment::var(name).filter(|v| !v.is_empty());
    let profile = match asked.profile {
        Some(profile) if known.iter().any(|p| p.name == profile) => Some(profile),
        Some(profile) => return Err(AwsError::UnknownProfile(profile, names())),
        None => match crate::agent_profile::agent_profile(ctx, None) {
            Some(picked) => picked.profile,
            None if known.iter().any(|p| p.name == "default") => Some("default".to_string()),
            None if known.is_empty() => return Err(AwsError::NoProfiles),
            None => return Err(AwsError::ChooseProfile(names())),
        },
    };
    let region = asked
        .region
        .or_else(|| {
            let name = profile.as_deref()?;
            known.iter().find(|p| p.name == name)?.region.clone()
        })
        .or_else(|| env("AWS_REGION"))
        .or_else(|| env("AWS_DEFAULT_REGION"));
    Ok(Target { profile, region })
}

pub(crate) async fn profiles() -> Vec<AwsProfile> {
    tokio::task::spawn_blocking(read_aws_profiles)
        .await
        .unwrap_or_default()
}

fn read_aws_profiles() -> Vec<AwsProfile> {
    let mut out: Vec<AwsProfile> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();

    if let Some(path) = config_path() {
        if let Ok(content) = fs::read_to_string(&path) {
            let (profiles, sessions) = parse_ini(&content);
            for (name, p) in profiles {
                let session = p.get("sso_session").and_then(|s| sessions.get(s)).cloned();
                let pick = |key: &str| -> Option<String> {
                    p.get(key)
                        .cloned()
                        .or_else(|| session.as_ref().and_then(|s| s.get(key).cloned()))
                };
                let entry = AwsProfile {
                    region: p.get("region").cloned(),
                    sso_start_url: pick("sso_start_url"),
                    sso_region: pick("sso_region"),
                    sso_account_id: p.get("sso_account_id").cloned(),
                    sso_role_name: p.get("sso_role_name").cloned(),
                    kind: classify(&p),
                    name: name.clone(),
                };
                seen.insert(name);
                out.push(entry);
            }
        }
    }

    if let Some(path) = credentials_path() {
        if let Ok(content) = fs::read_to_string(&path) {
            let (creds, _) = parse_ini(&content);
            for (name, _p) in creds {
                if seen.insert(name.clone()) {
                    out.push(AwsProfile {
                        name,
                        region: None,
                        sso_start_url: None,
                        sso_region: None,
                        sso_account_id: None,
                        sso_role_name: None,
                        kind: AwsKind::Credentials,
                    });
                }
            }
        }
    }

    out.sort_by_key(|profile| profile.name.to_lowercase());
    out
}

/// Every profile's name, read now rather than on the async runtime.
pub(crate) fn profile_names() -> Vec<String> {
    read_aws_profiles()
        .into_iter()
        .map(|profile| profile.name)
        .collect()
}

#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum AwsStatus {
    Authed,
    Expired,
    NoCredentials,
    Error,
    CliMissing,
}

#[derive(Serialize, Clone)]
pub struct AwsIdentity {
    arn: Option<String>,
    account: Option<String>,
    user_id: Option<String>,
    status: AwsStatus,
    message: Option<String>,
}

fn id_cache() -> &'static Mutex<HashMap<String, (Instant, AwsIdentity)>> {
    static C: OnceLock<Mutex<HashMap<String, (Instant, AwsIdentity)>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

const ID_TTL: Duration = Duration::from_secs(60);
const ID_CACHE_CAPACITY: usize = 128;

pub(crate) async fn identity(target: Target, force: bool) -> AwsIdentity {
    let profile = target.label().to_string();
    if !force {
        let cached = id_cache().locked().get(&profile).cloned();
        if let Some(cached) = cached {
            if cached.0.elapsed() < ID_TTL {
                return cached.1;
            }
        }
    }

    let id = match run_aws_cli_async(&["sts", "get-caller-identity"], &target).await {
        Err(AwsError::CliMissing(msg)) => AwsIdentity {
            arn: None,
            account: None,
            user_id: None,
            status: AwsStatus::CliMissing,
            message: Some(msg),
        },
        Err(e) => AwsIdentity {
            arn: None,
            account: None,
            user_id: None,
            status: AwsStatus::Error,
            message: Some(e.to_string()),
        },
        Ok((true, stdout, _)) => {
            let mut arn = None;
            let mut account = None;
            let mut user_id = None;
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&stdout) {
                arn = v.get("Arn").and_then(|s| s.as_str()).map(String::from);
                account = v.get("Account").and_then(|s| s.as_str()).map(String::from);
                user_id = v.get("UserId").and_then(|s| s.as_str()).map(String::from);
            }
            AwsIdentity {
                arn,
                account,
                user_id,
                status: AwsStatus::Authed,
                message: None,
            }
        }
        Ok((false, _, stderr)) => {
            let status = match classify_cli_err(&stderr, &target) {
                AwsError::TokenExpired(_) => AwsStatus::Expired,
                AwsError::NoCredentials(_) => AwsStatus::NoCredentials,
                _ => AwsStatus::Error,
            };
            AwsIdentity {
                arn: None,
                account: None,
                user_id: None,
                status,
                message: Some(stderr.trim().to_string()),
            }
        }
    };

    let mut cache = id_cache().locked();
    cache.retain(|_, (created, _)| created.elapsed() < ID_TTL);
    if cache.len() >= ID_CACHE_CAPACITY && !cache.contains_key(&profile) {
        if let Some(oldest) = cache
            .iter()
            .min_by_key(|(_, (created, _))| *created)
            .map(|(profile, _)| profile.clone())
        {
            cache.remove(&oldest);
        }
    }
    cache.insert(profile, (Instant::now(), id.clone()));
    drop(cache);
    id
}

#[derive(Serialize)]
pub(crate) struct Signed {
    profile: Option<String>,
    account: Option<String>,
}

/// Whether AWS calls work as the profile picked to sign in with.
pub(crate) async fn status(ctx: &PluginContext, fresh: bool) -> SignInStatus<Signed> {
    let Some(profile) = crate::agent_profile::account_profile(ctx) else {
        return SignInStatus {
            configured: false,
            ok: false,
            auth_failed: false,
            message: None,
            signed_in_as: None,
            details: Signed {
                profile: None,
                account: None,
            },
        };
    };
    let id = identity(Target::named(&profile), fresh).await;
    SignInStatus {
        configured: true,
        ok: id.status == AwsStatus::Authed,
        auth_failed: matches!(id.status, AwsStatus::Expired | AwsStatus::NoCredentials),
        message: id.message,
        signed_in_as: Some(match &id.account {
            Some(account) => format!("{profile} ({account})"),
            None => profile.clone(),
        }),
        details: Signed {
            profile: Some(profile),
            account: id.account,
        },
    }
}

#[derive(Serialize, Clone, Debug)]
pub struct AwsLoginResult {
    success: bool,
    stdout: String,
    stderr: String,
}

pub(crate) async fn sso_login(ctx: &PluginContext, profile: String) -> AwsResult<AwsLoginResult> {
    let target = Target::named(&profile);
    let outcome = run_aws_cli_async(&["sso", "login"], &target).await?;
    finish_sso_login(ctx, profile, outcome)
}

fn finish_sso_login(
    ctx: &PluginContext,
    profile: String,
    (ok, out, err): (bool, String, String),
) -> AwsResult<AwsLoginResult> {
    id_cache().locked().clear();
    if !ok {
        let detail = if !err.trim().is_empty() {
            err.trim().to_owned()
        } else if !out.trim().is_empty() {
            out.trim().to_owned()
        } else {
            format!("aws sso login failed for profile {profile}")
        };
        return Err(AwsError::SignInFailed(detail));
    }
    crate::agent_profile::pick_account(ctx, Some(profile))?;
    Ok(AwsLoginResult {
        success: true,
        stdout: out,
        stderr: err,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use sikemux_plugin_api::{FailureCategory, PluginError};

    fn scratch(name: &str) -> PluginContext {
        let dir = std::env::temp_dir().join(format!(
            "sikemux-aws-auth-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        PluginContext::new(dir)
    }

    #[test]
    fn sso_login_sets_account_profile_and_clears_expired_cache() {
        let ctx = scratch("sso-ok");
        id_cache().locked().insert(
            "DatabaseAdministrator-680864288876".to_owned(),
            (
                Instant::now(),
                AwsIdentity {
                    arn: None,
                    account: None,
                    user_id: None,
                    status: AwsStatus::Expired,
                    message: Some("expired".into()),
                },
            ),
        );
        assert_eq!(crate::agent_profile::account_profile(&ctx), None);

        let res = finish_sso_login(
            &ctx,
            "DatabaseAdministrator-680864288876".into(),
            (
                true,
                "Successfully logged into Start URL".into(),
                String::new(),
            ),
        )
        .unwrap();
        assert!(res.success);
        assert_eq!(
            crate::agent_profile::account_profile(&ctx).as_deref(),
            Some("DatabaseAdministrator-680864288876")
        );
        assert!(id_cache().locked().is_empty());

        let _ = fs::remove_dir_all(ctx.data_dir());
    }

    #[test]
    fn failed_sso_login_returns_auth_error_without_overwriting_account_profile() {
        let ctx = scratch("sso-fail");
        crate::agent_profile::pick_account(&ctx, Some("existing-profile".into())).unwrap();

        let err = finish_sso_login(
            &ctx,
            "DatabaseAdministrator-680864288876".into(),
            (false, String::new(), "SSO authorization denied".into()),
        )
        .unwrap_err();
        let plugin_err: PluginError = err.into();
        assert_eq!(plugin_err.category, FailureCategory::Auth);
        assert!(plugin_err.message.contains("SSO authorization denied"));
        assert_eq!(
            crate::agent_profile::account_profile(&ctx).as_deref(),
            Some("existing-profile")
        );

        let _ = fs::remove_dir_all(ctx.data_dir());
    }
}
