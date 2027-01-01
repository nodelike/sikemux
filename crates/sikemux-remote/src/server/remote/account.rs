//! The account this host belongs to on each `ServerContext`: signing in and out, and the isolated
//! `/v1/live` WebSocket connection that tells each server plane of devices, hosts, phones, orgs,
//! and presence events.

use super::*;
use crate::server::changed::{ChangedCore, What};
use crate::server::registry::ServerContext;
use crate::server::remote_state::RemoteParts;
use crate::server::serving::ServeCore;
use crate::server::serving::ServeParts;
use sikemux_view::device::ServerReach;

/// Signing in on the primary server starts its live connection and turns remote access on.
pub async fn set_owner(
    core: &Arc<Core>,
    owner: Option<String>,
    peer: &Peer,
) -> CoreResult<RemoteStatus> {
    let primary = core.servers().primary();
    set_owner_on(core, &primary, owner, peer).await
}

/// Signing in or out on a specific `ServerContext`, keeping its Ed25519 host key, `remote.json`,
/// `iroh::Endpoint`, and `/v1/live` WebSocket completely isolated from other servers.
pub async fn set_owner_on(
    core: &Arc<Core>,
    server: &Arc<ServerContext>,
    owner: Option<String>,
    peer: &Peer,
) -> CoreResult<RemoteStatus> {
    if let Some(owner) = &owner {
        sikemux_client::accounts::check_user_id(owner).map_err(CoreError::from)?;
        server.remote.may_join(owner, peer)?;
        server.remote.bind(Some(owner.clone()))?;
    }
    let live = server.remote.inner.locked().accounts_api.is_some();
    let joining = owner.is_some() && server.remote.owner() != owner;
    let mut dropped = Vec::new();
    let leaving = server.remote.change(|stored| {
        match owner {
            Some(owner) => {
                if stored.owner.as_ref() != Some(&owner) {
                    stored.account_event_id = 0;
                    stored.listed.clear();
                }
                dropped = stored.forget_joined_elsewhere(&owner);
                stored.owner = Some(owner);
                stored.pending_leave = None;
                stored.removed = None;
                stored.enabled = true;
            }
            None => {
                stored.enabled = false;
                stored.listed.clear();
                if let Some(previous) = stored.owner.take().filter(|_| live) {
                    stored.pending_leave = Some(previous);
                }
            }
        }
        Ok(stored.pending_leave.is_some())
    })?;
    for device in &dropped {
        core.close_device_clients_on(server.server_id.as_str(), Some(device));
    }
    if server.remote.owner().is_none() {
        unlink_all_on(core, server);
        server.set_reach(ServerReach::SignedOut, None);
    } else {
        server.set_reach(ServerReach::Connecting, None);
    }
    if joining && live {
        crate::server::account::devices::note_listed_on(core, server).await;
    }
    if server.remote.is_enabled() {
        if let Err(error) = listen_on(core, server).await {
            eprintln!(
                "sikemux core: remote access for {} did not start: {error}",
                server.server_id
            );
        }
    } else {
        stop_on(core, server).await;
    }
    server.remote.refresh.notify_one();
    ensure_live_on(core, server);
    core.vault().wake();
    if server.remote.owner().is_some() && server.is_primary() {
        (core.remote_above().page_shares_signed_in)(core);
    }
    if leaving {
        let confirmed = async {
            loop {
                let left = server.remote.left.notified();
                if server.remote.inner.locked().stored.pending_leave.is_none() {
                    return;
                }
                left.await;
            }
        };
        let _ = tokio::time::timeout(LEAVE_WAIT, confirmed).await;
    }
    if server.is_primary() {
        Ok(announce(core))
    } else {
        core.changed(What::Read(Topic::Account));
        Ok(server.remote.status())
    }
}

/// Starts the live connection on the primary server if it wants one and has none, or wakes it.
pub fn ensure_live(core: &Arc<Core>) {
    ensure_live_on(core, &core.servers().primary());
}

