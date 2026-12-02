use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::time::Duration;

use reqwest::header::{HeaderMap, HeaderName, HeaderValue, AUTHORIZATION, LOCATION};
use reqwest::{Client, Method, Response};
use url::{Host, Url};

const MAX_REDIRECTS: usize = 5;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

pub fn build_client() -> Result<Client, String> {
    Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(REQUEST_TIMEOUT)
        .user_agent(concat!("Sikemux/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|error| format!("failed to build HTTP client: {error}"))
}

pub fn is_explicit_loopback(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

pub fn validate_endpoint_url(raw: &str) -> Result<Url, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("MCP server URL is required".into());
    }
    if trimmed.chars().any(|c| {
        c.is_control()
            || matches!(
                c,
                ';' | '|' | '`' | '$' | '<' | '>' | '"' | '\'' | '\\' | '\0'
            )
    }) {
        return Err("URL contains forbidden control or shell characters".into());
    }
    let url = Url::parse(trimmed).map_err(|error| format!("invalid URL `{trimmed}`: {error}"))?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err("URL must not embed credentials".into());
    }
    if url.host().is_none() {
        return Err("URL must include a host".into());
    }
    match url.scheme() {
        "https" => Ok(url),
        "http" if is_explicit_loopback(&url) => Ok(url),
        "http" => {
            Err("plain HTTP is only allowed for loopback (127.0.0.1 / [::1]); use https://".into())
        }
        other => Err(format!(
            "unsupported URL scheme `{other}`; expected https://"
        )),
    }
}

pub fn is_blocked_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_blocked_ipv4(v4),
        IpAddr::V6(v6) => is_blocked_ipv6(v6),
    }
}

fn is_blocked_ipv4(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    let is_cgnat = octets[0] == 100 && (octets[1] & 0b1100_0000) == 64;
    let is_benchmark = octets[0] == 198 && (octets[1] == 18 || octets[1] == 19);
    ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_documentation()
        || ip.is_unspecified()
        || ip.is_multicast()
        || is_cgnat
        || is_benchmark
}

fn is_blocked_ipv6(ip: Ipv6Addr) -> bool {
    if let Some(mapped) = ip.to_ipv4_mapped() {
        return is_blocked_ipv4(mapped);
    }
    let seg0 = ip.segments()[0];
    let is_ula = (seg0 & 0xfe00) == 0xfc00;
    let is_link_local = (seg0 & 0xffc0) == 0xfe80;
    ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() || is_ula || is_link_local
}

pub async fn check_ssrf(url: &Url) -> Result<(), String> {
    let allow_loopback = is_explicit_loopback(url);
    let host = url
        .host_str()
        .ok_or_else(|| "URL is missing a host".to_owned())?;
    let port = url.port_or_known_default().unwrap_or(443);

    match url.host() {
        Some(Host::Ipv4(v4)) => {
            let ip = IpAddr::V4(v4);
            if allow_loopback {
                if !ip.is_loopback() {
                    return Err("loopback URL resolved to non-loopback IP".into());
                }
            } else if is_blocked_public_ip(ip) {
                return Err(format!(
                    "refusing to connect to private or reserved IP {ip}"
                ));
            }
            return Ok(());
        }
        Some(Host::Ipv6(v6)) => {
            let ip = IpAddr::V6(v6);
            if allow_loopback {
                if !ip.is_loopback() {
                    return Err("loopback URL resolved to non-loopback IP".into());
                }
            } else if is_blocked_public_ip(ip) {
                return Err(format!(
                    "refusing to connect to private or reserved IP {ip}"
                ));
            }
            return Ok(());
        }
        Some(Host::Domain(_)) => {}
        None => return Err("URL is missing a host".into()),
    }

    let addrs = tokio::net::lookup_host((host, port))
        .await
        .map_err(|error| format!("DNS resolution failed for {host}: {error}"))?;

    let mut resolved_any = false;
    for addr in addrs {
        resolved_any = true;
        let ip = addr.ip();
        if allow_loopback {
            if !ip.is_loopback() {
                return Err(format!("localhost resolved to non-loopback address {ip}"));
            }
        } else if is_blocked_public_ip(ip) {
            return Err(format!(
                "refusing to connect to {host}: resolved to private or link-local IP {ip}"
            ));
        }
    }
    if !resolved_any {
        return Err(format!("DNS resolution returned no addresses for {host}"));
    }
    Ok(())
}

