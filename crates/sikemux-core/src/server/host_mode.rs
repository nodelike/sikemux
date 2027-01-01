//! Host execution mode (`Personal` vs self-hosted `OrgShed`) and hard personal-scope isolation.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_view::device::{HostKind, ShedDrainState, ShedMeta};

pub const ERR_SHED_PERSONAL_SCOPE_FORBIDDEN: &str = "ERR_SHED_PERSONAL_SCOPE_FORBIDDEN";
pub const SHED_CONFIG_FILE: &str = "shed.json";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum HostMode {
    #[default]
    Personal,
    OrgShed,
}

impl HostMode {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "personal" => Ok(Self::Personal),
            "org-shed" | "org_shed" | "orgshed" | "shed" => Ok(Self::OrgShed),
            other => Err(format!(
                "invalid host mode {other:?}; expected 'personal' or 'org-shed'"
            )),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Personal => "personal",
            Self::OrgShed => "org-shed",
        }
    }
}

/// Self-hosted Org Shed enrollment record persisted inside the host's own VPC/on-prem data dir.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShedEnrollmentConfig {
    pub shed_id: String,
    pub org_id: String,
    #[serde(default)]
    pub org_name: String,
    #[serde(default)]
    pub shed_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub health_bind: Option<String>,
    #[serde(default)]
    pub enrolled_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy_version: Option<u64>,
}

impl ShedEnrollmentConfig {
    pub fn path(data_dir: &Path) -> PathBuf {
        data_dir.join(SHED_CONFIG_FILE)
    }

    pub fn load(data_dir: &Path) -> Option<Self> {
        let raw = std::fs::read_to_string(Self::path(data_dir)).ok()?;
        sikemux_base::json::from_str(&raw).ok()
    }

    pub fn save(&self, data_dir: &Path) -> Result<PathBuf, String> {
        std::fs::create_dir_all(data_dir)
            .map_err(|error| format!("create shed data dir failed: {error}"))?;
        let target = Self::path(data_dir);
        let temp = data_dir.join(format!("{SHED_CONFIG_FILE}.tmp.{}", std::process::id()));
        let bytes = sikemux_base::json::to_vec_pretty(self)
            .map_err(|error| format!("serialize shed config failed: {error}"))?;
        let mut file = std::fs::File::create(&temp)
            .map_err(|error| format!("create temp shed config failed: {error}"))?;
        std::io::Write::write_all(&mut file, &bytes)
            .map_err(|error| format!("write temp shed config failed: {error}"))?;
        file.sync_all()
            .map_err(|error| format!("sync temp shed config failed: {error}"))?;
        drop(file);
        std::fs::rename(&temp, &target)
            .map_err(|error| format!("persist shed config failed: {error}"))?;
        Ok(target)
    }
}

#[derive(Clone, Debug)]
struct ShedRuntimeState {
    shed_id: String,
    org_id: String,
    org_name: String,
    drain_state: ShedDrainState,
    drain_started_at: Option<u64>,
    health_bind: Option<String>,
    policy_version: Option<u64>,
}

pub struct HostModeState {
    mode: HostMode,
    shed: Mutex<Option<ShedRuntimeState>>,
}

impl HostModeState {
    pub fn new(
        mode: HostMode,
        org_id: Option<String>,
        health_bind: Option<String>,
        data_dir: Option<&Path>,
    ) -> Self {
        let enrolled = data_dir.and_then(ShedEnrollmentConfig::load);
        let shed = match mode {
            HostMode::Personal => None,
            HostMode::OrgShed => {
                let resolved_org = org_id
                    .filter(|id| !id.trim().is_empty())
                    .or_else(|| enrolled.as_ref().map(|cfg| cfg.org_id.clone()))
                    .unwrap_or_default();
                let shed_id = enrolled
                    .as_ref()
                    .map(|cfg| cfg.shed_id.clone())
                    .filter(|id| !id.trim().is_empty())
                    .unwrap_or_else(|| format!("shed-{}", uuid::Uuid::new_v4()));
                let org_name = enrolled
                    .as_ref()
                    .map(|cfg| cfg.org_name.clone())
                    .filter(|name| !name.trim().is_empty())
                    .unwrap_or_else(|| resolved_org.clone());
                let resolved_health = health_bind
                    .filter(|bind| !bind.trim().is_empty())
                    .or_else(|| enrolled.as_ref().and_then(|cfg| cfg.health_bind.clone()));
                let policy_version = enrolled.as_ref().and_then(|cfg| cfg.policy_version);
                Some(ShedRuntimeState {
                    shed_id,
                    org_id: resolved_org,
                    org_name,
                    drain_state: ShedDrainState::Active,
                    drain_started_at: None,
                    health_bind: resolved_health,
                    policy_version,
                })
            }
        };
        Self {
            mode,
            shed: Mutex::new(shed),
        }
    }

    pub fn mode(&self) -> HostMode {
        self.mode
    }

