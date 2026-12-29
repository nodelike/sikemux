//! Signing in through the browser. The service sends the browser back to this
//! machine with a one-time code, traded for tokens; an access token that runs
//! out is renewed with the refresh token kept in the Keychain.

use std::collections::BTreeMap;
use std::future::Future;
use std::time::{Duration, Instant};

use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use sikemux_loopback::{challenge, redirect_uri, LoopbackError};

pub use sikemux_loopback::{new_state, Callback, Endings, Page, Words};

use crate::http::{read_body, Http};
use crate::service::{Service, ServiceError};
use crate::store::{blocking, Secrets};
use crate::vault::{self, Refresh, Renew, SharedAccess};
use crate::{PluginFuture, StreamSink};
use sikemux_process::clock::epoch_ms;

/// Long enough to sign up or find a password, short enough that a forgotten
/// sign-in does not hold the shared port all day.
const BROWSER_WAIT: Duration = Duration::from_secs(10 * 60);
/// Renew a little before the service would refuse the token, not after.
const EXPIRY_MARGIN: Duration = Duration::from_secs(60);
const MAX_TOKEN_ANSWER: usize = 64 * 1024;

pub enum Secret {
    /// The service takes PKCE alone, so no secret is compiled in.
    None,
    /// The service has no flow for apps that cannot keep a secret, so the
    /// secret is compiled in when the build was given one.
    Compiled(Option<&'static str>),
}

pub enum Authorize {
    /// The usual request: the client, the callback, a code back, and these.
    Code(&'static [(&'static str, &'static str)]),
    /// A page that knows the app already, such as an integration's install
    /// page, and needs only the state.
    Install,
}

pub enum TokenRequest {
    Form,
    /// A form, with the client and its secret as basic auth.
    BasicAuthForm,
    Json,
}

/// An app registered with a service, and how that service wants to be asked.
pub struct OAuthApp {
    /// An SVG of the service's mark, shown on the browser's page.
    pub icon: &'static str,
    /// Registered as the app's callback, so it cannot move without changing it there too.
    pub callback: &'static str,
    pub client_id: &'static str,
    pub secret: Secret,
    pub authorize_url: &'static str,
    pub authorize: Authorize,
    pub pkce: bool,
    pub token_url: &'static str,
    pub token_request: TokenRequest,
}

#[derive(Deserialize)]
pub struct Tokens {
    pub access_token: String,
    pub refresh_token: String,
    #[serde(default = "an_hour")]
    pub expires_in: u64,
    /// What the grant allows, for a service that says.
    #[serde(default, alias = "scope")]
    pub scopes: String,
}

fn an_hour() -> u64 {
    3600
}

fn refused<S>(error: LoopbackError) -> ServiceError<S> {
    ServiceError::Auth(error.0)
}

/// How a sign-in ended, in words for the browser's page.
pub fn ended<T, S: Service>(result: &Result<T, ServiceError<S>>) -> Result<(), String> {
    match result {
        Ok(_) => Ok(()),
        Err(ServiceError::Auth(reason)) => Err(reason.clone()),
        Err(error) => Err(error.to_string()),
    }
}

/// What a service said when it would not hand out tokens.
fn refusal(bytes: &[u8]) -> Option<String> {
    let said: Value = serde_json::from_slice(bytes).ok()?;
    ["/error_description", "/error/message", "/error"]
        .iter()
        .find_map(|path| said.pointer(path).and_then(Value::as_str))
        .map(str::to_owned)
}

impl OAuthApp {
    /// A build without the client or secret a service needs can only take a pasted token.
    pub fn available(&self) -> bool {
        if self.client_id.is_empty() {
            return false;
        }
        match self.secret {
            Secret::None => true,
            Secret::Compiled(secret) => secret.is_some_and(|secret| !secret.is_empty()),
        }
    }

    fn secret<S>(&self) -> Result<Option<&'static str>, ServiceError<S>> {
        if self.client_id.is_empty() {
            return Err(ServiceError::Auth(
                "this build cannot sign in through the browser; paste a token instead".into(),
            ));
        }
        match self.secret {
            Secret::None => Ok(None),
            Secret::Compiled(secret) => secret
                .filter(|secret| !secret.is_empty())
                .map(Some)
                .ok_or_else(|| {
                    ServiceError::Auth(
                        "this build cannot sign in through the browser; paste a token instead"
                            .into(),
                    )
                }),
        }
    }

