use std::time::{Duration, Instant};

use portable_pty::Child;

// Grace window between the SIGTERM and the SIGKILL backstop in `drain`.
// Long enough for a foreground program (editor, agent, build) to catch
// SIGTERM and flush; short enough that app quit / update-relaunch doesn't
// feel laggy. One shared window, not per-PTY — see `drain`.
pub const DRAIN_GRACE: Duration = Duration::from_millis(250);
const EXIT_POLL: Duration = Duration::from_millis(10);

pub fn child_process_id(child: &mut Box<dyn Child + Send + Sync>) -> Option<u32> {
    child.process_id()
}

pub fn kill_and_reap_child(
    child: &mut Box<dyn Child + Send + Sync>,
    pid: Option<u32>,
) -> Option<portable_pty::ExitStatus> {
    let _ = child.kill();
    if let Some(pid) = pid {
        sikemux_process::terminate_tree(pid, true);
    }
    child.wait().ok()
}

pub fn terminate_and_reap_child(
    child: &mut Box<dyn Child + Send + Sync>,
    force_process_tree_after_grace: bool,
) -> Option<portable_pty::ExitStatus> {
    // For a task, do not reap an exited shell until after its process group
    // receives the force backstop: a descendant may still retain the PTY and
    // ignore SIGTERM. Non-task callers preserve the historical fast path.
    if !force_process_tree_after_grace {
        if let Ok(Some(status)) = child.try_wait() {
            return Some(status);
        }
    }
    let pid = child_process_id(child);
    if let Some(pid) = pid {
        sikemux_process::terminate_tree(pid, false);
    }
    if force_process_tree_after_grace {
        std::thread::sleep(DRAIN_GRACE);
        if let Some(pid) = pid {
            sikemux_process::terminate_tree(pid, true);
        }
        if let Ok(Some(status)) = child.try_wait() {
            return Some(status);
        }
    } else if let Some(status) = exit_within(child, DRAIN_GRACE) {
        return Some(status);
    }
    kill_and_reap_child(child, pid)
}

fn exit_within(
    child: &mut Box<dyn Child + Send + Sync>,
    grace: Duration,
) -> Option<portable_pty::ExitStatus> {
    let deadline = Instant::now() + grace;
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            return Some(status);
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(EXIT_POLL);
    }
}

/// Owns a freshly-spawned child until the fully-initialized `Pty` takes it.
/// Child handles do not kill on drop, so every fallible setup step after spawn
/// must be guarded explicitly.
pub struct SpawnedChildGuard(Option<Box<dyn Child + Send + Sync>>);

impl SpawnedChildGuard {
    pub fn new(child: Box<dyn Child + Send + Sync>) -> Self {
        Self(Some(child))
    }

    #[expect(
        clippy::expect_used,
        reason = "only into_inner and drop take the child, and both consume the guard"
    )]
    pub fn into_inner(mut self) -> Box<dyn Child + Send + Sync> {
        self.0.take().expect("spawned child guard already empty")
    }
}

impl Drop for SpawnedChildGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let pid = child_process_id(&mut child);
            let _ = kill_and_reap_child(&mut child, pid);
        }
    }
}

/// The terminal a shell runs in, as [`shell_at_prompt`] and [`foreground_command`] read it.
#[derive(Clone, Copy, Debug)]
pub struct Terminal {
    #[cfg(unix)]
    fd: std::os::fd::RawFd,
}

impl Terminal {
    /// The terminal whose master side is `fd`.
    #[cfg(unix)]
    pub fn from_fd(fd: std::os::fd::RawFd) -> Self {
        Self { fd }
    }

    /// A pseudoconsole, which keeps nothing a shell's state can be read from.
    #[cfg(windows)]
    pub fn pseudoconsole() -> Self {
        Self {}
    }
}

/// Whether `shell` holds the terminal alone, so it is waiting at its prompt
/// rather than running a command.
#[cfg(unix)]
pub fn shell_at_prompt(terminal: Terminal, shell: u32) -> bool {
    // SAFETY: tcgetpgrp only reads the terminal's foreground process group.
    let foreground = unsafe { libc::tcgetpgrp(terminal.fd) };
    foreground > 0
        && foreground as u32 == shell
        && process_group_members(shell).is_some_and(|members| members.len() == 1)
}

/// Whether `shell` has started nothing that still runs, so it is waiting at its prompt
/// rather than running a command. A Windows console has no foreground group to ask.
#[cfg(windows)]
pub fn shell_at_prompt(_terminal: Terminal, shell: u32) -> bool {
    sikemux_process::procs::descendants(shell).is_empty()
}

/// The process of the command `shell` runs in front, or none while it waits at its prompt.
#[cfg(unix)]
pub fn foreground_command(terminal: Terminal, shell: u32) -> Option<u32> {
    // SAFETY: tcgetpgrp only reads the terminal's foreground process group.
    let group = u32::try_from(unsafe { libc::tcgetpgrp(terminal.fd) }).ok()?;
    if group == 0 || group == shell {
        return None;
    }
    // The first program of a pipeline leads the group and may end before the rest.
    let members = process_group_members(group)?;
    if members.contains(&group) {
        return Some(group);
    }
    members.into_iter().min()
}

