//! The TCP ports the core's terminals, tasks and agents listen on, or anything
//! they started. Nothing tells a program when another starts listening, so
//! the core looks again when a session starts or ends, and every few seconds
//! while something runs and a client that asked is still connected. Clients
//! hear a `ports` change when what it found differs.

pub mod blocks;
pub mod checkout;
#[cfg(target_os = "macos")]
mod darwin;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod windows;

use crate::server::changed::ChangedCore;
use crate::server::changed::What;
use crate::server::chat_state::ChatParts;
use crate::server::repo_state::RepoParts;
use crate::server::serving::ServeCore;
use crate::server::workspace_state::WorkspaceParts;
pub use sikemux_calls::ports::{ListeningPort, PortOwner, PortsParams, ProjectPort};
use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;

use crate::server::changed::Topic;
use crate::tasks::config::{self, ConfigLoad, Stated};
use sikemux_wire::protocol::SessionId;

use super::connection::{blocking, ClientId};
use super::wake::Wake;
use super::{Core, CoreResult};

#[cfg(target_os = "macos")]
use darwin as system;
#[cfg(target_os = "linux")]
use linux as system;
#[cfg(windows)]
use windows as system;

const MAX_ANCESTRY: usize = 64;
const LOOK_AGAIN_MS: u64 = 5_000;
/// A server binds its port a moment after its process starts.
const SETTLE_MS: u64 = 1_500;
const LOCAL_HOSTS: [&str; 5] = ["localhost", "127.0.0.1", "0.0.0.0", "[::1]", "[::]"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Listener {
    pub pid: u32,
    pub port: u16,
    pub address: IpAddr,
}

#[derive(Default)]
struct State {
    found: Vec<ListeningPort>,
    /// The clients that asked.
    watchers: HashSet<ClientId>,
}

pub struct Ports {
    state: Mutex<State>,
    pub wake: Wake,
    pub blocks: blocks::Blocks,
}

impl Ports {
    pub fn new(data_dir: Option<&Path>) -> Self {
        Self {
            state: Mutex::default(),
            wake: Wake::default(),
            blocks: blocks::Blocks::new(data_dir),
        }
    }

    /// A session started or ended: look now, and again once a server it
    /// started has had time to bind.
    pub fn changed(&self) {
        if !self.state.locked().watchers.is_empty() {
            self.wake.now();
            self.wake.at(epoch_ms() + SETTLE_MS);
        }
    }
}

/// Whether a client that asked is still connected.
fn watched(core: &Core) -> bool {
    !core.ports().state.locked().watchers.is_empty()
}

fn address_rank(address: &IpAddr) -> u8 {
    match address {
        IpAddr::V4(ip) if ip.is_unspecified() => 0,
        IpAddr::V6(ip) if ip.is_unspecified() => 1,
        IpAddr::V4(ip) if ip.is_loopback() => 2,
        IpAddr::V6(ip) if ip.is_loopback() => 3,
        _ => 4,
    }
}

#[derive(Clone)]
enum Found {
    Session(SessionId),
    Agent(String),
}

fn find_owner(
    pid: u32,
    core_pid: u32,
    parents: &HashMap<u32, u32>,
    sessions: &HashMap<u32, SessionId>,
    agent_of_root: &mut impl FnMut(u32) -> Option<String>,
) -> Option<Found> {
    let mut current = pid;
    for _ in 0..MAX_ANCESTRY {
        if let Some(&session) = sessions.get(&current) {
            return Some(Found::Session(session));
        }
        let parent = *parents.get(&current)?;
        if parent == core_pid {
            return agent_of_root(current).map(Found::Agent);
        }
        current = parent;
    }
    None
}

/// One listener per port, owned by the session or agent its process runs
/// under. Servers that bind both stacks, or fork workers sharing a socket,
/// show up as several listeners for the same port.
fn attribute(
    listeners: Vec<Listener>,
    core_pid: u32,
    parents: &HashMap<u32, u32>,
    sessions: &HashMap<u32, SessionId>,
    mut agent_of_root: impl FnMut(u32) -> Option<String>,
) -> Vec<(Listener, Found)> {
    let mut owners: HashMap<u32, Option<Found>> = HashMap::new();
    let mut roots: HashMap<u32, Option<String>> = HashMap::new();
    let mut best: HashMap<u16, (Listener, Found)> = HashMap::new();
    for listener in listeners {
        let owner = owners
            .entry(listener.pid)
            .or_insert_with(|| {
                find_owner(listener.pid, core_pid, parents, sessions, &mut |root| {
                    roots
                        .entry(root)
                        .or_insert_with(|| agent_of_root(root))
                        .clone()
                })
            })
            .clone();
        let Some(owner) = owner else { continue };
        let replace = best.get(&listener.port).is_none_or(|(kept, _)| {
            (address_rank(&listener.address), listener.pid)
                < (address_rank(&kept.address), kept.pid)
        });
        if replace {
            best.insert(listener.port, (listener, owner));
        }
    }
    let mut found: Vec<_> = best.into_values().collect();
    sikemux_base::sort::by_key(&mut found, |(listener, _)| listener.port);
    found
}

fn agent_label(core: &Core, agent_id: &str) -> String {
    core.workspaces()
        .title(agent_id)
        .or_else(|| core.names().name(agent_id))
        .unwrap_or_else(|| "agent".into())
}

fn describe(
    core: &Core,
    found: Found,
    owners: &HashMap<SessionId, super::prepare::Owner>,
) -> Option<(Option<String>, PortOwner)> {
    let agent = |agent_id: String, session_id| {
        let project = core.names().get(&agent_id).map(|name| name.project);
        let label = agent_label(core, &agent_id);
        (
            project,
            PortOwner::Agent {
                agent_id,
                label,
                session_id,
            },
        )
    };
    match found {
        Found::Agent(agent_id) => Some(agent(agent_id, None)),
        Found::Session(session_id) => {
            let owner = owners.get(&session_id)?;
            if let (Some(execution_id), Some(task)) = (&owner.task_execution_id, &owner.task) {
                return Some((
                    owner.project.clone(),
                    PortOwner::Task {
                        session_id,
                        execution_id: execution_id.clone(),
                        task_id: task.task_id.clone(),
                        label: task.label.clone(),
                        agent_id: task.agent_id.clone(),
                    },
                ));
            }
            if let Some(agent_id) = &owner.agent_id {
                return Some(agent(agent_id.clone(), Some(session_id)));
            }
            Some((
                owner.project.clone(),
                PortOwner::Terminal {
                    session_id,
                    pane_id: owner.pane_id.clone(),
                },
            ))
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "linux", windows))]
pub fn listening_now(core: &Core) -> Vec<ListeningPort> {
    let core_pid = std::process::id();
    let mut owners = HashMap::new();
    let mut pids = HashMap::new();
    for session in core.all_sessions() {
        if !session.is_running() {
            continue;
        }
        if let Some(pid) = session.pid() {
            pids.insert(pid, session.id);
        }
        owners.insert(session.id, session.owner().clone());
    }
    let parents = sikemux_process::procs::descendants(core_pid);
    let all: Vec<u32> = parents.keys().copied().collect();
    let listeners = system::listeners(&all);
    // Chat agents run outside a PTY, so their root process carries its agent id
    // in the environment it was launched with.
    attribute(listeners, core_pid, &parents, &pids, |root| {
        sikemux_process::procs::environment_value(root, sikemux_process::vars::AGENT_ID)
    })
    .into_iter()
    .filter_map(|(listener, found)| {
        let (project, owner) = describe(core, found, &owners)?;
        Some(ListeningPort {
            port: listener.port,
            address: listener.address.to_string(),
            pid: listener.pid,
            process: sikemux_process::procs::name(listener.pid).unwrap_or_default(),
            project,
            owner,
        })
    })
    .collect()
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
pub fn listening_now(_core: &Core) -> Vec<ListeningPort> {
    Vec::new()
}

/// TCP ports bound directly by this Sikemux core process (tool endpoint, proxies, remote
/// listener, etc.) so OS sandbox containment never exposes core-owned sockets.
/// Returns `None` when OS socket enumeration fails so callers fail closed.
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
pub fn own_ports() -> Option<HashSet<u16>> {
    Some(
        system::try_listeners_of(std::process::id())?
            .into_iter()
            .map(|listener| listener.port)
            .collect(),
    )
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
pub fn own_ports() -> Option<HashSet<u16>> {
    None
}

/// Looks again and tells clients when what listens changed.
fn look(core: &Core) -> Vec<ListeningPort> {
    let found = listening_now(core);
    let mut state = core.ports().state.locked();
    if state.found != found {
        state.found = found.clone();
        drop(state);
        core.changed(What::Read(Topic::Ports));
    }
    found
}

/// Where a server `agent_id` started listens, by itself or in a task it ran.
pub fn agent_url(core: &Core, agent_id: &str) -> Option<String> {
    look(core)
        .into_iter()
        .find(|listening| listening.owner.started_by(agent_id))
        .map(|listening| format!("http://localhost:{}", listening.port))
}

fn anything_runs(core: &Core) -> bool {
    (core.repo_above().running_sessions)(core) > 0 || core.chats().count() > 0
}

/// The work [`Ports::wake`] runs: a look while a client watches, and the
/// next one a few seconds later while anything runs.
pub fn settle(core: &Arc<Core>) {
    if !watched(core) {
        return;
    }
    let looking = core.clone();
    sikemux_base::runtime::spawn_blocking(move || {
        look(&looking);
        if anything_runs(&looking) {
            looking.ports().wake.at(epoch_ms() + LOOK_AGAIN_MS);
        }
    });
}

pub fn preview_port(url: &str) -> Option<u16> {
    let parsed = url::Url::parse(url).ok()?;
    let host = parsed.host_str()?;
    if !LOCAL_HOSTS.contains(&host) {
        return None;
    }
    parsed.port_or_known_default()
}

fn belongs_to_project(core: &Core, port: &ListeningPort, project: &str) -> bool {
    if port.project.as_deref() == Some(project) {
        return true;
    }
    let owner_agent = match &port.owner {
        PortOwner::Agent { agent_id, .. } => Some(agent_id.as_str()),
        PortOwner::Task { agent_id, .. } => agent_id.as_deref(),
        PortOwner::Terminal { .. } => None,
    };
    owner_agent.is_some_and(|agent_id| {
        core.names().leads_of(agent_id).iter().any(|lead| {
            core.names()
                .get(lead)
                .is_some_and(|named| named.project == project)
        })
    })
}

/// The address the project's `sikemux.json` opens as its preview.
fn preview_url(core: &Core, project: &Path) -> Option<String> {
    let ConfigLoad::Valid { config, .. } = config::load(project) else {
        return None;
    };
    let url = config
        .preview
        .as_ref()
        .and_then(Stated::given)?
        .url
        .clone()?;
    Some(checkout::filled(core, project, &url))
}

fn project_port(core: &Core, listening: ListeningPort, preview: Option<&str>) -> ProjectPort {
    let preview = preview.filter(|url| preview_port(url) == Some(listening.port));
    ProjectPort {
        checkout: core.ports().blocks.holding(listening.port),
        url: preview.map_or_else(
            || format!("http://localhost:{}/", listening.port),
            str::to_owned,
        ),
        preview: preview.is_some(),
        listening,
    }
}

pub fn for_project(core: &Core, found: Vec<ListeningPort>, project: &Path) -> Vec<ProjectPort> {
    let project_text = project.to_string_lossy();
    let preview = preview_url(core, project);
    let mut ports: Vec<ProjectPort> = found
        .into_iter()
        .filter(|port| belongs_to_project(core, port, &project_text))
        .map(|listening| project_port(core, listening, preview.as_deref()))
        .collect();
    sikemux_base::sort::by_key(&mut ports, |port| (!port.preview, port.listening.port));
    ports
}

/// Every port found, each with the preview of the project it runs for.
fn for_every_project(core: &Core, found: Vec<ListeningPort>) -> Vec<ProjectPort> {
    let mut previews: HashMap<String, Option<String>> = HashMap::new();
    found
        .into_iter()
        .map(|listening| {
            let preview = listening.project.clone().and_then(|project| {
                (previews.entry(project))
                    .or_insert_with_key(|project| preview_url(core, Path::new(project)))
                    .clone()
            });
            project_port(core, listening, preview.as_deref())
        })
        .collect()
}

/// What the project's terminals, tasks and agents listen on, or everything
/// the core's sessions do, looked up now. The core keeps looking for as long
/// as the client that asked stays connected.
pub async fn project_ports(
    core: &Arc<Core>,
    client: ClientId,
    project: Option<String>,
) -> CoreResult<Vec<ProjectPort>> {
    let first = core.ports().state.locked().watchers.insert(client);
    if first {
        core.ports().wake.at(epoch_ms() + LOOK_AGAIN_MS);
    }
    let core = core.clone();
    blocking(move || {
        let found = look(&core);
        Ok(match project {
            Some(project) => for_project(&core, found, Path::new(&project)),
            None => for_every_project(&core, found),
        })
    })
    .await
}

/// Whether something on this computer, not only what the core started,
/// already listens on `port`. Connecting reaches servers on loopback or on
/// every address, and unlike listening it never raises the macOS firewall
/// prompt.
pub fn in_use(port: u16) -> bool {
    let loopback = [
        IpAddr::from([127, 0, 0, 1]),
        IpAddr::from(std::net::Ipv6Addr::LOCALHOST),
    ];
    loopback.into_iter().any(|ip| {
        std::net::TcpStream::connect_timeout(
            &std::net::SocketAddr::new(ip, port),
            Duration::from_millis(200),
        )
        .is_ok()
    })
}

impl crate::server::part::Part for Ports {
    fn start(&self, core: &Arc<Core>) -> Vec<tokio::task::JoinHandle<()>> {
        vec![crate::server::part::on_wake(
            core,
            |core| &core.ports().wake,
            settle,
        )]
    }

    fn client_gone(&self, _core: &Arc<Core>, client: ClientId) {
        self.state.locked().watchers.remove(&client);
    }
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, Ipv6Addr};

    use super::*;

    fn listener(pid: u32, port: u16, address: IpAddr) -> Listener {
        Listener { pid, port, address }
    }

    const CORE: u32 = 1;
    const ANY4: IpAddr = IpAddr::V4(Ipv4Addr::UNSPECIFIED);
    const ANY6: IpAddr = IpAddr::V6(Ipv6Addr::UNSPECIFIED);
    const LOOP4: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);

    fn owners(found: &[(Listener, Found)]) -> Vec<(u16, String)> {
        found
            .iter()
            .map(|(listener, owner)| {
                let owner = match owner {
                    Found::Session(id) => format!("session {id}"),
                    Found::Agent(agent) => format!("agent {agent}"),
                };
                (listener.port, owner)
            })
            .collect()
    }

    #[test]
    fn a_server_under_a_shell_belongs_to_that_terminal() {
        let parents = HashMap::from([(10, CORE), (11, 10), (12, 11)]);
        let found = attribute(
            vec![listener(12, 5173, LOOP4)],
            CORE,
            &parents,
            &HashMap::from([(10, 7)]),
            |_| panic!("terminal roots never read an environment"),
        );
        assert_eq!(owners(&found), vec![(5173, "session 7".into())]);
    }

    #[test]
    fn a_server_under_a_chat_agent_is_named_by_its_root_environment() {
        let parents = HashMap::from([(20, CORE), (21, 20), (22, 21), (30, CORE), (31, 30)]);
        let mut reads = Vec::new();
        let found = attribute(
            vec![
                listener(22, 3000, ANY4),
                listener(21, 3001, ANY4),
                listener(31, 9000, ANY4),
            ],
            CORE,
            &parents,
            &HashMap::new(),
            |root| {
                reads.push(root);
                (root == 20).then(|| "agent-1".to_owned())
            },
        );
        assert_eq!(
            owners(&found),
            vec![
                (3000, "agent agent-1".into()),
                (3001, "agent agent-1".into())
            ]
        );
        reads.sort_unstable();
        assert_eq!(reads, vec![20, 30]);
    }

    #[test]
    fn processes_outside_any_terminal_or_agent_are_ignored() {
        let parents = HashMap::from([(40, 999)]);
        let found = attribute(
            vec![listener(40, 8080, ANY4), listener(50, 8081, ANY4)],
            CORE,
            &parents,
            &HashMap::new(),
            |_| None,
        );
        assert!(found.is_empty());
    }

    #[test]
    fn one_port_bound_twice_is_one_row_with_the_widest_address() {
        let parents = HashMap::from([(10, CORE), (11, 10), (12, 11)]);
        let found = attribute(
            vec![
                listener(12, 4000, LOOP4),
                listener(12, 4000, ANY6),
                listener(11, 4000, ANY4),
                listener(12, 80, ANY4),
            ],
            CORE,
            &parents,
            &HashMap::from([(10, 3)]),
            |_| None,
        );
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].0.port, 80);
        assert_eq!(found[1].0, listener(11, 4000, ANY4));
    }

    #[test]
    fn a_parent_loop_does_not_hang() {
        let parents = HashMap::from([(5, 6), (6, 5)]);
        let found = attribute(
            vec![listener(5, 1234, ANY4)],
            CORE,
            &parents,
            &HashMap::new(),
            |_| None,
        );
        assert!(found.is_empty());
    }

    #[cfg(any(target_os = "macos", target_os = "linux", windows))]
    #[test]
    fn own_ports_reports_sockets_bound_by_current_process() {
        let socket = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = socket.local_addr().expect("local_addr").port();
        let ports = own_ports().expect("own_ports should succeed for current process");
        assert!(ports.contains(&port), "{ports:?} should contain {port}");
    }
}