    pub fn redirect_uri(&self) -> String {
        redirect_uri(self.callback)
    }

    pub fn authorize_address(&self, state: &str, verifier: Option<&str>) -> String {
        let mut query = url::form_urlencoded::Serializer::new(String::new());
        if let Authorize::Code(params) = self.authorize {
            query
                .append_pair("client_id", self.client_id)
                .append_pair("redirect_uri", &self.redirect_uri())
                .append_pair("response_type", "code")
                .extend_pairs(params.iter());
        }
        query.append_pair("state", state);
        if let Some(verifier) = verifier {
            query
                .append_pair("code_challenge", &challenge(verifier))
                .append_pair("code_challenge_method", "S256");
        }
        format!("{}?{}", self.authorize_url, query.finish())
    }

    /// Opens the service's sign-in in the browser, through the address sent
    /// down the stream, trades the code it comes back with, and has `keep` save
    /// what it was traded for. The browser is shown how all of that ended.
    /// Stopping the stream stops the wait.
    pub async fn sign_in<S, T, R, Fut>(
        &self,
        http: &Http<S>,
        sink: &StreamSink,
        keep: impl FnOnce(T) -> Fut,
    ) -> Result<R, ServiceError<S>>
    where
        S: Service,
        T: DeserializeOwned,
        Fut: Future<Output = Result<R, ServiceError<S>>>,
    {
        self.secret()?;
        let callback = Callback::bind(self.callback, Endings::sign_in(S::NAME, self.icon))
            .await
            .map_err(refused)?;
        let state = new_state().map_err(refused)?;
        let verifier = match self.pkce {
            true => Some(sikemux_loopback::new_verifier().map_err(refused)?),
            false => None,
        };
        sink.send(json!({ "url": self.authorize_address(&state, verifier.as_deref()) }))
            .map_err(|_| ServiceError::Auth("the sign-in was closed".into()))?;
        let landed = tokio::time::timeout(BROWSER_WAIT, callback.code(&state))
            .await
            .map_err(|_| ServiceError::Auth("nobody finished signing in".into()))?
            .map_err(refused)?;
        drop(callback);
        let redirect = self.redirect_uri();
        let mut fields = vec![("code", landed.code()), ("redirect_uri", &redirect)];
        if let Authorize::Code(_) = self.authorize {
            fields.push(("grant_type", "authorization_code"));
        }
        if let Some(verifier) = &verifier {
            fields.push(("code_verifier", verifier));
        }
        let kept = match self.token_request(http, &fields).await {
            Ok(traded) => keep(traded).await,
            Err(error) => Err(error),
        };
        landed.answer(ended(&kept)).await;
        kept
    }

    /// Services hand back a new refresh token every time, and the old one stops working.
    pub async fn refresh<S: Service>(
        &self,
        http: &Http<S>,
        refresh_token: &str,
    ) -> Result<Tokens, ServiceError<S>> {
        self.token_request(
            http,
            &[
                ("grant_type", "refresh_token"),
                ("refresh_token", refresh_token),
            ],
        )
        .await
    }

    async fn token_request<S: Service, T: DeserializeOwned>(
        &self,
        http: &Http<S>,
        fields: &[(&str, &str)],
    ) -> Result<T, ServiceError<S>> {
        let secret = self.secret()?;
        let mut fields = fields.to_vec();
        let client = http.client()?.post(self.token_url);
        let request = match self.token_request {
            TokenRequest::BasicAuthForm => client.basic_auth(self.client_id, secret),
            TokenRequest::Form | TokenRequest::Json => {
                fields.push(("client_id", self.client_id));
                if let Some(secret) = secret {
                    fields.push(("client_secret", secret));
                }
                client
            }
        };
        let request = match self.token_request {
            TokenRequest::Json => {
                let body: Map<String, Value> = fields
                    .iter()
                    .map(|(name, value)| ((*name).to_owned(), Value::from(*value)))
                    .collect();
                request
                    .header("Content-Type", "application/json")
                    .body(Value::Object(body).to_string())
            }
            TokenRequest::Form | TokenRequest::BasicAuthForm => request
                .header("Content-Type", "application/x-www-form-urlencoded")
                .body(
                    url::form_urlencoded::Serializer::new(String::new())
                        .extend_pairs(fields)
                        .finish(),
                ),
        };
        let response = http.send(request).await?;
        let status = response.status();
        let bytes = read_body(response, MAX_TOKEN_ANSWER).await?;
        if status.is_success() {
            return Ok(sikemux_base::json::from_slice(&bytes)?);
        }
        Err(ServiceError::Auth(
            refusal(&bytes).unwrap_or_else(|| format!("http {status}")),
        ))
    }
}

#[derive(Clone)]
pub struct Access {
    pub token: String,
    pub scopes: Vec<String>,
    expires: Instant,
}

impl Access {
    fn of(tokens: &Tokens) -> Self {
        Self::new(
            &tokens.access_token,
            &tokens.scopes,
            Duration::from_secs(tokens.expires_in),
        )
    }

