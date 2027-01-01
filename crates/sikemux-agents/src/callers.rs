//! Which agent made a tool call, told from the process tree rather than from
//! anything the caller says. The core starts every agent, so it records the
//! process it started for each. A call comes from an agent when the process
//! holding the connection descends from that agent's process; one that has
//! left the tree, such as a daemon re-parented to launchd or init, is no agent.
//!
//! An agent's process is a child of this process until it is collected, and
//! an update runs the new core in this same process, so its pid cannot be
//! taken by another process while it is recorded. The start time recorded
//! beside it still guards the moment between collecting it and forgetting it.
//!
//! A `git commit` the core runs itself is no agent, but its hooks may ask once
//! for the commit's footer while it runs.
//!
//! A Sikemux started from an agent's shell, such as a build of it being worked
//! on, runs agents of its own, and their calls are not the outer agent's.

use std::collections::{HashMap, HashSet, VecDeque};
use std::net::SocketAddr;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use sikemux_corekit::cli::auth::same_secret;
use sikemux_process::procs;
use sikemux_process::sync::Locked;
use uuid::Uuid;

/// Processes that made calls lately, looked at first: an agent's tool server
/// makes every call it sends from the one process.
const RECENT_CALLERS: usize = 32;
/// Deeper than any agent's tree, short of a loop in a table read mid-change.
const MAX_DEPTH: usize = 64;
/// The names Sikemux's app and core run under.
const SIKEMUX_PROCESSES: [&str; 2] = [
    sikemux_process::names::APP_PROGRAM,
    sikemux_process::names::CORE_PROGRAM,
];

struct Root {
    started: u64,
    agent_id: String,
}

struct Grant {
    started: u64,
    commit: CommitGrant,
    until: Instant,
}

/// Whom a commit the core runs names: `agents`, whose lines were staged as it
/// began, else `fallback`.
pub struct CommitGrant {
    pub agents: Vec<String>,
    pub fallback: Option<String>,
}

#[derive(Default)]
struct Known {
    roots: HashMap<u32, Root>,
    recent: VecDeque<(u32, u64)>,
    commits: HashMap<u32, Grant>,
    /// Per-agent capability tokens handed exclusively to ACP `sikemux-tools` MCP
    /// servers so daemon-backed ACP agents (whose MCP child sits outside the
    /// agent's process tree) can prove which live agent they belong to.
    tools_tokens: HashMap<String, Vec<String>>,
}

static KNOWN: LazyLock<Mutex<Known>> = LazyLock::new(Mutex::default);

fn known() -> std::sync::MutexGuard<'static, Known> {
    KNOWN.locked()
}

/// Records `pid`, a child of this process not yet collected, as `agent_id`'s.
pub fn started(pid: u32, agent_id: &str) {
    if agent_id.is_empty() {
        return;
    }
    let Some(started) = procs::started(pid) else {
        return;
    };
    let mut known = known();
    known
        .roots
        .retain(|pid, root| procs::started(*pid) == Some(root.started) && !procs::is_zombie(*pid));
    known.roots.insert(
        pid,
        Root {
            started,
            agent_id: agent_id.to_owned(),
        },
    );
}

/// Lets the `git commit` at `pid`, a child of this process not yet collected,
/// ask for its footer once within `lasting`.
pub fn grant_commit(pid: u32, agents: Vec<String>, fallback: Option<&str>, lasting: Duration) {
    let Some(started) = procs::started(pid) else {
        return;
    };
    let mut known = known();
    let now = Instant::now();
    known.commits.retain(|_, grant| grant.until > now);
    known.commits.insert(
        pid,
        Grant {
            started,
            commit: CommitGrant {
                agents,
                fallback: fallback.map(str::to_owned),
            },
            until: now + lasting,
        },
    );
}

/// The commit at `pid` ended; whatever it did not ask for goes.
pub fn end_commit(pid: u32) {
    known().commits.remove(&pid);
}

