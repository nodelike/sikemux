use sikemux_calls::vault::{
    VaultCategory, VaultFieldInput, VaultFieldKind, VaultScope, VaultSource, VaultUpsertParams,
};

use super::*;
use crate::accounts::vault::VaultPersonalEntry;

fn store() -> VaultStore {
    VaultStore::new(None, random_key())
}

fn add(store: &mut VaultStore, title: &str, scope: VaultScope) -> String {
    let params = VaultUpsertParams {
        id: None,
        title: title.into(),
        category: VaultCategory::Secrets,
        scope,
        source: VaultSource::Sikemux,
        delivery_mode: None,
        domains: vec!["example.com".into()],
        fields: vec![VaultFieldInput {
            key: "password".into(),
            label: "Password".into(),
            kind: VaultFieldKind::Password,
            sensitive: true,
            value: Some("hunter2".into()),
            op_ref: None,
        }],
        document: None,
        subtitle: None,
        agent_readable: None,
    };
    store.upsert(params, "person").expect("upsert").id
}

fn listed(key: &Key, sid: &str, revision: i64, entry: &StoredEntry) -> VaultPersonalEntry {
    let mut entry = entry.clone();
    entry.synced = None;
    let plain = serde_json::to_vec(&Item {
        entry,
        doc_key: None,
    })
    .expect("json");
    VaultPersonalEntry {
        id: sid.into(),
        generation: 1,
        sealed: account::seal_item(key, sid, 1, revision, &plain).expect("seal"),
        revision,
        updated_by: "other-host".into(),
        updated_at: "2026-12-13T00:00:00Z".into(),
    }
}

fn remote(entries: Vec<VaultPersonalEntry>) -> VaultPersonal {
    VaultPersonal {
        entries,
        docs: Vec::new(),
        used: 0,
        quota: 0,
        modes: Vec::new(),
    }
}

/// Marks an entry as the same here and on the account at `revision`.
fn sync(store: &mut VaultStore, id: &str, sid: &str, revision: i64) {
    let entry = store.entries.get_mut(id).expect("entry");
    entry.synced = Some(Synced {
        id: sid.into(),
        revision,
        at: entry.updated_at,
        doc_key: None,
        doc_sent: false,
    });
}

#[test]
fn only_personal_entries_not_kept_local_go_to_the_account() {
    let key = random_key().expect("key");
    let mut store = store();
    let personal = add(&mut store, "Mine", VaultScope::Personal);
    let kept = add(&mut store, "Kept here", VaultScope::Personal);
    store.entries.get_mut(&kept).expect("kept").local_only = true;
    add(
        &mut store,
        "The org's",
        VaultScope::Org {
            org_id: "org".into(),
            org_name: None,
        },
    );

    let plan = plan(&mut store, &remote(Vec::new()), &key, 1, true);

    assert_eq!(plan.pushes.len(), 1);
    let push = &plan.pushes[0];
    assert_eq!(push.local, personal);
    assert_eq!(push.over, 0);
    let sealed = VaultPersonalEntry {
        id: push.sid.clone(),
        generation: 1,
        sealed: push.sealed.clone(),
        revision: 1,
        updated_by: "me".into(),
        updated_at: String::new(),
    };
    let item: Item =
        serde_json::from_slice(&account::open_item(&key, &sealed).expect("opens")).expect("item");
    assert_eq!(item.entry.title, "Mine");
    assert!(item.entry.synced.is_none());
    assert!(!push.sealed.contains("Mine"));
}

#[test]
fn an_entry_changed_on_both_sides_is_a_conflict_not_overwritten() {
    let key = random_key().expect("key");
    let mut store = store();
    let id = add(&mut store, "Mine", VaultScope::Personal);
    sync(&mut store, &id, "a".repeat(64).as_str(), 1);
    let mut theirs = store.entries[&id].clone();
    theirs.title = "Changed there".into();
    store.entries.get_mut(&id).expect("entry").updated_at += 1;

    let plan = plan(
        &mut store,
        &remote(vec![listed(&key, &"a".repeat(64), 2, &theirs)]),
        &key,
        1,
        true,
    );

    assert!(store.conflicts.contains(&id));
    assert!(plan.pushes.is_empty());
    assert_eq!(store.entries[&id].title, "Mine");
}

