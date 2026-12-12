use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
pub struct UpdateAgents {
    #[serde(default)]
    pub kinds: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallAgent {
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arch: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum Updating {
    Queued,
    Running { said: Option<String> },
    Failed { reason: String },
}

fn parts(release: &str) -> (Vec<u64>, Option<&str>) {
    let (numbers, pre) = match release.split_once('-') {
        Some((numbers, pre)) => (numbers, Some(pre)),
        None => (release.split('+').next().unwrap_or(release), None),
    };
    (
        numbers
            .split('.')
            .map(|part| part.parse().unwrap_or(0))
            .collect(),
        pre,
    )
}

pub fn is_newer(a: &str, b: &str) -> bool {
    newer_first(a, b) == std::cmp::Ordering::Less
}

pub fn newer_first(a: &str, b: &str) -> std::cmp::Ordering {
    let ((a_numbers, a_pre), (b_numbers, b_pre)) = (parts(a), parts(b));
    b_numbers.cmp(&a_numbers).then(match (a_pre, b_pre) {
        (None, Some(_)) => std::cmp::Ordering::Less,
        (Some(_), None) => std::cmp::Ordering::Greater,
        (a_pre, b_pre) => b_pre.cmp(&a_pre),
    })
}
