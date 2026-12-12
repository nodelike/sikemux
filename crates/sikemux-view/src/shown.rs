use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnShown {
    pub turn: u64,
    pub pages: Vec<PageShown>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageShown {
    pub page: String,
    pub widths: Vec<WidthShown>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WidthShown {
    pub width: u32,
    pub after: Picture,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<Picture>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Picture {
    pub id: String,
    pub at: u64,
}