/// The grant of the commit whose processes hold the loopback connection from
/// `peer` to this core's `port`, used up by this ask. Blocks while it reads
/// the process table.
pub fn take_commit_grant(peer: SocketAddr, port: u16) -> Option<CommitGrant> {
    if !peer.ip().is_loopback() {
        return None;
    }
    let live: Vec<(u32, u64)> = {
        let mut known = known();
        let now = Instant::now();
        known
            .commits
            .retain(|pid, grant| grant.until > now && procs::started(*pid) == Some(grant.started));
        known
            .commits
            .iter()
            .map(|(pid, grant)| (*pid, grant.started))
            .collect()
    };
    if live.is_empty() {
        return None;
    }
    let socket = platform::Socket::find(peer.port(), port)?;
    let (_, commit) = descendants(live)
        .into_iter()
        .find(|(pid, _)| socket.held_by(*pid))?;
    known().commits.remove(&commit).map(|grant| grant.commit)
}

/// The agents' root processes that still run, each with its start time and agent.
fn live_roots() -> HashMap<u32, (u64, String)> {
    let mut known = known();
    known
        .roots
        .retain(|pid, root| procs::started(*pid) == Some(root.started) && !procs::is_zombie(*pid));
    known
        .roots
        .iter()
        .map(|(pid, root)| (*pid, (root.started, root.agent_id.clone())))
        .collect()
}

/// Whether `pid`, started at `started`, is `agent_id`'s own program, as Sikemux started it.
pub fn is_root_of(pid: u32, started: u64, agent_id: &str) -> bool {
    known()
        .roots
        .get(&pid)
        .is_some_and(|root| root.started == started && root.agent_id == agent_id)
}

/// Every agent's root process that still runs, with its agent.
pub fn agent_roots() -> HashMap<u32, String> {
    live_roots()
        .into_iter()
        .map(|(pid, (_, agent_id))| (pid, agent_id))
        .collect()
}

/// Issues a fresh per-agent capability token for an ACP `sikemux-tools` MCP server.
pub fn issue_tools_token(agent_id: &str) -> Option<String> {
    if agent_id.is_empty() {
        return None;
    }
    let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    known()
        .tools_tokens
        .entry(agent_id.to_owned())
        .or_default()
        .push(token.clone());
    Some(token)
}

/// Re-registers an existing tools token across an in-place core upgrade handover.
pub fn register_tools_token(agent_id: &str, token: &str) {
    if agent_id.is_empty() || token.is_empty() {
        return;
    }
    let mut known = known();
    let tokens = known.tools_tokens.entry(agent_id.to_owned()).or_default();
    if !tokens.iter().any(|existing| same_secret(existing, token)) {
        tokens.push(token.to_owned());
    }
}

/// Revokes `token` for `agent_id`, leaving any other active tokens for `agent_id` intact.
pub fn revoke_tools_token(agent_id: &str, token: &str) {
    if agent_id.is_empty() || token.is_empty() {
        return;
    }
    let mut known = known();
    let empty = if let Some(tokens) = known.tools_tokens.get_mut(agent_id) {
        tokens.retain(|existing| !same_secret(existing, token));
        tokens.is_empty()
    } else {
        false
    };
    if empty {
        known.tools_tokens.remove(agent_id);
    }
}

/// Identifies a caller outside every agent's process tree by its per-session
/// tools capability token, only while that agent still has a live root process.
pub fn identify_tools_token(token: &str, claimed_agent_id: Option<&str>) -> Option<String> {
    if token.is_empty() {
        return None;
    }
    let matched = {
        let known = known();
        let mut found: Option<String> = None;
        for (agent_id, tokens) in &known.tools_tokens {
            for expected in tokens {
                if same_secret(expected, token) {
                    found = Some(agent_id.clone());
                }
            }
        }
        found
    }?;
    if claimed_agent_id != Some(matched.as_str()) {
        return None;
    }
    let roots = live_roots();
    roots
        .values()
        .any(|(_, agent_id)| agent_id == &matched)
        .then_some(matched)
}

/// The agent whose process holds the client end of the loopback connection
/// from `peer` to this core's `port`. Blocks while it reads the process table.
pub fn identify(peer: SocketAddr, port: u16) -> Option<String> {
    if !peer.ip().is_loopback() {
        return None;
    }
    let socket = platform::Socket::find(peer.port(), port)?;
    let roots = live_roots();
    if roots.is_empty() {
        return None;
    }
    let recent: Vec<(u32, u64)> = known().recent.iter().copied().collect();
    let holder = recent
        .into_iter()
        .find(|(pid, started)| procs::started(*pid) == Some(*started) && socket.held_by(*pid))
        .map(|(pid, _)| pid)
        .or_else(|| {
            descendants(roots.iter().map(|(pid, (started, _))| (*pid, *started)))
                .into_iter()
                .map(|(pid, _)| pid)
                .find(|pid| socket.held_by(*pid))
        })?;
    let agent = agent_above(holder, &roots);
    if agent.is_some() {
        remember(holder);
    }
    agent
}

