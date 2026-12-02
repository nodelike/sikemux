// Signing in through the browser. A service sends the browser back to a fixed
// address on this machine with a one-time code. Every plugin listens on the same
// port, each at a path of its own, so only one port has to stay free. A browser
// on another machine comes back to its own localhost instead, and the address it
// landed on is handed in with `relay`.

mod page;

use std::fmt;
use std::io::ErrorKind;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use base64::Engine;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};
use tokio::sync::watch;

pub use page::{Endings, Page, Words, DONE, SIKEMUX_MARK};

/// Registered with each service as part of its callback, so it cannot move without changing them too.
pub const PORT: u16 = 47123;
const MAX_REQUEST_BYTES: usize = 16 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a new sign-in waits for an earlier one it replaced to let go of the port.
const TAKEOVER_WAIT: Duration = Duration::from_secs(3);

#[derive(Debug, PartialEq, Eq)]
pub struct LoopbackError(pub String);

impl fmt::Display for LoopbackError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for LoopbackError {}

pub type LoopbackResult<T> = Result<T, LoopbackError>;

pub fn redirect_uri(path: &str) -> String {
    format!("http://localhost:{PORT}{path}")
}

/// A value the browser has to hand back unchanged, so a code this app never
/// asked for is turned away.
pub fn new_state() -> LoopbackResult<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes)
        .map_err(|error| LoopbackError(format!("no randomness: {error}")))?;
    Ok(hex::encode(bytes))
}

/// The PKCE secret the browser never sees: the service hands out tokens only to whoever holds it,
/// so a code caught on its way back is useless.
pub fn new_verifier() -> LoopbackResult<String> {
    Ok(format!("{}{}", new_state()?, new_state()?))
}

/// What the browser carries to the service in place of the verifier.
pub fn challenge(verifier: &str) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

/// What the browser is shown once it came back.
#[derive(Clone)]
pub enum Finish {
    /// A page saying how the sign-in ended.
    Page(Endings),
    /// Sent on to `done`, or to `refused` when the sign-in was turned down.
    Redirect { done: String, refused: String },
}

impl Finish {
    fn endings(&self) -> Endings {
        match self {
            Self::Page(endings) => *endings,
            Self::Redirect { .. } => Endings::sign_in("Sikemux", SIKEMUX_MARK),
        }
    }
}

/// A browser that came back with a code. It is kept waiting until `answer` says how the
/// sign-in ended, and told it stopped when nothing does.
pub struct Landed {
    code: String,
    iss: Option<String>,
    /// None when the browser came back on another machine.
    browser: Option<Browser>,
}

struct Browser {
    stream: TcpStream,
    finish: Finish,
}

impl Landed {
    pub fn code(&self) -> &str {
        &self.code
    }

    pub fn issuer(&self) -> Option<&str> {
        self.iss.as_deref()
    }

    /// Shows the browser that the sign-in worked, or why it did not.
    pub async fn answer(mut self, ended: Result<(), String>) {
        if let Some(browser) = self.browser.take() {
            browser.answer(ended).await;
        }
    }
}

impl Drop for Landed {
    fn drop(&mut self) {
        if let (Some(browser), Ok(runtime)) =
            (self.browser.take(), tokio::runtime::Handle::try_current())
        {
            runtime.spawn(browser.answer(Err("the sign-in was stopped".into())));
        }
    }
}

impl Browser {
    async fn answer(mut self, ended: Result<(), String>) {
        match (&self.finish, ended) {
            (Finish::Redirect { done, .. }, Ok(())) => redirect(&mut self.stream, done).await,
            (finish, Ok(())) => {
                let page = finish.endings().worked_page();
                respond(&mut self.stream, "200 OK", &page).await;
            }
            (_, Err(reason)) => self.fail("What happened", &reason).await,
        }
    }

    /// The person or the service turned the sign-in down.
    async fn refuse(mut self, reason: &str) {
        match &self.finish {
            Finish::Redirect { refused, .. } => redirect(&mut self.stream, refused).await,
            Finish::Page(endings) => {
                let label = format!("{} said", endings.service);
                self.fail(&label, reason).await;
            }
        }
    }

    async fn fail(mut self, label: &str, reason: &str) {
        let page = self.finish.endings().failed_page().because(label, reason);
        respond(&mut self.stream, "400 Bad Request", &page).await;
    }
}

