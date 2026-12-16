// Password login is two steps: POST /j_security_check for a session cookie,
// then POST /api/{v}/tokens/{user} to mint an API token. Each login gets its
// own cookie jar so sessions never leak between attempts. A pasted token is
// checked against /system/info and /user/info instead.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use reqwest::{Client, Method, Response};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sikemux_plugin_api::http::{self, Deadline, Redirects};
use sikemux_plugin_api::{SignInStatus, SignedInAs};

use crate::error::{Rundeck, RundeckError, RundeckResult};

use crate::client::{get_json, request_as, seg, Session, API_VERSION};
use crate::config::{self, Saved};

/// Which Rundeck the plugin is signed in to, and as whom.
#[derive(Serialize, Deserialize, Clone, Default, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Connection {
    pub url: String,
    pub user: String,
    pub token_present: bool,
    pub rundeck_version: Option<String>,
    pub allow_insecure_private_http: bool,
}

const LOGIN_DEADLINE: Duration = Duration::from_secs(20);

async fn response_text_limited(resp: Response) -> RundeckResult<String> {
    let bytes = http::read_body(resp, http::MAX_IDENTITY)
        .await
        .map_err(|error| RundeckError::Auth(error.to_string()))?;
    String::from_utf8(bytes)
        .map_err(|_| RundeckError::Auth("authentication response is not UTF-8".into()))
}

#[derive(Serialize, Deserialize, Clone)]
pub struct LoginRequest {
    pub url: String,
    pub user: String,
    pub password: String,
    #[serde(default)]
    pub allow_insecure_private_http: bool,
}

#[derive(Serialize, Clone)]
pub struct LoginResult {
    pub url: String,
    pub user: String,
    pub token_set: bool,
    pub rundeck_version: Option<String>,
}

fn short_hostname() -> String {
    sikemux_process::user_environment::command("hostname")
        .arg("-s")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".into())
}

fn fresh_session_client(transport: &config::ValidatedTransport) -> RundeckResult<Client> {
    Ok(transport
        .pin_dns(http::builder::<Rundeck>(
            Redirects::Refuse,
            Deadline::WholeAnswer,
        ))
        .timeout(LOGIN_DEADLINE)
        .build()?)
}

#[derive(Default)]
struct CookieJar(BTreeMap<String, String>);

impl CookieJar {
    fn absorb(&mut self, headers: &reqwest::header::HeaderMap) {
        for raw in headers
            .get_all(reqwest::header::SET_COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok())
        {
            let mut parts = raw.split(';');
            let Some((name, value)) = parts
                .next()
                .map(str::trim)
                .and_then(|pair| pair.split_once('='))
            else {
                continue;
            };
            let name = name.trim();
            let value = value.trim();
            if name.is_empty() {
                continue;
            }
            let expired = parts.any(|attr| {
                attr.trim().split_once('=').is_some_and(|(k, v)| {
                    k.trim().eq_ignore_ascii_case("max-age") && v.trim() == "0"
                })
            });
            if value.is_empty() || expired {
                self.0.remove(name);
            } else {
                self.0.insert(name.to_string(), value.to_string());
            }
        }
    }

    fn header(&self) -> Option<String> {
        (!self.0.is_empty()).then(|| {
            self.0
                .iter()
                .map(|(name, value)| format!("{name}={value}"))
                .collect::<Vec<_>>()
                .join("; ")
        })
    }
}

fn login_was_rejected(location: &str) -> bool {
    location.contains("/user/error") || location.contains("/user/login")
}

struct MintedToken {
    token: String,
    id: String,
}