/// Starts the live `/v1/live` WebSocket on `server` using that server's isolated TLS config.
pub fn ensure_live_on(core: &Arc<Core>, server: &Arc<ServerContext>) {
    let mut inner = server.remote.inner.locked();
    if let Some(live) = &inner.live {
        let _ = live.changed.send(());
        return;
    }
    let Some(base) = inner.accounts_api.clone() else {
        return;
    };
    if inner.stored.want() == Want::Stop || inner.update_required.is_some() {
        return;
    }
    let (changed, watching) = watch::channel(());
    let app = LiveApp {
        platform: crate::server::host::PLATFORM,
        version: core.build().version.clone(),
    };
    let tls = server.tls_config().ok();
    let account = Arc::new(HostAccount {
        core: Arc::downgrade(core),
        server: server.clone(),
    });
    let outbox = inner.outbox.clone();
    let task = sikemux_base::runtime::spawn_task(live::run_with_tls(
        account,
        live::url(&base),
        tls,
        app,
        outbox,
        watching,
    ));
    inner.live = Some(LiveTask { task, changed });
}

/// Takes the host that held the retired key off its account on the primary server.
pub fn leave_with_retired_key(core: &Arc<Core>) {
    leave_with_retired_key_on(core, &core.servers().primary());
}

/// Takes the host that held the retired key off `server`'s account.
pub fn leave_with_retired_key_on(core: &Arc<Core>, server: &Arc<ServerContext>) {
    let inner = server.remote.inner.locked();
    let (Some(key), Some(base)) = (inner.retired.clone(), inner.accounts_api.clone()) else {
        return;
    };
    let app = LiveApp {
        platform: crate::server::host::PLATFORM,
        version: core.build().version.clone(),
    };
    let tls = server.tls_config().ok();
    let account = Arc::new(RetiredHost {
        server: server.clone(),
        key,
    });
    sikemux_base::runtime::spawn_task(async move {
        let (_changed, watching) = watch::channel(());
        live::run_with_tls(
            account,
            live::url(&base),
            tls,
            app,
            Arc::default(),
            watching,
        )
        .await;
    });
}

pub fn stop_live(core: &Core) {
    for server in core.servers().list() {
        stop_live_on(&server);
    }
}

pub fn stop_live_on(server: &ServerContext) {
    let mut inner = server.remote.inner.locked();
    inner.link = None;
    if let Some(live) = inner.live.take() {
        live.task.abort();
    }
}

/// One server plane as its `/v1/live` WebSocket sees it.
pub struct HostAccount {
    core: Weak<Core>,
    server: Arc<ServerContext>,
}

impl live::Account for HostAccount {
    fn sign_live(&self, nonce: &str) -> Option<(String, String)> {
        self.server.remote.sign_live(nonce)
    }

    fn want(&self) -> Want {
        let Some(core) = self.core.upgrade() else {
            return Want::Stop;
        };
        let want = {
            let mut inner = self.server.remote.inner.locked();
            let want = inner.stored.want();
            if want == Want::Stop {
                inner.live = None;
                inner.link = None;
            }
            want
        };
        if want == Want::Stop {
            if self.server.is_primary() {
                announce(&core);
            } else {
                core.changed(What::Read(Topic::Account));
            }
        }
        want
    }

    fn cursor(&self) -> i64 {
        self.server.remote.inner.locked().stored.account_event_id
    }

    fn apply(&self, events: &[AccountEvent]) {
        if let Some(core) = self.core.upgrade() {
            apply_events_on(&core, &self.server, events);
            if self.server.is_primary() {
                (core.remote_above().account_heard)(&core, events);
            }
        }
    }

    fn rewind(&self, latest: i64) {
        if self.server.remote.inner.locked().stored.account_event_id <= latest {
            return;
        }
        let rewound = self.server.remote.change(|stored| {
            stored.account_event_id = 0;
            Ok(())
        });
        if let Err(error) = rewound {
            eprintln!("sikemux core: could not save the account's place: {error}");
        }
    }

