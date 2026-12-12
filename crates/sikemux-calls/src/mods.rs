use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModInfo {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub reads: Vec<String>,
    #[serde(default)]
    pub writes: Vec<String>,
    #[serde(default)]
    pub connect: Vec<String>,
    #[serde(default)]
    pub problem: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub allowed: bool,
    #[serde(default)]
    pub badge: Option<String>,
    #[serde(default)]
    pub project: Option<String>,
    #[serde(default)]
    pub off: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModExample {
    pub id: String,
    pub name: String,
    pub description: String,
    pub added: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModList {
    pub folder: PathBuf,
    pub mods: Vec<ModInfo>,
    #[serde(default)]
    pub examples: Vec<ModExample>,
}

#[derive(Deserialize, Serialize)]
pub struct AllowParams {
    pub id: String,
    pub writes: Option<Vec<String>>,
    #[serde(default)]
    pub connect: Vec<String>,
}

#[derive(Deserialize, Serialize)]
pub struct BadgeParams {
    pub id: String,
    pub badge: Option<String>,
}

#[derive(Deserialize, Serialize)]
pub struct ModParams {
    pub id: String,
}

#[derive(Serialize, Deserialize)]
pub struct ModPage {
    pub html: String,
    #[serde(default)]
    pub ask: Option<ModAsk>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct ModAsk {
    pub name: String,
    pub writes: Vec<String>,
    pub connect: Vec<String>,
}

#[derive(Deserialize, Serialize)]
pub struct PinModParams {
    pub id: String,
    pub project: Option<String>,
}

#[derive(Deserialize, Serialize)]
pub struct OffParams {
    pub id: String,
    pub off: bool,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeParams {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub params: Value,
    #[serde(default)]
    pub project: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModChange {
    pub batch: i64,
    pub by: String,
    #[serde(default)]
    pub name: Option<String>,
    pub at: u64,
    pub documents: u32,
}

#[derive(Deserialize, Serialize)]
pub struct ModBatchParams {
    pub id: String,
    pub batch: i64,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BridgeWrite {
    Ask {
        name: String,
        writes: Vec<String>,
        #[serde(default)]
        connect: Vec<String>,
    },
    Done(Value),
}

pub fn make_prompt(asked: &str, folder: &str) -> String {
    format!(
        "Make a Sikemux mod: {asked}\n\nFollow the sikemux-mods skill: make it in a new folder of {folder}, then open it with ui_open."
    )
}

pub fn change_prompt(name: &str, folder: &str, id: &str, asked: &str) -> String {
    format!(
        "Change the Sikemux mod \"{name}\" in {folder}/{id}: {asked}\n\nFollow the sikemux-mods skill."
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Moved {
    View,
    Topic(sikemux_view::changed::Topic),
}

pub fn follows(name: &str) -> Option<Moved> {
    use sikemux_view::changed::Topic;
    Some(match name {
        "agents" | "inbox" => Moved::View,
        "board" => Moved::Topic(Topic::Boards),
        "tasks" => Moved::Topic(Topic::Tasks),
        "runs" => Moved::Topic(Topic::Runs),
        "usage" => Moved::Topic(Topic::Usage),
        "questions" => Moved::Topic(Topic::Questions),
        "data" => Moved::Topic(Topic::ModData),
        name if name.starts_with("git.") => Moved::Topic(Topic::Git),
        _ => return None,
    })
}

#[derive(Deserialize, Serialize)]
pub struct RepoParams {
    pub repo: String,
}

#[derive(Deserialize, Serialize)]
pub struct InstallRepoParams {
    pub repo: String,
    pub commit: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepoMod {
    pub repo: String,
    pub commit: String,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub reads: Vec<String>,
    #[serde(default)]
    pub writes: Vec<String>,
    #[serde(default)]
    pub connect: Vec<String>,
    #[serde(default)]
    pub collections: Vec<String>,
    #[serde(default)]
    pub replaces: bool,
}

pub fn github_repo(text: &str) -> Option<String> {
    let text = text.trim();
    let path = match text.split_once("://") {
        Some((scheme, rest)) => {
            let (host, path) = rest.split_once('/')?;
            let host = host.to_ascii_lowercase();
            if scheme != "https" || !matches!(host.as_str(), "github.com" | "www.github.com") {
                return None;
            }
            path
        }
        None => text,
    };
    let path = path.split(['?', '#']).next()?.trim_end_matches('/');
    let mut parts = path.split('/');
    let (owner, name) = (parts.next()?, parts.next()?);
    if parts.next().is_some() {
        return None;
    }
    let name = name.strip_suffix(".git").unwrap_or(name);
    let owner_fits = (1..=39).contains(&owner.len())
        && !owner.starts_with('-')
        && !owner.ends_with('-')
        && owner
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-');
    let name_fits = (1..=100).contains(&name.len())
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte));
    (owner_fits && name_fits).then(|| format!("{owner}/{name}"))
}