/// Who may be handed a credential: an agent this core started, or this core itself through a
/// program it started, such as its own git.
pub enum Asker {
    Agent(String),
    Core,
}

/// Who holds the client end of the loopback connection from `peer` to this core's `port`,
/// when it is an agent this core started or a program the core started itself. A process that
/// left both trees, such as a job an agent left with launchd, is neither. Blocks while it reads
/// the process table.
pub fn asker(peer: SocketAddr, port: u16) -> Option<Asker> {
    if !peer.ip().is_loopback() {
        return None;
    }
    let socket = platform::Socket::find(peer.port(), port)?;
    let core = std::process::id();
    let holder = descendants([(core, procs::started(core)?)])
        .into_iter()
        .map(|(pid, _)| pid)
        .find(|pid| *pid != core && socket.held_by(*pid))?;
    let roots = live_roots();
    let mut pid = holder;
    for _ in 0..MAX_DEPTH {
        if pid == core {
            return Some(Asker::Core);
        }
        let (parent, started) = procs::parent(pid)?;
        if let Some((root_started, agent_id)) = roots.get(&pid) {
            return (*root_started == started).then(|| Asker::Agent(agent_id.clone()));
        }
        if pid != holder && is_sikemux(pid) {
            return None;
        }
        pid = parent;
    }
    None
}

/// The agent whose process tree `pid` belongs to, if any. Blocks while it
/// reads the process table.
pub fn agent_of(pid: u32) -> Option<String> {
    let roots = live_roots();
    agent_above(pid, &roots)
}

fn remember(pid: u32) {
    let Some(started) = procs::started(pid) else {
        return;
    };
    let mut known = known();
    known.recent.retain(|(recent, _)| *recent != pid);
    if known.recent.len() == RECENT_CALLERS {
        known.recent.pop_back();
    }
    known.recent.push_front((pid, started));
}

/// The nearest agent process at or above `pid`, short of a Sikemux between
/// them. `pid` itself may be one, as an agent's tool server is.
fn agent_above(mut pid: u32, roots: &HashMap<u32, (u64, String)>) -> Option<String> {
    let caller = pid;
    for _ in 0..MAX_DEPTH {
        let (parent, started) = procs::parent(pid)?;
        if let Some((root_started, agent_id)) = roots.get(&pid) {
            return (*root_started == started).then(|| agent_id.clone());
        }
        if pid != caller && is_sikemux(pid) {
            return None;
        }
        if parent <= 1 {
            return None;
        }
        pid = parent;
    }
    None
}

/// Whether `pid` runs a Sikemux app or core. The stand-ins Sikemux puts on an agent's `PATH`,
/// such as its `git` and `timeout`, run the core's program under their own name, and are not one.
fn is_sikemux(pid: u32) -> bool {
    let named = |name: &str| {
        let name = name
            .strip_suffix(std::env::consts::EXE_SUFFIX)
            .unwrap_or(name);
        SIKEMUX_PROCESSES.contains(&name)
    };
    procs::name(pid).is_some_and(|name| named(&name))
        && procs::command_line(pid)
            .and_then(|line| line.into_iter().next())
            .is_none_or(|program| {
                std::path::Path::new(&program)
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(named)
            })
}

/// Every process at or below each of `roots`, given with its start time,
/// nearest first, each with the root it is under.
fn descendants(roots: impl IntoIterator<Item = (u32, u64)>) -> Vec<(u32, u32)> {
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    let mut started = HashMap::new();
    for (pid, parent, start) in procs::processes() {
        children.entry(parent).or_default().push(pid);
        started.insert(pid, start);
    }
    let mut queue: VecDeque<(u32, u32)> = roots
        .into_iter()
        .filter(|(pid, root_started)| started.get(pid) == Some(root_started))
        .map(|(pid, _)| (pid, pid))
        .collect();
    let mut seen: HashSet<u32> = queue.iter().map(|(pid, _)| *pid).collect();
    let mut found = Vec::new();
    while let Some((pid, root)) = queue.pop_front() {
        found.push((pid, root));
        for child in children.get(&pid).into_iter().flatten() {
            if seen.insert(*child) {
                queue.push_back((*child, root));
            }
        }
    }
    found
}