    fn link(&self, link: Link) {
        let Some(core) = self.core.upgrade() else {
            return;
        };
        let cleared_pending =
            if link == Link::Live && self.server.account.pending_approval_reason().is_some() {
                self.server.account.clear_pending_approval();
                true
            } else {
                false
            };
        let reach_changed = match link {
            Link::Live => self.server.set_reach(ServerReach::Connected, None),
            Link::Connecting => {
                if self.server.account.pending_approval_reason().is_some() {
                    false
                } else {
                    self.server.set_reach(ServerReach::Connecting, None)
                }
            }
            Link::Offline => {
                if let Some(reason) = self.server.account.pending_approval_reason() {
                    self.server
                        .set_reach(ServerReach::PendingApproval, Some(reason))
                } else {
                    self.server.set_reach(ServerReach::Unreachable, None)
                }
            }
        };
        let changed = {
            let mut inner = self.server.remote.inner.locked();
            let changed = inner.link.map(|(current, _)| current) != Some(link);
            if changed {
                inner.link = Some((link, epoch_ms()));
            }
            changed
        };
        if changed || reach_changed || cleared_pending {
            if self.server.is_primary() {
                announce(&core);
            }
            core.changed(What::Read(Topic::Account));
        }
        if cleared_pending {
            let core_show = core.clone();
            let server_show = self.server.clone();
            sikemux_base::runtime::spawn_task(async move {
                crate::server::account::show_on(&core_show, &server_show).await;
            });
        }
        if link == Link::Live {
            let reconciling = core.clone();
            let server = self.server.clone();
            sikemux_base::runtime::spawn_task(async move {
                crate::server::account::refresh_auth_config_on(&reconciling, &server).await;
                let forgotten = crate::server::account::devices::forget_phones_off_account_on(
                    &reconciling,
                    &server,
                )
                .await;
                if let Err(error) = forgotten {
                    eprintln!("sikemux core: could not check the account's phones: {error}");
                }
                crate::server::account::devices::keep_name_current_on(&reconciling, &server).await;
                crate::server::account::refresh_allowance_on(&reconciling, &server).await;
                crate::server::account::refresh_orgs_on(&reconciling, &server).await;
                let _ = crate::server::account::shares::refresh_on(&reconciling, &server).await;
                let registry = crate::server::account::shares::read_all(&reconciling).await;
                (reconciling.remote_above().shares_heard)(&reconciling, registry);
                (reconciling.remote_above().catalog_changed)(&reconciling);
                (reconciling.remote_above().dead_drop_ready)(
                    &reconciling,
                    server.server_id.clone(),
                );
                (reconciling.remote_above().ask_inbox_changed)(
                    &reconciling,
                    server.server_id.clone(),
                    Vec::new(),
                );
                (reconciling.remote_above().work_ledger_changed)(
                    &reconciling,
                    server.server_id.clone(),
                    Vec::new(),
                );
            });
            if self.server.is_primary() {
                (core.remote_above().hosts_relink)(&core);
                (core.remote_above().account_catch_up)(&core);
            }
            core.vault().wake();
            (core.remote_above().hooks_connect)(&core);
        }
    }

    fn removed(&self, reason: Option<RevokeReason>) {
        if let Some(core) = self.core.upgrade() {
            self.server.account.clear_pending_approval();
            self.server
                .set_reach(ServerReach::Removed, Some(revoke_reason(reason).to_owned()));
            let_go_on(&core, &self.server, reason);
            if self.server.is_primary() {
                announce(&core);
            }
            core.changed(What::Read(Topic::Account));
        }
    }

