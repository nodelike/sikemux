//! The models, efforts and modes OpenCode offers, read from its server, as the rows its ACP
//! session would show.

use std::path::Path;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::acp::pickers;
use crate::sessions::opencode_server::{start_gate, Client, Refused, Server};

const PLUGIN_WAIT: Duration = Duration::from_secs(30);
const PLUGIN_POLL: Duration = Duration::from_millis(100);

/// What OpenCode runs a model at when no effort is picked: the provider's own default.
pub const DEFAULT_EFFORT: &str = "default";
pub const EFFORT_ID: &str = "effort";
pub const MODE_ID: &str = "mode";
const EFFORT_NAME: &str = "Effort";
const EFFORT_ABOUT: &str = "Available effort levels for this model";
/// The mode a session starts in, OpenCode's agent that does the work.
pub const BUILD: &str = "build";

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Listed {
    id: String,
    #[serde(rename = "providerID")]
    provider_id: String,
    name: Option<String>,
    #[serde(default)]
    enabled: bool,
    #[serde(default)]
    variants: Vec<Variant>,
    #[serde(default)]
    limit: Limit,
}

#[derive(Clone, Serialize, Deserialize)]
struct Variant {
    id: String,
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Limit {
    #[serde(default)]
    context: u64,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Mode {
    id: String,
    name: Option<String>,
    description: Option<String>,
    mode: String,
    #[serde(default)]
    hidden: bool,
    #[serde(default)]
    permissions: Vec<Value>,
}

impl Listed {
    fn value(&self) -> String {
        format!("{}/{}", self.provider_id, self.id)
    }

    fn efforts(&self) -> Vec<&str> {
        let mut efforts: Vec<&str> = self
            .variants
            .iter()
            .map(|variant| variant.id.as_str())
            .collect();
        if !efforts.is_empty() {
            efforts.push(DEFAULT_EFFORT);
        }
        efforts
    }
}

/// A model as OpenCode names it in a session: its provider, its own id and the effort.
pub fn model_ref(value: &str, effort: Option<&str>) -> Option<Value> {
    let (provider, id) = value.split_once('/')?;
    Some(match effort {
        Some(effort) => json!({ "providerID": provider, "id": id, "variant": effort }),
        None => json!({ "providerID": provider, "id": id }),
    })
}

/// A model reference OpenCode sent, as the model picker's value and the effort.
pub fn read_ref(model: &Value) -> Option<(String, Option<String>)> {
    let provider = model["providerID"].as_str()?;
    let id = model["id"].as_str()?;
    Some((
        format!("{provider}/{id}"),
        model["variant"].as_str().map(str::to_owned),
    ))
}

/// What a server offers to pick.
#[derive(Clone, Serialize, Deserialize)]
pub struct Catalog {
    listed: Vec<Listed>,
    default: Option<String>,
    modes: Vec<Mode>,
}

impl Catalog {
    async fn read_models(client: &Client) -> Result<Vec<Listed>, Refused> {
        let listed = client.get("/api/model").await?;
        let mut listed: Vec<Listed> = serde_json::from_value(listed).map_err(|error| Refused {
            status: Some(200),
            message: format!("OpenCode listed its models in a shape Sikemux cannot read: {error}"),
        })?;
        listed.retain(|model| model.enabled);
        Ok(listed)
    }

    /// OpenCode activates built-in plugins (including the free OpenCode provider) asynchronously
    /// after opening its HTTP socket, so `/api/model` on a cold start can transiently fail or
    /// arrive empty while model hydration finishes.
    async fn wait_for_models(client: &Client) -> Result<Vec<Listed>, String> {
        let deadline = Instant::now() + PLUGIN_WAIT;
        loop {
            match Self::read_models(client).await {
                Ok(listed) if !listed.is_empty() => return Ok(listed),
                Ok(listed) if Instant::now() >= deadline => return Ok(listed),
                Err(error) if error.status.is_some() || Instant::now() >= deadline => {
                    return Err(error.message);
                }
                Ok(_) | Err(_) => tokio::time::sleep(PLUGIN_POLL).await,
            }
        }
    }

    pub async fn read(client: &Client) -> Result<Self, String> {
        let mut listed = Self::wait_for_models(client).await?;
        if listed.is_empty() {
            return Err("OpenCode has no models it can run".to_owned());
        }
        let (default, modes) =
            tokio::try_join!(client.get("/api/model/default"), client.get("/api/agent"))
                .map_err(String::from)?;
        listed.sort_by(|a, b| (&a.provider_id, &a.name).cmp(&(&b.provider_id, &b.name)));
        Ok(Self {
            listed,
            default: serde_json::from_value::<Listed>(default)
                .ok()
                .map(|model| model.value()),
            modes: serde_json::from_value(modes).unwrap_or_default(),
        })
    }

    fn find(&self, model: &str) -> Option<&Listed> {
        self.listed.iter().find(|entry| entry.value() == model)
    }

    /// `wanted` when OpenCode has it, else the model it picks itself.
    pub fn model(&self, wanted: Option<&str>) -> String {
        wanted
            .filter(|model| self.find(model).is_some())
            .map(str::to_owned)
            .or_else(|| self.default.clone())
            .or_else(|| self.listed.first().map(Listed::value))
            .unwrap_or_default()
    }

    /// `wanted` when `model` takes it.
    pub fn effort(&self, model: &str, wanted: Option<&str>) -> Option<String> {
        let wanted = wanted?;
        self.find(model)?
            .efforts()
            .contains(&wanted)
            .then(|| wanted.to_owned())
    }

    /// The permission rules of the agent `mode` runs, as OpenCode built them from its own
    /// defaults and the person's config.
    pub fn permissions(&self, mode: &str) -> &[Value] {
        self.modes
            .iter()
            .find(|offered| offered.id == mode)
            .map_or(&[], |offered| &offered.permissions)
    }

    pub fn offers_mode(&self, mode: &str) -> bool {
        self.primary().any(|offered| offered.id == mode)
    }

    /// The context window of `model`, when OpenCode knows it.
    pub fn window(&self, model: &str) -> u64 {
        self.find(model).map_or(0, |entry| entry.limit.context)
    }

    fn primary(&self) -> impl Iterator<Item = &Mode> {
        self.modes
            .iter()
            .filter(|mode| mode.mode == "primary" && !mode.hidden)
    }

    /// The session's pickers, on `model` at `effort` in `mode`.
    pub fn rows(&self, model: &str, effort: Option<&str>, mode: Option<&str>) -> Value {
        let choices = self
            .listed
            .iter()
            .map(|entry| {
                let name = format!(
                    "{}/{}",
                    entry.provider_id,
                    entry.name.as_deref().unwrap_or(&entry.id)
                );
                pickers::with_efforts(
                    pickers::choice(&entry.value(), &name, None),
                    &entry.efforts(),
                    (!entry.variants.is_empty()).then_some(DEFAULT_EFFORT),
                )
            })
            .collect();
        let mut options = json!([pickers::with_effort_row(
            pickers::model_select(None, model, choices),
            EFFORT_ID,
            EFFORT_NAME,
            EFFORT_ABOUT,
        )]);
        pickers::fit_effort(&mut options);
        if let Some(effort) = effort {
            pickers::pick(&mut options, sikemux_fold::pickers::is_effort, effort);
        }
        let modes: Vec<Value> = self
            .primary()
            .map(|mode| {
                pickers::choice(
                    &mode.id,
                    mode.name.as_deref().unwrap_or(&mode.id),
                    mode.description.as_deref(),
                )
            })
            .collect();
        if let (Some(first), Some(rows)) = (modes.first(), options.as_array_mut()) {
            let offered = |id: &str| modes.iter().find(|choice| choice["value"] == id);
            let current = mode
                .and_then(offered)
                .or_else(|| offered(BUILD))
                .unwrap_or(first)["value"]
                .clone();
            rows.push(json!({
                "id": MODE_ID,
                "name": "Session Mode",
                "category": "mode",
                "type": "select",
                "currentValue": current,
                "options": modes,
            }));
        }
        options
    }
}

/// Asks a server started from `command` in `directory` what a chat there can run on, the
/// model picked first when OpenCode has it, at `effort` when that model takes it.
pub async fn read_options(
    command: sikemux_process::command::AsyncCommand,
    directory: &Path,
    model: Option<&str>,
    effort: Option<&str>,
) -> Result<Value, String> {
    let gate = start_gate().await;
    let mut server = Server::start_with(&gate, command, directory).await?;
    drop(gate);
    let client = (*server).clone();
    let catalog = tokio::select! {
        catalog = Catalog::read(&client) => catalog,
        exited = server.exited() => Err(exited),
    };
    server.close().await;
    let catalog = catalog?;
    let model = catalog.model(model);
    let effort = catalog.effort(&model, effort);
    Ok(catalog.rows(&model, effort.as_deref(), None))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn cold_start_waits_for_models_even_when_plugins_are_already_ready() {
        let _ = tokio_rustls::rustls::crypto::aws_lc_rs::default_provider().install_default();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let model_calls = Arc::new(AtomicUsize::new(0));
        let served_calls = model_calls.clone();

        let server = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let calls = served_calls.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let Ok(read) = socket.read(&mut buf).await else {
                        return;
                    };
                    let request = String::from_utf8_lossy(buf.get(..read).unwrap_or_default());
                    let path = request
                        .lines()
                        .next()
                        .and_then(|line| line.split_whitespace().nth(1))
                        .unwrap_or("/");
                    let body = match path {
                        "/api/plugin" => json!({ "data": [{ "id": "opencode-free" }] }),
                        "/api/model" => {
                            if calls.fetch_add(1, Ordering::SeqCst) < 2 {
                                json!({ "data": [] })
                            } else {
                                json!({
                                    "data": [{
                                        "id": "gpt-5-free",
                                        "providerID": "opencode",
                                        "name": "GPT-5 Free",
                                        "enabled": true,
                                    }]
                                })
                            }
                        }
                        "/api/model/default" => json!({
                            "data": {
                                "id": "gpt-5-free",
                                "providerID": "opencode",
                                "enabled": true,
                            }
                        }),
                        "/api/agent" => json!({
                            "data": [{
                                "id": "build",
                                "name": "Build",
                                "mode": "primary",
                            }]
                        }),
                        _ => json!({ "data": [] }),
                    }
                    .to_string();
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = socket.write_all(response.as_bytes()).await;
                });
            }
        });

        let client = Client::new(
            format!("http://{addr}"),
            "test-password".to_owned(),
            Path::new("/tmp"),
        );
        let catalog = Catalog::read(&client).await.unwrap();
        server.abort();

        assert_eq!(catalog.model(None), "opencode/gpt-5-free");
        assert!(model_calls.load(Ordering::SeqCst) >= 3);
    }

    #[tokio::test]
    async fn cold_start_retries_transient_transport_error_on_model_probe() {
        let _ = tokio_rustls::rustls::crypto::aws_lc_rs::default_provider().install_default();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let attempts = Arc::new(AtomicUsize::new(0));
        let served_attempts = attempts.clone();

        let server = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let attempts = served_attempts.clone();
                tokio::spawn(async move {
                    if attempts.fetch_add(1, Ordering::SeqCst) == 0 {
                        drop(socket);
                        return;
                    }
                    let mut buf = [0u8; 4096];
                    let Ok(read) = socket.read(&mut buf).await else {
                        return;
                    };
                    let request = String::from_utf8_lossy(buf.get(..read).unwrap_or_default());
                    let path = request
                        .lines()
                        .next()
                        .and_then(|line| line.split_whitespace().nth(1))
                        .unwrap_or("/");
                    let body = match path {
                        "/api/model" => json!({
                            "data": [{
                                "id": "gpt-5-free",
                                "providerID": "opencode",
                                "name": "GPT-5 Free",
                                "enabled": true,
                            }]
                        }),
                        "/api/model/default" => json!({
                            "data": {
                                "id": "gpt-5-free",
                                "providerID": "opencode",
                                "enabled": true,
                            }
                        }),
                        "/api/agent" => json!({
                            "data": [{
                                "id": "build",
                                "name": "Build",
                                "mode": "primary",
                            }]
                        }),
                        _ => json!({ "data": [] }),
                    }
                    .to_string();
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = socket.write_all(response.as_bytes()).await;
                });
            }
        });

        let client = Client::new(
            format!("http://{addr}"),
            "test-password".to_owned(),
            Path::new("/tmp"),
        );
        let catalog = Catalog::read(&client).await.unwrap();
        server.abort();

        assert_eq!(catalog.model(None), "opencode/gpt-5-free");
        assert!(attempts.load(Ordering::SeqCst) >= 2);
    }
}
