use std::collections::HashSet;

use sikemux_agents::tcp_table;

use super::Listener;

pub fn try_listeners_of(pid: u32) -> Option<Vec<Listener>> {
    Some(
        tcp_table::try_listening()?
            .into_iter()
            .filter(|socket| socket.pid == pid)
            .map(|socket| Listener {
                pid: socket.pid,
                port: socket.port,
                address: socket.address,
            })
            .collect(),
    )
}

pub fn listeners(pids: &[u32]) -> Vec<Listener> {
    let wanted: HashSet<u32> = pids.iter().copied().collect();
    tcp_table::listening()
        .into_iter()
        .filter(|socket| wanted.contains(&socket.pid))
        .map(|socket| Listener {
            pid: socket.pid,
            port: socket.port,
            address: socket.address,
        })
        .collect()
}
