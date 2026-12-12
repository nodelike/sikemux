use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
pub struct ImageParams {
    pub url: String,
}

#[derive(Serialize, Deserialize)]
pub struct PictureData {
    pub mime: String,
    pub data: String,
}
