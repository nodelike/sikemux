//! Keeps the Agentic Vault's personal entries in the person's own vault on the account once the
//! person moves them there (ADR 0016): each is sealed under the account vault's key, written
//! over the revision this host last read, and taken in when another host changed it. An entry
//! marked local only, or kept for an org, stays on this host.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use serde::{Deserialize, Serialize};
use sikemux_calls::vault::VaultScope;
use sikemux_process::sync::Locked;

use super::store::{StoredEntry, Synced, VaultStore};
use crate::accounts::protocol::{AccountEvent, AccountEventType};
use crate::accounts::vault::{VaultHostMode, VaultPersonal, VaultPersonalEntryPut};
use crate::server::changed::{ChangedCore, Topic, What};
use crate::server::parts::Parts;
use crate::server::remote_state::RemoteParts;
use crate::server::vault::personal::{self as account, Written};
use crate::server::vault::{random_key, Key};
use crate::server::{Core, CoreError, CoreResult};

/// How often the account is read again with nothing to wake it.
const TICK: Duration = Duration::from_secs(60);

/// What an item holds, sealed: the whole entry, and the key its document is sealed under.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Item {
    entry: StoredEntry,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    doc_key: Option<String>,
}

/// What the person's own vault holds of this host's entries.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Personal {
    /// The person moved this host's entries to the account's vault.
    pub moved: bool,
    /// This host keeps a sealed copy on disk, rather than reading the account on demand.
    pub full: bool,
    /// Entries changed here and on another host since this host last read them.
    pub conflicts: Vec<String>,
    /// Entries written here that the account does not have yet.
    pub waiting: usize,
    pub used: i64,
    pub quota: i64,
}

