//! Minimal pure-Rust RFC 3501 + RFC 2177 IMAP IDLE client over already-linked `tokio-rustls`.
//!
//! Zero external IMAP crates: keeps DMG size flat while supporting App Password (`LOGIN`),
//! `AUTHENTICATE XOAUTH2`, `UID SEARCH`, `UID FETCH`, `APPEND` drafts, `UID STORE` flags, and
//! persistent `IDLE` push with clean re-IDLE and reconnect handling.

use std::time::Duration;

use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio_rustls::client::TlsStream;
use tokio_rustls::rustls::pki_types::ServerName;
use tokio_rustls::TlsConnector;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const IO_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_LINE_BYTES: usize = 64 * 1024;
const MAX_LITERAL_BYTES: usize = 25 * 1024 * 1024;

#[derive(Clone, Debug)]
pub(crate) enum ImapAuth {
    Login {
        username: String,
        password: String,
    },
    XOAuth2 {
        username: String,
        access_token: String,
    },
}

#[derive(Clone, Debug, Default)]
pub(crate) struct SelectedMailbox {
    pub(crate) uidvalidity: u32,
    pub(crate) uidnext: u32,
    pub(crate) exists: u32,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ImapFetchedMessage {
    pub(crate) uid: u32,
    pub(crate) flags: Vec<String>,
    pub(crate) raw: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum IdleEvent {
    NewMail,
    Timeout,
    Disconnected,
}

pub(crate) struct ImapSession {
    reader: BufReader<TlsStream<TcpStream>>,
    next_tag: u64,
}

impl ImapSession {
    pub(crate) async fn connect(host: &str, port: u16, auth: &ImapAuth) -> Result<Self, String> {
        let host_trimmed = host.trim();
        if host_trimmed.is_empty() {
            return Err("IMAP host is empty".to_owned());
        }
        let tcp = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect((host_trimmed, port)))
            .await
            .map_err(|_| format!("timed out connecting to IMAP {host_trimmed}:{port}"))?
            .map_err(|error| format!("could not connect to IMAP {host_trimmed}:{port}: {error}"))?;
        let tls_cfg = sikemux_client::accounts::tls_config()
            .ok_or_else(|| "TLS root certificates are unavailable for IMAP".to_owned())?;
        let server_name = ServerName::try_from(host_trimmed.to_owned())
            .map_err(|_| format!("invalid IMAP TLS hostname `{host_trimmed}`"))?;
        let connector = TlsConnector::from(tls_cfg);
        let tls = tokio::time::timeout(CONNECT_TIMEOUT, connector.connect(server_name, tcp))
            .await
            .map_err(|_| format!("IMAP TLS handshake timed out for {host_trimmed}"))?
            .map_err(|error| format!("IMAP TLS handshake failed: {error}"))?;

        let mut session = Self {
            reader: BufReader::new(tls),
            next_tag: 1,
        };
        let greeting = session.read_line_limited(IO_TIMEOUT).await?;
        if !greeting.starts_with("* OK") && !greeting.starts_with("* PREAUTH") {
            return Err(format!("unexpected IMAP greeting: {}", greeting.trim()));
        }
        session.authenticate(auth).await?;
        Ok(session)
    }

    async fn authenticate(&mut self, auth: &ImapAuth) -> Result<(), String> {
        match auth {
            ImapAuth::Login { username, password } => {
                let cmd = format!(
                    "LOGIN {} {}",
                    quote_imap_string(username)?,
                    quote_imap_string(password)?
                );
                let _ = self.command(&cmd).await?;
                Ok(())
            }
            ImapAuth::XOAuth2 {
                username,
                access_token,
            } => {
                let sasl = format!("user={username}\x01auth=Bearer {access_token}\x01\x01");
                let encoded = BASE64_STANDARD.encode(sasl.as_bytes());
                let cmd = format!("AUTHENTICATE XOAUTH2 {encoded}");
                let _ = self.command(&cmd).await?;
                Ok(())
            }
        }
    }

    pub(crate) async fn select(&mut self, mailbox: &str) -> Result<SelectedMailbox, String> {
        let cmd = format!("SELECT {}", quote_imap_string(mailbox)?);
        let lines = self.command(&cmd).await?;
        Ok(parse_select_response(&lines))
    }

    pub(crate) async fn uid_search(&mut self, criteria: &str) -> Result<Vec<u32>, String> {
        if criteria.contains('\r') || criteria.contains('\n') {
            return Err("IMAP search criteria cannot contain newlines".to_owned());
        }
        let cmd = format!("UID SEARCH {criteria}");
        let lines = self.command(&cmd).await?;
        Ok(parse_search_uids(&lines))
    }

    pub(crate) async fn uid_fetch_headers(
        &mut self,
        uid_range: &str,
    ) -> Result<Vec<ImapFetchedMessage>, String> {
        let cmd = format!("UID FETCH {uid_range} (UID FLAGS BODY.PEEK[HEADER])");
        self.fetch_messages(&cmd).await
    }

    pub(crate) async fn uid_fetch_raw(
        &mut self,
        uid: u32,
    ) -> Result<Option<ImapFetchedMessage>, String> {
        let cmd = format!("UID FETCH {uid} (UID FLAGS BODY.PEEK[])");
        let mut list = self.fetch_messages(&cmd).await?;
        Ok(list.pop())
    }

    pub(crate) async fn append_draft(
        &mut self,
        mailbox: &str,
        raw_rfc5322: &str,
    ) -> Result<(), String> {
        let tag = self.next_tag_str();
        let bytes = raw_rfc5322.as_bytes();
        let header = format!(
            "{tag} APPEND {} (\\Draft) {{{}}}\r\n",
            quote_imap_string(mailbox)?,
            bytes.len()
        );
        self.write_all(header.as_bytes()).await?;
        let cont = self.read_line_limited(IO_TIMEOUT).await?;
        if !cont.starts_with('+') {
            return Err(format!("IMAP APPEND refused: {}", cont.trim()));
        }
        self.write_all(bytes).await?;
        self.write_all(b"\r\n").await?;
        let _ = self.read_until_tagged(&tag).await?;
        Ok(())
    }

    pub(crate) async fn uid_store_flags(
        &mut self,
        uid: u32,
        add_flags: &[String],
        remove_flags: &[String],
    ) -> Result<(), String> {
        if !add_flags.is_empty() {
            let flags = sanitize_imap_flags(add_flags);
            if !flags.is_empty() {
                let cmd = format!("UID STORE {uid} +FLAGS.SILENT ({})", flags.join(" "));
                let _ = self.command(&cmd).await?;
            }
        }
        if !remove_flags.is_empty() {
            let flags = sanitize_imap_flags(remove_flags);
            if !flags.is_empty() {
                let cmd = format!("UID STORE {uid} -FLAGS.SILENT ({})", flags.join(" "));
                let _ = self.command(&cmd).await?;
            }
        }
        Ok(())
    }

    /// Enters RFC 2177 IMAP IDLE and waits until new mail arrives, the server disconnects, or
    /// `idle_timeout` elapses (typically 15 minutes for periodic re-IDLE).
    pub(crate) async fn idle_wait(&mut self, idle_timeout: Duration) -> Result<IdleEvent, String> {
        let tag = self.next_tag_str();
        let cmd = format!("{tag} IDLE\r\n");
        self.write_all(cmd.as_bytes()).await?;
        let first = self.read_line_limited(IO_TIMEOUT).await?;
        if !first.starts_with('+') {
            return Err(format!(
                "IMAP server does not support IDLE: {}",
                first.trim()
            ));
        }

        let deadline = tokio::time::Instant::now() + idle_timeout;
        let event = loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                break IdleEvent::Timeout;
            }
            match tokio::time::timeout(remaining, self.read_line_raw()).await {
                Err(_) => break IdleEvent::Timeout,
                Ok(Err(_)) => return Ok(IdleEvent::Disconnected),
                Ok(Ok(line)) => {
                    let upper = line.to_ascii_uppercase();
                    if upper.starts_with("* BYE") {
                        return Ok(IdleEvent::Disconnected);
                    }
                    if upper.starts_with("* ") && upper.contains(" EXISTS") {
                        break IdleEvent::NewMail;
                    }
                }
            }
        };

