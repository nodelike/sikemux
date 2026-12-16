use serde::{Deserialize, Serialize};

#[derive(Deserialize, Serialize)]
pub struct NewTerminal {
    #[serde(default)]
    pub project: String,
    #[serde(default)]
    pub terminals: bool,
}

impl NewTerminal {
    pub fn loose() -> Self {
        Self {
            project: String::new(),
            terminals: true,
        }
    }
}

#[derive(Deserialize, Serialize)]
pub struct SshParams {
    pub host: String,
}

impl SshParams {
    pub fn new(host: &str) -> Self {
        Self {
            host: host.to_owned(),
        }
    }
}
