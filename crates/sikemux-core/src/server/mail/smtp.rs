//! Minimal pure-Rust RFC 5321 SMTP client over already-linked `tokio-rustls`.
//!
//! Supports implicit TLS (port 465) and STARTTLS (port 587) with `AUTH PLAIN` and `AUTH XOAUTH2`.

use std::time::Duration;

use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio_rustls::rustls::pki_types::ServerName;
use tokio_rustls::TlsConnector;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const IO_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone, Debug)]
pub(crate) enum SmtpAuth {
    Plain {
        username: String,
        password: String,
    },
    XOAuth2 {
        username: String,
        access_token: String,
    },
}

pub(crate) async fn send_message(
    host: &str,
    port: u16,
    use_starttls: bool,
    auth: &SmtpAuth,
    envelope_from: &str,
    recipients: &[String],
    raw_rfc5322: &str,
) -> Result<(), String> {
    let host_trimmed = host.trim();
    if host_trimmed.is_empty() {
        return Err("SMTP host is empty".to_owned());
    }
    if recipients.is_empty() {
        return Err("SMTP send requires at least one recipient".to_owned());
    }
    let tls_cfg = sikemux_client::accounts::tls_config()
        .ok_or_else(|| "TLS root certificates are unavailable for SMTP".to_owned())?;
    let server_name = ServerName::try_from(host_trimmed.to_owned())
        .map_err(|_| format!("invalid SMTP TLS hostname `{host_trimmed}`"))?;
    let connector = TlsConnector::from(tls_cfg);

    let tcp = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect((host_trimmed, port)))
        .await
        .map_err(|_| format!("timed out connecting to SMTP {host_trimmed}:{port}"))?
        .map_err(|error| format!("could not connect to SMTP {host_trimmed}:{port}: {error}"))?;

    let implicit_tls = port == 465 || !use_starttls;
    let tls_stream = if implicit_tls {
        let tls = tokio::time::timeout(CONNECT_TIMEOUT, connector.connect(server_name, tcp))
            .await
            .map_err(|_| format!("SMTP TLS handshake timed out for {host_trimmed}"))?
            .map_err(|error| format!("SMTP TLS handshake failed: {error}"))?;
        let mut reader = BufReader::new(tls);
        expect_code(&mut reader, 220, "greeting").await?;
        send_cmd(&mut reader, "EHLO sikemux.local", 250).await?;
        reader
    } else {
        let mut plain = BufReader::new(tcp);
        expect_code(&mut plain, 220, "greeting").await?;
        send_cmd(&mut plain, "EHLO sikemux.local", 250).await?;
        send_cmd(&mut plain, "STARTTLS", 220).await?;
        let raw_tcp = plain.into_inner();
        let tls = tokio::time::timeout(CONNECT_TIMEOUT, connector.connect(server_name, raw_tcp))
            .await
            .map_err(|_| format!("SMTP STARTTLS handshake timed out for {host_trimmed}"))?
            .map_err(|error| format!("SMTP STARTTLS handshake failed: {error}"))?;
        let mut reader = BufReader::new(tls);
        send_cmd(&mut reader, "EHLO sikemux.local", 250).await?;
        reader
    };

    let mut reader = tls_stream;
    match auth {
        SmtpAuth::Plain { username, password } => {
            let sasl = format!("\0{username}\0{password}");
            let encoded = BASE64_STANDARD.encode(sasl.as_bytes());
            send_cmd(&mut reader, &format!("AUTH PLAIN {encoded}"), 235).await?;
        }
        SmtpAuth::XOAuth2 {
            username,
            access_token,
        } => {
            let sasl = format!("user={username}\x01auth=Bearer {access_token}\x01\x01");
            let encoded = BASE64_STANDARD.encode(sasl.as_bytes());
            send_cmd(&mut reader, &format!("AUTH XOAUTH2 {encoded}"), 235).await?;
        }
    }

    validate_envelope_addr(envelope_from)?;
    send_cmd(&mut reader, &format!("MAIL FROM:<{envelope_from}>"), 250).await?;
    for rcpt in recipients {
        validate_envelope_addr(rcpt)?;
        send_cmd(&mut reader, &format!("RCPT TO:<{rcpt}>"), 250).await?;
    }
    send_cmd(&mut reader, "DATA", 354).await?;

    let stuffed = dot_stuff(raw_rfc5322);
    write_bytes(&mut reader, stuffed.as_bytes()).await?;
    write_bytes(&mut reader, b"\r\n.\r\n").await?;
    expect_code(&mut reader, 250, "DATA accept").await?;

    let _ = write_bytes(&mut reader, b"QUIT\r\n").await;
    Ok(())
}

fn validate_envelope_addr(addr: &str) -> Result<(), String> {
    if addr.contains('\r') || addr.contains('\n') || addr.contains('<') || addr.contains('>') {
        return Err(format!("invalid SMTP envelope address `{addr}`"));
    }
    Ok(())
}

/// Applies RFC 5321 section 4.5.2 transparency dot-stuffing to message lines.
pub(crate) fn dot_stuff(raw: &str) -> String {
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    let mut out = String::with_capacity(normalized.len() + 16);
    for (idx, line) in normalized.split('\n').enumerate() {
        if idx > 0 {
            out.push_str("\r\n");
        }
        if line.starts_with('.') {
            out.push('.');
        }
        out.push_str(line);
    }
    out
}

async fn send_cmd<S>(reader: &mut BufReader<S>, cmd: &str, want: u16) -> Result<(), String>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let wire = format!("{cmd}\r\n");
    write_bytes(reader, wire.as_bytes()).await?;
    expect_code(reader, want, cmd).await
}

async fn write_bytes<S>(reader: &mut BufReader<S>, bytes: &[u8]) -> Result<(), String>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    tokio::time::timeout(IO_TIMEOUT, reader.get_mut().write_all(bytes))
        .await
        .map_err(|_| "SMTP write timed out".to_owned())?
        .map_err(|error| format!("SMTP write failed: {error}"))?;
    tokio::time::timeout(IO_TIMEOUT, reader.get_mut().flush())
        .await
        .map_err(|_| "SMTP flush timed out".to_owned())?
        .map_err(|error| format!("SMTP flush failed: {error}"))
}

async fn expect_code<S>(reader: &mut BufReader<S>, want: u16, step: &str) -> Result<(), String>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let (code, last_line) = loop {
        let mut line = String::new();
        let n = tokio::time::timeout(IO_TIMEOUT, reader.read_line(&mut line))
            .await
            .map_err(|_| format!("SMTP read timed out during {step}"))?
            .map_err(|error| format!("SMTP read failed during {step}: {error}"))?;
        if n == 0 {
            return Err(format!("SMTP server closed connection during {step}"));
        }
        let code_str = line.get(..3).unwrap_or("");
        let parsed = code_str.parse::<u16>().unwrap_or(0);
        let cont = line.as_bytes().get(3) == Some(&b'-');
        if !cont {
            break (parsed, line);
        }
    };
    if code == want || (want == 250 && (250..=259).contains(&code)) {
        return Ok(());
    }
    Err(format!(
        "SMTP {step} failed (code {code}): {}",
        last_line.trim()
    ))
}
