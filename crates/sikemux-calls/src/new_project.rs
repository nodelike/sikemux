use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachRepoSpec {
    pub path: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub primary: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NewProjectParams {
    pub name: String,
    #[serde(default)]
    pub space: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub init_git: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repos: Vec<AttachRepoSpec>,
}

#[derive(Deserialize, Serialize)]
pub struct CloneProjectParams {
    pub url: String,
    pub space: Option<String>,
}

pub fn repo_name(url: &str) -> Option<String> {
    let url = url.trim();
    let scp = url
        .split_once(':')
        .is_some_and(|(host, path)| host.contains('@') && !host.contains('/') && !path.is_empty());
    let schemed = ["https://", "http://", "ssh://", "git://", "file://"]
        .iter()
        .any(|scheme| url.starts_with(scheme));
    if !(scp || schemed) || url.contains(char::is_whitespace) {
        return None;
    }
    let last = url.trim_end_matches('/').rsplit(['/', ':']).next()?;
    let name: String = (last.trim_end_matches(".git").chars())
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        .collect();
    let name = name.trim_matches('.');
    (!name.is_empty()).then(|| name.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_new_project_params_deserialize_as_zero_repo_default() {
        let legacy = r#"{"name":"Legal Ops","space":null}"#;
        let params: NewProjectParams = serde_json::from_str(legacy).unwrap();
        assert_eq!(params.name, "Legal Ops");
        assert_eq!(params.space, None);
        assert_eq!(params.folder, None);
        assert!(!params.init_git);
        assert!(params.repos.is_empty());

        let encoded = serde_json::to_string(&params).unwrap();
        assert!(!encoded.contains("initGit"));
        assert!(!encoded.contains("folder"));
        assert!(!encoded.contains("repos"));
    }

    #[test]
    fn extended_new_project_params_round_trip() {
        let raw = r#"{
            "name": "Payments",
            "space": "space-eng",
            "folder": "/org/payments",
            "initGit": true,
            "repos": [
                {"path": "/code/api", "name": "API", "primary": true},
                {"path": "/code/web"}
            ]
        }"#;
        let params: NewProjectParams = serde_json::from_str(raw).unwrap();
        assert_eq!(params.folder, Some(PathBuf::from("/org/payments")));
        assert!(params.init_git);
        assert_eq!(params.repos.len(), 2);
        assert!(params.repos[0].primary);
        assert_eq!(params.repos[0].name.as_deref(), Some("API"));
        assert!(!params.repos[1].primary);
        assert_eq!(params.repos[1].name, None);

        let round_tripped: NewProjectParams =
            serde_json::from_str(&serde_json::to_string(&params).unwrap()).unwrap();
        assert_eq!(round_tripped.repos, params.repos);
        assert_eq!(round_tripped.init_git, params.init_git);
        assert_eq!(round_tripped.folder, params.folder);
    }
}
