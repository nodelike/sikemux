//! The recorded team's other hosts, played by the film: it signs their peer tickets with the key
//! the world's core takes for its accounts server's, and asks the core about a task over the peer
//! link as a teammate's core does.

use super::*;
use aws_lc_rs::signature::Ed25519KeyPair;
use iroh::endpoint::presets;
use iroh::{Endpoint, EndpointAddr, PublicKey, SecretKey};
use sha2::Digest as _;
use sikemux_client::join;
use sikemux_corekit::accounts::protocol::PeerTicket;
use sikemux_corekit::peer::{PeerHear, PeerSay, PEER_ALPN};
use std::io::{BufRead, BufReader, Read as _};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

/// Minimal loopback accounts API backed by a recorded team's `orgs.json`, `shares.json`, and
/// `profile.json` so `shareProject`/`unshareProject` work in throwaway film runs without Postgres.
pub(super) struct RecordedApi {
    pub(super) url: String,
    _guard: Arc<std::sync::atomic::AtomicBool>,
}

impl RecordedApi {
    pub(super) fn start(work: &Path) -> anyhow::Result<Self> {
        let read_answer = |file: &str| -> Value {
            std::fs::read(work.join("data/account").join(file))
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                .and_then(|mut doc| doc.get_mut("answer").map(Value::take))
                .unwrap_or_else(|| json!({}))
        };
        let orgs = read_answer("orgs.json");
        let shares = Arc::new(Mutex::new(read_answer("shares.json")));
        let profile: Value = std::fs::read(work.join("data/account/profile.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_else(|| json!({}));

        let listener = TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port();
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_flag = stop.clone();

        std::thread::spawn(move || {
            for stream in listener.incoming() {
                if stop_flag.load(std::sync::atomic::Ordering::Acquire) {
                    break;
                }
                let Ok(mut stream) = stream else { continue };
                let _ = handle_recorded_http(&mut stream, &orgs, &shares, &profile);
            }
        });

        Ok(Self {
            url: format!("http://127.0.0.1:{port}"),
            _guard: stop,
        })
    }
}

fn handle_recorded_http(
    stream: &mut std::net::TcpStream,
    orgs: &Value,
    shares: &Mutex<Value>,
    profile: &Value,
) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut request_line = String::new();
    if reader.read_line(&mut request_line)? == 0 {
        return Ok(());
    }
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or_default();
    let path = parts
        .next()
        .unwrap_or_default()
        .split('?')
        .next()
        .unwrap_or_default();
    let mut content_len = 0usize;
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header)? == 0 || header == "\r\n" || header == "\n" {
            break;
        }
        if let Some((k, v)) = header.split_once(':') {
            if k.trim().eq_ignore_ascii_case("content-length") {
                content_len = v.trim().parse().unwrap_or(0);
            }
        }
    }
    let mut body = vec![0u8; content_len.min(1024 * 1024)];
    if !body.is_empty() {
        reader.read_exact(&mut body)?;
    }

    let (status, payload) = match (method, path) {
        ("GET", "/v1/account/orgs") => ("200 OK", serde_json::to_vec(orgs).unwrap_or_default()),
        ("GET", "/v1/account/shares") => {
            let guard = shares.lock().unwrap_or_else(|e| e.into_inner());
            ("200 OK", serde_json::to_vec(&*guard).unwrap_or_default())
        }
        ("GET", "/v1/account/profile") => {
            ("200 OK", serde_json::to_vec(profile).unwrap_or_default())
        }
        ("PUT", "/v1/account/shares") => {
            if let Ok(reg) = serde_json::from_slice::<Value>(&body) {
                let mut guard = shares.lock().unwrap_or_else(|e| e.into_inner());
                if let (Some(org_id), Some(project), Some(host), Some(list)) = (
                    reg.get("org").and_then(Value::as_str),
                    reg.get("project").and_then(Value::as_str),
                    reg.get("host").and_then(Value::as_str),
                    guard.get_mut("orgs").and_then(Value::as_array_mut),
                ) {
                    if let Some(org) = list
                        .iter_mut()
                        .find(|o| o.get("org").and_then(Value::as_str) == Some(org_id))
                    {
                        let member = org
                            .get("members")
                            .and_then(Value::as_array)
                            .and_then(|ms| {
                                ms.iter()
                                    .find(|m| m.get("you") == Some(&json!(true)))
                                    .and_then(|m| m.get("id").and_then(Value::as_str))
                            })
                            .unwrap_or("mem_edon")
                            .to_owned();
                        if let Some(mine) = org.get_mut("mine").and_then(Value::as_array_mut) {
                            mine.retain(|m| {
                                m.get("project").and_then(Value::as_str) != Some(project)
                            });
                            mine.push(json!({
                                "project": project,
                                "member": member,
                                "host": host,
                            }));
                        }
                    }
                }
            }
            ("200 OK", b"{}".to_vec())
        }
        ("POST", "/v1/account/shares/remove") => {
            if let Ok(rem) = serde_json::from_slice::<Value>(&body) {
                let mut guard = shares.lock().unwrap_or_else(|e| e.into_inner());
                if let (Some(org_id), Some(project), Some(list)) = (
                    rem.get("org").and_then(Value::as_str),
                    rem.get("project").and_then(Value::as_str),
                    guard.get_mut("orgs").and_then(Value::as_array_mut),
                ) {
                    if let Some(org) = list
                        .iter_mut()
                        .find(|o| o.get("org").and_then(Value::as_str) == Some(org_id))
                    {
                        if let Some(mine) = org.get_mut("mine").and_then(Value::as_array_mut) {
                            mine.retain(|m| {
                                m.get("project").and_then(Value::as_str) != Some(project)
                            });
                        }
                    }
                }
            }
            ("200 OK", b"{}".to_vec())
        }
        ("POST", "/v1/account/shares/move") => ("200 OK", b"{}".to_vec()),
        _ => ("503 Service Unavailable", b"{}".to_vec()),
    };

    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        payload.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(&payload)?;
    stream.flush()
}

