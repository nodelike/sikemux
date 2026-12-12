use serde::{Deserialize, Serialize};

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PageParams {
    pub id: String,
    /// The agent whose desk it would open on, such as the one whose ask links it; the one that
    /// showed it when none is named.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub skip_html: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub skip_picture: bool,
    /// Return self-contained, themed, CSP-locked HTML bounded for a remote WebView.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub standalone: bool,
    /// Return CSP-locked HTML with `{id}/...` asset references intact for on-demand `pageAsset` streaming.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub lazy_assets: bool,
}

impl PageParams {
    pub fn new(id: &str) -> Self {
        Self {
            id: id.to_owned(),
            agent: None,
            skip_html: false,
            skip_picture: false,
            standalone: false,
            lazy_assets: false,
        }
    }

    pub fn without_html(mut self) -> Self {
        self.skip_html = true;
        self
    }

    pub fn without_picture(mut self) -> Self {
        self.skip_picture = true;
        self
    }

    pub fn standalone(mut self) -> Self {
        self.standalone = true;
        self
    }

    pub fn lazy_assets(mut self) -> Self {
        self.lazy_assets = true;
        self
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageHtml {
    #[serde(default)]
    pub html: String,
    /// Where the core keeps the page on its computer, so a local app can serve it directly.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<std::path::PathBuf>,
    /// A JPEG of the page as its desk tab first drew it, in base64, for a page shown in a tab.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picture: Option<String>,
    /// The folder on the core's computer holding the videos and sounds the page names under it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media: Option<std::path::PathBuf>,
    /// The folder on the core's computer the agent wrote the page in, which the page's other
    /// relative addresses are served from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub written_in: Option<std::path::PathBuf>,
    /// The open agent whose desk it opens on, or none when nobody it belongs with is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desk: Option<String>,
    /// Indexed metadata for the page, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<ListedPage>,
    /// True when `html` was prepared for on-demand `pageAsset` streaming instead of inlining media.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub lazy_assets: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PageAssetParams {
    pub id: String,
    pub asset: String,
    #[serde(default)]
    pub offset: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PageAsset {
    pub bytes_b64: String,
    pub content_type: String,
    pub offset: u64,
    pub total_size: u64,
    pub etag: String,
}

/// A project's pages, or all projects' when `project` is empty, narrowed to those whose title
/// holds every word in `words`. When `agent` is set, returns only pages shown by that agent or
/// its spawned workers, newest first.
#[derive(Deserialize, Serialize, Default)]
pub struct PagesParams {
    /// The project's folder, or empty for all projects.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub project: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub words: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
}

/// What kind of item a teammate sent directly to your host.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ReceivedKind {
    Artifact,
    Chat,
    Screenshot,
}

/// Sender attribution on an artifact, chat snapshot, or screenshot received from a teammate.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageSender {
    pub person: sikemux_view::teammates::Teammate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub kind: ReceivedKind,
    pub received_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baton_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unread: bool,
}

/// The latest version of a page an agent showed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListedPage {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub project: String,
    /// The name of the agent that showed it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub agent: String,
    /// The id of the agent that showed it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub agent_id: String,
    pub shown_at: u64,
    /// This snapshot's 1-based ordinal within its `(agent, title)` version group.
    #[serde(default)]
    pub version: u64,
    /// Total snapshots in this `(agent, title)` version group.
    pub versions: u64,
    /// Id of the newest snapshot in this `(agent, title)` version group.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub latest_id: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pinned: bool,
    #[serde(flatten)]
    pub life: PageLife,
    /// The link it is shared through, while it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shared: Option<PageShare>,
    /// Set when a teammate sent this artifact, chat snapshot, or screenshot directly to your host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_teammate: Option<PageSender>,
}

/// Identifies any snapshot in an artifact's `(agent, title)` version group.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PageVersionsParams {
    pub id: String,
}

/// One snapshot inside an artifact's `(agent, title)` version group.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageVersion {
    pub id: String,
    pub version: u64,
    pub title: String,
    pub created_at: u64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub agent: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub agent_id: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pinned: bool,
    #[serde(flatten)]
    pub life: PageLife,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_latest: bool,
}

/// All versions in an artifact's `(agent, title)` group, ordered newest-first.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageVersions {
    pub latest_id: String,
    pub versions: Vec<PageVersion>,
}

/// A page's link, which shows its latest version until sharing stops.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageShare {
    pub url: String,
    // phone-compat: 0.2.0
    pub expires_at: u64,
    // phone-compat: 0.2.0
    pub anyone: bool,
    /// Why the latest version could not update the link, once the core stopped retrying.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

/// How long Sikemux keeps a page.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "life", rename_all = "camelCase")]
pub enum PageLife {
    // phone-compat: 0.2.0
    Kept,
    Goes { at: u64 },
    WithCall,
}

/// Shares page `id` through a public link. A page already shared keeps its link.
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SharePageParams {
    pub id: String,
    // phone-compat: 0.2.0
    #[serde(default)]
    pub lifetime_ms: u64,
    // phone-compat: 0.2.0
    #[serde(default)]
    pub anyone: bool,
    /// The person was told that our server and chat apps can read the page's title and their name.
    #[serde(default)]
    pub told: bool,
    /// The `:root` rule of the theme the page is read in, or empty for the host's current theme.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub theme: String,
}

#[derive(Deserialize, Serialize)]
pub struct PinPageParams {
    pub id: String,
    pub pinned: bool,
}

// phone-compat: 0.2.0
#[derive(Deserialize, Serialize)]
pub struct KeepPageParams {
    pub id: String,
    pub keep: bool,
}

/// The runs that match every field given.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunSelector {
    pub execution_id: Option<String>,
    pub project: Option<String>,
    pub agent_id: Option<String>,
}

impl RunSelector {
    /// The one run `execution_id` names.
    pub fn of_execution(execution_id: &str) -> Self {
        Self {
            execution_id: Some(execution_id.to_owned()),
            project: None,
            agent_id: None,
        }
    }

    pub fn of_agent(agent_id: &str) -> Self {
        Self {
            execution_id: None,
            project: None,
            agent_id: Some(agent_id.to_owned()),
        }
    }

    pub fn of_project(project: &str) -> Self {
        Self {
            execution_id: None,
            project: Some(project.to_owned()),
            agent_id: None,
        }
    }
}