pub struct Callback {
    v4: TcpListener,
    v6: Option<TcpListener>,
    redirect_uri: String,
    path: &'static str,
    finish: Finish,
    /// A page this machine serves the browser first, at its own path, such as one that posts a
    /// form to the service.
    start: Option<(&'static str, Page)>,
    relayed: Mutex<Option<UnboundedReceiver<String>>>,
    id: u64,
    replaced: watch::Receiver<bool>,
}

struct Waiting {
    id: u64,
    path: &'static str,
    on_shared_port: bool,
    relay: UnboundedSender<String>,
    replace: watch::Sender<bool>,
}

/// The sign-ins waiting for a browser.
static WAITING: Mutex<Vec<Waiting>> = Mutex::new(Vec::new());
static NEXT_ID: AtomicU64 = AtomicU64::new(0);

fn waiting() -> std::sync::MutexGuard<'static, Vec<Waiting>> {
    WAITING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Hands the waiting sign-in the address a browser came back to elsewhere,
/// as a whole URL or its path and query.
pub fn relay(landed: &str) -> LoopbackResult<()> {
    let landed = landed.trim();
    let target = match url::Url::parse(landed) {
        Ok(url) => match url.query() {
            Some(query) => format!("{}?{query}", url.path()),
            None => url.path().to_owned(),
        },
        Err(_) => landed.to_owned(),
    };
    let path = target.split('?').next().unwrap_or_default();
    let waiting = waiting();
    let sender = waiting
        .iter()
        .rev()
        .find(|entry| entry.path == path)
        .map(|entry| &entry.relay)
        .ok_or_else(|| LoopbackError("no sign-in is waiting for that address".into()))?;
    sender
        .send(target)
        .map_err(|_| LoopbackError("that sign-in stopped waiting".into()))
}

impl Callback {
    /// Listens on the shared port at both loopback addresses, since a browser
    /// may try `localhost` as either. Both are held before the browser is
    /// opened, so no other program can be listening on one of them for the code.
    /// A sign-in still waiting on the port, such as one the person gave up on in
    /// the browser, is stopped so this one can start.
    pub async fn bind(path: &'static str, endings: Endings) -> LoopbackResult<Self> {
        Self::bind_at(PORT, path, endings).await
    }

    async fn bind_at(port: u16, path: &'static str, endings: Endings) -> LoopbackResult<Self> {
        let replacing = replace_shared_port_sign_ins();
        let deadline = Instant::now() + TAKEOVER_WAIT;
        let (v4, v6) = loop {
            match bind_shared_port(port).await {
                Ok(listeners) => break listeners,
                Err(_) if replacing && Instant::now() < deadline => {
                    tokio::time::sleep(Duration::from_millis(25)).await
                }
                Err(error) => return Err(error),
            }
        };
        Ok(Self::waiting(
            v4,
            v6,
            redirect_uri(path),
            path,
            Finish::Page(endings),
            true,
        ))
    }

    /// Listens on a port the system picks, for a service that takes any
    /// port on `127.0.0.1` in its redirect.
    pub async fn bind_any(path: &'static str, finish: Finish) -> LoopbackResult<Self> {
        let v4 = TcpListener::bind(("127.0.0.1", 0))
            .await
            .map_err(|error| LoopbackError(format!("could not listen for the browser: {error}")))?;
        let port = v4
            .local_addr()
            .map_err(|error| LoopbackError(error.to_string()))?
            .port();
        let redirect = format!("http://127.0.0.1:{port}{path}");
        Ok(Self::waiting(v4, None, redirect, path, finish, false))
    }

    fn waiting(
        v4: TcpListener,
        v6: Option<TcpListener>,
        redirect_uri: String,
        path: &'static str,
        finish: Finish,
        on_shared_port: bool,
    ) -> Self {
        let (relay, relayed) = unbounded_channel();
        let (replace, replaced) = watch::channel(false);
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        waiting().push(Waiting {
            id,
            path,
            on_shared_port,
            relay,
            replace,
        });
        Self {
            v4,
            v6,
            redirect_uri,
            path,
            finish,
            start: None,
            relayed: Mutex::new(Some(relayed)),
            id,
            replaced,
        }
    }

    /// Serves `page` at `path`, for the browser to open before it goes to the service.
    pub fn serving(mut self, path: &'static str, page: Page) -> Self {
        self.start = Some((path, page));
        self
    }

    pub fn address_of(&self, path: &str) -> String {
        let base = self
            .redirect_uri
            .strip_suffix(self.path)
            .unwrap_or_default();
        format!("{base}{path}")
    }

    pub fn redirect_uri(&self) -> &str {
        &self.redirect_uri
    }

    async fn accept(&self) -> std::io::Result<TcpStream> {
        match &self.v6 {
            Some(v6) => tokio::select! {
                accepted = self.v4.accept() => accepted.map(|(stream, _)| stream),
                accepted = v6.accept() => accepted.map(|(stream, _)| stream),
            },
            None => self.v4.accept().await.map(|(stream, _)| stream),
        }
    }