pub(crate) fn heard(core: &Arc<Core>, events: &[AccountEvent]) {
    if (events.iter()).any(|event| matches!(event.r#type, AccountEventType::VaultChanged)) {
        core.agent_vault().personal_wake.notify_one();
    }
}

pub(crate) async fn run(core: Arc<Core>) {
    loop {
        let _ = tokio::time::timeout(TICK, core.agent_vault().personal_wake.notified()).await;
        if let Err(error) = round(&core).await {
            if !error.is_unreachable() {
                eprintln!("sikemux core: the Agentic Vault did not sync with the account: {error}");
            }
        }
    }
}

/// Moves this host's personal entries, documents and all, into the person's own vault on the
/// account, sealed under its key rather than this host's own. Entries marked local only stay.
pub async fn move_in(core: &Arc<Core>) -> CoreResult<Personal> {
    let account = core
        .servers()
        .primary_for_cloud_only("personal_agent_vault")
        .remote
        .owner()
        .ok_or_else(|| CoreError::from("Sign in to an account first."))?;
    if core.vault().key().is_none_or(|(held, ..)| held != account) {
        return Err("This computer does not hold the account vault's key yet.".into());
    }
    {
        let mut store = core.agent_vault().store.locked();
        store.ensure_loaded()?;
        store.personal = Some(account);
        store.persist_entries()?;
    }
    round(core).await?;
    Ok(status(core))
}

/// Sets how this host keeps the person's own vault.
pub async fn keep(core: &Arc<Core>, mode: VaultHostMode) -> CoreResult<()> {
    let me = (core
        .servers()
        .primary_for_cloud_only("personal_vault")
        .remote
        .host_key())
    .ok_or_else(|| CoreError::from("This computer is not on an account."))?
    .public()
    .to_string();
    account::set_mode(core, &me, mode).await?;
    core.agent_vault().personal_wake.notify_one();
    Ok(())
}

/// Keeps an entry on this host only, taking it off the account, or lets it go there again.
pub fn keep_local(core: &Core, id: &str, local_only: bool) -> CoreResult<()> {
    {
        let mut store = core.agent_vault().store.locked();
        store.ensure_loaded()?;
        let entry = (store.entries.get_mut(id))
            .ok_or_else(|| CoreError::from(format!("vault entry {id} was not found")))?;
        entry.local_only = local_only;
        store.persist_entries()?;
    }
    core.agent_vault().personal_wake.notify_one();
    core.changed(What::Read(Topic::Vault));
    Ok(())
}

/// Settles a conflict: keeps this host's version, written over the account's, or takes the
/// account's in place of it.
pub async fn settle(core: &Arc<Core>, id: &str, keep_mine: bool) -> CoreResult<()> {
    let remote = account::read(core).await?;
    {
        let mut store = core.agent_vault().store.locked();
        let entry = (store.entries.get_mut(id))
            .filter(|entry| entry.synced.is_some())
            .ok_or_else(|| CoreError::from(format!("vault entry {id} is not on the account")))?;
        let sid = entry.synced.as_ref().map(|synced| synced.id.clone());
        let listed = (remote.entries.iter())
            .find(|listed| Some(&listed.id) == sid.as_ref())
            .map(|listed| listed.revision);
        let updated_at = entry.updated_at;
        match (listed, keep_mine) {
            (Some(revision), true) => {
                if let Some(synced) = entry.synced.as_mut() {
                    synced.revision = revision;
                }
            }
            (None, true) => entry.synced = None,
            (_, false) => {
                if let Some(synced) = entry.synced.as_mut() {
                    synced.revision = 0;
                    synced.at = updated_at;
                }
            }
        }
        store.conflicts.remove(id);
    }
    round(core).await
}

pub fn status(core: &Core) -> Personal {
    let store = core.agent_vault().store.locked();
    let (used, quota) = store.usage;
    Personal {
        moved: store.personal.is_some(),
        full: account::mode(core) == VaultHostMode::Full,
        conflicts: store.conflicts.iter().cloned().collect(),
        waiting: (store.entries.values())
            .filter(|entry| shared(entry) && !entry.in_step())
            .count(),
        used,
        quota,
    }
}

/// This host left the account: it drops every entry it holds from the person's own vault
/// there, with their documents. Entries it never wrote to the account stay.
pub(crate) fn left(core: &Core) {
    {
        let mut store = core.agent_vault().store.locked();
        if store.ensure_loaded().is_err() {
            return;
        }
        let gone: Vec<String> = (store.entries.iter())
            .filter(|(_, entry)| entry.synced.is_some())
            .map(|(id, _)| id.clone())
            .collect();
        for id in &gone {
            store.entries.remove(id);
            if let Some(path) = store.doc_path(id) {
                let _ = std::fs::remove_file(path);
            }
        }
        store.personal = None;
        store.removed.clear();
        store.conflicts.clear();
        store.fetched_docs.clear();
        store.memory_only = false;
        store.usage = (0, 0);
        if let Err(error) = store.persist_entries() {
            eprintln!(
                "sikemux core: the Agentic Vault did not drop the account's entries: {error}"
            );
        }
    }
    core.changed(What::Read(Topic::Vault));
}

/// Reads an entry's document from the account for one use, when this host keeps none of it.
pub(crate) async fn fetch_doc(core: &Arc<Core>, id: &str) -> CoreResult<()> {
    let wanted = {
        let mut store = core.agent_vault().store.locked();
        store.ensure_loaded()?;
        let on_disk = store.doc_path(id).is_some_and(|path| path.is_file());
        let entry = store.entries.get(id);
        let synced = entry.and_then(|entry| entry.synced.as_ref());
        match synced {
            Some(Synced {
                id: sid,
                doc_key: Some(doc_key),
                doc_sent: true,
                ..
            }) if !on_disk && !store.fetched_docs.contains_key(id) => {
                Some((sid.clone(), doc_key.clone()))
            }
            _ => None,
        }
    };
    let Some((sid, doc_key)) = wanted else {
        return Ok(());
    };
    let doc_key = key_of(&doc_key).ok_or_else(|| CoreError::from("a document key is damaged"))?;
    let sealed = account::get_doc(core, &sid).await?;
    let plain = account::open_doc(&doc_key, &sid, &sealed)
        .ok_or_else(|| CoreError::from("the document from the account does not open"))?;
    (core.agent_vault().store.locked().fetched_docs).insert(id.to_owned(), plain);
    Ok(())
}

fn key_of(text: &str) -> Option<Key> {
    URL_SAFE_NO_PAD.decode(text).ok()?.try_into().ok()
}

/// Goes to the person's own vault: personal, not local only.
fn shared(entry: &StoredEntry) -> bool {
    !entry.local_only && matches!(entry.scope, VaultScope::Personal)
}

fn dirty(entry: &StoredEntry) -> bool {
    entry.synced.as_ref().is_none_or(|synced| {
        synced.at != entry.updated_at || synced.doc_key.is_none() && entry.document.is_some()
    })
}

struct Push {
    local: String,
    sid: String,
    over: i64,
    at: u64,
    sealed: String,
    doc_key: Option<String>,
}

struct DocMove {
    local: String,
    sid: String,
    key: Key,
    revision: i64,
}

#[derive(Default)]
struct Plan {
    pushes: Vec<Push>,
    /// Items taken off the account: by entry here, if it stays, its id there and revision.
    deletes: Vec<(Option<String>, String, i64)>,
    ups: Vec<DocMove>,
    downs: Vec<DocMove>,
}

/// Takes in what the account changed and plans what this host writes there. What does not
/// open under the vault key, or comes back older than this host last read it, is left out.
fn plan(
    store: &mut VaultStore,
    remote: &VaultPersonal,
    key: &Key,
    generation: i64,
    full: bool,
) -> Plan {
    let mut plan = Plan::default();
    let here: BTreeMap<String, String> = (store.entries.iter())
        .filter_map(|(id, entry)| Some((entry.synced.as_ref()?.id.clone(), id.clone())))
        .collect();
    let docs: BTreeMap<&str, i64> = (remote.docs.iter())
        .map(|doc| (doc.id.as_str(), doc.revision))
        .collect();
    let listed: BTreeSet<&str> = remote
        .entries
        .iter()
        .map(|entry| entry.id.as_str())
        .collect();
    for listed in &remote.entries {
        if store.removed.contains_key(&listed.id) || listed.generation != generation {
            continue;
        }
        let Some(item) = account::open_item(key, listed)
            .and_then(|plain| sikemux_base::json::from_slice::<Item>(&plain).ok())
        else {
            eprintln!(
                "sikemux core: item {} in the account's vault does not open",
                listed.id
            );
            continue;
        };
        let local = item.entry.id.clone();
        match here.get(&listed.id) {
            Some(id) if *id != local => continue,
            Some(_) => {
                let Some(entry) = store.entries.get(&local) else {
                    continue;
                };
                let read = entry.synced.as_ref().map_or(0, |synced| synced.revision);
                if listed.revision <= read {
                    continue;
                }
                if dirty(entry) {
                    store.conflicts.insert(local);
                    continue;
                }
            }
            None if store.entries.contains_key(&local) => continue,
            None => {}
        }
        let doc_sent = docs.contains_key(listed.id.as_str());
        let mut entry = item.entry;
        entry.local_only = false;
        let old_key =
            (store.entries.get(&local)).and_then(|old| old.synced.as_ref()?.doc_key.clone());
        if old_key != item.doc_key {
            if let Some(path) = store.doc_path(&local) {
                let _ = std::fs::remove_file(path);
            }
            store.fetched_docs.remove(&local);
        }
        entry.synced = Some(Synced {
            id: listed.id.clone(),
            revision: listed.revision,
            at: entry.updated_at,
            doc_key: item.doc_key.clone(),
            doc_sent,
        });
        store.conflicts.remove(&local);
        store.entries.insert(local, entry);
    }
    let mut gone = Vec::new();
    for (id, entry) in &mut store.entries {
        let Some(synced) = entry.synced.clone() else {
            continue;
        };
        if !listed.contains(synced.id.as_str()) {
            if dirty(entry) {
                entry.synced = None;
            } else {
                gone.push(id.clone());
            }
        } else if entry.local_only || !shared(entry) {
            plan.deletes
                .push((Some(id.clone()), synced.id, synced.revision));
        }
    }
    for id in gone {
        store.entries.remove(&id);
        store.conflicts.remove(&id);
        if let Some(path) = store.doc_path(&id) {
            let _ = std::fs::remove_file(path);
        }
    }
    store.removed.retain(|sid, _| listed.contains(sid.as_str()));
    for (sid, revision) in &store.removed {
        plan.deletes.push((None, sid.clone(), *revision));
    }
    for (id, entry) in &store.entries {
        if !shared(entry) || store.conflicts.contains(id) {
            continue;
        }
        let synced = entry.synced.as_ref();
        let doc_key = synced.and_then(|synced| synced.doc_key.as_deref());
        if dirty(entry) {
            let sid = match synced {
                Some(synced) => synced.id.clone(),
                None => match account::new_id() {
                    Some(sid) => sid,
                    None => continue,
                },
            };
            let doc_key = match (&entry.document, doc_key) {
                (None, _) => None,
                (Some(_), Some(kept)) => Some(kept.to_owned()),
                (Some(_), None) => random_key().map(|key| URL_SAFE_NO_PAD.encode(key)),
            };
            let over = synced.map_or(0, |synced| synced.revision);
            let mut sealed_entry = entry.clone();
            sealed_entry.synced = None;
            let item = Item {
                entry: sealed_entry,
                doc_key: doc_key.clone(),
            };
            let Some(sealed) = serde_json::to_vec(&item)
                .ok()
                .and_then(|plain| account::seal_item(key, &sid, generation, over + 1, &plain))
            else {
                eprintln!("sikemux core: vault entry {id} is too large for the account's vault");
                continue;
            };
            plan.pushes.push(Push {
                local: id.clone(),
                sid,
                over,
                at: entry.updated_at,
                sealed,
                doc_key,
            });
            continue;
        }
        let (Some(synced), Some(doc_key)) = (synced, doc_key.and_then(key_of)) else {
            continue;
        };
        let doc = DocMove {
            local: id.clone(),
            sid: synced.id.clone(),
            key: doc_key,
            revision: docs.get(synced.id.as_str()).copied().unwrap_or(0),
        };
        if !synced.doc_sent && entry.document.is_some() {
            plan.ups.push(doc);
        } else if full && synced.doc_sent && store.doc_path(id).is_some_and(|path| !path.is_file())
        {
            plan.downs.push(doc);
        }
    }
    plan
}

/// Drops from disk what is the same here as on the account, for a host that keeps the
/// person's own vault on demand.
fn drop_kept_copies(store: &mut VaultStore) -> Result<(), String> {
    if !store.memory_only {
        return Ok(());
    }
    let kept: Vec<_> = (store.entries.iter())
        .filter(|(_, entry)| entry.in_step() && entry.document.is_some())
        .filter_map(|(id, _)| store.doc_path(id))
        .collect();
    for path in kept {
        let _ = std::fs::remove_file(path);
    }
    store.persist_entries()
}

async fn round(core: &Arc<Core>) -> CoreResult<()> {
    let _turn = core.agent_vault().personal_turn.lock().await;
    let account = {
        let mut store = core.agent_vault().store.locked();
        store.ensure_loaded()?;
        store.personal.clone()
    };
    let Some(account) = account else {
        return Ok(());
    };
    if core
        .servers()
        .primary_for_cloud_only("personal_vault")
        .remote
        .owner()
        .as_deref()
        != Some(account.as_str())
    {
        return Ok(());
    }
    let Some((held, generation, key)) = core.vault().key() else {
        return Ok(());
    };
    if held != account {
        return Ok(());
    }
    let full = account::mode(core) == VaultHostMode::Full;
    let remote = account::read(core).await?;
    let plan = {
        let mut store = core.agent_vault().store.locked();
        store.memory_only = !full;
        store.usage = (remote.used, remote.quota);
        let plan = plan(&mut store, &remote, &key, generation, full);
        drop_kept_copies(&mut store)?;
        store.persist_entries()?;
        plan
    };
    core.changed(What::Read(Topic::Vault));
    let mut ups = plan.ups;
    for push in plan.pushes {
        let put = VaultPersonalEntryPut {
            generation,
            sealed: push.sealed,
            revision: push.over,
        };
        let written = account::put_item(core, &push.sid, &put).await?;
        let mut store = core.agent_vault().store.locked();
        match written {
            Written::Done(item) => {
                let Some(entry) = store.entries.get_mut(&push.local) else {
                    continue;
                };
                let doc_sent = (entry.synced.as_ref())
                    .is_some_and(|synced| synced.doc_sent && synced.doc_key == push.doc_key);
                if let (Some(doc_key), false) = (push.doc_key.as_deref().and_then(key_of), doc_sent)
                {
                    let revision = (remote.docs.iter())
                        .find(|doc| doc.id == push.sid)
                        .map_or(0, |doc| doc.revision);
                    ups.push(DocMove {
                        local: push.local.clone(),
                        sid: push.sid.clone(),
                        key: doc_key,
                        revision,
                    });
                }
                entry.synced = Some(Synced {
                    id: push.sid,
                    revision: item.revision,
                    at: push.at,
                    doc_key: push.doc_key,
                    doc_sent,
                });
            }
            Written::Conflict => {
                store.conflicts.insert(push.local);
            }
            Written::Full => {
                eprintln!("sikemux core: the account's vault is full");
                break;
            }
        }
    }
    for (local, sid, revision) in plan.deletes {
        let written = account::delete_item(core, &sid, revision).await?;
        let mut store = core.agent_vault().store.locked();
        match (local, written) {
            (Some(local), Written::Done(())) => {
                if let Some(entry) = store.entries.get_mut(&local) {
                    entry.synced = None;
                }
            }
            // Changed on another host since: it comes back here on the next read.
            (None, _) => {
                store.removed.remove(&sid);
            }
            (Some(_), _) => {}
        }
    }
    for up in ups {
        let bytes = core
            .agent_vault()
            .store
            .locked()
            .read_document_bytes(&up.local);
        let Some(sealed) = bytes
            .ok()
            .and_then(|plain| account::seal_doc(&up.key, &up.sid, &plain))
        else {
            eprintln!(
                "sikemux core: the document of vault entry {} was not sealed for the account",
                up.local
            );
            continue;
        };
        match account::put_doc(core, &up.sid, up.revision, sealed).await? {
            Written::Done(_) => {
                let mut store = core.agent_vault().store.locked();
                if let Some(synced) = (store.entries.get_mut(&up.local))
                    .and_then(|entry| entry.synced.as_mut())
                    .filter(|synced| synced.doc_key.as_deref().and_then(key_of) == Some(up.key))
                {
                    synced.doc_sent = true;
                }
            }
            Written::Conflict => {}
            Written::Full => {
                eprintln!("sikemux core: the account's vault is full");
                break;
            }
        }
    }
    for down in plan.downs {
        let sealed = account::get_doc(core, &down.sid).await?;
        let Some(plain) = account::open_doc(&down.key, &down.sid, &sealed) else {
            eprintln!(
                "sikemux core: the document of vault entry {} does not open",
                down.local
            );
            continue;
        };
        core.agent_vault()
            .store
            .locked()
            .save_document_bytes(&down.local, &plain)?;
    }
    {
        let mut store = core.agent_vault().store.locked();
        drop_kept_copies(&mut store)?;
        store.persist_entries()?;
    }
    core.changed(What::Read(Topic::Vault));
    Ok(())
}

#[cfg(test)]
#[path = "personal_tests.rs"]
mod tests;
