use serde::{Deserialize, Serialize};
use sikemux_corekit::accounts::protocol::StashLink;
use sikemux_corekit::accounts::protocol::StashTaken;
use sikemux_corekit::accounts::protocol::{StashItem, StashKind};
use std::path::PathBuf;

#[derive(Serialize, Deserialize)]
pub struct StashItemParams {
    pub id: String,
}

#[derive(Deserialize, Serialize)]
pub struct SeeParams {
    pub at: String,
}

#[derive(Serialize, Deserialize)]
pub struct StashKept {
    pub path: PathBuf,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachStashParams {
    pub id: String,
    pub agent_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft: Option<bool>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachedStash {
    pub agent_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<PathBuf>,
    pub paths: Vec<PathBuf>,
}

impl AttachedStash {
    pub fn new(agent_id: String, paths: Vec<PathBuf>) -> Self {
        Self {
            agent_id,
            path: paths.first().cloned(),
            paths,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StashPromptParams {
    pub agent_id: String,
}

#[derive(Serialize, Deserialize)]
pub struct StashedPrompt {
    pub id: String,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ListParams {
    #[serde(default)]
    pub taken: Option<StashTaken>,
    #[serde(default)]
    pub cursor: Option<String>,
}

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShownStash {
    pub signed_in: bool,
    pub items: Vec<ShownStashItem>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    pub seen_at: Option<String>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShownStashItem {
    #[serde(flatten)]
    pub item: StashItem,
    pub title: String,
    pub fresh: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub links: Option<Vec<ShownStashLink>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub words: Option<String>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct ShownStashLink {
    #[serde(flatten)]
    pub link: StashLink,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
}

pub fn title(item: &StashItem) -> String {
    fn text(said: &Option<String>) -> Option<&str> {
        said.as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty())
    }
    match item.kind {
        StashKind::Link => text(&item.url).map(|url| {
            (item.preview.as_ref().map(|preview| preview.title.trim()))
                .filter(|title| !title.is_empty())
                .unwrap_or_else(|| {
                    url.trim_start_matches("https://")
                        .trim_start_matches("http://")
                })
                .to_owned()
        }),
        StashKind::Text | StashKind::Prompt => {
            text(&item.text).map(|text| text.lines().next().unwrap_or(text).to_owned())
        }
        _ => text(&item.name).map(str::to_owned),
    }
    .unwrap_or_else(|| "Untitled".to_owned())
}
