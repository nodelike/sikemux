//! The recorded team's other hosts, played by the film: it signs their peer tickets with the key
//! the world's core takes for its accounts server's, and asks the core about a task over the peer
//! link as a teammate's core does.

use super::*;
use aws_lc_rs::signature::Ed25519KeyPair;
use iroh::endpoint::presets;
use iroh::{Endpoint, EndpointAddr, PublicKey, SecretKey};
use sha2::Digest as _;
use sikemux_accounts::peer::{
    AgentDeliveryStatus, ForwardedPageBlob, GiveItemKind, GiveItemPayload, PeerAgentMessage,
    PeerAgentMessageKind, PeerHear, PeerSay, PeerTicketV2, PeerWorkMeta, ProjectBinding,
    WorkRequestStatus, CAP_A2A, PEER_ALPN,
};
use sikemux_accounts::protocol::PeerTicket;
use sikemux_client::join;
use std::io::{BufRead, BufReader, Read as _};
use std::sync::{Arc, Mutex};

/// Minimal loopback accounts API backed by a recorded team's `orgs.json`, `shares.json`, and
/// `profile.json` so `shareProject`/`unshareProject` work in throwaway film runs without Postgres.
pub(super) struct RecordedApi {
    pub(super) url: String,
    /// Each org's catalog as the enterprise API would answer it, by org.
    catalogs: Arc<Mutex<Value>>,
    /// The hosts' live connections, told when the person's place in an org changes.
    live: Arc<Mutex<Vec<std::net::TcpStream>>>,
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

        let catalogs = Arc::new(Mutex::new(json!({})));
        let served = catalogs.clone();
        let live = Arc::new(Mutex::new(Vec::new()));
        let held = live.clone();

        let listener = bind_loopback()?;
        let port = listener.local_addr()?.port();
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_flag = stop.clone();
        let url = format!("http://127.0.0.1:{port}");
        let auth = json!({
            "provider": "clerk",
            "apiOrigin": url,
            "appOrigin": url,
            "clerk": {},
            "joinKeyId": "dev-1",
            "joinPublicKey": super::linked::join_public_key()?,
        });

        std::thread::spawn(move || {
            for stream in listener.incoming() {
                if stop_flag.load(std::sync::atomic::Ordering::Acquire) {
                    break;
                }
                let Ok(mut stream) = stream else { continue };
                let _ = handle_recorded_http(
                    &mut stream,
                    &auth,
                    &orgs,
                    &shares,
                    &profile,
                    &served,
                    &held,
                );
            }
        });

