//! The film's Sikemux account and its other hosts: a local accounts API that every film core
//! signs in to by code as a person would, and throwaway cores of their own on that account.

use super::*;
use aws_lc_rs::signature::Ed25519KeyPair;
use base64::Engine as _;
use iroh::endpoint::presets;
use iroh::{Endpoint, EndpointAddr, PublicKey, SecretKey};
use sikemux_client::join::{self, JoinHello, JoinReply};
use sikemux_corekit::join::ticket_message;
use sikemux_process::command::ChildStdout;
use sikemux_wire::accounts::protocol::JoinTicket;
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader};

const VECTOR: &str = include_str!("../../../server/protocol/vectors/join.json");

/// Leaves the join vector's signing key where a debug core reads its accounts server's from, so
/// the core under `home` trusts tickets signed with it, and hands back the key as PEM.
pub(super) fn trust_join_key(home: &Path) -> anyhow::Result<String> {
    let dev = home.join(".config/sikemux/dev");
    std::fs::create_dir_all(&dev)?;
    let pem = join_key()?;
    std::fs::write(dev.join("join-signing-key.pem"), &pem)?;
    Ok(pem)
}

fn join_key() -> anyhow::Result<String> {
    of_vector("privateKeyPem")
}

fn of_vector(field: &str) -> anyhow::Result<String> {
    (serde_json::from_str::<Value>(VECTOR)?)
        .get(field)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| anyhow!("the join vector has no {field}"))
}

/// What the accounts server at `origin` says of itself, with the key its tickets are signed by.
pub(super) fn auth_config(origin: &str) -> anyhow::Result<Value> {
    Ok(json!({
        "provider": "clerk",
        "apiOrigin": origin,
        "appOrigin": origin,
        "clerk": {},
        "joinKeyId": "dev-1",
        "joinPublicKey": of_vector("publicKey")?,
    }))
}

/// Signs tickets the way the accounts server of a core that trusts the join vector's key does.
pub(super) fn ticket_signer(pem: &str) -> anyhow::Result<Ed25519KeyPair> {
    let der = (pem.lines())
        .filter(|line| !line.starts_with("-----"))
        .collect::<String>();
    Ed25519KeyPair::from_pkcs8_maybe_unchecked(
        &base64::engine::general_purpose::STANDARD.decode(der)?,
    )
    .map_err(|_| anyhow!("the join vector's key does not read"))
}

/// Has a device named `name` join the host behind `client` with a ticket from its account, and
/// hands back the device's key.
async fn join_by_ticket(
    client: &CoreClient,
    signer: &Ed25519KeyPair,
    name: &str,
    platform: &str,
) -> anyhow::Result<String> {
    let status = client.remote_status().await?;
    let key = SecretKey::generate();
    let now = sikemux_process::clock::epoch_secs() as i64;
    let mut ticket: JoinTicket = serde_json::from_value(json!({
        "v": 1,
        "keyId": "dev-1",
        "account": status.owner,
        "host": status.core_id,
        "phone": key.public().to_string(),
        "issuedAt": now,
        "expiresAt": now + 600,
        "signature": "",
    }))?;
    ticket.signature = hex::encode(signer.sign(ticket_message(&ticket).as_bytes()).as_ref());
    let host: PublicKey = status.core_id.parse()?;
    let addr = (status.addresses.iter())
        .filter_map(|address| address.parse::<std::net::SocketAddr>().ok())
        .fold(EndpointAddr::new(host), EndpointAddr::with_ip_addr);
    let endpoint = Endpoint::builder(presets::Minimal)
        .secret_key(key.clone())
        .bind()
        .await?;
    let hello = JoinHello {
        ticket,
        name: name.to_owned(),
        platform: platform.to_owned(),
    };
    let reply = join::join(&endpoint, addr, &hello).await?;
    endpoint.close().await;
    match reply {
        JoinReply::Allowed { .. } => Ok(key.public().to_string()),
        other => Err(anyhow!("{name} did not join: {other:?}")),
    }
}

/// The accounts API the film's cores sign in to, as the person the world's `sikemuxAccount` names
/// (see `server/api/dev/film-account.ts`).
pub(super) struct Account {
    child: Child,
    input: Option<ChildStdin>,
    output: BufReader<ChildStdout>,
    pub(super) api: String,
    /// Where each core listens, by its key, for every config folder that dials them.
    addresses: BTreeMap<String, Vec<String>>,
    folders: Vec<PathBuf>,
}

