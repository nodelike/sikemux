use std::sync::atomic::{AtomicU64, Ordering};

use reqwest::header::{
    HeaderMap, HeaderName, HeaderValue, ACCEPT, AUTHORIZATION, CONTENT_TYPE, WWW_AUTHENTICATE,
};
use reqwest::{Client, Method, StatusCode};
use serde::Deserialize;
use serde_json::{json, Value};
use url::Url;

use super::http::{bearer_header_value, send_pinned};
use super::oauth::{parse_www_authenticate, AuthChallenge};
use super::schema::{hash_tool_schema, CachedTool, ToolAnnotations};

pub const MCP_PROTOCOL_VERSION: &str = "2025-11-25";
const HEADER_SESSION_ID: &str = "mcp-session-id";
const HEADER_PROTOCOL_VERSION: &str = "mcp-protocol-version";
const MAX_TOOL_PAGES: usize = 25;

static NEXT_RPC_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerIcon {
    pub src: String,
    #[serde(default)]
    pub mime_type: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct InitializedServer {
    pub session_id: Option<String>,
    pub server_name: Option<String>,
    pub server_version: Option<String>,
    pub icons: Vec<ServerIcon>,
}

#[derive(Debug)]
pub enum McpCallError {
    AuthRequired {
        status: u16,
        challenge: AuthChallenge,
        message: String,
    },
    SessionExpired,
    Transport(String),
    Protocol(String),
}

impl McpCallError {
    pub fn into_message(self) -> String {
        match self {
            Self::AuthRequired { message, .. } => message,
            Self::SessionExpired => "MCP session expired".into(),
            Self::Transport(msg) | Self::Protocol(msg) => msg,
        }
    }
}

pub async fn initialize(
    http: &Client,
    url: &Url,
    access_token: Option<&str>,
) -> Result<InitializedServer, McpCallError> {
    let params = json!({
        "protocolVersion": MCP_PROTOCOL_VERSION,
        "capabilities": {},
        "clientInfo": {
            "name": "Sikemux",
            "version": env!("CARGO_PKG_VERSION")
        }
    });
    let (result, session_id) =
        rpc_request(http, url, access_token, None, "initialize", params).await?;

    let _ = rpc_notify(
        http,
        url,
        access_token,
        session_id.as_deref(),
        "notifications/initialized",
        json!({}),
    )
    .await;

    let server_info = result.get("serverInfo");
    let server_name = server_info
        .and_then(|info| info.get("name"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let server_version = server_info
        .and_then(|info| info.get("version"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let icons = server_info
        .and_then(|info| info.get("icons"))
        .and_then(|v| serde_json::from_value::<Vec<ServerIcon>>(v.clone()).ok())
        .unwrap_or_default();

    Ok(InitializedServer {
        session_id,
        server_name,
        server_version,
        icons,
    })
}

pub async fn list_tools(
    http: &Client,
    url: &Url,
    access_token: Option<&str>,
    session_id: Option<&str>,
) -> Result<Vec<CachedTool>, McpCallError> {
    let mut cursor: Option<String> = None;
    let mut tools = Vec::new();
    let mut current_session = session_id.map(str::to_owned);

    for _page in 0..MAX_TOOL_PAGES {
        let params = match &cursor {
            Some(c) => json!({ "cursor": c }),
            None => json!({}),
        };
        let (result, new_session) = rpc_request(
            http,
            url,
            access_token,
            current_session.as_deref(),
            "tools/list",
            params,
        )
        .await?;
        if new_session.is_some() {
            current_session = new_session;
        }
        if let Some(items) = result.get("tools").and_then(Value::as_array) {
            for item in items {
                if let Some(tool) = parse_tool(item) {
                    tools.push(tool);
                }
            }
        }
        cursor = result
            .get("nextCursor")
            .and_then(Value::as_str)
            .filter(|c| !c.is_empty())
            .map(str::to_owned);
        if cursor.is_none() {
            break;
        }
    }

    Ok(tools)
}

pub async fn call_tool(
    http: &Client,
    url: &Url,
    access_token: Option<&str>,
    session_id: Option<&str>,
    tool_name: &str,
    arguments: Value,
) -> Result<(Value, Option<String>), McpCallError> {
    let args = if arguments.is_object() {
        arguments
    } else {
        json!({})
    };
    rpc_request(
        http,
        url,
        access_token,
        session_id,
        "tools/call",
        json!({ "name": tool_name, "arguments": args }),
    )
    .await
}

pub async fn close_session(http: &Client, url: &Url, access_token: Option<&str>, session_id: &str) {
    let Ok(mut headers) = base_headers(access_token, Some(session_id)) else {
        return;
    };
    headers.remove(CONTENT_TYPE);
    let _ = send_pinned(http, Method::DELETE, url, &headers, &[], None).await;
}

async fn rpc_notify(
    http: &Client,
    url: &Url,
    access_token: Option<&str>,
    session_id: Option<&str>,
    method: &str,
    params: Value,
) -> Result<(), McpCallError> {
    let body = serde_json::to_vec(&json!({
        "jsonrpc": "2.0",
        "method": method,
        "params": params,
    }))
    .map_err(|error| McpCallError::Transport(error.to_string()))?;
    let headers = base_headers(access_token, session_id).map_err(McpCallError::Transport)?;
    let _ = send_pinned(http, Method::POST, url, &headers, &[], Some(body))
        .await
        .map_err(McpCallError::Transport)?;
    Ok(())
}

async fn rpc_request(
    http: &Client,
    url: &Url,
    access_token: Option<&str>,
    session_id: Option<&str>,
    method: &str,
    params: Value,
) -> Result<(Value, Option<String>), McpCallError> {
    let id = NEXT_RPC_ID.fetch_add(1, Ordering::Relaxed);
    let payload = json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": method,
        "params": params,
    });
    let body =
        serde_json::to_vec(&payload).map_err(|error| McpCallError::Transport(error.to_string()))?;
    let headers = base_headers(access_token, session_id).map_err(McpCallError::Transport)?;

    let (_, response) = send_pinned(http, Method::POST, url, &headers, &[], Some(body))
        .await
        .map_err(McpCallError::Transport)?;

    let status = response.status();
    let returned_session = response
        .headers()
        .get(HEADER_SESSION_ID)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let content_type = response
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let www_auth = response
        .headers()
        .get(WWW_AUTHENTICATE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);

    if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
        let challenge = www_auth
            .as_deref()
            .map(parse_www_authenticate)
            .unwrap_or_default();
        let body_text = response.text().await.unwrap_or_default();
        let message = challenge
            .error_description
            .clone()
            .or_else(|| challenge.error.clone())
            .filter(|m| !m.is_empty())
            .unwrap_or_else(|| {
                let snippet: String = body_text.trim().chars().take(160).collect();
                if snippet.is_empty() {
                    format!("authentication required (HTTP {})", status.as_u16())
                } else {
                    format!("HTTP {}: {snippet}", status.as_u16())
                }
            });
        return Err(McpCallError::AuthRequired {
            status: status.as_u16(),
            challenge,
            message,
        });
    }

    if status == StatusCode::NOT_FOUND && session_id.is_some() {
        return Err(McpCallError::SessionExpired);
    }

    let body_text = response.text().await.map_err(|error| {
        McpCallError::Transport(format!("failed reading response body: {error}"))
    })?;

    if !status.is_success() {
        let snippet: String = body_text.trim().chars().take(200).collect();
        return Err(McpCallError::Transport(format!(
            "MCP server returned HTTP {}: {snippet}",
            status.as_u16()
        )));
    }

    let message = if content_type.contains("text/event-stream") {
        extract_sse_rpc_response(&body_text, id)?
    } else {
        serde_json::from_str::<Value>(&body_text).map_err(|error| {
            McpCallError::Protocol(format!("invalid JSON-RPC response: {error}"))
        })?
    };

    if let Some(error) = message.get("error") {
        let msg = error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("MCP server returned an error");
        return Err(McpCallError::Protocol(msg.to_owned()));
    }

    let result = message.get("result").cloned().unwrap_or(Value::Null);
    Ok((
        result,
        returned_session.or_else(|| session_id.map(str::to_owned)),
    ))
}

fn base_headers(access_token: Option<&str>, session_id: Option<&str>) -> Result<HeaderMap, String> {
    let mut headers = HeaderMap::new();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    headers.insert(
        ACCEPT,
        HeaderValue::from_static("application/json, text/event-stream"),
    );
    headers.insert(
        HeaderName::from_static(HEADER_PROTOCOL_VERSION),
        HeaderValue::from_static(MCP_PROTOCOL_VERSION),
    );
    if let Some(token) = access_token.filter(|t| !t.trim().is_empty()) {
        headers.insert(AUTHORIZATION, bearer_header_value(token)?);
    }
    if let Some(sid) = session_id.filter(|s| !s.is_empty()) {
        let val =
            HeaderValue::from_str(sid).map_err(|_| "invalid Mcp-Session-Id header".to_owned())?;
        headers.insert(HeaderName::from_static(HEADER_SESSION_ID), val);
    }
    Ok(headers)
}

fn extract_sse_rpc_response(body: &str, expected_id: u64) -> Result<Value, McpCallError> {
    let mut data_lines: Vec<&str> = Vec::new();
    let mut fallback: Option<Value> = None;

    for raw_line in body.lines().chain(std::iter::once("")) {
        let line = raw_line.trim_end_matches('\r');
        if line.is_empty() {
            if !data_lines.is_empty() {
                let joined = data_lines.join("\n");
                data_lines.clear();
                if let Ok(value) = serde_json::from_str::<Value>(&joined) {
                    let matches_id = value.get("id").and_then(Value::as_u64) == Some(expected_id);
                    if matches_id {
                        return Ok(value);
                    }
                    if value.get("result").is_some() || value.get("error").is_some() {
                        fallback = Some(value);
                    }
                }
            }
            continue;
        }
        if let Some(data) = line.strip_prefix("data:") {
            data_lines.push(data.trim_start());
        }
    }

    fallback.ok_or_else(|| {
        McpCallError::Protocol("SSE stream ended without a JSON-RPC response".into())
    })
}

fn parse_tool(item: &Value) -> Option<CachedTool> {
    let name = item.get("name")?.as_str()?.trim();
    if name.is_empty() {
        return None;
    }
    let description = item
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let input_schema = item
        .get("inputSchema")
        .cloned()
        .unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
    let annotations = item
        .get("annotations")
        .and_then(|v| serde_json::from_value::<ToolAnnotations>(v.clone()).ok())
        .unwrap_or_default();
    let schema_hash = hash_tool_schema(name, &description, &input_schema, &annotations);
    Some(CachedTool {
        name: name.to_owned(),
        description,
        input_schema,
        annotations,
        schema_hash,
        pinned_hash: None,
        drifted: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sse_json_rpc_response_ignoring_notifications() {
        let sse = "event: message\ndata: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\"}\n\nevent: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":42,\"result\":{\"tools\":[]}}\n\n";
        let parsed = extract_sse_rpc_response(sse, 42).ok();
        assert_eq!(
            parsed.as_ref().and_then(|v| v.pointer("/result/tools")),
            Some(&json!([]))
        );
    }
}