pub(super) struct Teammates {
    signer: Ed25519KeyPair,
    /// Each teammate's org and member id, by name, from the recorded account.
    members: Vec<(String, String, String)>,
}

impl Teammates {
    /// Has the core trust the tickets the film signs the way it trusts its accounts server's,
    /// listen for its teammates' hosts, and answer them with the stand-in Claude.
    pub(super) fn seat(work: &Path, home: &Path, claude: &Path) -> anyhow::Result<Self> {
        #[cfg(unix)]
        std::os::unix::fs::symlink(claude, work.join("bin/claude"))?;
        #[cfg(not(unix))]
        let _ = claude;
        let remote = work.join("core.sock.remote.json");
        let mut stored: Value = serde_json::from_slice(&std::fs::read(&remote)?)?;
        (stored.as_object_mut())
            .context("the recorded remote access is not an object")?
            .insert("enabled".into(), json!(true));
        std::fs::write(&remote, serde_json::to_vec(&stored)?)?;
        let pem = super::linked::trust_join_key(home)?;
        let signer = super::linked::ticket_signer(&pem)?;
        let shares: Value =
            serde_json::from_slice(&std::fs::read(work.join("data/account/shares.json"))?)?;
        let members = (shares.pointer("/answer/orgs").and_then(Value::as_array))
            .into_iter()
            .flatten()
            .flat_map(|org| {
                let id = (org.get("org").and_then(Value::as_str))
                    .unwrap_or_default()
                    .to_owned();
                (org.get("members").and_then(Value::as_array))
                    .into_iter()
                    .flatten()
                    .filter(|member| member.get("you") != Some(&json!(true)))
                    .filter_map(move |member| {
                        Some((
                            member.get("name")?.as_str()?.to_owned(),
                            id.clone(),
                            member.get("id")?.as_str()?.to_owned(),
                        ))
                    })
            })
            .collect();
        Ok(Self { signer, members })
    }

    /// `name`'s agent `agent` asks the core about task `task` of the project known by `origin`,
    /// and hears what it answers.
    pub(super) async fn ask(
        &self,
        core: &CoreClient,
        origin: &str,
        name: &str,
        agent: &str,
        task: u64,
        question: &str,
    ) -> anyhow::Result<Value> {
        let (_, org, member) = (self.members.iter())
            .find(|(known, _, _)| known == name)
            .with_context(|| format!("the team has no teammate named {name}"))?;
        let status = core.remote_status().await?;
        let host: PublicKey = status.core_id.parse()?;
        let addr = (status.addresses.iter())
            .filter_map(|address| address.parse::<std::net::SocketAddr>().ok())
            .fold(EndpointAddr::new(host), EndpointAddr::with_ip_addr);
        let key = SecretKey::generate();
        let endpoint = Endpoint::builder(presets::Minimal)
            .secret_key(key.clone())
            .bind()
            .await?;
        let connection = endpoint.connect(addr, PEER_ALPN).await?;
        let (mut writer, mut reader) = connection.open_bi().await?;
        let now = sikemux_process::clock::epoch_secs() as i64;
        let mut ticket = PeerTicket {
            v: 1,
            key_id: "dev-1".into(),
            org: org.clone(),
            member: member.clone(),
            member_name: name.to_owned(),
            from: key.public().to_string(),
            to: status.core_id,
            issued_at: now,
            expires_at: now + 300,
            signature: String::new(),
        };
        ticket.signature = hex::encode(
            self.signer
                .sign(sikemux_corekit::peer::ticket_message(&ticket).as_bytes()),
        );
        let project = hex::encode(sha2::Sha256::digest(known_by(origin).as_bytes()));
        for say in [
            PeerSay::Ticket { ticket },
            PeerSay::Read { project },
            PeerSay::Ask {
                id: 1,
                task: Some(task),
                focus: None,
                question: question.to_owned(),
                agent: agent.to_owned(),
                cli: Some("claude".into()),
            },
        ] {
            join::send(&mut writer, &say).await?;
        }
        let heard = loop {
            match join::receive::<PeerHear>(&mut reader, Duration::from_secs(120)).await? {
                PeerHear::Board { .. } | PeerHear::Ack { .. } => {}
                PeerHear::Answered { said, .. } => break Ok(said),
                PeerHear::NotAnswered { reason, .. } | PeerHear::Refused { reason } => {
                    break Err(anyhow!("{name}'s ask was not answered: {reason}"))
                }
                PeerHear::Gone => break Err(anyhow!("the project is not shared with {name}")),
            }
        };
        endpoint.close().await;
        heard
    }
}

/// What the accounts server knows a project by, for the remote the film gives every project.
fn known_by(origin: &str) -> &str {
    let address = origin.split_once("://").map_or(origin, |(_, rest)| rest);
    address.strip_suffix(".git").unwrap_or(address)
}
