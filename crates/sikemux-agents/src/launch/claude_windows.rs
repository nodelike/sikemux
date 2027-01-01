//! How big each Claude model's context window is on each account, as its turns
//! last reported it. Claude Code's list of models does not say, and plans differ.
//! Also which model a short name such as `default` or `opus` last ran there.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use sikemux_process::files::write_atomic_unsynced;
use sikemux_process::sync::Locked;

use super::claude_model;

const FILE: &str = "claude-windows.json";
const NAMES_FILE: &str = "claude-model-names.json";

type Windows = BTreeMap<String, BTreeMap<String, u64>>;
type Names = BTreeMap<String, BTreeMap<String, String>>;

static PLACE: OnceLock<PathBuf> = OnceLock::new();
static NAMES_PLACE: OnceLock<PathBuf> = OnceLock::new();

/// Keeps what is learned in `data_dir`. Without it nothing is remembered past the chat.
pub fn open(data_dir: &Path) {
    let _ = PLACE.set(data_dir.join(FILE));
    let _ = NAMES_PLACE.set(data_dir.join(NAMES_FILE));
}

fn known() -> &'static Mutex<Windows> {
    static KNOWN: OnceLock<Mutex<Windows>> = OnceLock::new();
    KNOWN.get_or_init(|| {
        let read = PLACE
            .get()
            .and_then(|path| std::fs::read(path).ok())
            .and_then(|bytes| sikemux_base::json::from_slice(&bytes).ok());
        Mutex::new(read.unwrap_or_default())
    })
}

fn names() -> &'static Mutex<Names> {
    static NAMES: OnceLock<Mutex<Names>> = OnceLock::new();
    NAMES.get_or_init(|| {
        let read = NAMES_PLACE
            .get()
            .and_then(|path| std::fs::read(path).ok())
            .and_then(|bytes| sikemux_base::json::from_slice(&bytes).ok());
        Mutex::new(read.unwrap_or_default())
    })
}

fn key(account: &Path) -> String {
    account.to_string_lossy().into_owned()
}

/// The window `model`, by its full id, last ran with on the account kept in `account`.
pub fn of(account: &Path, model: &str) -> Option<u64> {
    known()
        .locked()
        .get(&key(account))?
        .get(claude_model::api_name(model))
        .copied()
}

pub fn learn(account: &Path, model: &str, size: u64) {
    let mut known = known().locked();
    let models = known.entry(key(account)).or_default();
    if models.insert(model.to_owned(), size) == Some(size) {
        return;
    }
    if let (Some(path), Ok(bytes)) = (PLACE.get(), sikemux_base::json::to_vec_pretty(&*known)) {
        let _ = write_atomic_unsynced(path, &bytes, true);
    }
}

/// The full id of the model `name` last ran on the account kept in `account`.
pub fn named(account: &Path, name: &str) -> Option<String> {
    names().locked().get(&key(account))?.get(name).cloned()
}

pub fn learn_name(account: &Path, name: &str, model: &str) {
    let mut names = names().locked();
    let known = names.entry(key(account)).or_default();
    if known.get(name).is_some_and(|known| known == model) {
        return;
    }
    known.insert(name.to_owned(), model.to_owned());
    if let (Some(path), Ok(bytes)) = (
        NAMES_PLACE.get(),
        sikemux_base::json::to_vec_pretty(&*names),
    ) {
        let _ = write_atomic_unsynced(path, &bytes, true);
    }
}
