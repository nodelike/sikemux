//! The one way to say the core's state changed. What changed decides who hears: clients that
//! read it through a `Call`, the device view, the agents' wakes and the notifier. A burst of
//! changes to one topic and project goes out as one notice.

use crate::server::serving::ServeCore;
use crate::server::serving::ServeParts;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use sikemux_process::sync::Locked;
use tokio::sync::Notify;

pub use sikemux_view::changed::Topic;

use sikemux_wire::protocol::{encode_control, Event, ServerMessage};

use super::Core;

const GATHER: Duration = Duration::from_millis(50);
/// Past this many paths a notice says anything may have changed.
const MAX_PATHS: usize = 512;

/// Coalesced paths for one `(topic, project)` within the gather window.
enum PendingPaths {
    /// A broad notice with no specific paths (subsumes narrow paths for non-Pages topics).
    Broad,
    /// Specific changed paths or ids collected so far.
    Paths(BTreeSet<String>),
    /// More than `MAX_PATHS` items arrived in one window; falls back to broad notice.
    Overflow,
}

/// Paths by topic and project.
type Pending = BTreeMap<(Topic, Option<String>), PendingPaths>;

pub enum What<'a> {
    /// Something only a device's view of this host shows. The view goes out again shortly,
    /// with any changes that follow it.
    View,
    /// Something the person did changed the view, such as the tab in front, so it goes out at
    /// once: a window shows its tabs as the view says.
    ViewNow,
    /// Something the messages waiting for agents, their questions and the board depend on: an
    /// agent came to rest, started, went away, or the window opened or closed.
    Agents,
    /// What clients read through a `Call` under this topic.
    Read(Topic),
    /// What clients read under this topic, for one project or all of them; `paths` names what
    /// moved inside it, and none means anything may have.
    ReadIn(Topic, Option<&'a str>, Option<Vec<String>>),
    /// Something clients are told of as it happens.
    Event(&'a Event),
    /// A chat's state, for the apps. Its permission requests already notify, so it stays out
    /// of the notices.
    ChatState(&'a Event),
}

/// Saying that the core's state changed.
pub trait ChangedCore {
    fn changed(&self, what: What<'_>);

    /// The view is built afresh, and with it what the inbox is made from may have moved.
    fn view_moved(&self);

    fn read_changed(&self, topic: Topic, project: Option<&str>, paths: Option<Vec<String>>);

    fn tell(&self, event: &Event);
}

impl ChangedCore for Core {
    fn changed(&self, what: What<'_>) {
        match what {
            What::View => self.view_moved(),
            What::ViewNow => {
                (self.above().view_due)(self);
                self.view_moved();
            }
            What::Agents => {
                (self.above().agents_moved)(self);
                self.view_moved();
            }
            What::Read(topic) => self.read_changed(topic, None, None),
            What::ReadIn(topic, project, paths) => self.read_changed(topic, project, paths),
            What::Event(event) => {
                (self.above().told)(self, event);
                self.tell(event);
            }
            What::ChatState(event) => self.tell(event),
        }
    }

    fn view_moved(&self) {
        (self.above().view_moved)(self);
    }

    fn read_changed(&self, topic: Topic, project: Option<&str>, paths: Option<Vec<String>>) {
        if shown_on_devices(topic) {
            self.view_moved();
        }
        self.changes().changed(topic, project, paths);
    }

    fn tell(&self, event: &Event) {
        let Ok(frame) = encode_control(&ServerMessage::Event {
            event: event.clone(),
        }) else {
            return;
        };
        let frame: Arc<[u8]> = frame.into();
        let devices_hear = devices_hear(event);
        for client in self.clients() {
            if devices_hear || client.peer.is_local() {
                client.send(frame.clone());
            }
        }
        if view_shows(event) {
            self.view_moved();
        }
    }
}

/// The topics whose reads a device's view also holds.
fn shown_on_devices(topic: Topic) -> bool {
    matches!(topic, Topic::Account | Topic::Plugins | Topic::Preferences)
}

/// Paired devices hear only of terminals ending and changing, and that a read changed; the
/// rest reaches them in the device view. Stopping and handing over are for the programs on
/// this host.
fn devices_hear(event: &Event) -> bool {
    match event {
        Event::Exited { .. } | Event::ShellMetadata(_) => true,
        Event::Changed { topic, .. } => {
            !matches!(Topic::of_json(topic), Topic::Stopping | Topic::HandingOver)
        }
        _ => false,
    }
}

/// Whether the device view shows what `event` tells of. What it shows that no event tells of
/// reaches it through [`What::View`].
fn view_shows(event: &Event) -> bool {
    match event {
        Event::Exited { .. }
        | Event::SshLink { .. }
        | Event::AgentState(_)
        | Event::Attention { .. }
        | Event::AttentionCleared { .. }
        | Event::ChatBegun { .. }
        | Event::TerminalTitle { .. } => true,
        Event::ShellMetadata(_)
        | Event::Chat { .. }
        | Event::DeviceView { .. }
        | Event::Remote { .. }
        | Event::Network { .. }
        | Event::FocusAgent { .. }
        | Event::Notice { .. }
        | Event::AskNotice { .. }
        | Event::AccountDevice { .. }
        | Event::Changed { .. }
        | Event::Stream { .. } => false,
    }
}

#[derive(Default)]
pub struct Changes {
    pending: Mutex<Pending>,
    notify: Notify,
}

impl Changes {
    /// `topic` changed for `project`, or for every project when it is none.
    /// `paths` names what moved inside it; none means anything may have.
    fn changed(&self, topic: Topic, project: Option<&str>, paths: Option<Vec<String>>) {
        let mut pending = self.pending.locked();
        let key = (topic, project.map(str::to_owned));
        let next = if topic == Topic::Pages {
            // Clients always reload full page lists on `Topic::Pages`, while `paths` lists
            // overwritten page ids so open views reload; a concurrent broad `Topic::Pages`
            // notice (for example from share-link sync) must not wipe targeted page ids.
            match (pending.remove(&key), paths) {
                (Some(PendingPaths::Overflow), _) => PendingPaths::Overflow,
                (Some(PendingPaths::Paths(mut known)), Some(paths)) => {
                    known.extend(paths);
                    if known.len() > MAX_PATHS {
                        PendingPaths::Overflow
                    } else {
                        PendingPaths::Paths(known)
                    }
                }
                (Some(PendingPaths::Paths(known)), None) => PendingPaths::Paths(known),
                (None | Some(PendingPaths::Broad), Some(paths)) => {
                    let set: BTreeSet<String> = paths.into_iter().collect();
                    if set.len() > MAX_PATHS {
                        PendingPaths::Overflow
                    } else {
                        PendingPaths::Paths(set)
                    }
                }
                (None | Some(PendingPaths::Broad), None) => PendingPaths::Broad,
            }
        } else {
            match (pending.remove(&key), paths) {
                (Some(PendingPaths::Broad | PendingPaths::Overflow), _) | (_, None) => {
                    PendingPaths::Broad
                }
                (Some(PendingPaths::Paths(mut known)), Some(paths)) => {
                    known.extend(paths);
                    if known.len() > MAX_PATHS {
                        PendingPaths::Overflow
                    } else {
                        PendingPaths::Paths(known)
                    }
                }
                (None, Some(paths)) => {
                    let set: BTreeSet<String> = paths.into_iter().collect();
                    if set.len() > MAX_PATHS {
                        PendingPaths::Overflow
                    } else {
                        PendingPaths::Paths(set)
                    }
                }
            }
        };
        pending.insert(key, next);
        drop(pending);
        self.notify.notify_one();
    }

    fn take_events(&self) -> Vec<Event> {
        let pending = std::mem::take(&mut *self.pending.locked());
        pending
            .into_iter()
            .map(|((topic, project), paths)| Event::Changed {
                topic: topic.to_json(),
                project,
                paths: match paths {
                    PendingPaths::Paths(paths) => Some(paths.into_iter().collect()),
                    PendingPaths::Broad | PendingPaths::Overflow => None,
                },
            })
            .collect()
    }

    async fn next_batch(&self) -> Vec<Event> {
        self.notify.notified().await;
        tokio::time::sleep(GATHER).await;
        self.take_events()
    }
}

pub async fn serve(core: Arc<Core>) {
    loop {
        for event in core.changes().next_batch().await {
            core.changed(What::Event(&event));
        }
    }
}

impl super::part::Part for Changes {
    fn start(&self, core: &Arc<Core>) -> Vec<tokio::task::JoinHandle<()>> {
        vec![sikemux_base::runtime::spawn_task(serve(core.clone()))]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn pages_broad_notice_preserves_targeted_ids_within_gather_window() {
        let changes = Arc::new(Changes::default());
        let reader = changes.clone();
        let batch = tokio::spawn(async move { reader.next_batch().await });
        tokio::task::yield_now().await;

        changes.changed(Topic::Pages, None, Some(vec!["id1".to_owned()]));
        changes.changed(Topic::Pages, None, None);

        let events = batch.await.unwrap();
        assert_eq!(events.len(), 1);
        match &events[0] {
            Event::Changed {
                topic,
                project,
                paths,
            } => {
                assert_eq!(topic, &Topic::Pages.to_json());
                assert_eq!(project, &None);
                assert_eq!(paths, &Some(vec!["id1".to_owned()]));
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }

    #[test]
    fn pages_preserves_ids_in_either_order_and_respects_cap_while_other_topics_broaden() {
        let changes = Changes::default();
        changes.changed(Topic::Pages, None, None);
        changes.changed(Topic::Pages, None, Some(vec!["id2".to_owned()]));
        changes.changed(Topic::Pages, None, Some(vec!["id1".to_owned()]));
        changes.changed(Topic::Files, Some("/proj"), Some(vec!["a.rs".to_owned()]));
        changes.changed(Topic::Files, Some("/proj"), None);

        let events = changes.take_events();
        let pages = events
            .iter()
            .find(|event| matches!(event, Event::Changed { topic, .. } if topic == &Topic::Pages.to_json()))
            .expect("pages event");
        assert!(matches!(
            pages,
            Event::Changed {
                paths: Some(paths),
                ..
            } if paths == &vec!["id1".to_owned(), "id2".to_owned()]
        ));

        let files = events
            .iter()
            .find(|event| matches!(event, Event::Changed { topic, .. } if topic == &Topic::Files.to_json()))
            .expect("files event");
        assert!(matches!(files, Event::Changed { paths: None, .. }));

        let overflow: Vec<String> = (0..=MAX_PATHS).map(|n| format!("page-{n}")).collect();
        changes.changed(Topic::Pages, None, Some(overflow));
        changes.changed(Topic::Pages, None, Some(vec!["after-overflow".to_owned()]));
        let overflow_events = changes.take_events();
        assert!(matches!(
            overflow_events.as_slice(),
            [Event::Changed { paths: None, .. }]
        ));
    }
}