impl Account {
    pub(super) fn start(work: &Path, world: &Value) -> anyhow::Result<Self> {
        let server = Path::new(env!("CARGO_MANIFEST_DIR")).join("../server/api");
        let mut child = sikemux_process::user_environment::command("node")
            .arg(server.join("dev/film-account.ts"))
            .arg(work.join("account"))
            .arg(world.to_string())
            .current_dir(&server)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(std::fs::File::create(work.join("account.log"))?)
            .spawn()
            .context("starting the film's accounts API with node")?;
        let input = child.stdin.take();
        let mut output = BufReader::new(
            (child.stdout.take()).ok_or_else(|| anyhow!("the accounts API has no output"))?,
        );
        let mut line = String::new();
        output.read_line(&mut line)?;
        let started: Value = serde_json::from_str(&line).with_context(|| {
            format!(
                "the accounts API did not start; see {}",
                work.join("account.log").display()
            )
        })?;
        Ok(Self {
            child,
            input,
            output,
            api: (started.get("api").and_then(Value::as_str))
                .ok_or_else(|| anyhow!("the accounts API named no address"))?
                .to_owned(),
            addresses: BTreeMap::new(),
            folders: vec![sikemux_process::paths::config_dir()
                .ok_or_else(|| anyhow!("the film has no config folder"))?],
        })
    }

    /// Readies a core under `home` to sign in here: it trusts the API's tickets and dials the
    /// film's other cores where they listen, as test cores have no relay to meet through.
    pub(super) fn prepare(&mut self, home: &Path) -> anyhow::Result<()> {
        trust_join_key(home)?;
        self.folders.push(home.join(".config/sikemux"));
        Ok(())
    }

    /// Signs the core behind `client` in by code, approving the code as the person or as stand-in
    /// `person`, and names it `name` on the account, never this computer's own name.
    pub(super) fn sign_in(
        &mut self,
        runtime: &tokio::runtime::Runtime,
        client: &CoreClient,
        data: &Path,
        name: &str,
        person: Option<&str>,
    ) -> anyhow::Result<()> {
        let shown = runtime.block_on(client.call("accountSignInByCode", json!({})))?;
        let code = (shown.get("code"))
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("signing in by code gave no code"))?;
        let approve = match person {
            Some(person) => format!("approve {code} {person}"),
            None => format!("approve {code}"),
        };
        self.tell(&approve, &format!("approved {code}"))?;
        runtime.block_on(client.call("accountSignInFinish", json!({})))?;
        let status = listening(runtime, client)?;
        name_on_account(runtime, client, &status.core_id, data, name)?;
        self.addresses.insert(status.core_id, status.addresses);
        let named = serde_json::to_string(&self.addresses)?;
        for folder in &self.folders {
            std::fs::create_dir_all(folder.join("dev"))?;
            std::fs::write(folder.join("dev/host-addresses.json"), &named)?;
        }
        Ok(())
    }
}

impl Account {
    /// Sends the accounts API one line of its input and waits for it to say `done`.
    pub(super) fn tell(&mut self, line: &str, done: &str) -> anyhow::Result<()> {
        let input = (self.input.as_mut()).ok_or_else(|| anyhow!("the accounts API stopped"))?;
        writeln!(input, "{line}")?;
        let mut said = String::new();
        self.output.read_line(&mut said)?;
        if said.trim() != done {
            bail!("the accounts API did not do `{line}`: {said}");
        }
        Ok(())
    }
}

impl Drop for Account {
    fn drop(&mut self) {
        self.input.take();
        let _ = self.child.wait();
    }
}

pub(super) struct Linked {
    pub(super) name: String,
    core: Child,
    client: CoreClient,
    _events: Box<dyn std::any::Any>,
    socket: PathBuf,
    claude: PathBuf,
    work: PathBuf,
    /// Its copy of the film's last project.
    pub(super) project: Option<PathBuf>,
    frozen: bool,
}

/// Waits for the core at `socket` to answer.
pub(super) fn connect(
    runtime: &tokio::runtime::Runtime,
    socket: &Path,
) -> anyhow::Result<(CoreClient, Box<dyn std::any::Any>)> {
    let started = Instant::now();
    loop {
        match runtime.block_on(CoreClient::connect(socket)) {
            Ok((client, events)) => return Ok((client, Box::new(events))),
            Err(error) if started.elapsed() > Duration::from_secs(30) => {
                bail!("the core never answered at {}: {error}", socket.display())
            }
            Err(_) => std::thread::sleep(Duration::from_millis(100)),
        }
    }
}