    pub fn is_org_shed(&self) -> bool {
        self.mode == HostMode::OrgShed
    }

    /// Older phone clients (`0.2.0`) only know `HostKind::{Laptop, Server}`, so an Org Shed
    /// always reports `HostKind::Server` and carries Shed details in additive `ShedMeta`.
    pub fn host_kind(&self) -> HostKind {
        match self.mode {
            HostMode::Personal => super::host::kind(),
            HostMode::OrgShed => HostKind::Server,
        }
    }

    pub fn shed_meta(&self) -> Option<ShedMeta> {
        let guard = self.shed.locked();
        let shed = guard.as_ref()?;
        Some(ShedMeta {
            shed_id: shed.shed_id.clone(),
            org_id: shed.org_id.clone(),
            org_name: shed.org_name.clone(),
            always_on: true,
            drain_state: shed.drain_state,
            policy_version: shed.policy_version,
        })
    }

    pub fn shed_org_id(&self) -> Option<String> {
        self.shed
            .locked()
            .as_ref()
            .map(|shed| shed.org_id.clone())
            .filter(|id| !id.is_empty())
    }

    pub fn health_bind(&self) -> Option<String> {
        self.shed
            .locked()
            .as_ref()
            .and_then(|shed| shed.health_bind.clone())
    }

    pub fn drain_state(&self) -> Option<ShedDrainState> {
        self.shed.locked().as_ref().map(|shed| shed.drain_state)
    }

    pub fn drain_started_at(&self) -> Option<u64> {
        self.shed
            .locked()
            .as_ref()
            .and_then(|shed| shed.drain_started_at)
    }

    pub fn is_draining_or_standby(&self) -> bool {
        self.shed.locked().as_ref().is_some_and(|shed| {
            matches!(
                shed.drain_state,
                ShedDrainState::Draining | ShedDrainState::Standby
            )
        })
    }

    pub fn set_drain_state(&self, next: ShedDrainState) {
        let mut guard = self.shed.locked();
        if let Some(shed) = guard.as_mut() {
            if next == ShedDrainState::Draining && shed.drain_started_at.is_none() {
                shed.drain_started_at = Some(epoch_ms());
            } else if next == ShedDrainState::Active {
                shed.drain_started_at = None;
            }
            shed.drain_state = next;
        }
    }

    /// Hard guard preventing any Org Shed host from touching personal-scoped user state.
    pub fn forbid_personal_scope(&self, surface: &str) -> Result<(), String> {
        if self.is_org_shed() {
            return Err(format!(
                "{ERR_SHED_PERSONAL_SCOPE_FORBIDDEN}: org-shed host cannot access personal {surface}"
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn org_shed_forbids_personal_scope_and_reports_server_kind() {
        let state = HostModeState::new(
            HostMode::OrgShed,
            Some("org_acme".into()),
            Some("127.0.0.1:9440".into()),
            None,
        );
        assert!(state.is_org_shed());
        assert_eq!(state.host_kind(), HostKind::Server);
        let meta = state.shed_meta().expect("shed meta");
        assert_eq!(meta.org_id, "org_acme");
        assert!(meta.always_on);
        assert_eq!(meta.drain_state, ShedDrainState::Active);

        let err = state
            .forbid_personal_scope("vault")
            .expect_err("personal scope must be forbidden");
        assert!(err.contains(ERR_SHED_PERSONAL_SCOPE_FORBIDDEN));

        state.set_drain_state(ShedDrainState::Draining);
        assert!(state.is_draining_or_standby());
        assert!(state.drain_started_at().is_some());
        state.set_drain_state(ShedDrainState::Standby);
        assert_eq!(state.drain_state(), Some(ShedDrainState::Standby));
    }

    #[test]
    fn enrollment_config_round_trips_on_disk() {
        let dir = tempfile::tempdir().expect("temp dir");
        let cfg = ShedEnrollmentConfig {
            shed_id: "shed-vpc-1".into(),
            org_id: "org_123".into(),
            org_name: "Acme Ops".into(),
            shed_name: "eu-central-shed".into(),
            api_url: Some("https://sikemux.internal.acme.example".into()),
            health_bind: Some("0.0.0.0:9440".into()),
            enrolled_at: 1_700_000_000_000,
            policy_version: Some(3),
        };
        cfg.save(dir.path()).expect("save shed.json");
        let loaded = ShedEnrollmentConfig::load(dir.path()).expect("load shed.json");
        assert_eq!(loaded, cfg);

        let state = HostModeState::new(HostMode::OrgShed, None, None, Some(dir.path()));
        let meta = state.shed_meta().expect("shed meta from shed.json");
        assert_eq!(meta.shed_id, "shed-vpc-1");
        assert_eq!(meta.org_id, "org_123");
        assert_eq!(meta.org_name, "Acme Ops");
        assert_eq!(meta.policy_version, Some(3));
        assert_eq!(state.health_bind().as_deref(), Some("0.0.0.0:9440"));
    }
}
