use serde::{Deserialize, Serialize};
use sikemux_view::turn::Landed;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetLandedMeansParams {
    pub project: String,
    #[serde(default)]
    pub means: Option<Landed>,
}
