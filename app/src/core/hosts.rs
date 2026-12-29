use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use serde_json::Value;
use sikemux_client::accounts::network;
use sikemux_client::client::CoreClient;
use sikemux_client::remote::SecretKey;
use sikemux_linked::{Happened, Linked};
use sikemux_process::sync::Locked;
use sikemux_view::device::DeviceView;
use tokio::sync::mpsc;

use super::target::CallError;
use super::types::{Seat, Update, Watch};
use crate::hosts::Place;

const DEVICE_KEY: &str = "sikemux-device";

pub const NAME: &str = if cfg!(debug_assertions) {
    "Sikemux Dev"
} else {
    "Sikemux"
};

pub(super) type Reached = (Arc<Linked>, mpsc::UnboundedReceiver<Happened>);
pub(super) type WatchGenerations = Arc<Mutex<HashMap<(Option<String>, Seat), u64>>>;
pub(super) type FailedWatches = Arc<Mutex<HashSet<Seat>>>;

pub(super) fn read_device_view(view: &str) -> Option<Box<DeviceView>> {
    // Route through Value so DeviceView reuses the existing from_value deserializer
    // instead of duplicating a full StrRead deserializer tree for every view type.
    serde_json::from_str::<Value>(view)
        .and_then(serde_json::from_value::<Box<DeviceView>>)
        .map_err(|error| eprintln!("sikemux: the core's device view is unreadable: {error}"))
        .ok()
}

fn device_key() -> Result<SecretKey, String> {
    let account = if cfg!(debug_assertions) {
        "dev"
    } else {
        "default"
    };
    let unavailable = |error: sikemux_keychain::KeychainError| error.to_string();
    let saved = sikemux_keychain::read(DEVICE_KEY, account).map_err(unavailable)?;
    if let Some(key) = saved.as_deref().and_then(sikemux_linked::key_from_text) {
        return Ok(key);
    }
    let key = sikemux_linked::new_key();
    sikemux_keychain::write(DEVICE_KEY, account, &sikemux_linked::key_text(&key))
        .map_err(unavailable)?;
    Ok(key)
}

async fn device_key_from_core(client: &CoreClient) -> Result<SecretKey, String> {
    let offered = sikemux_linked::key_text(&sikemux_linked::new_key());
    let kept = client
        .call("appDeviceKey", serde_json::json!({ "offered": offered }))
        .await
        .map_err(|error| error.to_string())?;
    kept.as_str()
        .and_then(sikemux_linked::key_from_text)
        .ok_or_else(|| "the core kept no key for this app".to_owned())
}

async fn reach_hosts(
    client: &CoreClient,
    updates: &mpsc::UnboundedSender<Update>,
) -> Option<Reached> {
    let owned = client
        .remote_status()
        .await
        .is_ok_and(|status| status.owner.is_some());
    if !owned {
        return None;
    }
    let unavailable = |reason: String| {
        let _ = updates.send(Update::HostsUnavailable(reason));
    };
    let key = if sikemux_keychain::ready().is_ok() {
        sikemux_base::runtime::spawn_blocking(device_key)
            .await
            .unwrap_or_else(|error| Err(error.to_string()))
    } else {
        device_key_from_core(client).await
    };
    let key = match key {
        Ok(key) => key,
        Err(reason) => {
            unavailable(reason);
            return None;
        }
    };
    let relays = network::fetch(&sikemux_accounts::api_base())
        .await
        .and_then(|network| network::usable_relays(&network))
        .unwrap_or_default();
    match Linked::bind(key, relays, NAME, std::env::consts::OS).await {
        Ok(linked) => {
            let _ = updates.send(Update::OnNetwork(linked.0.id()));
            Some(linked)
        }
        Err(error) => {
            unavailable(error.to_string());
            None
        }
    }
}

pub(super) fn reach_hosts_later(
    client: &Arc<CoreClient>,
    updates: &mpsc::UnboundedSender<Update>,
    reaching: &mut bool,
    reached: &mpsc::UnboundedSender<Option<Reached>>,
) {
    if std::mem::replace(reaching, true) {
        return;
    }
    let (client, updates, reached) = (client.clone(), updates.clone(), reached.clone());
    sikemux_base::runtime::spawn_task(async move {
        let _ = reached.send(reach_hosts(&client, &updates).await);
    });
}

pub(super) fn follow_links(linked: &Option<Arc<Linked>>, client: &Arc<CoreClient>) {
    let Some(linked) = linked.clone() else {
        return;
    };
    let client = client.clone();
    sikemux_base::runtime::spawn_task(async move {
        if let Err(error) = linked.follow(client).await {
            eprintln!("sikemux: the account's other hosts could not be followed: {error}");
        }
    });
}

