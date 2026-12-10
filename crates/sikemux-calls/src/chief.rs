#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenChiefParams {
    /// The project, by id.
    pub project: String,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenedChief {
    pub agent_id: String,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenSpaceChiefParams {
    /// The space, by id.
    pub space: String,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenedSpaceChief {
    /// The managed Space home project id (`space-home:<space_id>`).
    pub project: String,
    pub path: String,
    pub agent_id: String,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpaceHome {
    pub project: String,
    pub path: String,
}