    /// Waits for the browser to come back with a code. Anything else that
    /// reaches the port, such as a request for a favicon, is answered and ignored.
    pub async fn code(&self, state: &str) -> LoopbackResult<Landed> {
        let mut relayed = self
            .relayed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
            .ok_or_else(|| LoopbackError("this sign-in is already waiting".into()))?;
        let mut replaced = self.replaced.clone();
        loop {
            if *replaced.borrow_and_update() {
                return Err(LoopbackError("a newer sign-in took over".into()));
            }
            let accepted = tokio::select! {
                _ = replaced.changed() => continue,
                accepted = self.accept() => accepted,
                Some(target) = relayed.recv() => match answer_of(&target, self.path, state) {
                    Some(Answer::Done(answer)) => {
                        return answer.map(|(code, iss)| Landed { code, iss, browser: None });
                    }
                    Some(Answer::NoCode) => return Err(no_code()),
                    Some(Answer::Stray) => return Err(not_this_sign_in()),
                    None => continue,
                },
            };
            let Ok(mut stream) = accepted else {
                continue;
            };
            let Ok(Ok(target)) =
                tokio::time::timeout(REQUEST_TIMEOUT, request_target(&mut stream)).await
            else {
                continue;
            };
            if let Some((_, page)) = self.start.as_ref().filter(|(at, _)| is_path(&target, at)) {
                respond(&mut stream, "200 OK", page).await;
                continue;
            }
            match answer_of(&target, self.path, state) {
                None => respond(&mut stream, "404 Not Found", &Page::unknown()).await,
                Some(Answer::Stray) => {
                    respond(&mut stream, "400 Bad Request", &Page::unknown()).await
                }
                Some(Answer::NoCode) => {
                    self.browser(stream).answer(Err(no_code().0)).await;
                    return Err(no_code());
                }
                Some(Answer::Done(Err(error))) => {
                    self.browser(stream).refuse(&error.0).await;
                    return Err(error);
                }
                Some(Answer::Done(Ok((code, iss)))) => {
                    return Ok(Landed {
                        code,
                        iss,
                        browser: Some(self.browser(stream)),
                    });
                }
            }
        }
    }

    fn browser(&self, stream: TcpStream) -> Browser {
        Browser {
            stream,
            finish: self.finish.clone(),
        }
    }
}

impl Drop for Callback {
    fn drop(&mut self) {
        waiting().retain(|entry| entry.id != self.id);
    }
}

fn port_taken(port: u16) -> LoopbackError {
    LoopbackError(format!(
        "port {port} is taken, by another sign-in that is still waiting or by another app"
    ))
}

async fn bind_shared_port(port: u16) -> LoopbackResult<(TcpListener, Option<TcpListener>)> {
    let v4 = TcpListener::bind(("127.0.0.1", port))
        .await
        .map_err(|_| port_taken(port))?;
    let v6 = match TcpListener::bind(("::1", port)).await {
        Ok(v6) => Some(v6),
        Err(error) if error.kind() == ErrorKind::AddrNotAvailable => None,
        Err(_) => return Err(port_taken(port)),
    };
    Ok((v4, v6))
}

/// Tells every sign-in on the shared port to stop, and says whether there was one.
fn replace_shared_port_sign_ins() -> bool {
    let waiting = waiting();
    let mut replaced = false;
    for entry in waiting.iter().filter(|entry| entry.on_shared_port) {
        entry.replace.send_replace(true);
        replaced = true;
    }
    replaced
}

async fn request_target(stream: &mut TcpStream) -> std::io::Result<String> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 2048];
    while !buffer.windows(4).any(|window| window == b"\r\n\r\n") {
        let read = stream.read(&mut chunk).await?;
        if read == 0 || buffer.len() + read > MAX_REQUEST_BYTES {
            break;
        }
        buffer.extend(chunk.iter().take(read));
    }
    let head = String::from_utf8_lossy(&buffer);
    let line = head.lines().next().unwrap_or_default();
    let mut parts = line.split(' ');
    match (parts.next(), parts.next()) {
        (Some("GET"), Some(target)) => Ok(target.to_string()),
        _ => Ok(String::new()),
    }
}

#[derive(Debug, PartialEq)]
enum Answer {
    /// The code and optional RFC 9207 issuer, or what the service said instead.
    Done(LoopbackResult<(String, Option<String>)>),
    NoCode,
    /// Any page can send the browser here, so a callback without this sign-in's state changes nothing.
    Stray,
}