#[test]
fn a_newer_item_is_taken_in_and_an_older_or_forged_one_is_not() {
    let key = random_key().expect("key");
    let mut store = store();
    let id = add(&mut store, "Mine", VaultScope::Personal);
    let sid = "b".repeat(64);
    sync(&mut store, &id, &sid, 3);
    let mut theirs = store.entries[&id].clone();
    theirs.title = "Older".into();

    plan(
        &mut store,
        &remote(vec![listed(&key, &sid, 3, &theirs)]),
        &key,
        1,
        true,
    );
    assert_eq!(store.entries[&id].title, "Mine");

    theirs.title = "Forged".into();
    let forged = listed(&random_key().expect("key"), &sid, 4, &theirs);
    plan(&mut store, &remote(vec![forged]), &key, 1, true);
    assert_eq!(store.entries[&id].title, "Mine");

    theirs.title = "Newer".into();
    theirs.updated_at += 5;
    plan(
        &mut store,
        &remote(vec![listed(&key, &sid, 4, &theirs)]),
        &key,
        1,
        true,
    );
    assert_eq!(store.entries[&id].title, "Newer");
    assert_eq!(
        store.entries[&id].synced.as_ref().map(|s| s.revision),
        Some(4)
    );
}

#[test]
fn an_item_gone_from_the_account_goes_here_unless_changed_here() {
    let key = random_key().expect("key");
    let mut store = store();
    let gone = add(&mut store, "Deleted there", VaultScope::Personal);
    let changed = add(&mut store, "Changed here", VaultScope::Personal);
    sync(&mut store, &gone, &"c".repeat(64), 1);
    sync(&mut store, &changed, &"d".repeat(64), 1);
    store.entries.get_mut(&changed).expect("entry").updated_at += 1;

    let plan = plan(&mut store, &remote(Vec::new()), &key, 1, true);

    assert!(!store.entries.contains_key(&gone));
    assert!(store.entries.contains_key(&changed));
    assert_eq!(plan.pushes.len(), 1);
    assert_eq!(plan.pushes[0].over, 0);
}

#[test]
fn an_entry_kept_local_after_syncing_is_taken_off_the_account() {
    let key = random_key().expect("key");
    let mut store = store();
    let id = add(&mut store, "Mine", VaultScope::Personal);
    let sid = "e".repeat(64);
    sync(&mut store, &id, &sid, 2);
    store.entries.get_mut(&id).expect("entry").local_only = true;
    let theirs = store.entries[&id].clone();

    let plan = plan(
        &mut store,
        &remote(vec![listed(&key, &sid, 2, &theirs)]),
        &key,
        1,
        true,
    );

    assert!(plan.pushes.is_empty());
    assert_eq!(plan.deletes, vec![(Some(id), sid, 2)]);
}

#[test]
fn on_demand_keeps_what_the_account_holds_off_disk() {
    let dir = tempfile::tempdir().expect("tempdir");
    let key = random_key();
    let mut store = VaultStore::new(Some(dir.path()), key);
    let synced = add(&mut store, "On the account", VaultScope::Personal);
    let local = add(&mut store, "Only here", VaultScope::Personal);
    sync(&mut store, &synced, &"f".repeat(64), 1);
    store.memory_only = true;
    store.persist_entries().expect("persist");

    let mut reopened = VaultStore::new(Some(dir.path()), key);
    reopened.ensure_loaded().expect("load");
    assert!(!reopened.entries.contains_key(&synced));
    assert!(reopened.entries.contains_key(&local));
}