        self.write_all(b"DONE\r\n").await?;
        let _ = self.read_until_tagged(&tag).await?;
        Ok(event)
    }

    pub(crate) async fn logout(mut self) {
        let tag = self.next_tag_str();
        let _ = self.write_all(format!("{tag} LOGOUT\r\n").as_bytes()).await;
    }

    fn next_tag_str(&mut self) -> String {
        let tag = format!("A{:04}", self.next_tag);
        self.next_tag = self.next_tag.wrapping_add(1);
        tag
    }

    async fn write_all(&mut self, data: &[u8]) -> Result<(), String> {
        tokio::time::timeout(IO_TIMEOUT, self.reader.get_mut().write_all(data))
            .await
            .map_err(|_| "IMAP write timed out".to_owned())?
            .map_err(|error| format!("IMAP write failed: {error}"))?;
        tokio::time::timeout(IO_TIMEOUT, self.reader.get_mut().flush())
            .await
            .map_err(|_| "IMAP flush timed out".to_owned())?
            .map_err(|error| format!("IMAP flush failed: {error}"))
    }

    async fn command(&mut self, command: &str) -> Result<Vec<String>, String> {
        let tag = self.next_tag_str();
        let wire = format!("{tag} {command}\r\n");
        self.write_all(wire.as_bytes()).await?;
        self.read_until_tagged(&tag).await
    }

    async fn read_until_tagged(&mut self, tag: &str) -> Result<Vec<String>, String> {
        let mut lines = Vec::new();
        let prefix = format!("{tag} ");
        loop {
            let line = self.read_line_limited(IO_TIMEOUT).await?;
            if let Some(rest) = line.strip_prefix(&prefix) {
                let status = rest.trim();
                if status.to_ascii_uppercase().starts_with("OK") {
                    return Ok(lines);
                }
                return Err(format!("IMAP command failed: {status}"));
            }
            // If an untagged line carries an unexpected literal, drain it cleanly.
            if let Some(lit_len) = trailing_literal_len(&line) {
                let _ = self.read_exact_limited(lit_len).await?;
            }
            lines.push(line);
        }
    }

    async fn fetch_messages(&mut self, command: &str) -> Result<Vec<ImapFetchedMessage>, String> {
        let tag = self.next_tag_str();
        let wire = format!("{tag} {command}\r\n");
        self.write_all(wire.as_bytes()).await?;

        let prefix = format!("{tag} ");
        let mut messages = Vec::new();

        loop {
            let line = self.read_line_limited(IO_TIMEOUT).await?;
            if let Some(rest) = line.strip_prefix(&prefix) {
                let status = rest.trim();
                if status.to_ascii_uppercase().starts_with("OK") {
                    return Ok(messages);
                }
                return Err(format!("IMAP FETCH failed: {status}"));
            }
            if !line.starts_with("* ") {
                continue;
            }
            let mut uid = parse_fetch_uid(&line).unwrap_or(0);
            let mut flags = parse_fetch_flags(&line);
            let mut raw = Vec::new();

            if let Some(lit_len) = trailing_literal_len(&line) {
                raw = self.read_exact_limited(lit_len).await?;
                // Consume trailing ')' line(s) closing this FETCH response.
                let tail = self.read_line_limited(IO_TIMEOUT).await?;
                if uid == 0 {
                    uid = parse_fetch_uid(&tail).unwrap_or(0);
                }
                if flags.is_empty() {
                    flags = parse_fetch_flags(&tail);
                }
            }
            if uid > 0 || !raw.is_empty() {
                messages.push(ImapFetchedMessage { uid, flags, raw });
            }
        }
    }

    async fn read_line_limited(&mut self, timeout: Duration) -> Result<String, String> {
        tokio::time::timeout(timeout, self.read_line_raw())
            .await
            .map_err(|_| "IMAP read timed out".to_owned())?
    }

    async fn read_line_raw(&mut self) -> Result<String, String> {
        let mut buf = Vec::new();
        let n = self
            .reader
            .read_until(b'\n', &mut buf)
            .await
            .map_err(|error| format!("IMAP read error: {error}"))?;
        if n == 0 {
            return Err("IMAP server closed connection".to_owned());
        }
        if buf.len() > MAX_LINE_BYTES {
            return Err("IMAP server sent oversized response line".to_owned());
        }
        Ok(String::from_utf8_lossy(&buf).into_owned())
    }

    async fn read_exact_limited(&mut self, len: usize) -> Result<Vec<u8>, String> {
        if len > MAX_LITERAL_BYTES {
            return Err(format!(
                "IMAP literal size {len} exceeds {} byte safety cap",
                MAX_LITERAL_BYTES
            ));
        }
        let mut buf = vec![0u8; len];
        tokio::time::timeout(IO_TIMEOUT, self.reader.read_exact(&mut buf))
            .await
            .map_err(|_| "IMAP literal read timed out".to_owned())?
            .map_err(|error| format!("IMAP literal read failed: {error}"))?;
        Ok(buf)
    }
}