    fn shared(shared: &SharedAccess) -> Self {
        let left = shared.expires_at.saturating_sub(epoch_ms());
        Self::new(&shared.token, &shared.scopes, Duration::from_millis(left))
    }

    fn new(token: &str, scopes: &str, life: Duration) -> Self {
        Self {
            token: token.to_owned(),
            scopes: scopes
                .split([' ', ','])
                .filter(|scope| !scope.is_empty())
                .map(str::to_owned)
                .collect(),
            expires: Instant::now() + life,
        }
    }
}

/// The access tokens of every browser sign-in to one service, by account.
pub struct Refreshing<S: 'static> {
    app: &'static OAuthApp,
    http: &'static Http<S>,
    /// Where each sign-in's refresh token is kept.
    secrets: Secrets,
    held: tokio::sync::Mutex<BTreeMap<String, Access>>,
}

impl<S: Service> Refreshing<S> {
    pub const fn new(app: &'static OAuthApp, http: &'static Http<S>, secrets: Secrets) -> Self {
        Self {
            app,
            http,
            secrets,
            held: tokio::sync::Mutex::const_new(BTreeMap::new()),
        }
    }

    pub async fn remember(&self, account: &str, tokens: &Tokens) {
        self.held
            .lock()
            .await
            .insert(account.to_owned(), Access::of(tokens));
    }

    pub async fn forget(&self, account: Option<&str>) {
        let mut held = self.held.lock().await;
        match account {
            Some(account) => {
                held.remove(account);
            }
            None => held.clear(),
        }
    }

    /// One refresh at a time: the lock is held across it, because spending a
    /// refresh token twice would sign the account out.
    pub async fn access(&self, account: &str, entry: String) -> Result<Access, ServiceError<S>> {
        let service = self.secrets.service();
        match vault::refresh(service, &entry) {
            Refresh::Here => {}
            Refresh::Use(shared) => {
                self.secrets.used(&entry);
                return Ok(Access::shared(&shared));
            }
            Refresh::Wait(why) => return Err(ServiceError::Auth(why)),
        }
        self.secrets.used(&entry);
        let mut held = self.held.lock().await;
        if let Some(access) = held
            .get(account)
            .filter(|access| access.expires > Instant::now() + EXPIRY_MARGIN)
        {
            return Ok(access.clone());
        }
        let access = self.refresh_now(entry).await?;
        held.insert(account.to_owned(), access.clone());
        Ok(access)
    }

    /// Spends the refresh token kept under `entry`, keeps the one it is traded for, and hands
    /// the new access token to the vault for the hosts that only read this sign-in.
    async fn refresh_now(&self, entry: String) -> Result<Access, ServiceError<S>> {
        let secrets = self.secrets;
        let reading = entry.clone();
        let refresh_token =
            blocking(move || Ok(sikemux_keychain::read(secrets.service(), &reading)?))
                .await?
                .ok_or(ServiceError::Unconfigured)?;
        let tokens = self.app.refresh(self.http, &refresh_token).await?;
        if tokens.refresh_token != refresh_token {
            let replacement = tokens.refresh_token.clone();
            let writing = entry.clone();
            blocking(move || Ok(secrets.write(&writing, &replacement)?)).await?;
        }
        vault::refreshed(
            secrets.service(),
            &entry,
            SharedAccess {
                token: tokens.access_token.clone(),
                scopes: tokens.scopes.clone(),
                expires_at: epoch_ms().saturating_add(tokens.expires_in.saturating_mul(1000)),
            },
        );
        Ok(Access::of(&tokens))
    }

