//! Who each account was last signed in as, so one whose sign-in ran out still says whose it was,
//! across restarts once the core names a file to keep them in.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use serde::{Deserialize, Serialize};
use sikemux_process::sync::Locked;
use sikemux_view::agent_accounts::AccountStatus;

use super::key;

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Person {
    name: Option<String>,
    email: Option<String>,
    organization: Option<String>,
}

#[derive(Default)]
struct People {
    file: Option<PathBuf>,
    by_account: BTreeMap<String, Person>,
}

fn people() -> &'static Mutex<People> {
    static PEOPLE: OnceLock<Mutex<People>> = OnceLock::new();
    PEOPLE.get_or_init(Default::default)
}

/// Keeps them in `file`, taking up what an earlier core kept there under any heard since.
pub fn keep_in(file: PathBuf) {
    let mut kept: BTreeMap<String, Person> = std::fs::read(&file)
        .ok()
        .and_then(|bytes| sikemux_base::json::from_slice(&bytes).ok())
        .unwrap_or_default();
    let mut people = people().locked();
    let heard_since = !people.by_account.is_empty();
    kept.append(&mut people.by_account);
    *people = People {
        file: Some(file),
        by_account: kept,
    };
    if heard_since {
        save(&people);
    }
}

fn save(people: &People) {
    let Some(file) = &people.file else {
        return;
    };
    let written = serde_json::to_vec(&people.by_account)
        .map_err(std::io::Error::other)
        .and_then(|bytes| sikemux_process::files::write_atomic(file, &bytes, true));
    if let Err(error) = written {
        eprintln!("sikemux core: could not keep who the accounts are: {error}");
    }
}

/// Takes up who a signed-in account says it is. One that names no one, as with an API key, is no
/// longer the person it was.
pub(super) fn heard(provider: &str, config_path: Option<&str>, status: &AccountStatus) {
    if !status.signed_in {
        return;
    }
    let person = Person {
        name: status.name.clone(),
        email: status.email.clone(),
        organization: status.organization_name().map(str::to_owned),
    };
    if person == Person::default() {
        return forget(provider, config_path);
    }
    let key = key(provider, config_path);
    let mut people = people().locked();
    if people.by_account.get(&key) != Some(&person) {
        people.by_account.insert(key, person);
        save(&people);
    }
}

/// Gives a status that names no one the person the account was last signed in as.
pub fn fill(provider: &str, config_path: Option<&str>, status: &mut AccountStatus) {
    if status.name.is_some() || status.email.is_some() {
        return;
    }
    let people = people().locked();
    if let Some(person) = people.by_account.get(&key(provider, config_path)) {
        status.name.clone_from(&person.name);
        status.email.clone_from(&person.email);
        status.organization.clone_from(&person.organization);
    }
}

/// An account whose sign-in ran out, as the person it was last signed in as.
pub fn signed_out(provider: &str, config_path: Option<&str>) -> AccountStatus {
    let mut status = AccountStatus::default();
    fill(provider, config_path, &mut status);
    status
}

/// Lets go of who the account was, as it is taken off the list.
pub fn forget(provider: &str, config_path: Option<&str>) {
    let mut people = people().locked();
    if (people.by_account)
        .remove(&key(provider, config_path))
        .is_some()
    {
        save(&people);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_accounts::status::{self, AgentStatus, Checked};

    /// An account whose sign-in ran out was listed as only "Claude", so nobody could tell which
    /// one to sign in again.
    #[test]
    fn a_signed_out_account_still_says_whose_it_was() {
        let account = tempfile::tempdir().expect("account");
        let folder = account.path().to_str();
        let signed_in = Checked {
            status: AgentStatus::Ready { account: None },
            account: Some(Ok(AccountStatus {
                signed_in: true,
                name: Some("Sam".into()),
                email: Some("someone@example.com".into()),
                ..AccountStatus::default()
            })),
        };
        status::keep("claude", folder, &signed_in, status::generation());
        status::remember("claude", folder, AgentStatus::signed_out());

        let whose = signed_out("claude", folder);
        assert!(!whose.signed_in);
        assert_eq!(whose.name.as_deref(), Some("Sam"));
        assert_eq!(whose.email.as_deref(), Some("someone@example.com"));

        forget("claude", folder);
        let mut removed = AccountStatus::default();
        fill("claude", folder, &mut removed);
        assert_eq!(removed, AccountStatus::default());
        status::forget(Some("claude"), folder);
    }
}