pub fn same_origin(a: &Url, b: &Url) -> bool {
    a.scheme() == b.scheme()
        && a.host_str() == b.host_str()
        && a.port_or_known_default() == b.port_or_known_default()
}

pub fn bearer_header_value(token: &str) -> Result<HeaderValue, String> {
    HeaderValue::from_str(&format!("Bearer {}", token.trim()))
        .map_err(|_| "access token contains invalid header characters".to_owned())
}

pub async fn send_pinned(
    client: &Client,
    method: Method,
    url: &Url,
    headers: &HeaderMap,
    sensitive_header_names: &[HeaderName],
    body: Option<Vec<u8>>,
) -> Result<(Url, Response), String> {
    let mut current_url = url.clone();
    let mut current_method = method;
    let mut current_headers = headers.clone();
    let mut current_body = body;

    for _hop in 0..=MAX_REDIRECTS {
        check_ssrf(&current_url).await?;
        let mut req = client.request(current_method.clone(), current_url.clone());
        req = req.headers(current_headers.clone());
        if let Some(bytes) = &current_body {
            req = req.body(bytes.clone());
        }
        let response = req.send().await.map_err(|error| {
            format!(
                "request to {} failed: {error}",
                current_url.host_str().unwrap_or("server")
            )
        })?;
        let status = response.status();
        if !status.is_redirection() {
            return Ok((current_url, response));
        }
        let Some(location) = response
            .headers()
            .get(LOCATION)
            .and_then(|v| v.to_str().ok())
        else {
            return Ok((current_url, response));
        };
        let next_url = current_url
            .join(location)
            .map_err(|error| format!("invalid redirect URL: {error}"))?;
        let next_url = validate_endpoint_url(next_url.as_str())?;
        if !same_origin(&current_url, &next_url) {
            current_headers.remove(AUTHORIZATION);
            for name in sensitive_header_names {
                current_headers.remove(name);
            }
        }
        if matches!(status.as_u16(), 301..=303) && current_method == Method::POST {
            current_method = Method::GET;
            current_body = None;
        }
        current_url = next_url;
    }

    Err(format!("too many redirects (>{MAX_REDIRECTS})"))
}

pub fn origin_label(raw: &str) -> String {
    Url::parse(raw)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
        .unwrap_or_else(|| raw.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_public_http_and_allows_loopback_http() {
        assert!(validate_endpoint_url("https://mcp.notion.com/mcp").is_ok());
        assert!(validate_endpoint_url("http://127.0.0.1:8080/mcp").is_ok());
        assert!(validate_endpoint_url("http://[::1]:8080/mcp").is_ok());
        assert!(validate_endpoint_url("http://mcp.notion.com/mcp").is_err());
        assert!(validate_endpoint_url("https://user:pass@mcp.notion.com/mcp").is_err());
    }

    #[test]
    fn blocks_private_and_metadata_ips() {
        assert!(is_blocked_public_ip(IpAddr::V4(Ipv4Addr::new(
            169, 254, 169, 254
        ))));
        assert!(is_blocked_public_ip(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1))));
        assert!(is_blocked_public_ip(IpAddr::V4(Ipv4Addr::new(
            192, 168, 1, 1
        ))));
        assert!(is_blocked_public_ip(IpAddr::V4(Ipv4Addr::new(
            127, 0, 0, 1
        ))));
        assert!(is_blocked_public_ip(IpAddr::V4(Ipv4Addr::new(
            100, 64, 0, 1
        ))));
        assert!(!is_blocked_public_ip(IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1))));
    }

    #[test]
    fn bearer_header_always_capitalized() {
        let value = bearer_header_value("tok_123").ok();
        assert_eq!(
            value.as_ref().and_then(|v| v.to_str().ok()),
            Some("Bearer tok_123")
        );
    }
}
