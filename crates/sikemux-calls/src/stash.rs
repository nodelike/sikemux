use serde::{Deserialize, Serialize};
use sikemux_accounts::protocol::StashLink;
use sikemux_accounts::protocol::StashTaken;
use sikemux_accounts::protocol::{StashItem, StashKind};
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
        StashKind::Text => {
            text(&item.text).map(|text| text.lines().next().unwrap_or(text).to_owned())
        }
        StashKind::Prompt => text(&item.text)
            .map(|text| text.lines().next().unwrap_or(text).to_owned())
            .or_else(|| {
                let files = item.attachments.as_deref()?;
                files
                    .iter()
                    .find_map(|file| text(&file.name).map(str::to_owned))
                    .or_else(|| match files.len() {
                        0 => None,
                        1 => Some("1 file".to_owned()),
                        n => Some(format!("{n} files")),
                    })
            }),
        _ => text(&item.name).map(str::to_owned),
    }
    .unwrap_or_else(|| "Untitled".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty_item(kind: StashKind) -> StashItem {
        StashItem {
            id: "item_1".into(),
            kind,
            url: None,
            text: None,
            links: None,
            note: None,
            name: None,
            mime: None,
            size: None,
            preview: None,
            target: None,
            attachments: None,
            created_at: "2026-01-01T00:00:00Z".into(),
            taken_at: None,
            from_device: None,
        }
    }

    #[test]
    fn prompt_title_falls_back_to_attachment_name_when_text_is_empty() {
        let mut audio = empty_item(StashKind::File);
        audio.name = Some("Dushyant recording.mp3".into());
        audio.mime = Some("audio/mpeg".into());

        let mut prompt = empty_item(StashKind::Prompt);
        prompt.text = Some(String::new());
        prompt.attachments = Some(vec![audio]);

        assert_eq!(title(&prompt), "Dushyant recording.mp3");

        prompt.text = Some("Transcribe this\nsecond line".into());
        assert_eq!(title(&prompt), "Transcribe this");
    }
}