fn listening(
    runtime: &tokio::runtime::Runtime,
    client: &CoreClient,
) -> anyhow::Result<sikemux_wire::protocol::RemoteStatus> {
    let started = Instant::now();
    loop {
        let status = runtime.block_on(client.remote_status())?;
        if !status.addresses.is_empty() && !status.core_id.is_empty() {
            return Ok(status);
        }
        if started.elapsed() > Duration::from_secs(30) {
            bail!("a core's remote access never listened");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// A core notes the name it sent in the folder of the accounts server it sent it to.
fn sent_its_name(data: &Path) -> bool {
    std::fs::read_dir(data.join("servers")).is_ok_and(|servers| {
        servers
            .flatten()
            .any(|server| server.path().join("account-host-name").exists())
    })
}

/// Renames the core on the account once its first name check has sent the computer's name,
/// since a rename before that check is taken back.
fn name_on_account(
    runtime: &tokio::runtime::Runtime,
    client: &CoreClient,
    key: &str,
    data: &Path,
    name: &str,
) -> anyhow::Result<()> {
    let started = Instant::now();
    while !sent_its_name(data) {
        if started.elapsed() > Duration::from_secs(30) {
            bail!("the core signed in as {name} never sent its own name to the account");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    runtime.block_on(client.call("renameAccountDevice", json!({ "key": key, "name": name })))?;
    Ok(())
}

impl World {
    /// Starts host `name` on the film's account, with a copy of the last project, signed in as
    /// the person or as stand-in `person`.
    pub(super) fn link_host(&mut self, name: &str, person: Option<&str>) -> anyhow::Result<()> {
        let work = self.work.join("hosts").join(name);
        let home = work.join("home");
        let claude = home.join(".claude");
        for folder in [&claude, &work.join("data")] {
            std::fs::create_dir_all(folder)?;
        }
        let account =
            (self.account.as_mut()).ok_or_else(|| anyhow!("the film is not signed in"))?;
        account.prepare(&home)?;
        let api = account.api.clone();
        std::fs::write(home.join(".zshrc"), super::world::PROMPT)?;
        let socket = work.join("core.sock");
        let log = std::fs::File::create(work.join("core.log"))?;
        let mut command = super::world::core_command(&self.core_program, &self.work.join("bin"));
        command
            .arg("core")
            .arg("--socket")
            .arg(&socket)
            .arg("--data-dir")
            .arg(work.join("data"))
            .arg("--cli-endpoint")
            .arg(work.join("cli.json"))
            .arg("--throwaway")
            .env("HOME", &home)
            .env(sikemux_process::vars::API_URL, api)
            .env_remove(sikemux_process::vars::CONFIG_DIR)
            .env("SIKEMUX_CORE_SOCKET", &socket)
            .env(sikemux_process::vars::AGENT_SEARCH, "path")
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log);
        let core = sikemux_process::spawn_tree(&mut command)
            .with_context(|| format!("starting host {name}"))?;
        let (client, events) = connect(&self.runtime, &socket)?;
        let profile = json!({
            "id": "builtin-claude", "provider": "claude", "accent": "#d97757", "name": "Claude",
            "executablePath": self.claude_program, "configPath": claude,
        });
        self.runtime
            .block_on(client.call("setAgentAccounts", json!({ "profiles": [profile] })))?;
        let mut linked = Linked {
            name: name.to_owned(),
            core,
            client,
            _events: events,
            socket,
            claude,
            work,
            project: None,
            frozen: false,
        };
        if let Some((project, path)) = self.project.clone() {
            let copy = linked.work.join("projects").join(&project);
            std::fs::create_dir_all(linked.work.join("projects"))?;
            let copied = sikemux_process::user_environment::command("cp")
                .arg("-R")
                .arg(&path)
                .arg(&copy)
                .status()?;
            if !copied.success() {
                bail!("could not copy {project} to {name}");
            }
            self.runtime.block_on(linked.client.call(
                "addProject",
                json!({ "id": project, "name": project, "path": copy }),
            ))?;
            linked.project = Some(sikemux_process::files::real_path(&copy)?);
        }
        let account =
            (self.account.as_mut()).ok_or_else(|| anyhow!("the film is not signed in"))?;
        account.sign_in(
            &self.runtime,
            &linked.client,
            &linked.work.join("data"),
            name,
            person,
        )?;
        self.linked.push(linked);
        Ok(())
    }

    /// Gives host `name` a project of its own, `project`, cloned from `remote`, so the rail
    /// lists it apart from any of the same name here.
    pub(super) fn project_on_host(
        &mut self,
        name: &str,
        project: &str,
        remote: &str,
    ) -> anyhow::Result<()> {
        let home = self.home.clone();
        let linked = (self.linked.iter_mut())
            .find(|linked| linked.name == name)
            .ok_or_else(|| anyhow!("no host named {name}"))?;
        let path = linked.work.join("projects").join(project);
        std::fs::create_dir_all(&path)?;
        std::fs::write(path.join("README.md"), format!("# {project}\n"))?;
        for words in [
            &["init", "-q", "-b", "main"][..],
            &["remote", "add", "origin", remote],
            &["add", "README.md"],
            &["commit", "-q", "-m", "Start"],
        ] {
            let done = sikemux_process::user_environment::command("git")
                .args(["-c", "user.name=edon", "-c", "user.email=edon@acme.dev"])
                .args(words)
                .current_dir(&path)
                .env("HOME", &home)
                .stdout(Stdio::null())
                .status()?;
            if !done.success() {
                bail!("git {} failed on {name}", words.join(" "));
            }
        }
        self.runtime.block_on(linked.client.call(
            "addProject",
            json!({ "id": project, "name": project, "path": path }),
        ))?;
        linked.project = Some(sikemux_process::files::real_path(&path)?);
        Ok(())
    }

    /// Starts a chat titled `title` on host `name`, in its last project.
    pub(super) fn chat_on_host(&self, name: &str, title: &str) -> anyhow::Result<()> {
        let linked = (self.linked.iter())
            .find(|linked| linked.name == name)
            .ok_or_else(|| anyhow!("no host named {name}"))?;
        let project = (linked.project.as_ref())
            .and_then(|path| path.file_name())
            .map(|file| file.to_string_lossy().into_owned())
            .ok_or_else(|| anyhow!("{name} holds no project; add one before the chat"))?;
        let (chat, _) = self.runtime.block_on(linked.client.start_chat(
            "claude:builtin-claude".to_owned(),
            project,
            None,
        ))?;
        self.runtime.block_on(linked.client.call(
            "updateAgent",
            json!({ "agentId": chat, "patch": { "title": title, "renamed": true } }),
        ))?;
        Ok(())
    }

    /// Signs host `name`'s Claude in, so a worker a chat here asks for can start there.
    pub(super) fn claude_on_host(&self, name: &str) -> anyhow::Result<()> {
        let linked = (self.linked.iter())
            .find(|linked| linked.name == name)
            .ok_or_else(|| anyhow!("no host named {name}"))?;
        std::fs::write(
            linked.claude.join("fake-account.json"),
            json!({ "loggedIn": true, "authMethod": "claude.ai", "subscriptionType": "max" })
                .to_string(),
        )?;
        std::fs::write(
            linked.claude.join(".claude.json"),
            super::world::signed_in(name, None),
        )?;
        self.runtime
            .block_on(linked.client.call("forgetAgentStatus", json!({})))?;
        Ok(())
    }

    /// Saves a Claude chat titled `title` in the last project, on host `name` or `here`.
    pub(super) fn save_chat_on(&self, name: &str, title: &str) -> anyhow::Result<()> {
        let (claude, path, first) = match name {
            "here" => (
                &self.claude,
                sikemux_process::files::real_path(&self.project()?.1)?,
                500,
            ),
            name => {
                let (at, linked) = (self.linked.iter().enumerate())
                    .find(|(_, linked)| linked.name == name)
                    .ok_or_else(|| anyhow!("no host named {name}"))?;
                let path = (linked.project.clone())
                    .ok_or_else(|| anyhow!("{name} holds no project; add one before the host"))?;
                (&linked.claude, path, 700 + 20 * at)
            }
        };
        let saved = saved_on(claude, &path);
        save_transcript(claude, &path, first + saved, title, 2 + 60 * saved as u64)
    }

    /// Has a device join host `name` as one on its account does, and the person remove it if it
    /// `left`.
    pub(super) fn join_device(
        &self,
        name: &str,
        device: &str,
        platform: &str,
        left: bool,
    ) -> anyhow::Result<()> {
        let client = self.client_on(name)?;
        let signer = ticket_signer(&join_key()?)?;
        self.runtime.block_on(async {
            let key = join_by_ticket(client, &signer, device, platform).await?;
            if left {
                client.revoke_device(key).await?;
            }
            Ok(())
        })
    }

    /// Has the accounts API set the person's `role` in org `org`, its `plan` or `policy`, or
    /// bring a stand-in `member` into it.
    pub(super) fn org_change(&mut self, what: &str, value: &str, org: &str) -> anyhow::Result<()> {
        let account =
            (self.account.as_mut()).ok_or_else(|| anyhow!("the film is not signed in"))?;
        account.tell(&format!("{what} {value} {org}"), &format!("done {value}"))
    }

    /// On host `name`, shares its copy of the scene's project with org `org`, once that host
    /// knows the org, as its person taps Share.
    pub(super) fn org_share(&self, org: &str, name: &str) -> anyhow::Result<()> {
        let client = self.client_on(name)?;
        let project = self.project_on(name)?.to_string_lossy().into_owned();
        let mut last = format!("{name} never heard of {org}");
        for _ in 0..300 {
            let vaults = self.runtime.block_on(client.call("orgVaults", json!({})))?;
            let known =
                (vaults.as_array().into_iter().flatten()).find(|vault| vault["name"] == org);
            if let Some(vault) = known {
                let params = json!({ "project": project, "org": vault["org"] });
                match self.runtime.block_on(client.call("shareProject", params)) {
                    Ok(_) => return Ok(()),
                    Err(error) => last = error.to_string(),
                }
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        bail!("{project} was never shared with {org}: {last}")
    }

    fn project_on(&self, name: &str) -> anyhow::Result<PathBuf> {
        Ok(match name {
            "here" => self.project()?.1.clone(),
            name => (self.linked.iter())
                .find(|linked| linked.name == name)
                .and_then(|linked| linked.project.clone())
                .ok_or_else(|| anyhow!("{name} holds no project; add one before the host"))?,
        })
    }

    fn client_on(&self, name: &str) -> anyhow::Result<&CoreClient> {
        Ok(match name {
            "here" => &self.client,
            name => {
                &(self.linked.iter())
                    .find(|linked| linked.name == name)
                    .ok_or_else(|| anyhow!("no host named {name}"))?
                    .client
            }
        })
    }

    /// On host `name`, adds rule `text` to the project's own store and moves it to the org's,
    /// as a member taps the move offer, once that host knows the project is shared.
    pub(super) fn org_move(&self, name: &str, text: &str) -> anyhow::Result<()> {
        let client = self.client_on(name)?;
        let project = self.project_on(name)?.to_string_lossy().into_owned();
        let entry = json!({ "kind": "rule", "text": text, "goal": null, "sensitive": false,
            "store": "project" });
        self.runtime
            .block_on(client.call("memoryAdd", json!({ "project": project, "entry": entry })))?;
        for _ in 0..300 {
            let view = self
                .runtime
                .block_on(client.call("memory", json!({ "project": project })))?;
            if stores(&view).any(|store| store.get("store") == Some(&json!("org"))) {
                let id = rules_in(&view, "project")
                    .find(|rule| rule.get("text") == Some(&json!(text)))
                    .and_then(|rule| rule.get("id")?.as_u64())
                    .ok_or_else(|| anyhow!("{name} did not keep the rule {text}"))?;
                let params = json!({ "project": project, "id": id, "store": "org" });
                self.runtime.block_on(client.call("memoryUpdate", params))?;
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        bail!("{name} never saw the project shared with an org")
    }

    /// Waits until host `name` reads rule `text` in the org's store and no longer in the
    /// project's own, as a moved rule an admin kept arrives.
    pub(super) fn org_holds(&self, name: &str, text: &str) -> anyhow::Result<()> {
        let client = self.client_on(name)?;
        let (project, _) = self.project()?.clone();
        let mut view = Value::Null;
        for _ in 0..600 {
            view = self
                .runtime
                .block_on(client.call("memory", json!({ "project": project })))?;
            let has =
                |store| rules_in(&view, store).any(|rule| rule.get("text") == Some(&json!(text)));
            if has("org") && !has("project") {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        bail!("{name} never held {text} in the org's rules alone: {view}")
    }

    /// Saves a key to `provider` in org `org`'s vault from host `name` or `here`, once that
    /// host may write there.
    pub(super) fn org_key(&self, name: &str, org: &str, provider: &str) -> anyhow::Result<()> {
        let client = self.client_on(name)?;
        for _ in 0..300 {
            let vaults = self.runtime.block_on(client.call("orgVaults", json!({})))?;
            let writable = (vaults.as_array().into_iter().flatten())
                .find(|vault| vault["name"] == org && vault["writes"] == true);
            if let Some(vault) = writable {
                let params =
                    json!({ "org": vault["org"], "provider": provider, "key": "sk-film-0000" });
                self.runtime
                    .block_on(client.call("orgModelKeyAdd", params))?;
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        bail!("{name} never could write to {org}'s vault")
    }

    /// Stops host `name` answering, as a computer that went to sleep.
    pub(super) fn freeze(&mut self, name: &str) -> anyhow::Result<()> {
        let linked = (self.linked.iter_mut())
            .find(|linked| linked.name == name)
            .ok_or_else(|| anyhow!("no host named {name}"))?;
        if !pause(&linked.core, true) {
            bail!("could not stop {name}");
        }
        linked.frozen = true;
        Ok(())
    }
}

/// Stops or resumes a host's core, as a computer going to sleep or waking.
#[cfg(unix)]
fn pause(core: &Child, paused: bool) -> bool {
    let signal = if paused { libc::SIGSTOP } else { libc::SIGCONT };
    // SAFETY: kill only sends a signal to the process this film started.
    unsafe { libc::kill(core.id() as i32, signal) == 0 }
}

#[cfg(not(unix))]
fn pause(_core: &Child, _paused: bool) -> bool {
    false
}

impl Drop for Linked {
    fn drop(&mut self) {
        if self.frozen {
            pause(&self.core, false);
        }
        sikemux_process::terminate_tree(self.core.id(), true);
        let _ = self.core.wait();
        let _ = std::fs::remove_file(&self.socket);
    }
}

fn stores(view: &Value) -> impl Iterator<Item = &Value> {
    (view.get("stores").and_then(Value::as_array).into_iter()).flatten()
}

fn rules_in<'a>(view: &'a Value, store: &'a str) -> impl Iterator<Item = &'a Value> {
    stores(view)
        .filter(move |shown| shown.get("store").and_then(Value::as_str) == Some(store))
        .flat_map(|shown| (shown.get("rules").and_then(Value::as_array).into_iter()).flatten())
        .filter_map(|listed| listed.get("rule"))
}

fn claude_project_dir(root: &Path, cwd: &str) -> PathBuf {
    let mut name = String::new();
    for c in cwd.chars() {
        if c.is_ascii_alphanumeric() {
            name.push(c);
        } else {
            name.extend(std::iter::repeat_n('-', c.len_utf16()));
        }
    }
    root.join("projects").join(name)
}

fn saved_on(claude: &Path, path: &Path) -> usize {
    std::fs::read_dir(claude_project_dir(claude, &path.to_string_lossy()))
        .map(Iterator::count)
        .unwrap_or(0)
}

/// Writes the transcript of a chat titled `title` in `path`, last touched `minutes` ago.
pub(super) fn save_transcript(
    claude: &Path,
    path: &Path,
    seed: usize,
    title: &str,
    minutes: u64,
) -> anyhow::Result<()> {
    let transcripts = claude_project_dir(claude, &path.to_string_lossy());
    std::fs::create_dir_all(&transcripts)?;
    let session = session_id(seed);
    let file = transcripts.join(format!("{session}.jsonl"));
    let lines = [
        json!({ "type": "user", "uuid": session_id(seed + 100), "sessionId": session, "cwd": path,
            "message": { "role": "user", "content": [{ "type": "text", "text": title }] } }),
        json!({ "type": "custom-title", "customTitle": title, "sessionId": session }),
    ];
    std::fs::write(
        &file,
        lines
            .iter()
            .map(|line| format!("{line}\n"))
            .collect::<String>(),
    )?;
    sikemux_process::user_environment::command("touch")
        .args(["-A", &format!("-{:02}{:02}00", minutes / 60, minutes % 60)])
        .arg(&file)
        .status()?;
    Ok(())
}
