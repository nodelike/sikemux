//! The film's stand-in for Tailscale: the local API its app serves on loopback, answering with
//! the world's made-up machines where a test kit's core looks for it, and keeping what that core
//! asks it to serve.

use super::*;
use std::io::{BufRead, BufReader, Read as _};
use std::net::{TcpListener, TcpStream};
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};

/// What the scene's last `tailnet` step says of it.
#[derive(Default)]
struct Tailnet {
    machines: Value,
    signed_out: bool,
    no_https: bool,
    no_funnel: bool,
    no_operator: bool,
    serving: Vec<u8>,
    watching: Vec<TcpStream>,
}

static TAILNET: LazyLock<Mutex<Tailnet>> = LazyLock::new(Mutex::default);

fn tailnet() -> MutexGuard<'static, Tailnet> {
    TAILNET.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Serves the tailnet to the core under `home` for as long as the film runs.
pub(super) fn serve(home: &Path, machines: &Value, step: &Step) -> anyhow::Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    let dir = home.join(".config/sikemux/dev/tailscale");
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join("ipnport"), port.to_string())?;
    std::fs::write(dir.join(format!("sameuserproof-{port}")), "film")?;
    tailnet().machines = machines.clone();
    turn(step)?;
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let _ = answer(stream);
        }
    });
    Ok(())
}

/// Takes on what `step` says from here on, telling whoever watches that something changed.
pub(super) fn turn(step: &Step) -> anyhow::Result<()> {
    let mut tailnet = tailnet();
    let mut says = Tailnet {
        machines: tailnet.machines.take(),
        serving: std::mem::take(&mut tailnet.serving),
        watching: std::mem::take(&mut tailnet.watching),
        ..Default::default()
    };
    for at in 0.. {
        match step.text(at) {
            Ok("signed-out") => says.signed_out = true,
            Ok("no-https") => says.no_https = true,
            Ok("no-funnel") => says.no_funnel = true,
            Ok("no-operator") => says.no_operator = true,
            Ok(other) => bail!("a tailnet can't be {other}"),
            Err(_) => break,
        }
    }
    (says.watching).retain_mut(|watcher| watcher.write_all(b"3\r\n{}\n\r\n").is_ok());
    *tailnet = says;
    Ok(())
}

/// Answers one request; a watcher's stream stays open for the next change.
fn answer(mut stream: TcpStream) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut asked = String::new();
    reader.read_line(&mut asked)?;
    let mut length = 0;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 || line.trim().is_empty() {
            break;
        }
        if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            length = value.trim().parse().unwrap_or(0);
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;

    let mut tailnet = tailnet();
    if asked.contains("/watch-ipn-bus") {
        stream.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n")?;
        tailnet.watching.push(stream);
        return Ok(());
    }
    let (status, says) = if asked.contains("/serve-config") {
        if asked.starts_with("GET") {
            ("200 OK", tailnet.serving.clone())
        } else if tailnet.no_operator {
            (
                "403 Forbidden",
                b"Access denied: serve config denied".to_vec(),
            )
        } else {
            tailnet.serving = body;
            ("200 OK", Vec::new())
        }
    } else {
        ("200 OK", tailnet.status().to_string().into_bytes())
    };
    drop(tailnet);
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        says.len()
    )?;
    stream.write_all(&says)
}

impl Tailnet {
    fn status(&self) -> Value {
        if self.signed_out {
            return json!({ "BackendState": "NeedsLogin" });
        }
        let machines = &self.machines;
        let suffix = machines["name"].as_str().unwrap_or_default();
        let node = |name: &str, os: &Value, online: &Value| {
            json!({
                "ID": format!("node-{name}"),
                "HostName": name,
                "DNSName": format!("{name}.{suffix}."),
                "OS": os,
                "Online": online,
            })
        };
        let peers: serde_json::Map<String, Value> = (machines["machines"].as_array())
            .into_iter()
            .flatten()
            .filter_map(|machine| {
                let name = machine["name"].as_str()?;
                Some((
                    format!("key-{name}"),
                    node(name, &machine["os"], &machine["online"]),
                ))
            })
            .collect();
        let os = if self.no_operator { "linux" } else { "macOS" };
        let mut own = node("this-mac", &json!(os), &json!(true));
        if let Some(own) = own.as_object_mut().filter(|_| !self.no_funnel) {
            let funnel = json!(["https://tailscale.com/cap/funnel"]);
            own.insert("Capabilities".to_owned(), funnel);
        }
        let certs = if self.no_https {
            Vec::new()
        } else {
            vec![format!("this-mac.{suffix}")]
        };
        json!({
            "BackendState": "Running",
            "CurrentTailnet": { "MagicDNSSuffix": suffix },
            "CertDomains": certs,
            "Self": own,
            "Peer": peers,
        })
    }
}
