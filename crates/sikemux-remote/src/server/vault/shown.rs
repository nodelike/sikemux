//! The vault as Settings → Connectors shows it, and what the person does there: save the
//! recovery key, open the vault with it, and keep a sign-in on this host, out of the vault.

use crate::server::remote_state::RemoteParts;
use crate::server::workspace_state::WorkspaceParts;
pub use sikemux_calls::vault::{KeepNewParams, KeepParams, LetIn, LetInAnswer, RecoverParams};
pub use sikemux_calls::vault::{ShownSignIn, ShownStatus, ShownVault};
use std::sync::Arc;

use sikemux_process::sync::Locked;

use super::super::remote::{asks_in_window, secret_kept};
use super::super::{connection::blocking, Core, CoreError, CoreResult};
use super::{local, sync, State, Status};
use sikemux_calls::hosts::Reach;

/// What the account calls a host, and whether this host reaches it now, or the start of its
/// key when the account does not name it.
pub fn named(core: &Core, state: &State, key: &str) -> (String, bool) {
    if state.me.as_deref() == Some(key) {
        return (core.notify().host_name(), true);
    }
    let linked = (core.remote_above().host_rows)(core)
        .into_iter()
        .find(|row| row.id.as_deref() == Some(key));
    let name = state
        .hosts
        .get(key)
        .cloned()
        .or_else(|| linked.as_ref().map(|row| row.name.clone()))
        .unwrap_or_else(|| key.get(..8).unwrap_or(key).to_owned());
    (
        name,
        linked.is_some_and(|row| row.reach == Reach::Connected),
    )
}

pub fn vault(core: &Core) -> ShownVault {
    let state = core.vault().state.locked();
    let in_window = asks_in_window();
    let (status, failed) = match &state.status {
        Status::Off => (ShownStatus::Off, None),
        Status::Waiting => (ShownStatus::Waiting, None),
        Status::Open => (ShownStatus::Open, None),
        Status::Failed(why) => (ShownStatus::Failed, Some(why.clone())),
    };
    let sign_ins = state
        .entries
        .values()
        .filter(|entry| {
            !state
                .marks
                .kept(&entry.body.plugin, &entry.body.sign_in.identity)
        })
        .map(|entry| ShownSignIn {
            plugin: entry.body.plugin.clone(),
            identity: entry.body.sign_in.identity.clone(),
            label: entry.body.sign_in.label.clone(),
        })
        .collect();
    ShownVault {
        status,
        failed,
        holders: state.holders.len(),
        recovery: state.recovery_text.clone().filter(|_| !in_window),
        recovery_in_window: in_window && state.recovery_text.is_some(),
        sign_ins,
        kept: state
            .here
            .iter()
            .filter(|held| state.marks.kept(&held.plugin, &held.identity))
            .map(|held| ShownSignIn {
                plugin: held.plugin.clone(),
                identity: held.identity.clone(),
                label: held.label.clone(),
            })
            .collect(),
        keep_new: state.marks.keep_new,
        code: match (&state.status, &state.account, &state.me, &state.code) {
            (Status::Waiting, Some(account), Some(me), Some(secret)) => {
                Some(super::hosts::code(account, me, secret))
            }
            _ => None,
        },
    }
}

/// Lets in the account's host that shows `code`: trusts it with the vault's key, which this host
/// then seals for it, and tells the account's other hosts this host vouches for it.
pub async fn let_in(core: &Arc<Core>, params: LetIn) -> CoreResult<LetInAnswer> {
    {
        let mut state = core.vault().state.locked();
        if state.status != Status::Open {
            return Err(
                "This computer does not hold the vault's key, so it lets no other in".into(),
            );
        }
        state.letting_in = Some(params.code);
        state.let_in = None;
    }
    let ended = core.vault().next_round().await;
    let answer = {
        let mut state = core.vault().state.locked();
        state.letting_in = None;
        state.let_in.take()
    };
    ended?;
    match answer {
        Some(Ok(computer)) => {
            core.vault().wake();
            Ok(LetInAnswer { computer })
        }
        Some(Err(why)) => Err(why.into()),
        None => Err("The vault could not be read. Try again".into()),
    }
}

/// Keeps a sign-in on this host and out of the vault, or puts it back in as a new sign-in for
/// every host, and answers once the vault has followed.
pub async fn keep(core: &Arc<Core>, params: KeepParams) -> CoreResult<()> {
    let label = {
        let state = core.vault().state.locked();
        state
            .here
            .iter()
            .find(|held| held.plugin == params.plugin && held.identity == params.identity)
            .map(|held| held.label.clone())
    };
    let Some(label) = label else {
        return Err("this host does not hold that sign-in".into());
    };
    let mark = local::Mark {
        plugin: params.plugin,
        identity: params.identity,
        label,
        kept: params.kept,
    };
    let marked = mark.clone();
    change_marks(core, move |marks| marks.set(marked)).await?;
    core.vault().next_round().await?;
    let state = core.vault().state.locked();
    let in_vault = state.entries.values().any(|entry| {
        entry.body.plugin == mark.plugin && entry.body.sign_in.identity == mark.identity
    });
    if in_vault == mark.kept {
        return Err("The account vault hasn't taken that change yet.".into());
    }
    Ok(())
}

/// Whether sign-ins first seen on this host from now on stay here.
pub async fn keep_new(core: &Arc<Core>, params: KeepNewParams) -> CoreResult<()> {
    change_marks(core, move |marks| marks.keep_new = params.on).await
}

async fn change_marks(
    core: &Arc<Core>,
    change: impl FnOnce(&mut local::Marks) + Send + 'static,
) -> CoreResult<()> {
    let data_dir = core.data_dir().clone();
    let marks =
        blocking(move || local::change_marks(data_dir.as_deref(), change).map_err(CoreError::from))
            .await?;
    {
        let mut state = core.vault().state.locked();
        state.marks = marks;
        state.dirty = true;
    }
    core.vault().wake();
    super::announce(core);
    Ok(())
}

pub async fn recovery_saved(core: &Arc<Core>) -> CoreResult<()> {
    let account = core.vault().state.locked().account.clone();
    if let Some(account) = account {
        blocking(move || local::forget_recovery(&account).map_err(CoreError::from)).await?;
    }
    core.vault().state.locked().recovery_text = None;
    super::announce(core);
    super::inbox_changed(core);
    Ok(())
}

/// Shows the recovery key in this core's own window, where the app never holds it, and
/// forgets it once the person says they saved it.
pub async fn show_recovery(core: &Arc<Core>) -> CoreResult<()> {
    let Some(text) = core.vault().state.locked().recovery_text.clone() else {
        return Err(CoreError::from("the recovery key was saved already"));
    };
    let what = "Your Sikemux vault's recovery key. Keep it somewhere only you can reach: it is the only way back in if every computer that holds the vault is lost.";
    if secret_kept(what, &text).await? {
        recovery_saved(core).await?;
    }
    Ok(())
}

pub async fn recover(core: &Arc<Core>, params: RecoverParams) -> CoreResult<()> {
    sync::recover(core, &params.key).await
}
