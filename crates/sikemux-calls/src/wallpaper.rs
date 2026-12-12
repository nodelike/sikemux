use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
pub struct PixelsParams {
    pub name: String,
    pub pixels: String,
}
