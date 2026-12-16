//! The documents clients hold open in language servers, each by a handle,
//! with the text the server has. A client that goes away leaves its documents
//! open a while so it can claim them back, and a hand-over carries them all
//! to the new core, which opens them again.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use serde::{Deserialize, Serialize};
use sikemux_process::sync::Locked;

use super::super::connection::ClientId;

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DocKey {
    pub project: String,
    pub language: String,
    pub path: String,
}

struct Hold {
    key: DocKey,
    /// None while the client that held it is away.
    client: Option<ClientId>,
}

struct Text {
    language_id: String,
    text: String,
}

#[derive(Default)]
struct Held {
    holds: HashMap<String, Hold>,
    texts: HashMap<DocKey, Text>,
}

fn held() -> &'static Mutex<Held> {
    static HELD: OnceLock<Mutex<Held>> = OnceLock::new();
    HELD.get_or_init(Default::default)
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Carried {
    pub handle: String,
    #[serde(flatten)]
    pub key: DocKey,
    pub language_id: String,
    pub text: String,
}

/// Notes that `client` opened `key` with `text`, answering the handle it
/// claims the document back by.
pub fn hold(client: ClientId, key: DocKey, language_id: String, text: String) -> String {
    let handle = crate::cli::auth::new_nonce();
    let mut held = held().locked();
    held.texts.insert(key.clone(), Text { language_id, text });
    held.holds.insert(
        handle.clone(),
        Hold {
            key,
            client: Some(client),
        },
    );
    handle
}

/// The whole text the server now has for `key`.
pub fn set_text(key: &DocKey, text: String) {
    if let Some(kept) = held().locked().texts.get_mut(key) {
        kept.text = text;
    }
}

/// Lets go of one of `client`'s holds on `key`, dropping the text once nobody
/// holds it.
pub fn let_go(client: ClientId, key: &DocKey) {
    let mut held = held().locked();
    let handle = held
        .holds
        .iter()
        .find(|(_, hold)| hold.client == Some(client) && hold.key == *key)
        .map(|(handle, _)| handle.clone());
    if let Some(handle) = handle {
        held.holds.remove(&handle);
    }
    forget_unheld(&mut held, key);
}

fn forget_unheld(held: &mut Held, key: &DocKey) {
    if !held.holds.values().any(|hold| hold.key == *key) {
        held.texts.remove(key);
    }
}

/// Marks `client`'s documents as waiting for it to come back, answering
/// their handles.
pub fn orphan(client: ClientId) -> Vec<String> {
    let mut held = held().locked();
    held.holds
        .iter_mut()
        .filter(|(_, hold)| hold.client == Some(client))
        .map(|(handle, hold)| {
            hold.client = None;
            handle.clone()
        })
        .collect()
}

/// Lets go of those of `handles` nobody claimed back, answering one key per
/// hold.
pub fn expire(handles: &[String]) -> Vec<DocKey> {
    let mut held = held().locked();
    let expired: Vec<DocKey> = handles
        .iter()
        .filter_map(|handle| match held.holds.get(handle) {
            Some(hold) if hold.client.is_none() => held.holds.remove(handle).map(|hold| hold.key),
            _ => None,
        })
        .collect();
    for key in &expired {
        forget_unheld(&mut held, key);
    }
    expired
}

/// Gives `client` those of `handles` that wait for a client, answering the
/// ones it now holds.
pub fn claim(client: ClientId, handles: &[String]) -> Vec<String> {
    let mut held = held().locked();
    handles
        .iter()
        .filter(|handle| match held.holds.get_mut(*handle) {
            Some(hold) if hold.client.is_none() => {
                hold.client = Some(client);
                true
            }
            _ => false,
        })
        .cloned()
        .collect()
}

/// Every held document whose text is known, for a hand-over.
pub fn carry() -> Vec<Carried> {
    let held = held().locked();
    held.holds
        .iter()
        .filter_map(|(handle, hold)| {
            let kept = held.texts.get(&hold.key)?;
            Some(Carried {
                handle: handle.clone(),
                key: hold.key.clone(),
                language_id: kept.language_id.clone(),
                text: kept.text.clone(),
            })
        })
        .collect()
}

/// Takes documents a hand-over carried, waiting for their clients.
pub fn adopt(carried: &[Carried]) {
    let mut held = held().locked();
    for document in carried {
        held.texts.insert(
            document.key.clone(),
            Text {
                language_id: document.language_id.clone(),
                text: document.text.clone(),
            },
        );
        held.holds.insert(
            document.handle.clone(),
            Hold {
                key: document.key.clone(),
                client: None,
            },
        );
    }
}

pub fn forget_prefix(old_root: &std::path::Path, old_worktrees: &std::path::Path) {
    let matches = |text: &str| {
        let path = std::path::Path::new(text);
        path.starts_with(old_root) || path.starts_with(old_worktrees)
    };
    let mut held = held().locked();
    held.holds
        .retain(|_, hold| !matches(&hold.key.project) && !matches(&hold.key.path));
    held.texts
        .retain(|key, _| !matches(&key.project) && !matches(&key.path));
}