fn no_code() -> LoopbackError {
    LoopbackError("the browser came back without a code".into())
}

fn not_this_sign_in() -> LoopbackError {
    LoopbackError("the browser came back from a sign-in this app did not start".into())
}

/// What a request to the port says: `None` when it is not this sign-in's callback at all.
fn answer_of(target: &str, path: &str, state: &str) -> Option<Answer> {
    let url = url::Url::parse(&format!("http://localhost{target}")).ok()?;
    if url.path() != path {
        return None;
    }
    let value = |name: &str| {
        url.query_pairs()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.into_owned())
    };
    if value("state").as_deref() != Some(state) {
        return Some(Answer::Stray);
    }
    if let Some(error) = value("error") {
        return Some(Answer::Done(Err(LoopbackError(
            value("error_description").unwrap_or(error),
        ))));
    }
    let iss = value("iss");
    Some(value("code").map_or(Answer::NoCode, |code| Answer::Done(Ok((code, iss)))))
}

async fn redirect(stream: &mut TcpStream, location: &str) {
    let headers = [
        ("location", location.to_owned()),
        ("cache-control", "no-store".to_owned()),
        ("referrer-policy", "no-referrer".to_owned()),
    ];
    write(stream, "303 See Other", &headers, "").await;
}

fn is_path(target: &str, path: &str) -> bool {
    target.split('?').next() == Some(path)
}

async fn respond(stream: &mut TcpStream, status: &str, page: &Page) {
    write(stream, status, &page.headers(), &page.html()).await;
}

async fn write(stream: &mut TcpStream, status: &str, headers: &[(&str, String)], body: &str) {
    let headers: String = headers
        .iter()
        .map(|(name, value)| format!("{name}: {value}\r\n"))
        .collect();
    let reply = format!(
        "HTTP/1.1 {status}\r\n{headers}content-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(reply.as_bytes()).await.ok();
    stream.shutdown().await.ok();
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENDINGS: Endings = Endings::sign_in("GitHub", SIKEMUX_MARK);

    #[test]
    fn the_callback_carries_the_code_when_the_state_matches() {
        let answer = answer_of("/jira/callback?code=abc&state=s1", "/jira/callback", "s1");
        assert_eq!(answer, Some(Answer::Done(Ok(("abc".into(), None)))));
    }

    #[test]
    fn a_callback_for_someone_elses_sign_in_changes_nothing() {
        for target in [
            "/jira/callback?code=abc&state=other",
            "/jira/callback?error=access_denied",
            "/jira/callback?error=access_denied&state=other",
        ] {
            assert_eq!(
                answer_of(target, "/jira/callback", "s1"),
                Some(Answer::Stray)
            );
        }
    }

    #[test]
    fn saying_no_in_the_browser_reads_as_a_refusal() {
        let answer = answer_of(
            "/jira/callback?error=access_denied&error_description=The+user+denied&state=s1",
            "/jira/callback",
            "s1",
        );
        assert_eq!(
            answer,
            Some(Answer::Done(Err(LoopbackError("The user denied".into()))))
        );
    }

    #[test]
    fn another_plugins_callback_and_stray_requests_are_not_this_one() {
        assert!(answer_of(
            "/bitbucket/callback?code=abc&state=s1",
            "/jira/callback",
            "s1"
        )
        .is_none());
        assert!(answer_of("/favicon.ico", "/jira/callback", "s1").is_none());
        assert!(answer_of("", "/jira/callback", "s1").is_none());
    }

    #[tokio::test]
    async fn a_new_sign_in_takes_over_from_one_left_waiting() {
        let port = std::net::TcpListener::bind(("127.0.0.1", 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let first = Callback::bind_at(port, "/github/app/callback", ENDINGS)
            .await
            .unwrap();
        let abandoned = tokio::spawn(async move {
            let answer = first.code("first").await.map(|landed| landed.code.clone());
            drop(first);
            answer
        });
        tokio::task::yield_now().await;
        let second = Callback::bind_at(port, "/jira/callback", ENDINGS)
            .await
            .expect("the second sign-in gets the port");
        assert_eq!(
            abandoned.await.unwrap(),
            Err(LoopbackError("a newer sign-in took over".into()))
        );
        let waiting = tokio::spawn(async move { second.code("second").await });
        tokio::task::yield_now().await;
        relay("/jira/callback?code=abc&state=second").unwrap();
        assert_eq!(waiting.await.unwrap().unwrap().code(), "abc");
    }

    #[test]
    fn the_redirect_names_the_shared_port_and_the_plugins_path() {
        assert_eq!(
            redirect_uri("/jira/callback"),
            "http://localhost:47123/jira/callback"
        );
    }
}
