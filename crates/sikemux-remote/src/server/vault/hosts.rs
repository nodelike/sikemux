//! Which of the account's hosts this host hands the account vault's key to and takes it from
//! (ADR 0016): itself, those the person let in here by a code or by approving them, and those
//! these vouch for. The accounts server only passes the vouches along, so its list of hosts
//! alone lets no host in. This reuses the org vault's trust (ADR 0026) under a scope of its own.

use std::collections::BTreeSet;

use crate::accounts::orgvault::{OrgVault, OrgVaultHost, OrgVaultVouch, OrgVaultVouchPut};
use crate::accounts::vault::{Vault, VaultVouchPut};

use super::trust::{self, Me, Pins, Secret};

/// What every signature, code and introduction of the account's vault is bound to, which no org
/// id spells.
pub fn scope(account: &str) -> String {
    format!("account:{account}")
}

/// The account's vault as the org vault's trust reads one: each of its hosts under the account.
pub fn listing(account: &str, vault: &Vault) -> OrgVault {
    let mut seen = BTreeSet::new();
    let pq = |key: &str| (vault.host_pq_keys.iter().flatten()).find(|entry| entry.host_key == key);
    let hosts = (vault.holders.iter().chain(&vault.waiting))
        .filter(|key| seen.insert(key.as_str()))
        .map(|key| OrgVaultHost {
            host_key: key.clone(),
            member: account.to_owned(),
            computer: None,
            pq_key: pq(key).map(|entry| entry.pq_key.clone()),
            pq_key_signature: pq(key).map(|entry| entry.signature.clone()),
        })
        .collect();
    let vouches = (vault.vouches.iter().flatten())
        .map(|vouch| OrgVaultVouch {
            host_key: vouch.host_key.clone(),
            member: account.to_owned(),
            by: vouch.by.clone(),
            by_member: account.to_owned(),
            at: vouch.at,
            signature: vouch.signature.clone(),
            introduction: vouch.introduction.clone(),
        })
        .collect();
    OrgVault {
        generation: vault.generation,
        key: None,
        holders: vault.holders.clone(),
        waiting: vault.waiting.clone(),
        rotate: vault.rotate,
        holding: None,
        remade_at: None,
        entries: Vec::new(),
        ended: Vec::new(),
        changes: 0,
        since: None,
        hosts: Some(hosts),
        vouches: Some(vouches),
    }
}

pub fn put(vouch: OrgVaultVouchPut) -> VaultVouchPut {
    VaultVouchPut {
        host_key: vouch.host_key,
        at: vouch.at,
        signature: vouch.signature,
        introduction: vouch.introduction,
    }
}

/// What this host learns of the account's hosts from one read of the vault.
pub struct Learned<'a> {
    pub account: &'a str,
    pub me: &'a Me,
    pub vault: &'a Vault,
    /// Hosts the person let in on this host by approving them.
    pub approved: &'a dyn Fn(&str) -> bool,
    /// The code this host shows while it waits for the key, if it made one.
    pub secret: Option<&'a Secret>,
    /// This host held the vault's key before it kept whom it trusts, so it takes the hosts
    /// holding the key now as the ones it trusted then.
    pub held_before: bool,
    pub now: i64,
}

/// `pins` brought up to date with `learned`. None kept so far starts from nothing.
pub fn learn(pins: Option<Pins>, learned: &Learned) -> Pins {
    let Learned {
        account, me, vault, ..
    } = *learned;
    let (scope, listing) = (scope(account), listing(account, vault));
    let fresh = pins.is_none();
    let mut pins = pins.unwrap_or_default();
    let others = (vault.holders.iter().chain(&vault.waiting)).filter(|host| **host != me.key);
    for host in others {
        let earlier = fresh && learned.held_before && vault.holders.contains(host);
        let let_in = earlier || (learned.approved)(host);
        if let_in && !pins.hold(host) && pins.takes(host, account) {
            pins.let_in(host, account, learned.now);
        }
    }
    pins.refresh(&scope, &me.key, &listing, learned.now);
    if let Some(secret) = learned.secret {
        pins.introduced(&scope, me, &listing, secret, learned.now);
        pins.refresh(&scope, &me.key, &listing, learned.now);
    }
    pins
}