#[cfg(target_os = "macos")]
mod platform {
    use std::mem::size_of;

    const PROC_PIDFDSOCKETINFO: libc::c_int = 3;
    const SOCKINFO_TCP: i32 = 2;
    /// `struct socket_fdinfo` from `<sys/proc_info.h>`, read by offset.
    const SOCKET_FDINFO: usize = 792;
    const SOI_KIND: usize = 256;
    const INSI_FPORT: usize = 264;
    const INSI_LPORT: usize = 268;

    #[repr(C, align(8))]
    struct SocketFdInfo([u8; SOCKET_FDINFO]);

    pub struct Socket {
        local: u16,
        remote: u16,
    }

    impl Socket {
        pub fn find(local: u16, remote: u16) -> Option<Self> {
            Some(Self { local, remote })
        }

        pub fn held_by(&self, pid: u32) -> bool {
            let Ok(pid) = libc::c_int::try_from(pid) else {
                return false;
            };
            fds(pid)
                .into_iter()
                .filter(|fd| fd.proc_fdtype == libc::PROX_FDTYPE_SOCKET as u32)
                .any(|fd| self.is(pid, fd.proc_fd))
        }

        fn is(&self, pid: libc::c_int, fd: i32) -> bool {
            let mut info = SocketFdInfo([0; SOCKET_FDINFO]);
            // SAFETY: `info` is a writable buffer of `SOCKET_FDINFO` bytes,
            // the size of `socket_fdinfo`, and the kernel writes at most that.
            let written = unsafe {
                libc::proc_pidfdinfo(
                    pid,
                    fd,
                    PROC_PIDFDSOCKETINFO,
                    info.0.as_mut_ptr().cast(),
                    SOCKET_FDINFO as libc::c_int,
                )
            };
            if written != SOCKET_FDINFO as libc::c_int {
                return false;
            }
            let word = |at: usize| {
                info.0
                    .get(at..)?
                    .first_chunk()
                    .copied()
                    .map(i32::from_ne_bytes)
            };
            let port = |at: usize| {
                info.0
                    .get(at..)?
                    .first_chunk()
                    .copied()
                    .map(u16::from_be_bytes)
            };
            word(SOI_KIND) == Some(SOCKINFO_TCP)
                && port(INSI_LPORT) == Some(self.local)
                && port(INSI_FPORT) == Some(self.remote)
        }
    }

    fn fds(pid: libc::c_int) -> Vec<libc::proc_fdinfo> {
        // SAFETY: a null buffer asks only for how many bytes the list needs.
        let needed =
            unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDLISTFDS, 0, std::ptr::null_mut(), 0) };
        let Ok(needed) = usize::try_from(needed) else {
            return Vec::new();
        };
        let mut fds = vec![
            libc::proc_fdinfo {
                proc_fd: 0,
                proc_fdtype: 0
            };
            needed / size_of::<libc::proc_fdinfo>() + 16
        ];
        let size = (fds.len() * size_of::<libc::proc_fdinfo>()) as libc::c_int;
        // SAFETY: `fds` is a writable buffer of `size` bytes.
        let written = unsafe {
            libc::proc_pidinfo(pid, libc::PROC_PIDLISTFDS, 0, fds.as_mut_ptr().cast(), size)
        };
        let count = usize::try_from(written).unwrap_or(0) / size_of::<libc::proc_fdinfo>();
        fds.truncate(count);
        fds
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use std::fs;

    pub struct Socket {
        link: String,
    }

    impl Socket {
        /// The client end's inode, from the kernel's table of TCP sockets.
        pub fn find(local: u16, remote: u16) -> Option<Self> {
            ["/proc/net/tcp", "/proc/net/tcp6"]
                .into_iter()
                .filter_map(|table| fs::read_to_string(table).ok())
                .find_map(|table| {
                    table.lines().skip(1).find_map(|line| {
                        let fields: Vec<&str> = line.split_whitespace().collect();
                        let port = |address: &str| {
                            u16::from_str_radix(address.rsplit(':').next()?, 16).ok()
                        };
                        (port(fields.get(1)?)? == local && port(fields.get(2)?)? == remote)
                            .then(|| fields.get(9).map(|inode| (*inode).to_owned()))
                            .flatten()
                    })
                })
                .filter(|inode| inode != "0")
                .map(|inode| Self {
                    link: format!("socket:[{inode}]"),
                })
        }

        pub fn held_by(&self, pid: u32) -> bool {
            let Ok(fds) = fs::read_dir(format!("/proc/{pid}/fd")) else {
                return false;
            };
            fds.filter_map(Result::ok).any(|fd| {
                fs::read_link(fd.path())
                    .is_ok_and(|target| target.as_os_str() == self.link.as_str())
            })
        }
    }
}