    fn pending_approval(&self, reason: Option<String>) {
        let Some(core) = self.core.upgrade() else {
            return;
        };
        let message = reason
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "This device is pending organization admin approval.".to_owned());
        self.server
            .account
            .set_pending_approval(Some(message.clone()));
        self.server
            .set_reach(ServerReach::PendingApproval, Some(message));
        {
            let mut inner = self.server.remote.inner.locked();
            inner.link = Some((Link::Offline, epoch_ms()));
        }
        if self.server.is_primary() {
            announce(&core);
        }
        core.changed(What::Read(Topic::Account));
        let core_show = core.clone();
        let server_show = self.server.clone();
        sikemux_base::runtime::spawn_task(async move {
            crate::server::account::show_on(&core_show, &server_show).await;
        });
    }

    fn is_pending_approval(&self) -> bool {
        self.server.account.pending_approval_reason().is_some()
    }

    fn pushed(&self, push: Push, result: PushResult) {
        if let Some(core) = self.core.upgrade() {
            if let Some(token) = &push.activity_token {
                if result == PushResult::NoToken {
                    self.server.remote.activity_gone(&push.to, token);
                }
                return;
            }
            if matches!(
                push.kind,
                crate::accounts::protocol::PushKind::Activity
                    | crate::accounts::protocol::PushKind::ActivityEnd
            ) && result == PushResult::NotSetUp
            {
                return;
            }
            if self.server.remote.note_pushed(&push, result) && self.server.is_primary() {
                announce(&core);
            }
        }
    }

    fn presence(&self, org: String, member: String, online: bool) {
        if let Some(core) = self.core.upgrade() {
            let scoped_org = self.server.canonical_org_id(&org);
            (core.remote_above().presence_heard)(&core, scoped_org, member, online);
        }
    }
}

/// The host as it was under its retired key on one server, connecting only to leave.
pub struct RetiredHost {
    server: Arc<ServerContext>,
    key: SecretKey,
}

impl live::Account for RetiredHost {
    fn sign_live(&self, nonce: &str) -> Option<(String, String)> {
        sign_live(&self.key, nonce)
    }

    fn want(&self) -> Want {
        if self.server.remote.inner.locked().retired.is_some() {
            Want::Leave
        } else {
            Want::Stop
        }
    }

    fn cursor(&self) -> i64 {
        0
    }

    fn apply(&self, _: &[AccountEvent]) {}

    fn rewind(&self, _: i64) {}

    fn link(&self, _: Link) {}

    fn removed(&self, _: Option<RevokeReason>) {
        self.server.remote.forget_retired();
    }

    fn pushed(&self, _: Push, _: PushResult) {}
}

pub fn revoke_reason(reason: Option<RevokeReason>) -> &'static str {
    match reason {
        Some(RevokeReason::SignedOut) => "it signed out of your account",
        Some(RevokeReason::AccountDeleted) => "your account was deleted",
        _ => "it was removed from your account",
    }
}

/// Forgets each phone the account revoked and lets go of the account if it
/// let go of this host on the primary server.
pub fn apply_events(core: &Core, events: &[AccountEvent]) {
    apply_events_on(core, &core.servers().primary(), events);
}