    /// The service refused `rejected`, so it is dropped and a fresh one
    /// fetched. A request that renewed it meanwhile is answered with that one
    /// rather than refreshing again.
    pub async fn renew(
        &self,
        account: &str,
        rejected: &str,
        entry: String,
    ) -> Result<Access, ServiceError<S>> {
        {
            let mut held = self.held.lock().await;
            if held
                .get(account)
                .is_some_and(|access| access.token == rejected)
            {
                held.remove(account);
            }
        }
        self.access(account, entry).await
    }

    /// Sends with the access token, and when the service refuses it, renews
    /// it and sends once more.
    pub async fn with_access<T, F, Fut>(
        &self,
        account: &str,
        entry: impl Fn() -> String,
        send: F,
    ) -> Result<T, ServiceError<S>>
    where
        F: Fn(Access) -> Fut,
        Fut: Future<Output = Result<T, ServiceError<S>>>,
    {
        let access = self.access(account, entry()).await?;
        let rejected = access.token.clone();
        match send(access).await {
            Err(ServiceError::Auth(_)) => {
                send(self.renew(account, &rejected, entry()).await?).await
            }
            answered => answered,
        }
    }

    pub async fn with_token<T, F, Fut>(
        &self,
        token: Option<&str>,
        account: &str,
        send: F,
    ) -> Result<T, ServiceError<S>>
    where
        F: Fn(String, bool) -> Fut,
        Fut: Future<Output = Result<T, ServiceError<S>>>,
    {
        match token {
            Some(token) => send(token.to_owned(), false).await,
            None => {
                self.with_access(
                    account,
                    || account.to_owned(),
                    |access| send(access.token, true),
                )
                .await
            }
        }
    }

    pub async fn sign_out_dual<C>(
        &self,
        data_dir: &std::path::Path,
        name: Option<String>,
        is_browser: impl FnOnce(&C::Account) -> bool + Send + 'static,
        revoke_target: (&str, &[(&str, &str)]),
        forget: impl FnOnce(&str),
    ) -> Result<(), ServiceError<S>>
    where
        C: crate::store::Accounts + serde::Serialize + serde::de::DeserializeOwned + Default,
        C::Account: Send + 'static,
        S: 'static,
    {
        let keychain = self.secrets;
        let removed = crate::store::sign_out::<C, _, S>(data_dir, name, move |account| {
            let id = crate::store::Account::id(account);
            let refresh_token = if is_browser(account) {
                keychain.read(id)?
            } else {
                None
            };
            keychain.delete(id)?;
            Ok(refresh_token)
        })
        .await?;
        if let Some((account, refresh_token)) = removed {
            let id = crate::store::Account::id(&account);
            forget(id);
            self.forget(Some(id)).await;
            if let Some(refresh_token) = refresh_token {
                revoke(self.http, revoke_target.0, revoke_target.1, &refresh_token).await;
            }
        }
        Ok(())
    }
}

pub async fn revoke<S: Service>(
    http: &Http<S>,
    url: &str,
    extra: &[(&str, &str)],
    refresh_token: &str,
) {
    let body = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(extra)
        .extend_pairs([
            ("token", refresh_token),
            ("token_type_hint", "refresh_token"),
        ])
        .finish();
    let run = async {
        let response = http
            .send(
                http.client()?
                    .post(url)
                    .header("Content-Type", "application/x-www-form-urlencoded")
                    .body(body),
            )
            .await?;
        crate::http::read_body(response, 64 * 1024).await?;
        Ok::<(), ServiceError<S>>(())
    };
    if let Err(error) = run.await {
        eprintln!("{}: revoking the sign-in: {error}", S::ID);
    }
}

impl<S: Service + Sync> Renew for Refreshing<S> {
    /// Waits for any refresh under way, so the refresh token is never spent twice.
    fn renew<'a>(&'a self, identity: &'a str) -> PluginFuture<'a, ()> {
        Box::pin(async move {
            let _turn = self.held.lock().await;
            self.refresh_now(identity.to_owned())
                .await
                .map(drop)
                .map_err(crate::PluginError::from)
        })
    }
}
