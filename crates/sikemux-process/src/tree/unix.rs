pub(super) fn spawn_tree(
    command: &mut crate::command::Command,
) -> std::io::Result<crate::command::Child> {
    command.spawn()
}

pub(super) fn terminate_tree(pid: u32, force: bool) {
    let leaf = force.then(|| crate::cgroups::leaf_of(pid)).flatten();
    let Ok(raw) = i32::try_from(pid) else {
        if let Some(leaf) = leaf {
            crate::cgroups::kill_leaf(&leaf);
        }
        return;
    };
    if raw == 0 {
        return;
    }
    let signal = if force { libc::SIGKILL } else { libc::SIGTERM };
    // SAFETY: `kill` takes only integers. `raw` is non-zero, so this never becomes
    // kill(0), which would signal our own process group.
    unsafe {
        libc::kill(-raw, signal);
        libc::kill(raw, signal);
    }
    if let Some(leaf) = leaf {
        crate::cgroups::kill_leaf(&leaf);
    }
}

pub(super) fn terminate_owned_tree(_pid: u32) {}

pub(super) fn owned_tree_running(_pid: u32) -> bool {
    false
}