/// Drive the j_security_check → /tokens/{user} flow.
async fn perform_login(req: &LoginRequest) -> RundeckResult<MintedToken> {
    let url = req.url.trim_end_matches('/');
    let transport = config::validate_transport(url, req.allow_insecure_private_http).await?;
    let client = fresh_session_client(&transport)?;

    let form = [
        ("j_username", req.user.as_str()),
        ("j_password", req.password.as_str()),
    ];
    let resp = client
        .post(format!("{url}/j_security_check"))
        .form(&form)
        .send()
        .await
        .map_err(|e| RundeckError::Auth(format!("login request: {e}")))?;
    let status = resp.status();
    if status.is_redirection() {
        let location = resp
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default();
        if login_was_rejected(location) {
            return Err(RundeckError::Auth("invalid username or password".into()));
        }
    } else if !status.is_success() {
        return Err(RundeckError::Auth(format!(
            "login returned http {}",
            status.as_u16()
        )));
    }

    let mut cookies = CookieJar::default();
    cookies.absorb(resp.headers());

    // Rundeck can rotate JSESSIONID on the first authenticated request; absorb
    // Set-Cookie from /user/roles before minting the API token.
    let mut roles_req = client
        .get(format!("{url}/api/{API_VERSION}/user/roles"))
        .header("Accept", "application/json");
    if let Some(header) = cookies.header() {
        roles_req = roles_req.header(reqwest::header::COOKIE, header);
    }
    let roles = match roles_req.send().await {
        Ok(resp) => {
            cookies.absorb(resp.headers());
            if resp.status().is_success() {
                response_text_limited(resp)
                    .await
                    .ok()
                    .and_then(|text| serde_json::from_str::<Value>(&text).ok())
                    .and_then(|v| {
                        let roles = v
                            .get("roles")?
                            .as_array()?
                            .iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join(",");
                        (!roles.is_empty()).then_some(roles)
                    })
                    .unwrap_or_else(|| "*".into())
            } else {
                "*".into()
            }
        }
        Err(_) => "*".into(),
    };

    let payload = serde_json::json!({
        "user": req.user,
        "roles": roles,
        "name": format!("sikemux-{}", short_hostname()),
    });

    let mut post = client
        .post(format!(
            "{url}/api/{API_VERSION}/tokens/{}",
            seg(&req.user)?
        ))
        .header("Accept", "application/json")
        .json(&payload);
    if let Some(header) = cookies.header() {
        post = post.header(reqwest::header::COOKIE, header);
    }
    let token_resp = post
        .send()
        .await
        .map_err(|e| RundeckError::Auth(format!("token request: {e}")))?;

    let status = token_resp.status();
    if status.is_redirection() {
        return Err(RundeckError::Auth("invalid username or password".into()));
    }
    let body = response_text_limited(token_resp).await?;
    if !status.is_success() {
        let msg = serde_json::from_str::<Value>(&body)
            .ok()
            .and_then(|v| v.get("message").and_then(Value::as_str).map(String::from))
            .unwrap_or(body);
        return Err(RundeckError::Auth(format!(
            "could not mint token (http {}): {}",
            status.as_u16(),
            msg
        )));
    }
    let parsed: Value = serde_json::from_str(&body).map_err(|_| {
        RundeckError::Auth("the token response was not JSON — is this a Rundeck URL?".into())
    })?;
    let text = |key: &str| parsed.get(key).and_then(Value::as_str).map(String::from);
    let token = text("token")
        .ok_or_else(|| RundeckError::Auth("token field missing in response".into()))?;
    Ok(MintedToken {
        token,
        id: text("id").unwrap_or_default(),
    })
}

pub type RundeckStatus = SignInStatus<Connection>;

/// Probes `/user/info` for token validity so low-privilege tokens without `/system/info` ACL stay signed in.
pub async fn status(data_dir: &Path) -> RundeckStatus {
    status_for(config::load(data_dir).await).await
}

pub(crate) async fn status_for(saved: RundeckResult<Saved>) -> RundeckStatus {
    let settings = saved
        .as_ref()
        .map(|saved| saved.settings.clone())
        .unwrap_or_default();
    let configured = saved.as_ref().is_ok_and(Saved::is_signed_in);
    let mut connection = Connection {
        url: settings.url.clone(),
        user: settings.user.clone(),
        token_present: saved.as_ref().is_ok_and(|saved| saved.token.is_some()),
        rundeck_version: None,
        allow_insecure_private_http: settings.allow_insecure_private_http,
    };
    let (check, version) = match saved.and_then(|saved| Session::of(&saved)) {
        Ok(session) => {
            let (user_info, sys_info) = tokio::join!(
                get_json::<Value>(&session, "/user/info", &[]),
                get_json::<Value>(&session, "/system/info", &[]),
            );
            let check = match user_info {
                Ok(info) => {
                    if connection.user.is_empty() {
                        if let Some(login) = info.get("login").and_then(Value::as_str) {
                            connection.user = login.to_string();
                        }
                    }
                    Ok(())
                }
                // Any valid Rundeck token may read its own `/user/info`, so a 403 here means the token was rejected.
                Err(RundeckError::Forbidden(message)) => Err(RundeckError::Auth(message)),
                Err(error) => Err(error),
            };
            let version = sys_info.ok().and_then(|info| rundeck_version(&info));
            (check, version)
        }
        Err(error) => (Err(error), None),
    };
    connection.rundeck_version = version;
    SignInStatus::checked(configured, connection, &check)
}

impl SignedInAs for Connection {
    fn signed_in_as(&self) -> Option<String> {
        let server = self
            .url
            .trim_start_matches("https://")
            .trim_start_matches("http://");
        Some(match self.user.is_empty() {
            true => server.to_owned(),
            false => format!("{} on {server}", self.user),
        })
    }
}

fn rundeck_version(info: &Value) -> Option<String> {
    info.pointer("/system/rundeck/version")
        .and_then(Value::as_str)
        .map(String::from)
}