pub(crate) fn quote_imap_string(value: &str) -> Result<String, String> {
    if value.contains('\r') || value.contains('\n') || value.contains('\0') {
        return Err("IMAP parameter cannot contain control characters".to_owned());
    }
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        if ch == '"' || ch == '\\' {
            out.push('\\');
        }
        out.push(ch);
    }
    out.push('"');
    Ok(out)
}

fn sanitize_imap_flags(flags: &[String]) -> Vec<String> {
    flags
        .iter()
        .filter_map(|raw| {
            let trimmed = raw.trim();
            if trimmed.is_empty()
                || trimmed.contains('\r')
                || trimmed.contains('\n')
                || trimmed.contains(')')
                || trimmed.contains('(')
            {
                return None;
            }
            Some(trimmed.to_owned())
        })
        .collect()
}

pub(crate) fn parse_select_response(lines: &[String]) -> SelectedMailbox {
    let mut info = SelectedMailbox::default();
    for line in lines {
        let upper = line.to_ascii_uppercase();
        if let Some(pos) = upper.find("UIDVALIDITY ") {
            if let Some(val) =
                parse_leading_u32(upper.get(pos + "UIDVALIDITY ".len()..).unwrap_or(""))
            {
                info.uidvalidity = val;
            }
        }
        if let Some(pos) = upper.find("UIDNEXT ") {
            if let Some(val) = parse_leading_u32(upper.get(pos + "UIDNEXT ".len()..).unwrap_or(""))
            {
                info.uidnext = val;
            }
        }
        if let Some(rest) = upper.strip_prefix("* ") {
            let mut parts = rest.split_whitespace();
            if let (Some(num), Some("EXISTS")) = (parts.next(), parts.next()) {
                if let Ok(n) = num.parse::<u32>() {
                    info.exists = n;
                }
            }
        }
    }
    info
}