/// Applies live account events strictly within `server`.
pub fn apply_events_on(core: &Core, server: &Arc<ServerContext>, events: &[AccountEvent]) {
    let own = server.remote.core_id();
    let mut revoked = Vec::new();
    let mut released = None;
    let mut plan_changed = false;
    let mut orgs_changed = false;
    let mut shares_changed = false;
    let mut catalog_changed = false;
    let mut dead_drop_ready = false;
    let mut ask_inbox_receipts = Vec::new();
    let mut work_ledger_receipts = Vec::new();
    let mut added_device_keys = Vec::new();
    let mut completed_fold: Option<String> = None;
    for event in events {
        match event.r#type {
            AccountEventType::PlanChanged => plan_changed = true,
            AccountEventType::OrgsChanged => {
                orgs_changed = true;
                if let Some(fold_id) = &event.fold_id {
                    completed_fold = Some(fold_id.clone());
                }
            }
            AccountEventType::SharesChanged => shares_changed = true,
            AccountEventType::CatalogChanged => catalog_changed = true,
            AccountEventType::DeadDropReady => dead_drop_ready = true,
            AccountEventType::AskInboxChanged => {
                if let Some(receipt) =
                    crate::accounts::ask_inbox::parse_ask_inbox_sync_receipt(event)
                {
                    ask_inbox_receipts.push(receipt);
                }
            }
            AccountEventType::WorkLedgerChanged => {
                if let Some(receipt) =
                    crate::accounts::work_ledger::parse_work_ledger_sync_receipt(event)
                {
                    work_ledger_receipts.push(receipt);
                }
            }
            AccountEventType::DeviceRevoked => match event.key.as_deref() {
                Some(key) if Some(key) == own.as_deref() => released = Some(event.reason),
                Some(key) => revoked.push((
                    key.to_owned(),
                    event.reason,
                    live::parse_rfc3339(&event.at).unwrap_or_else(epoch_ms),
                )),
                None => {}
            },
            AccountEventType::AccountDeleted => {
                released = Some(Some(RevokeReason::AccountDeleted));
            }
            AccountEventType::DeviceChanged if event.role == Some(DeviceRole::Host) => {
                if server.is_primary() {
                    (core.remote_above().hosts_relink)(core);
                }
            }
            AccountEventType::VaultChanged => core.vault().wake(),
            AccountEventType::DeviceAdded => {
                if event.role == Some(DeviceRole::Host) {
                    if server.is_primary() {
                        (core.remote_above().hosts_relink)(core);
                    }
                    core.vault().wake();
                }
                if let Some(key) = &event.key {
                    if Some(key) != own.as_ref() {
                        added_device_keys.push(key.clone());
                    }
                }
                // Events a host missed while offline come all at once; only a
                // device that joined lately is news.
                let lately = live::parse_rfc3339(&event.at)
                    .is_some_and(|at| epoch_ms().saturating_sub(at) < NEW_DEVICE_NEWS_MS);
                if let (true, Some(key), Some(core)) = (lately, &event.key, core.arc()) {
                    if Some(key) != own.as_ref() && server.is_primary() {
                        crate::server::account::devices::tell_joined(&core, key.clone());
                    }
                }
            }
            _ => {}
        }
    }
    if let (true, Some(core)) = (plan_changed, core.arc()) {
        let target = server.clone();
        sikemux_base::runtime::spawn_task(async move {
            crate::server::account::refresh_allowance_on(&core, &target).await;
        });
    }
    if let (true, Some(core)) = (orgs_changed || shares_changed, core.arc()) {
        let target = server.clone();
        let wake_catalog = orgs_changed || catalog_changed;
        sikemux_base::runtime::spawn_task(async move {
            if orgs_changed {
                crate::server::account::refresh_orgs_on(&core, &target).await;
            }
            if let Some(fold_id) = completed_fold {
                crate::server::account::note_fold_done_on(&core, &target, fold_id).await;
            }
            let _ = crate::server::account::shares::refresh_on(&core, &target).await;
            let registry = crate::server::account::shares::read_all(&core).await;
            (core.remote_above().shares_heard)(&core, registry);
            if wake_catalog {
                (core.remote_above().catalog_changed)(&core);
            }
        });
    } else if let (true, Some(core)) = (catalog_changed, core.arc()) {
        (core.remote_above().catalog_changed)(&core);
    }
    if let (true, Some(core)) = (dead_drop_ready, core.arc()) {
        (core.remote_above().dead_drop_ready)(&core, server.server_id.clone());
    }
    if let (false, Some(core)) = (ask_inbox_receipts.is_empty(), core.arc()) {
        (core.remote_above().ask_inbox_changed)(
            &core,
            server.server_id.clone(),
            ask_inbox_receipts,
        );
    }
    if let (false, Some(core)) = (work_ledger_receipts.is_empty(), core.arc()) {
        (core.remote_above().work_ledger_changed)(
            &core,
            server.server_id.clone(),
            work_ledger_receipts,
        );
    }
    if let (false, Some(core)) = (added_device_keys.is_empty(), core.arc()) {
        for key in added_device_keys {
            (core.remote_above().ask_inbox_device_added)(&core, server.server_id.clone(), key);
        }
    }
    let last = events.iter().map(|event| event.id).max().unwrap_or(0);
    let mut unlinked = Vec::new();
    let forgotten = server.remote.change(|stored| {
        let mut forgotten = Vec::new();
        for (key, reason, at) in &revoked {
            if stored.links.iter().any(|link| link.id == *key) {
                unlinked.push(key.clone());
            }
            if let Some(device) = stored.forget(key) {
                forgotten.push((device, *reason));
            }
            stored.note_gone(key, *at);
            let latest = stored.revoked.entry(key.clone()).or_default();
            *latest = (*latest).max(*at);
        }
        let forgettable = epoch_ms().saturating_sub(join::REVOCATION_MEMORY_MS);
        stored.revoked.retain(|_, at| *at >= forgettable);
        stored.account_event_id = stored.account_event_id.max(last);
        Ok(forgotten)
    });
    let forgotten = forgotten.unwrap_or_else(|error| {
        eprintln!("sikemux core: could not apply what changed on the account: {error}");
        Vec::new()
    });
    {
        let mut inner = server.remote.inner.locked();
        inner.pending.retain(|pending| {
            !revoked
                .iter()
                .any(|(key, _, _)| *key == pending.device.device_id)
        });
    }
    for (device, reason) in &forgotten {
        core.close_device_clients_on(server.server_id.as_str(), Some(&device.id));
        eprintln!(
            "sikemux core: forgot {} ({}): {}",
            if device.name.is_empty() {
                "a device"
            } else {
                &device.name
            },
            device.id.get(..8).unwrap_or(&device.id),
            revoke_reason(*reason)
        );
    }
    for host in unlinked {
        if !host_linked_on_other_server(core, &server.server_id, &host) {
            (core.remote_above().hosts_unlinked)(core, &host, "it was removed from your account");
        }
    }
    if let Some(reason) = released {
        let_go_on(core, server, reason);
    }
    if server.is_primary() {
        announce(core);
    } else {
        core.changed(What::Read(Topic::Account));
    }
}