/// Whether this host hands the key to or takes it from `host`.
pub fn trusts(pins: &Pins, me: &str, host: &str) -> bool {
    host == me || pins.hold(host)
}

/// The hosts this host trusts that no vouch it takes speaks for yet.
pub fn unvouched(
    pins: &Pins,
    account: &str,
    me: &Me,
    vault: &Vault,
    now: i64,
) -> Vec<VaultVouchPut> {
    let listing = listing(account, vault);
    (pins
        .unvouched(&scope(account), me, &listing, true, now)
        .into_iter())
    .map(put)
    .collect()
}

/// What the waiting host shows for the person to paste on a host that holds the key.
pub fn code(account: &str, me: &str, secret: &Secret) -> String {
    trust::code(&scope(account), me, account, secret)
}

/// The waiting host that shows `typed`, let in now: its vouch, with what this host trusts sealed
/// for it alone.
pub fn let_in(
    pins: &mut Pins,
    account: &str,
    me: &Me,
    vault: &Vault,
    typed: &str,
    now: i64,
) -> Result<(String, VaultVouchPut), &'static str> {
    let code = trust::Code::read(typed).ok_or("That is not a whole code. Copy it again")?;
    let scope = scope(account);
    let listing = listing(account, vault);
    let host = (vault.holders.iter().chain(&vault.waiting))
        .find(|host| code.names(&scope, host, account))
        .ok_or("No computer on your account shows that code now. Copy it again")?;
    if *host == me.key {
        return Err("That is this computer's own code");
    }
    if !pins.takes(host, account) {
        return Err("The vault is open on as many computers as it can be. Remove some that aren't used at app.sikemux.com, then paste the code again");
    }
    let at = pins.let_in(host, account, now);
    let vouch = trust::introduce(
        &scope,
        me,
        &listing,
        pins,
        (host, account),
        at,
        &code.secret,
    )
    .ok_or("This computer's word could not be signed")?;
    Ok((host.clone(), put(vouch)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::accounts::vault::VaultVouch;

    const ACCOUNT: &str = "acct";

    fn me() -> Me {
        Me::of(&iroh::SecretKey::generate())
    }

    fn vault(holders: &[&Me], waiting: &[&Me]) -> Vault {
        let keys = |hosts: &[&Me]| hosts.iter().map(|me| me.key.clone()).collect();
        Vault {
            generation: 1,
            recovery_key: "0".repeat(64),
            recovery_wrap: String::new(),
            key: None,
            holders: keys(holders),
            waiting: keys(waiting),
            rotate: false,
            entries: Vec::new(),
            ended: None,
            host_pq_keys: None,
            vouches: None,
            mode: None,
        }
    }

    fn learned<'a>(me: &'a Me, vault: &'a Vault, secret: Option<&'a Secret>) -> Learned<'a> {
        Learned {
            account: ACCOUNT,
            me,
            vault,
            approved: &|_| false,
            secret,
            held_before: false,
            now: 1_000,
        }
    }

    fn vouched(vault: &mut Vault, by: &Me, puts: Vec<VaultVouchPut>) {
        let vouches = vault.vouches.get_or_insert_with(Vec::new);
        vouches.extend(puts.into_iter().map(|put| VaultVouch {
            host_key: put.host_key,
            by: by.key.clone(),
            at: put.at,
            signature: put.signature,
            introduction: put.introduction,
        }));
    }

    #[test]
    fn a_host_the_server_alone_lists_is_not_trusted() {
        let (holder, intruder) = (me(), me());
        let listed = vault(&[&holder], &[&intruder]);
        let pins = learn(Some(Pins::default()), &learned(&holder, &listed, None));
        assert!(!trusts(&pins, &holder.key, &intruder.key));
        assert!(unvouched(&pins, ACCOUNT, &holder, &listed, 1_000).is_empty());
    }

    /// What `by` signs of `host`, as the server passes it on.
    fn signed(by: &Me, host: &Me, listed: &Vault) -> VaultVouch {
        let mut pins = Pins::default();
        pins.let_in(&host.key, ACCOUNT, 900);
        let put = unvouched(&pins, ACCOUNT, by, listed, 1_000).remove(0);
        VaultVouch {
            host_key: put.host_key,
            by: by.key.clone(),
            at: put.at,
            signature: put.signature,
            introduction: None,
        }
    }

    #[test]
    fn a_vouch_from_an_untrusted_or_forged_signer_lets_no_host_in() {
        let (holder, other, stranger, intruder) = (me(), me(), me(), me());
        let mut listed = vault(&[&holder, &other], &[&stranger, &intruder]);
        let from_stranger = signed(&stranger, &intruder, &listed);
        let forged = VaultVouch {
            by: other.key.clone(),
            ..from_stranger.clone()
        };
        listed.vouches = Some(vec![from_stranger, forged]);
        let mut pins = Pins::default();
        pins.let_in(&other.key, ACCOUNT, 1);
        let pins = learn(Some(pins), &learned(&holder, &listed, None));
        assert!(trusts(&pins, &holder.key, &other.key));
        assert!(!trusts(&pins, &holder.key, &intruder.key));
        assert!(!trusts(&pins, &holder.key, &stranger.key));
    }

    #[test]
    fn a_trusted_hosts_vouch_lets_a_host_in() {
        let (holder, other, newcomer) = (me(), me(), me());
        let mut listed = vault(&[&holder, &other], &[&newcomer]);
        listed.vouches = Some(vec![signed(&other, &newcomer, &listed)]);
        let mut pins = Pins::default();
        pins.let_in(&other.key, ACCOUNT, 1);
        let pins = learn(Some(pins), &learned(&holder, &listed, None));
        assert!(trusts(&pins, &holder.key, &newcomer.key));
    }

    #[test]
    fn a_code_lets_a_waiting_host_in_and_it_trusts_who_let_it_in() {
        let (holder, newcomer) = (me(), me());
        let mut listed = vault(&[&holder], &[&newcomer]);
        let secret = trust::new_secret().unwrap();
        let shown = code(ACCOUNT, &newcomer.key, &secret);
        let mut pins = Pins::default();
        let (host, vouch) = let_in(&mut pins, ACCOUNT, &holder, &listed, &shown, 1_000).unwrap();
        assert_eq!(host, newcomer.key);
        assert!(trusts(&pins, &holder.key, &newcomer.key));
        vouched(&mut listed, &holder, vec![vouch]);
        let theirs = learn(None, &learned(&newcomer, &listed, Some(&secret)));
        assert!(trusts(&theirs, &newcomer.key, &holder.key));
        // Without the code's secret, nothing the server passes on is read.
        let blind = learn(None, &learned(&newcomer, &listed, None));
        assert!(!trusts(&blind, &newcomer.key, &holder.key));
    }

    #[test]
    fn a_code_for_another_host_or_account_is_refused() {
        let (holder, newcomer) = (me(), me());
        let listed = vault(&[&holder], &[&newcomer]);
        let secret = trust::new_secret().unwrap();
        let elsewhere = trust::code("account:other", &newcomer.key, "other", &secret);
        let refused = let_in(
            &mut Pins::default(),
            ACCOUNT,
            &holder,
            &listed,
            &elsewhere,
            1_000,
        );
        assert!(refused.is_err());
    }

    #[test]
    fn a_host_that_held_the_key_before_trusts_the_holders_of_then_only() {
        let (holder, other, waiting) = (me(), me(), me());
        let listed = vault(&[&holder, &other], &[&waiting]);
        let first = Learned {
            held_before: true,
            ..learned(&holder, &listed, None)
        };
        let pins = learn(None, &first);
        assert!(trusts(&pins, &holder.key, &other.key));
        assert!(!trusts(&pins, &holder.key, &waiting.key));
        // Once it keeps whom it trusts, a holder the server adds later is not taken.
        let later = vault(&[&holder, &other, &waiting], &[]);
        let again = Learned {
            held_before: true,
            ..learned(&holder, &later, None)
        };
        let pins = learn(Some(pins), &again);
        assert!(!trusts(&pins, &holder.key, &waiting.key));
    }

    #[test]
    fn hosts_the_person_approved_here_are_trusted() {
        let (holder, approved) = (me(), me());
        let listed = vault(&[&holder], &[&approved]);
        let key = approved.key.clone();
        let is_approved = move |host: &str| host == key;
        let pins = learn(
            Some(Pins::default()),
            &Learned {
                approved: &is_approved,
                ..learned(&holder, &listed, None)
            },
        );
        assert!(trusts(&pins, &holder.key, &approved.key));
    }
}