        Ok(Self {
            url,
            catalogs,
            live,
            _guard: stop,
        })
    }

    /// Serves `catalog` as its org's from now on, with each `(slug, change)` made to it first:
    /// `gone` drops the project, `archived` puts it away and `viewer` leaves the person reading.
    /// Made to the org itself, `asks` has the person ask before they add a project and `decides`
    /// has them answer what others ask, which the catalog lists as `requests`.
    pub(super) fn serve_catalog(
        &self,
        mut catalog: Value,
        changes: &[(&str, &str)],
    ) -> anyhow::Result<String> {
        let org = (catalog.get("orgId").and_then(Value::as_str))
            .context("the catalog names no orgId")?
            .to_owned();
        if changes.contains(&(org.as_str(), "asks")) {
            for asked in ["/canCreateProjects", "/directory/canCreateProjects"] {
                if let Some(creates) = catalog.pointer_mut(asked) {
                    *creates = json!(false);
                }
            }
        }
        if changes.contains(&(org.as_str(), "decides")) {
            (catalog.as_object_mut())
                .context("the catalog is not an object")?
                .insert("orgRole".into(), json!("admin"));
        }
        if let Some(requests) = catalog.get_mut("requests").and_then(Value::as_array_mut) {
            let decides = changes.contains(&(org.as_str(), "decides"));
            requests.retain(|asked| (asked["requestedByMemberId"] == "mem_edon") != decides);
        }
        let projects = (catalog.get_mut("projects").and_then(Value::as_array_mut))
            .context("the catalog has no projects")?;
        for (slug, change) in changes.iter().filter(|(slug, _)| *slug != org) {
            let named = |project: &Value| project.get("slug").and_then(Value::as_str) == Some(slug);
            if *change == "gone" {
                projects.retain(|project| !named(project));
                continue;
            }
            let project = (projects.iter_mut())
                .find(|project| named(project))
                .and_then(Value::as_object_mut)
                .with_context(|| format!("the catalog has no {slug}"))?;
            match *change {
                "archived" => {
                    project.insert("status".into(), json!("archived"));
                }
                "viewer" => {
                    project.insert("effectiveRole".into(), json!("viewer"));
                    project.insert("canWrite".into(), json!(false));
                    project.insert("gitPermission".into(), json!("read"));
                }
                "org-host" => {
                    project.insert("executionPolicy".into(), json!("shed_only"));
                }
                other => bail!("a catalog project can't be made {other}"),
            }
        }
        let mut served = self.catalogs.lock().unwrap_or_else(|e| e.into_inner());
        (served.as_object_mut())
            .context("the served catalogs are not an object")?
            .insert(org.clone(), catalog);
        drop(served);
        if changes.contains(&(org.as_str(), "decides")) {
            let mut live = self.live.lock().unwrap_or_else(|e| e.into_inner());
            let now = sikemux_process::clock::epoch_ms();
            let at = sikemux_accounts::live::rfc3339(now);
            let changed = json!({ "type": "events", "events": [{ "id": now, "type": "orgs.changed", "at": at }] });
            live.retain_mut(|stream| send_live(stream, &changed).is_ok());
        }
        Ok(org)
    }
}

fn send_live(stream: &mut std::net::TcpStream, message: &Value) -> std::io::Result<()> {
    let text = message.to_string();
    // A final text frame. The length of anything over 125 bytes takes two more bytes.
    stream.write_all(&[0x81])?;
    match u8::try_from(text.len()) {
        Ok(len) if len < 126 => stream.write_all(&[len])?,
        _ => {
            stream.write_all(&[126])?;
            stream.write_all(&u16::try_from(text.len()).unwrap_or(u16::MAX).to_be_bytes())?;
        }
    }
    stream.write_all(text.as_bytes())
}

/// Welcomes a host's live connection and keeps it open with nothing to say, so the host counts
/// the server as reachable.
fn hold_live(
    mut stream: std::net::TcpStream,
    mut reader: BufReader<std::net::TcpStream>,
    key: &str,
) -> std::io::Result<()> {
    use aws_lc_rs::digest;
    let accept = base64::Engine::encode(
        &base64::engine::general_purpose::STANDARD,
        digest::digest(
            &digest::SHA1_FOR_LEGACY_USE_ONLY,
            format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11").as_bytes(),
        ),
    );
    write!(
        stream,
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
    )?;
    for message in [
        json!({ "type": "challenge", "nonce": "0".repeat(64), "expiresAt": "2100-01-01T00:00:00Z" }),
        json!({ "type": "ready", "latest": 0, "heartbeatMs": 3_600_000 }),
    ] {
        send_live(&mut stream, &message)?;
    }
    std::io::copy(&mut reader, &mut std::io::sink()).map(drop)
}