/// The account no longer has this host on the primary server.
pub fn unlink_all(core: &Core) {
    unlink_all_on(core, &core.servers().primary());
}

pub fn unlink_all_on(core: &Core, server: &ServerContext) {
    let links = server.remote.change(|stored| {
        stored.approved_hosts.clear();
        Ok(std::mem::take(&mut stored.links))
    });
    server.remote.inner.locked().asked_about.clear();
    for link in links.unwrap_or_default() {
        if !host_linked_on_other_server(core, &server.server_id, &link.id) {
            (core.remote_above().hosts_unlinked)(core, &link.id, "this host left your account");
        }
    }
}

fn host_linked_on_other_server(
    core: &Core,
    except: &crate::accounts::ServerId,
    host_id: &str,
) -> bool {
    core.servers()
        .list()
        .into_iter()
        .any(|other| other.server_id != *except && other.remote.link(host_id).is_some())
}

pub fn let_go(core: &Core, reason: Option<RevokeReason>) {
    let_go_on(core, &core.servers().primary(), reason);
}

pub fn let_go_on(core: &Core, server: &ServerContext, reason: Option<RevokeReason>) {
    if server.is_primary() {
        if let Some(account) = server.remote.owner() {
            crate::server::vault::personal::left(core, &account);
        }
    }
    let released = server.remote.change(|stored| {
        let asked = stored.pending_leave.is_some();
        stored.enabled = false;
        if stored.owner.take().is_some() {
            stored.removed = Some(Removal {
                reason,
                at: epoch_ms(),
            });
            eprintln!(
                "sikemux core: signed out of {} account: {}",
                server.server_id,
                match reason {
                    Some(RevokeReason::AccountDeleted) => "it was deleted",
                    Some(RevokeReason::SignedOut) => "this host signed out elsewhere",
                    _ => "this host was removed from it",
                }
            );
        }
        stored.pending_leave = None;
        Ok(asked)
    });
    let released = released.and_then(|asked| {
        if asked {
            Ok(())
        } else {
            server.remote.bind(None)
        }
    });
    unlink_all_on(core, server);
    if let Err(error) = released {
        eprintln!("sikemux core: could not save leaving the account: {error}");
    }
    if let Some(endpoint) = halt_on(core, server) {
        sikemux_base::runtime::spawn_task(async move { endpoint.close().await });
    }
    server.remote.left.notify_waiters();
}

