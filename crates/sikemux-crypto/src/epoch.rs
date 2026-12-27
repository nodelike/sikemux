//! A shared scope's keys. Each change of who may read starts an epoch with a new key, wrapped once
//! for every member, so whoever left cannot read what comes after.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::aead::{open_bound, seal_bound};
use crate::identity::{Recipient, UserIdentityKey};
use crate::secret::{context, secret_key};
use crate::wrap::{unwrap_from_holder_v3, wrap_from_v3};

const MEMBER_LABEL: &str = "sikemux-cloud-epoch|v3";
const RECOVERY_LABEL: &str = "sikemux-cloud-epoch-recovery|v3";
const HISTORY_LABEL: &str = "sikemux-cloud-epoch-history|v1";

secret_key!(
    /// Seals the keys of the objects written in one epoch of a scope.
    EpochKey
);

/// One epoch of one scope. Epochs count from 1.
#[derive(Clone, Copy)]
pub struct EpochPlace<'a> {
    pub scope: &'a str,
    pub epoch: u32,
}

impl EpochPlace<'_> {
    fn context(&self, label: &str, holder: &str) -> Option<String> {
        if self.epoch == 0 {
            return None;
        }
        context(label, &[self.scope, &self.epoch.to_string(), holder])
    }
}

/// The epoch's key as one person or the org's recovery key holds it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EpochWrap {
    pub user: String,
    pub wrapped: String,
}

/// Every earlier epoch's key, by its number, sealed under this epoch's.
pub type EpochHistoryMap = BTreeMap<u32, String>;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScopeEpoch {
    pub scope: String,
    pub epoch: u32,
    pub members: Vec<EpochWrap>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_recovery: Option<EpochWrap>,
    /// Left out when new members may not read what came before them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history: Option<EpochHistoryMap>,
}

impl ScopeEpoch {
    /// `earlier` is every earlier epoch's key, to share the scope's history, or none to keep it
    /// from new members. A history with a gap is refused.
    pub fn seal(
        key: &EpochKey,
        place: EpochPlace,
        from: &UserIdentityKey,
        members: &[Recipient],
        org_recovery: Option<&Recipient>,
        earlier: Option<&BTreeMap<u32, EpochKey>>,
    ) -> Option<Self> {
        let wrap = |label, to| wrap_for(key, place, from, label, to);
        Some(Self {
            scope: place.scope.to_owned(),
            epoch: place.epoch,
            members: (members.iter())
                .map(|to| wrap(MEMBER_LABEL, to))
                .collect::<Option<_>>()?,
            org_recovery: match org_recovery {
                Some(to) => Some(wrap(RECOVERY_LABEL, to)?),
                None => None,
            },
            history: match earlier {
                Some(earlier) => Some(seal_history(key, place, earlier)?),
                None => None,
            },
        })
    }

    pub fn place(&self) -> EpochPlace<'_> {
        EpochPlace {
            scope: &self.scope,
            epoch: self.epoch,
        }
    }

    /// Opens only what one of `trusted`, people by their Ed25519 key in hex, sealed, so the server
    /// cannot hand over a key of its own making.
    pub fn open<'a>(
        &self,
        user: &str,
        identity: &UserIdentityKey,
        trusted: impl IntoIterator<Item = &'a str>,
    ) -> Option<EpochKey> {
        let wrap = self.members.iter().find(|wrap| wrap.user == user)?;
        self.open_wrap(wrap, MEMBER_LABEL, identity, trusted)
    }

    pub fn open_as_org<'a>(
        &self,
        recovery: &UserIdentityKey,
        trusted: impl IntoIterator<Item = &'a str>,
    ) -> Option<EpochKey> {
        self.open_wrap(
            self.org_recovery.as_ref()?,
            RECOVERY_LABEL,
            recovery,
            trusted,
        )
    }

    fn open_wrap<'a>(
        &self,
        wrap: &EpochWrap,
        label: &str,
        identity: &UserIdentityKey,
        trusted: impl IntoIterator<Item = &'a str>,
    ) -> Option<EpochKey> {
        let context = self.place().context(label, &wrap.user)?;
        unwrap_from_holder_v3(
            &wrap.wrapped,
            &identity.x25519(),
            identity.pq(),
            &context,
            trusted,
        )
        .map(EpochKey::from_bytes)
    }

    /// The key of `epoch`, an earlier one, given this epoch's.
    pub fn open_earlier(&self, key: &EpochKey, epoch: u32) -> Option<EpochKey> {
        let context = self.place().context(HISTORY_LABEL, &epoch.to_string())?;
        let sealed = self.history.as_ref()?.get(&epoch)?;
        EpochKey::from_plain(open_bound(key.as_bytes(), &context, sealed)?)
    }
}

fn wrap_for(
    key: &EpochKey,
    place: EpochPlace,
    from: &UserIdentityKey,
    label: &str,
    to: &Recipient,
) -> Option<EpochWrap> {
    let context = place.context(label, &to.user)?;
    Some(EpochWrap {
        user: to.user.clone(),
        wrapped: wrap_from_v3(key.as_bytes(), &from.x25519(), &to.x25519, &to.pq, &context)?,
    })
}

fn seal_history(
    key: &EpochKey,
    place: EpochPlace,
    earlier: &BTreeMap<u32, EpochKey>,
) -> Option<EpochHistoryMap> {
    if !earlier.keys().copied().eq(1..place.epoch) {
        return None;
    }
    (earlier.iter())
        .map(|(epoch, old)| {
            let context = place.context(HISTORY_LABEL, &epoch.to_string())?;
            Some((
                *epoch,
                seal_bound(key.as_bytes(), &context, old.as_bytes())?,
            ))
        })
        .collect()
}