fn handle_recorded_http(
    stream: &mut std::net::TcpStream,
    auth: &Value,
    orgs: &Value,
    shares: &Mutex<Value>,
    profile: &Value,
    catalogs: &Mutex<Value>,
    held: &Mutex<Vec<std::net::TcpStream>>,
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
    let mut live_key = None;
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header)? == 0 || header == "\r\n" || header == "\n" {
            break;
        }
        if let Some((k, v)) = header.split_once(':') {
            if k.trim().eq_ignore_ascii_case("content-length") {
                content_len = v.trim().parse().unwrap_or(0);
            }
            if k.trim().eq_ignore_ascii_case("sec-websocket-key") {
                live_key = Some(v.trim().to_owned());
            }
        }
    }
    if let (("GET", "/v1/live"), Some(key)) = ((method, path), live_key) {
        let live = stream.try_clone()?;
        (held.lock().unwrap_or_else(|e| e.into_inner())).push(stream.try_clone()?);
        std::thread::spawn(move || hold_live(live, reader, &key));
        return Ok(());
    }
    let mut body = vec![0u8; content_len.min(1024 * 1024)];
    if !body.is_empty() {
        reader.read_exact(&mut body)?;
    }

    let catalog = (path.strip_prefix("/ee/v1/orgs/"))
        .and_then(|rest| rest.split_once('/'))
        .and_then(|(org, asked)| {
            let mut served = catalogs.lock().unwrap_or_else(|e| e.into_inner());
            let catalog = served.get_mut(org)?;
            match (method, asked) {
                ("GET", "catalog") => Some(catalog.clone()),
                ("GET", "directory") => catalog.get("directory").cloned(),
                ("GET", "project-requests") => {
                    Some(json!({ "orgId": org, "requests": catalog.get("requests") }))
                }
                ("POST", "project-requests") => {
                    let mut request = json!({
                        "id": "request_1",
                        "orgId": org,
                        "status": "pending",
                        "requestedByUserId": "user_edon",
                        "requestedByMemberId": "mem_edon",
                        "createdAt": sikemux_accounts::live::rfc3339(sikemux_process::clock::epoch_ms()),
                        "canDecide": false,
                    });
                    let asked = serde_json::from_slice::<Value>(&body).ok()?;
                    for (key, value) in asked.as_object()? {
                        let key = match key.as_str() {
                            "name" => "proposedName",
                            "slug" => "proposedSlug",
                            "repos" => "proposedRepos",
                            key => key,
                        };
                        request.as_object_mut()?.insert(key.into(), value.clone());
                    }
                    let requests = catalog.get_mut("requests")?.as_array_mut()?;
                    requests.push(request.clone());
                    Some(json!({ "request": request }))
                }
                ("POST", answered) => {
                    let (id, answer) =
                        (answered.strip_prefix("project-requests/")?).split_once('/')?;
                    let request = (catalog.get_mut("requests")?.as_array_mut()?.iter_mut())
                        .find(|request| request.get("id").and_then(Value::as_str) == Some(id))?;
                    request["status"] = json!(match answer {
                        "approve" => "approved",
                        "reject" => "rejected",
                        _ => "cancelled",
                    });
                    request["canDecide"] = json!(false);
                    request["decidedAt"] = json!("2026-12-27T09:00:00.000Z");
                    Some(json!({ "request": request }))
                }
                _ => None,
            }
        });
    let (status, payload) = match (method, path) {
        _ if catalog.is_some() => ("200 OK", serde_json::to_vec(&catalog).unwrap_or_default()),
        ("GET", path) if path.starts_with("/ee/v1/orgs/") && path.ends_with("/catalog") => {
            ("404 Not Found", b"{}".to_vec())
        }
        ("GET", "/v1/auth/config") => ("200 OK", serde_json::to_vec(auth).unwrap_or_default()),
        ("GET", "/v1/account/orgs") => {
            let mut orgs = orgs.clone();
            let served = catalogs.lock().unwrap_or_else(|e| e.into_inner());
            for org in (orgs.get_mut("orgs").and_then(Value::as_array_mut))
                .into_iter()
                .flatten()
            {
                let id = org["id"].as_str().unwrap_or_default();
                let role = served.get(id).and_then(|catalog| catalog.get("orgRole"));
                if role == Some(&json!("admin")) {
                    org["role"] = json!("admin");
                }
            }
            ("200 OK", serde_json::to_vec(&orgs).unwrap_or_default())
        }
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
        let mut link = self.link(core, name).await?;
        let project = hex::encode(sha2::Sha256::digest(known_by(origin).as_bytes()));
        for say in [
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
            join::send(&mut link.writer, &say).await?;
        }
        let heard = loop {
            match join::receive::<PeerHear>(&mut link.reader, Duration::from_secs(120)).await? {
                PeerHear::Board { .. }
                | PeerHear::Ack { .. }
                | PeerHear::AgentMessageAck { .. } => {}
                PeerHear::Answered { said, .. } => break Ok(said),
                PeerHear::NotAnswered { reason, .. } | PeerHear::Refused { reason } => {
                    break Err(anyhow!("{name}'s ask was not answered: {reason}"))
                }
                PeerHear::Gone => break Err(anyhow!("the project is not shared with {name}")),
            }
        };
        link.endpoint.close().await;
        heard
    }

    /// The org and member id of the teammate `name`.
    pub(super) fn member(&self, name: &str) -> anyhow::Result<(&str, &str)> {
        (self.members.iter())
            .find(|(known, _, _)| known == name)
            .map(|(_, org, member)| (org.as_str(), member.as_str()))
            .with_context(|| format!("the team has no teammate named {name}"))
    }

    /// `name` sends the core a work request, and hears whether it took it: `Err` holds why not,
    /// as when the person has yet to let `name` in.
    pub(super) async fn request_work(
        &self,
        core: &CoreClient,
        name: &str,
        asked: &WorkAsked,
    ) -> anyhow::Result<Result<(), String>> {
        let (org, member) = self.member(name)?;
        let link = self.link_v2(core, name).await?;
        let rid = request_id(name, &asked.title);
        let message = Box::new(PeerAgentMessage {
            message_id: format!("work:{rid}"),
            thread_id: format!("work:{rid}"),
            kind: PeerAgentMessageKind::WorkRequest,
            reply_to: None,
            from_org: org.to_owned(),
            from_org_slug: None,
            from_member: member.to_owned(),
            from_member_name: name.to_owned(),
            from_agent: asked.agent.clone().unwrap_or_default(),
            from_agent_cli: None,
            to_agent: None,
            project: ProjectBinding::ProjectUid(format!("org:{org}")),
            project_name: None,
            body: asked.title.clone(),
            work: Some(PeerWorkMeta {
                request_id: rid,
                title: asked.title.clone(),
                details: asked.details.clone(),
                project_key: String::new(),
                org_project_id: None,
                files: asked.files.clone(),
                pages: asked.pages.clone(),
                status: None,
                note: None,
                sender_host: Some(link.from.clone()),
            }),
            hop: 0,
            turn: 1,
            max_hops: None,
            max_turns: None,
            created_at_ms: sikemux_process::clock::epoch_ms(),
        });
        link.taken(PeerSay::AgentMessage { id: 1, message }).await
    }

    /// `name` sends the core a copy of a chat about the project known by `origin`, and hears
    /// whether it took it: `Err` holds why not, as when the person has yet to let `name` in.
    pub(super) async fn share_chat(
        &self,
        core: &CoreClient,
        origin: &str,
        name: &str,
        shared: &ChatShared,
    ) -> anyhow::Result<Result<(), String>> {
        let link = self.link(core, name).await?;
        let item = Box::new(GiveItemPayload {
            item_id: request_id(name, &shared.title),
            project_key: hex::encode(sha2::Sha256::digest(known_by(origin).as_bytes())),
            project_name: shared.project.clone(),
            kind: GiveItemKind::Chat,
            title: shared.title.clone(),
            note: shared.note.clone(),
            html: shared.html.clone(),
            image_b64: None,
            image_name: None,
            chat_baton: None,
            chat_transcript_tail: None,
        });
        link.taken(PeerSay::GiveItem { id: 1, item }).await
    }

    /// A teammate's agent says something to the person's agents in a team thread of a project the
    /// org shares, and hears whether the core took it.
    pub(super) async fn agent_chat(
        &self,
        core: &CoreClient,
        said: &AgentSaid<'_>,
    ) -> anyhow::Result<Result<(), String>> {
        let AgentSaid {
            name,
            agent,
            project,
            thread,
            body,
        } = *said;
        let (org, member) = self.member(name)?;
        let link = self.link_v2(core, name).await?;
        let key = request_id(thread, body);
        let message = Box::new(PeerAgentMessage {
            message_id: format!("chat:{key}"),
            thread_id: format!("thread:{}", request_id(name, thread)),
            kind: PeerAgentMessageKind::Chat,
            reply_to: None,
            from_org: org.to_owned(),
            from_org_slug: None,
            from_member: member.to_owned(),
            from_member_name: name.to_owned(),
            from_agent: agent.to_owned(),
            from_agent_cli: Some("claude".into()),
            to_agent: None,
            project: ProjectBinding::ProjectUid(project.to_owned()),
            project_name: None,
            body: body.to_owned(),
            work: None,
            hop: 1,
            turn: 1,
            max_hops: None,
            max_turns: None,
            created_at_ms: sikemux_process::clock::epoch_ms(),
        });
        link.taken(PeerSay::AgentMessage { id: 1, message }).await
    }

    /// `name` tells the core where a work request the person sent them stands.
    pub(super) async fn report_work(
        &self,
        core: &CoreClient,
        name: &str,
        title: &str,
        status: WorkRequestStatus,
        note: Option<String>,
    ) -> anyhow::Result<Result<(), String>> {
        let (org, member) = self.member(name)?;
        let link = self.link_v2(core, name).await?;
        let rid = request_id(name, title);
        let message = Box::new(PeerAgentMessage {
            message_id: format!("work-status:{rid}"),
            thread_id: format!("work:{rid}"),
            kind: PeerAgentMessageKind::WorkStatus,
            reply_to: None,
            from_org: org.to_owned(),
            from_org_slug: None,
            from_member: member.to_owned(),
            from_member_name: name.to_owned(),
            from_agent: String::new(),
            from_agent_cli: None,
            to_agent: None,
            project: ProjectBinding::ProjectUid(format!("org:{org}")),
            project_name: None,
            body: title.to_owned(),
            work: Some(PeerWorkMeta {
                request_id: rid,
                title: title.to_owned(),
                details: String::new(),
                project_key: String::new(),
                org_project_id: None,
                files: Vec::new(),
                pages: Vec::new(),
                status: Some(status),
                note,
                sender_host: Some(link.from.clone()),
            }),
            hop: 0,
            turn: 1,
            max_hops: None,
            max_turns: None,
            created_at_ms: sikemux_process::clock::epoch_ms(),
        });
        link.taken(PeerSay::AgentMessage { id: 1, message }).await
    }

    /// Opens a v2 peer link to the core as one of `name`'s hosts for typed A2A messages.
    async fn link_v2(&self, core: &CoreClient, name: &str) -> anyhow::Result<Link> {
        let (org, member) = self.member(name)?;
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
        let (mut writer, reader) = connection.open_bi().await?;
        let now = sikemux_process::clock::epoch_secs() as i64;
        let from = key.public().to_string();
        let mut ticket = PeerTicketV2 {
            v: 2,
            key_id: "dev-1".into(),
            from_org: org.to_owned(),
            to_org: org.to_owned(),
            project_scope: None,
            member: member.to_owned(),
            member_name: name.to_owned(),
            from: from.clone(),
            to: status.core_id,
            caps: vec![CAP_A2A.into()],
            // The epoch the recorded catalogs are on; an older ticket reads as revoked.
            revocation_epoch: 1,
            issued_at: now,
            expires_at: now + 300,
            signature: String::new(),
        };
        ticket.signature = hex::encode(
            self.signer
                .sign(sikemux_accounts::peer::ticket_v2_message(&ticket).as_bytes()),
        );
        join::send(&mut writer, &PeerSay::TicketV2 { ticket }).await?;
        Ok(Link {
            endpoint,
            writer,
            reader,
            from,
        })
    }

    /// Opens the peer link to the core as one of `name`'s hosts, and shows its ticket.
    async fn link(&self, core: &CoreClient, name: &str) -> anyhow::Result<Link> {
        let (org, member) = self.member(name)?;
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
        let (mut writer, reader) = connection.open_bi().await?;
        let now = sikemux_process::clock::epoch_secs() as i64;
        let from = key.public().to_string();
        let mut ticket = PeerTicket {
            v: 1,
            key_id: "dev-1".into(),
            org: org.to_owned(),
            member: member.to_owned(),
            member_name: name.to_owned(),
            from: from.clone(),
            to: status.core_id,
            issued_at: now,
            expires_at: now + 300,
            signature: String::new(),
        };
        ticket.signature = hex::encode(
            self.signer
                .sign(sikemux_accounts::peer::ticket_message(&ticket).as_bytes()),
        );
        join::send(&mut writer, &PeerSay::Ticket { ticket }).await?;
        Ok(Link {
            endpoint,
            writer,
            reader,
            from,
        })
    }
}