#[derive(Default)]
pub(super) struct Watches {
    pub(super) here: HashMap<Seat, Watch>,
    pub(super) hosts: HashMap<String, HashMap<Seat, Watch>>,
    pub(super) generations: WatchGenerations,
}

impl Watches {
    pub(super) fn set(&mut self, host: Option<&str>, seat: Seat, mut watch: Watch) -> &Watch {
        watch.generation = self.next_generation(host, seat);
        match host {
            Some(host) => self.hosts.entry(host.to_owned()).or_default(),
            None => &mut self.here,
        }
        .entry(seat)
        .insert_entry(watch)
        .into_mut()
    }

    pub(super) fn close_window(&mut self, window: u64) {
        let kept = |seat: &Seat| seat.window != Some(window);
        self.here.retain(|seat, _| kept(seat));
        for table in self.hosts.values_mut() {
            table.retain(|seat, _| kept(seat));
        }
        self.generations.locked().retain(|(_, seat), _| kept(seat));
    }

    pub(super) fn remove(&mut self, host: Option<&str>, seat: Seat) {
        self.next_generation(host, seat);
        match host {
            Some(host) => {
                if let Some(table) = self.hosts.get_mut(host) {
                    table.remove(&seat);
                }
            }
            None => {
                self.here.remove(&seat);
            }
        }
    }

    fn next_generation(&self, host: Option<&str>, seat: Seat) -> u64 {
        let mut current = self.generations.locked();
        let key = (host.map(str::to_owned), seat);
        let next = current.get(&key).map_or(0, |generation| generation + 1);
        current.insert(key, next);
        next
    }
}

pub(super) async fn call_linked(
    linked: &Option<Arc<Linked>>,
    host: &str,
    method: &str,
    params: Value,
) -> Result<Value, CallError> {
    let linked = linked
        .as_ref()
        .ok_or("this app does not reach other hosts")?;
    Ok(linked.client(host).await?.call(method, params).await?)
}

pub(super) fn read_on(
    linked: &Option<Arc<Linked>>,
    host: &str,
    key: Seat,
    watch: &Watch,
    current: &WatchGenerations,
    updates: &mpsc::UnboundedSender<Update>,
) {
    let (linked, host, watch, current, updates) = (
        linked.clone(),
        host.to_owned(),
        watch.clone(),
        current.clone(),
        updates.clone(),
    );
    sikemux_base::runtime::spawn_task(async move {
        let answer = call_linked(&linked, &host, key.read.method(), watch.params).await;
        send_read(
            Some(host),
            key,
            watch.generation,
            answer.map_err(String::from),
            &current,
            &updates,
        );
    });
}

pub(super) async fn heard_from(
    heard: &mut Option<mpsc::UnboundedReceiver<Happened>>,
) -> Option<Happened> {
    match heard {
        Some(heard) => heard.recv().await,
        None => std::future::pending().await,
    }
}

pub(super) fn read(
    client: &Arc<CoreClient>,
    key: Seat,
    watch: &Watch,
    (current, failed): (&WatchGenerations, &FailedWatches),
    updates: &mpsc::UnboundedSender<Update>,
) {
    let (client, updates, watch, current, failed) = (
        client.clone(),
        updates.clone(),
        watch.clone(),
        current.clone(),
        failed.clone(),
    );
    sikemux_base::runtime::spawn_task(async move {
        let answer = client.call(key.read.method(), watch.params).await;
        let answer = answer.map_err(|error| error.to_string());
        let mut failed = failed.locked();
        match answer.is_ok() {
            true => failed.remove(&key),
            false => failed.insert(key),
        };
        drop(failed);
        send_read(None, key, watch.generation, answer, &current, &updates);
    });
}

fn send_read(
    host: Option<String>,
    key: Seat,
    generation: u64,
    answer: Result<Value, String>,
    current: &WatchGenerations,
    updates: &mpsc::UnboundedSender<Update>,
) {
    let watched = (host, key);
    if current.locked().get(&watched) != Some(&generation) {
        return;
    }
    let (host, key) = watched;
    let place = host.map_or(Place::This, Place::Account);
    #[cfg(feature = "drive")]
    crate::drive::trace(format_args!("link read {:?}", key.read));
    let _ = updates.send(key.hand(match answer {
        Ok(value) => Update::Read(place, key.read, value),
        Err(error) => Update::Refused(place, key.read, error),
    }));
}
