use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Layout {
    #[serde(default)]
    pub active_project: Option<String>,
    #[serde(default)]
    pub projects: BTreeMap<String, ProjectLayout>,
    #[serde(default)]
    pub active_host: Option<String>,
    #[serde(default)]
    pub hosts: BTreeMap<String, ProjectLayout>,
    #[serde(default)]
    pub terminals: ProjectLayout,
    #[serde(default)]
    pub terminals_in_front: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chosen_host: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recent: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub mods: BTreeMap<String, Vec<String>>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectLayout {
    #[serde(default)]
    pub active: Option<String>,
    #[serde(default)]
    pub tabs: Vec<Tab>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tab {
    pub id: String,
    #[serde(default)]
    pub title: Option<String>,
    pub pane: Pane,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub preview: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Pane {
    View {
        id: String,
        kind: PaneKind,
        target: String,
    },
    Split {
        id: String,
        dir: SplitDir,
        panes: Vec<Pane>,
        sizes: Vec<u16>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PaneKind {
    Agent,
    Terminal,
    Files,
    Git,
    Desk,
    ProjectSettings,
    InstallSikemux,
    Stash,
    Hosts,
    Swarm,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SplitDir {
    Row,
    Column,
    Stack,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct At {
    #[serde(default)]
    pub project: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(default)]
    pub terminals: bool,
}

impl At {
    pub fn project(project: &str) -> Self {
        Self {
            project: project.to_owned(),
            ..Self::default()
        }
    }

    pub fn host(alias: &str) -> Self {
        Self {
            host: Some(alias.to_owned()),
            ..Self::default()
        }
    }

    pub fn terminals() -> Self {
        Self {
            terminals: true,
            ..Self::default()
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenTab {
    #[serde(default)]
    pub project: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(default)]
    pub terminals: bool,
    pub kind: PaneKind,
    pub target: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default)]
    pub preview: bool,
    #[serde(default)]
    pub behind: bool,
}

impl OpenTab {
    pub fn new(at: At, kind: PaneKind, target: impl Into<String>) -> Self {
        Self {
            project: at.project,
            host: at.host,
            terminals: at.terminals,
            kind,
            target: target.into(),
            title: None,
            preview: false,
            behind: false,
        }
    }

    pub fn at(&self) -> At {
        At {
            project: self.project.clone(),
            host: self.host.clone(),
            terminals: self.terminals,
        }
    }

    pub fn titled(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }

    pub fn preview(mut self, preview: bool) -> Self {
        self.preview = preview;
        self
    }

    pub fn behind(mut self, behind: bool) -> Self {
        self.behind = behind;
        self
    }
}