const REVOKE_TIMEOUT: Duration = Duration::from_secs(5);

async fn revoke(session: &Session, token_id: &str) {
    let Ok(id) = seg(token_id) else {
        return;
    };
    let endpoint = format!("/token/{id}");
    let _ = tokio::time::timeout(
        REVOKE_TIMEOUT,
        request_as::<Value>(session, Method::DELETE, &endpoint, None, &[]),
    )
    .await;
}

pub async fn login(data_dir: &Path, req: LoginRequest) -> RundeckResult<LoginResult> {
    let url = req.url.trim_end_matches('/').to_string();
    let minted = perform_login(&LoginRequest {
        url: url.clone(),
        ..req.clone()
    })
    .await?;
    let session = Session {
        url: url.clone(),
        token: minted.token.clone(),
        user: req.user.clone(),
        allow_insecure_private_http: req.allow_insecure_private_http,
    };

    let previous = config::load(data_dir).await.unwrap_or_default().settings;
    if !previous.token_id.is_empty() && previous.url == url && previous.token_id != minted.id {
        revoke(&session, &previous.token_id).await;
    }
    let (signed_url, user, allow_insecure_private_http) = (
        url.clone(),
        req.user.clone(),
        req.allow_insecure_private_http,
    );
    config::sign(data_dir, Some(minted.token), move |settings| {
        settings.url = signed_url;
        settings.user = user;
        settings.token_id = minted.id;
        settings.allow_insecure_private_http = allow_insecure_private_http;
    })
    .await?;

    let version = request_as::<Value>(&session, Method::GET, "/system/info", None, &[])
        .await
        .ok()
        .and_then(|info| rundeck_version(&info));
    Ok(LoginResult {
        url,
        user: req.user,
        token_set: true,
        rundeck_version: version,
    })
}

#[derive(Deserialize)]
pub struct TokenLoginRequest {
    pub url: String,
    pub token: String,
    #[serde(default)]
    pub allow_insecure_private_http: bool,
}

pub async fn login_with_token(
    data_dir: &Path,
    req: TokenLoginRequest,
) -> RundeckResult<LoginResult> {
    let url = req.url.trim().trim_end_matches('/').to_string();
    let token = req.token.trim().to_string();
    if token.is_empty() {
        return Err(RundeckError::BadArg("token is empty".into()));
    }
    let session = Session {
        url: url.clone(),
        token: token.clone(),
        user: String::new(),
        allow_insecure_private_http: req.allow_insecure_private_http,
    };
    let (info, user_info) = tokio::join!(
        request_as::<Value>(&session, Method::GET, "/system/info", None, &[]),
        request_as::<Value>(&session, Method::GET, "/user/info", None, &[]),
    );
    let user = match user_info {
        Ok(info) => info
            .get("login")
            .and_then(Value::as_str)
            .map(String::from)
            .ok_or_else(|| {
                RundeckError::Auth("Rundeck did not say who this token belongs to".into())
            })?,
        Err(RundeckError::Forbidden(message)) => return Err(RundeckError::Auth(message)),
        Err(error) => return Err(error),
    };
    let version = match info {
        Ok(info) => rundeck_version(&info),
        Err(RundeckError::Forbidden(_)) => None,
        Err(error) => return Err(error),
    };
    let (signed_url, signed_user, allow_insecure_private_http) =
        (url.clone(), user.clone(), req.allow_insecure_private_http);
    config::sign(data_dir, Some(token), move |settings| {
        settings.url = signed_url;
        settings.user = signed_user;
        settings.token_id.clear();
        settings.allow_insecure_private_http = allow_insecure_private_http;
    })
    .await?;
    Ok(LoginResult {
        url,
        user,
        token_set: true,
        rundeck_version: version,
    })
}

pub async fn logout(data_dir: &Path) -> RundeckResult<()> {
    let saved = config::load(data_dir).await?;
    if let (Ok(session), false) = (Session::of(&saved), saved.settings.token_id.is_empty()) {
        revoke(&session, &saved.settings.token_id).await;
    }
    config::sign(data_dir, None, |settings| settings.token_id.clear()).await
}

/// The lists people edit in the plugin's settings.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Lists {
    pub branch_options: Vec<String>,
}

/// The lists to change; one left out stays as it is, and an empty one goes back to the defaults.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListChanges {
    pub branch_options: Option<Vec<String>>,
}

pub async fn lists(data_dir: &Path) -> RundeckResult<Lists> {
    let settings = config::load(data_dir).await?.settings;
    Ok(Lists {
        branch_options: settings.branch_options,
    })
}