/// Takes a device or linked host off this host only, as the person chose.
pub fn revoke(core: &Core, id: &str) -> CoreResult<RemoteStatus> {
    let Some(server) = core
        .servers()
        .for_device(id)
        .or_else(|| core.servers().for_link(id))
        .or_else(|| {
            core.servers().all().into_iter().find(|server| {
                server
                    .remote
                    .admissions()
                    .iter()
                    .any(|admission| admission.key == id)
            })
        })
    else {
        return Err("no paired device or linked host has that id".into());
    };
    revoke_on(core, &server, id)
}

/// Takes a device or linked host off `server` only, as the person chose.
pub fn revoke_on(
    core: &Core,
    server: &crate::server::registry::ServerContext,
    id: &str,
) -> CoreResult<RemoteStatus> {
    take_off_on(core, server, id, true)
}

/// Forgets a device that left this host by itself, as on signing out.
pub fn forget_leaving(core: &Core, id: &str) -> CoreResult<RemoteStatus> {
    let Some(server) = core.servers().for_device(id) else {
        return Ok(core.servers().personal_default().remote.status());
    };
    forget_leaving_on(core, &server, id)
}

/// Forgets a device that left `server` by itself, as on signing out.
pub fn forget_leaving_on(
    core: &Core,
    server: &crate::server::registry::ServerContext,
    id: &str,
) -> CoreResult<RemoteStatus> {
    take_off_on(core, server, id, false)
}

fn take_off_on(
    core: &Core,
    server: &crate::server::registry::ServerContext,
    id: &str,
    by_the_person: bool,
) -> CoreResult<RemoteStatus> {
    let linked = server.remote.change(|stored| {
        let linked = stored.links.iter().any(|link| link.id == id);
        let device = stored.forget(id);
        if by_the_person {
            stored.note_gone(id, epoch_ms());
            if let Some(device) = device {
                stored.removed_here.insert(device.id, device.access);
            } else if linked {
                stored
                    .removed_here
                    .insert(id.to_owned(), DeviceAccess::Full);
            } else if stored
                .admissions
                .iter()
                .any(|admission| admission.key == id)
            {
                // One that already left waits for the person too, should it come back.
                stored
                    .removed_here
                    .entry(id.to_owned())
                    .or_insert(DeviceAccess::Full);
            }
        }
        Ok(linked)
    })?;
    if linked && !host_linked_on_other_server(core, &server.server_id, id) {
        (core.remote_above().hosts_unlink)(core, id);
    }
    core.close_device_clients_on(server.server_id.as_str(), Some(id));
    Ok(announce_on(core, server))
}

pub fn account_link(inner: &Inner) -> Option<AccountLink> {
    if inner.stored.owner.is_some() {
        let (link, since) = inner.link?;
        let state = match link {
            Link::Connecting => AccountLinkState::Connecting,
            Link::Live => AccountLinkState::Live,
            Link::Offline => AccountLinkState::Offline,
        };
        return Some(AccountLink {
            state,
            reason: None,
            since,
        });
    }
    inner.stored.removed.map(|removal| AccountLink {
        state: AccountLinkState::Removed,
        reason: removal.reason,
        since: removal.at,
    })
}

impl Remote {
    pub fn bind(&self, account: Option<String>) -> CoreResult<()> {
        let mut inner = self.inner.locked();
        inner.bound = account;
        self.save(&mut inner)
    }

    pub fn outbox(&self) -> Arc<live::Outbox> {
        self.inner.locked().outbox.clone()
    }
}
