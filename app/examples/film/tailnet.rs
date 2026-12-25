//! The film's stand-in for Tailscale: the local API its app serves on loopback, answering with
//! the world's made-up machines where a test kit's core looks for it.

use super::*;
use std::io::{BufRead, BufReader};
use std::net::{TcpListener, TcpStream};

/// Serves the tailnet to the core under `home` for as long as the film runs, signed in unless
/// the scene says `tailnet signed-out`.
pub(super) fn serve(home: &Path, tailnet: &Value, signed_in: bool) -> anyhow::Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    let dir = home.join(".config/sikemux/dev/tailscale");
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join("ipnport"), port.to_string())?;
    std::fs::write(dir.join(format!("sameuserproof-{port}")), "film")?;
    let status = status(tailnet, signed_in).to_string();
    std::thread::spawn(move || {
        let mut watching = Vec::new();
        for stream in listener.incoming().flatten() {
            if let Ok(Some(watcher)) = answer(stream, &status) {
                watching.push(watcher);
            }
        }
    });
    Ok(())
}

/// Answers one request, handing back the stream of a watcher, which stays open and hears nothing.
fn answer(mut stream: TcpStream, status: &str) -> std::io::Result<Option<TcpStream>> {
    let mut lines = BufReader::new(stream.try_clone()?).lines();
    let asked = lines.next().transpose()?.unwrap_or_default();
    for line in lines {
        if line?.is_empty() {
            break;
        }
    }
    if asked.contains("/watch-ipn-bus") {
        stream.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n")?;
        return Ok(Some(stream));
    }
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{status}",
        status.len()
    )?;
    Ok(None)
}

fn status(tailnet: &Value, signed_in: bool) -> Value {
    if !signed_in {
        return json!({ "BackendState": "NeedsLogin" });
    }
    let suffix = tailnet["name"].as_str().unwrap_or_default();
    let node = |name: &str, os: &Value, online: &Value| {
        json!({
            "ID": format!("node-{name}"),
            "HostName": name,
            "DNSName": format!("{name}.{suffix}."),
            "OS": os,
            "Online": online,
        })
    };
    let peers: serde_json::Map<String, Value> = (tailnet["machines"].as_array().into_iter())
        .flatten()
        .filter_map(|machine| {
            let name = machine["name"].as_str()?;
            Some((
                format!("key-{name}"),
                node(name, &machine["os"], &machine["online"]),
            ))
        })
        .collect();
    json!({
        "BackendState": "Running",
        "CurrentTailnet": { "MagicDNSSuffix": suffix },
        "Self": node("this-mac", &json!("macOS"), &json!(true)),
        "Peer": peers,
    })
}