pub async fn set_lists(data_dir: &Path, lists: ListChanges) -> RundeckResult<()> {
    fn tidy(names: Vec<String>, fallback: fn() -> Vec<String>) -> Vec<String> {
        let names: Vec<String> = names
            .into_iter()
            .map(|name| name.trim().to_string())
            .filter(|name| !name.is_empty())
            .collect();
        if names.is_empty() {
            fallback()
        } else {
            names
        }
    }
    config::change_settings(data_dir, move |settings| {
        if let Some(names) = lists.branch_options {
            settings.branch_options = tidy(names, config::default_branch_options);
        }
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn a_redirect_back_to_the_login_page_means_bad_credentials() {
        assert!(login_was_rejected("https://rd.example.com/user/error"));
        assert!(login_was_rejected("/user/login?login_error=1"));
        assert!(!login_was_rejected("https://rd.example.com/menu/home"));
    }

    async fn read_http_request(stream: &mut tokio::net::TcpStream) -> String {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            let n = stream.read(&mut chunk).await.unwrap();
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
            let text = String::from_utf8_lossy(&buf);
            if let Some((headers, body)) = text.split_once("\r\n\r\n") {
                let content_length = headers
                    .lines()
                    .find_map(|line| {
                        let (k, v) = line.split_once(':')?;
                        k.eq_ignore_ascii_case("content-length")
                            .then(|| v.trim().parse::<usize>().ok())
                            .flatten()
                    })
                    .unwrap_or(0);
                if body.len() >= content_length {
                    break;
                }
            }
        }
        String::from_utf8_lossy(&buf).into_owned()
    }

    fn header_value<'a>(request: &'a str, name: &str) -> Option<&'a str> {
        request.lines().skip(1).find_map(|line| {
            let (k, v) = line.split_once(':')?;
            k.trim().eq_ignore_ascii_case(name).then(|| v.trim())
        })
    }

    #[tokio::test]
    async fn password_login_follows_rotated_session_cookie_from_roles_call() {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            for _ in 0..3 {
                let (mut stream, _) = listener.accept().await.unwrap();
                let req = read_http_request(&mut stream).await;
                let first_line = req.lines().next().unwrap_or_default();
                let cookie = header_value(&req, "cookie").unwrap_or_default();
                let body = req.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");

                let response = if first_line.starts_with("POST /j_security_check ") {
                    assert!(
                        body.contains("j_username=alice")
                            && body.contains("j_password=p%40ss%2312%2534"),
                        "unexpected login form body: {body}"
                    );
                    "HTTP/1.1 302 Found\r\n\
                     Location: /\r\n\
                     Set-Cookie: JSESSIONID=sess-1; Path=/; HttpOnly; SameSite=Lax\r\n\
                     Content-Length: 0\r\n\
                     Connection: close\r\n\r\n"
                        .to_string()
                } else if first_line.starts_with("GET /api/41/user/roles ") {
                    assert_eq!(cookie, "JSESSIONID=sess-1");
                    let payload = r#"{"roles":["deploy","user"]}"#;
                    format!(
                        "HTTP/1.1 200 OK\r\n\
                         Content-Type: application/json\r\n\
                         Set-Cookie: JSESSIONID=sess-2; Path=/; HttpOnly; SameSite=Lax\r\n\
                         Content-Length: {}\r\n\
                         Connection: close\r\n\r\n{}",
                        payload.len(),
                        payload
                    )
                } else if first_line.starts_with("POST /api/41/tokens/alice ") {
                    if cookie != "JSESSIONID=sess-2" {
                        let payload = r#"{"error":true,"errorCode":"unauthorized","message":"(unauthenticated) is not authorized for: /api/41/tokens/alice"}"#;
                        format!(
                            "HTTP/1.1 403 Forbidden\r\n\
                             Content-Type: application/json\r\n\
                             Content-Length: {}\r\n\
                             Connection: close\r\n\r\n{}",
                            payload.len(),
                            payload
                        )
                    } else {
                        let payload = r#"{"id":"tok-42","token":"minted-test-token"}"#;
                        format!(
                            "HTTP/1.1 201 Created\r\n\
                             Content-Type: application/json\r\n\
                             Content-Length: {}\r\n\
                             Connection: close\r\n\r\n{}",
                            payload.len(),
                            payload
                        )
                    }
                } else {
                    panic!("unexpected request: {first_line}");
                };

                stream.write_all(response.as_bytes()).await.unwrap();
                let _ = stream.shutdown().await;
            }
        });

        let minted = perform_login(&LoginRequest {
            url: format!("http://{addr}"),
            user: "alice".into(),
            password: "p@ss#12%34".into(),
            allow_insecure_private_http: true,
        })
        .await
        .expect("login should succeed after following rotated JSESSIONID");

        assert_eq!(minted.id, "tok-42");
        assert_eq!(minted.token, "minted-test-token");
        server.await.unwrap();
    }
}