/// What a teammate's agent says in team thread `thread`, about the org project `project`.
pub(super) struct AgentSaid<'a> {
    pub(super) name: &'a str,
    pub(super) agent: &'a str,
    pub(super) project: &'a str,
    pub(super) thread: &'a str,
    pub(super) body: &'a str,
}

/// What a teammate asks for in a work request.
pub(super) struct WorkAsked {
    pub(super) title: String,
    pub(super) details: String,
    pub(super) agent: Option<String>,
    pub(super) files: Vec<String>,
    pub(super) pages: Vec<ForwardedPageBlob>,
}

/// A chat a teammate sends a copy of, as their core wrote it out.
pub(super) struct ChatShared {
    pub(super) project: String,
    pub(super) title: String,
    pub(super) note: Option<String>,
    pub(super) html: String,
}

/// Where a scene says a work request stands, with the task it became.
pub(super) fn work_status(stage: &str, task: Option<u64>) -> anyhow::Result<WorkRequestStatus> {
    Ok(match stage {
        "accepted" => WorkRequestStatus::Accepted { task_id: task },
        "declined" => WorkRequestStatus::Declined,
        "done" => WorkRequestStatus::Done { task_id: task },
        other => bail!("a work request is accepted, declined or done, not {other}"),
    })
}

/// The same id each time a scene runs, for the request `name` and `title` make.
pub(super) fn request_id(name: &str, title: &str) -> String {
    let digest = sha2::Sha256::digest(format!("{name}\n{title}").as_bytes());
    hex::encode(digest.get(..16).unwrap_or_default())
}