pub(crate) fn parse_search_uids(lines: &[String]) -> Vec<u32> {
    let mut uids = Vec::new();
    for line in lines {
        let upper = line.to_ascii_uppercase();
        if let Some(rest) = upper.strip_prefix("* SEARCH") {
            for token in rest.split_whitespace() {
                if let Ok(uid) = token.parse::<u32>() {
                    uids.push(uid);
                }
            }
        }
    }
    uids
}

pub(crate) fn trailing_literal_len(line: &str) -> Option<usize> {
    let trimmed = line.trim_end_matches(['\r', '\n']);
    let without_close = trimmed.strip_suffix('}')?;
    let open = without_close.rfind('{')?;
    let num = without_close.get(open + 1..)?;
    num.parse::<usize>().ok()
}

pub(crate) fn parse_fetch_uid(line: &str) -> Option<u32> {
    let upper = line.to_ascii_uppercase();
    let idx = upper.find("UID ")?;
    parse_leading_u32(upper.get(idx + 4..)?)
}

pub(crate) fn parse_fetch_flags(line: &str) -> Vec<String> {
    let upper = line.to_ascii_uppercase();
    let Some(idx) = upper.find("FLAGS (") else {
        return Vec::new();
    };
    let start = idx + "FLAGS (".len();
    let Some(tail) = line.get(start..) else {
        return Vec::new();
    };
    let Some(end) = tail.find(')') else {
        return Vec::new();
    };
    tail.get(..end)
        .unwrap_or("")
        .split_whitespace()
        .map(str::to_owned)
        .collect()
}

fn parse_leading_u32(text: &str) -> Option<u32> {
    let digits: String = text.chars().take_while(char::is_ascii_digit).collect();
    digits.parse::<u32>().ok()
}