/// Signals the command `shell` runs in front with everything started with it, never the shell:
/// asks it to end, or makes it when `force`.
#[cfg(unix)]
pub fn end_foreground_command(terminal: Terminal, shell: u32, force: bool) {
    if foreground_command(terminal, shell).is_none() {
        return;
    }
    let signal = if force { libc::SIGKILL } else { libc::SIGTERM };
    // SAFETY: both calls take only integers, and a group of 1 or less is never signalled.
    unsafe {
        let group = libc::tcgetpgrp(terminal.fd);
        if group > 1 && u32::try_from(group) != Ok(shell) {
            libc::killpg(group, signal);
        }
    }
}

/// Stops the command `shell` runs in front with everything it started, never the shell: asks
/// it to end, or makes it when `force`.
#[cfg(windows)]
pub fn end_foreground_command(terminal: Terminal, shell: u32, force: bool) {
    if let Some(command) = foreground_command(terminal, shell) {
        sikemux_process::terminate_tree(command, force);
    }
}

/// The process of the command `shell` runs in front, or none while it waits at its prompt.
#[cfg(windows)]
pub fn foreground_command(_terminal: Terminal, shell: u32) -> Option<u32> {
    (sikemux_process::procs::descendants(shell).into_iter())
        .filter(|&(_, parent)| parent == shell)
        .map(|(pid, _)| pid)
        .max_by_key(|&pid| sikemux_process::procs::started(pid))
}

#[cfg(target_os = "macos")]
fn process_group_members(group: u32) -> Option<Vec<u32>> {
    const PROC_PGRP_ONLY: u32 = 2;
    let mut pids = [0 as libc::pid_t; 64];
    // SAFETY: the buffer is valid for its full byte length.
    let bytes = unsafe {
        libc::proc_listpids(
            PROC_PGRP_ONLY,
            group,
            pids.as_mut_ptr().cast(),
            std::mem::size_of_val(&pids) as libc::c_int,
        )
    };
    if bytes < 0 {
        return None;
    }
    let listed = bytes as usize / std::mem::size_of::<libc::pid_t>();
    Some(
        (pids.iter().take(listed))
            .filter_map(|&pid| u32::try_from(pid).ok())
            .filter(|&pid| pid > 0)
            .collect(),
    )
}

#[cfg(all(unix, not(target_os = "macos")))]
fn process_group_members(group: u32) -> Option<Vec<u32>> {
    let mut members = Vec::new();
    for entry in std::fs::read_dir("/proc").ok()?.flatten() {
        let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else {
            continue;
        };
        // The command name in parentheses may hold spaces, so fields count from the last `)`.
        let pgrp = stat
            .rsplit_once(')')
            .and_then(|(_, rest)| rest.split_whitespace().nth(2))
            .and_then(|field| field.parse::<u32>().ok());
        if pgrp == Some(group) {
            members.extend(
                entry
                    .file_name()
                    .to_str()
                    .and_then(|pid| pid.parse::<u32>().ok()),
            );
        }
    }
    Some(members)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use portable_pty::{CommandBuilder, PtySize};

    #[cfg(unix)]
    const SHELL: &str = "/bin/sh";
    #[cfg(windows)]
    const SHELL: &str = "cmd.exe";

    /// Whether `SHELL args` comes to read as `at_prompt`, however long the shell takes to start.
    fn comes_to_read_as(at_prompt: bool, args: &[&str]) -> bool {
        let pair = crate::master::open_pty(PtySize::default()).expect("open pty");
        let mut command = CommandBuilder::new(SHELL);
        command.args(args);
        #[cfg(windows)]
        let _output = crate::pseudoconsole_output::pseudoconsole_output(&*pair.master);
        let mut child = pair.slave.spawn_command(command).expect("spawn shell");
        let pid = child.process_id().expect("shell pid");
        #[cfg(unix)]
        let terminal = super::Terminal::from_fd(pair.master.as_raw_fd().expect("master fd"));
        #[cfg(windows)]
        let terminal = super::Terminal::pseudoconsole();
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        let mut read_so = super::shell_at_prompt(terminal, pid) == at_prompt;
        while !read_so && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
            read_so = super::shell_at_prompt(terminal, pid) == at_prompt;
        }
        drop(pair);
        let _ = super::kill_and_reap_child(&mut child, Some(pid));
        read_so
    }

    #[test]
    fn an_interactive_shell_waiting_for_input_is_at_its_prompt() {
        #[cfg(unix)]
        assert!(comes_to_read_as(true, &["-i"]));
        #[cfg(windows)]
        assert!(comes_to_read_as(true, &[]));
    }

    #[test]
    fn a_shell_running_a_command_is_not_at_its_prompt() {
        #[cfg(unix)]
        assert!(comes_to_read_as(false, &["-c", "sleep 60; true"]));
        #[cfg(windows)]
        assert!(comes_to_read_as(
            false,
            &["/D", "/C", "ping -n 60 127.0.0.1"]
        ));
    }
}