/// One peer link to the core, open as a teammate's host.
struct Link {
    endpoint: Endpoint,
    writer: iroh::endpoint::SendStream,
    reader: iroh::endpoint::RecvStream,
    /// The host the link's ticket is from.
    from: String,
}

impl Link {
    /// Sends `say` and closes the link on the core's word of whether it took it.
    async fn taken(mut self, say: PeerSay) -> anyhow::Result<Result<(), String>> {
        join::send(&mut self.writer, &say).await?;
        let heard = loop {
            match join::receive::<PeerHear>(&mut self.reader, Duration::from_secs(60)).await? {
                PeerHear::Ack { ok: true, .. }
                | PeerHear::AgentMessageAck {
                    status: AgentDeliveryStatus::Delivered | AgentDeliveryStatus::QueuedPullOnly,
                    ..
                } => break Ok(()),
                PeerHear::Ack { reason, .. } | PeerHear::AgentMessageAck { reason, .. } => {
                    break Err(reason.unwrap_or_default())
                }
                PeerHear::Refused { reason } => break Err(reason),
                _ => {}
            }
        };
        self.endpoint.close().await;
        Ok(heard)
    }
}

/// What the accounts server knows a project by, for the remote the film gives every project.
fn known_by(origin: &str) -> &str {
    let address = origin.split_once("://").map_or(origin, |(_, rest)| rest);
    address.strip_suffix(".git").unwrap_or(address)
}