#[cfg(windows)]
mod platform {
    use crate::tcp_table;

    pub struct Socket {
        owner: u32,
    }

    impl Socket {
        /// The client end of the connection from `local` to `remote`, whose owner Windows
        /// names in its table.
        pub fn find(local: u16, remote: u16) -> Option<Self> {
            tcp_table::connected()
                .into_iter()
                .find(|socket| socket.port == local && socket.remote_port == remote)
                .map(|socket| Self { owner: socket.pid })
        }

        pub fn held_by(&self, pid: u32) -> bool {
            self.owner == pid
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    struct ChildGuard(sikemux_process::command::Child);
    impl Drop for ChildGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[test]
    fn tools_token_identifies_only_matching_live_agent_and_respects_rotation_and_revocation() {
        let mut child = ChildGuard(
            sikemux_process::user_environment::command("/bin/sleep")
                .arg("30")
                .spawn()
                .expect("spawn sleep"),
        );
        let agent_id = format!("agent-token-test-{}", uuid::Uuid::new_v4().simple());
        started(child.0.id(), &agent_id);

        let token1 = issue_tools_token(&agent_id).expect("issue first token");
        assert_eq!(
            identify_tools_token(&token1, Some(&agent_id)).as_deref(),
            Some(agent_id.as_str())
        );
        assert_eq!(identify_tools_token(&token1, Some("other-agent")), None);
        assert_eq!(identify_tools_token(&token1, None), None);
        assert_eq!(identify_tools_token("wrong-token", Some(&agent_id)), None);
        assert_eq!(identify_tools_token("", Some(&agent_id)), None);

        // Issuing a second token during rotation must not invalidate the live session's token,
        // and revoking the failed candidate token must leave the live session's token intact.
        let token2 = issue_tools_token(&agent_id).expect("issue rotated token");
        assert_ne!(token1, token2);
        assert_eq!(
            identify_tools_token(&token1, Some(&agent_id)).as_deref(),
            Some(agent_id.as_str())
        );
        assert_eq!(
            identify_tools_token(&token2, Some(&agent_id)).as_deref(),
            Some(agent_id.as_str())
        );

        revoke_tools_token(&agent_id, &token2);
        assert_eq!(identify_tools_token(&token2, Some(&agent_id)), None);
        assert_eq!(
            identify_tools_token(&token1, Some(&agent_id)).as_deref(),
            Some(agent_id.as_str())
        );

        // Once rotation succeeds and the old session revokes token1, only the new token remains.
        let token3 = issue_tools_token(&agent_id).expect("issue replacement token");
        revoke_tools_token(&agent_id, &token1);
        assert_eq!(identify_tools_token(&token1, Some(&agent_id)), None);
        assert_eq!(
            identify_tools_token(&token3, Some(&agent_id)).as_deref(),
            Some(agent_id.as_str())
        );

        revoke_tools_token(&agent_id, &token3);
        assert_eq!(identify_tools_token(&token3, Some(&agent_id)), None);

        // Re-registering works while the root PID is live, stops once the root becomes a zombie,
        // and stays rejected after reaping.
        register_tools_token(&agent_id, &token3);
        assert_eq!(
            identify_tools_token(&token3, Some(&agent_id)).as_deref(),
            Some(agent_id.as_str())
        );
        let pid = child.0.id();
        let _ = child.0.kill();
        let deadline = Instant::now() + Duration::from_secs(2);
        while !procs::is_zombie(pid) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(procs::is_zombie(pid), "killed child {pid} should be zombie");
        assert_eq!(identify_tools_token(&token3, Some(&agent_id)), None);
        let _ = child.0.wait();
        assert_eq!(identify_tools_token(&token3, Some(&agent_id)), None);
        revoke_tools_token(&agent_id, &token3);
    }
}
