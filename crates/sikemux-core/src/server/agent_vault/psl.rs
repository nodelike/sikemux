//! Mozilla Public Suffix List (ICANN + PRIVATE sections) for registrable-domain matching.
//!
//! Embedded as zstd-compressed ASCII punycode rules (`psl.txt.zst`, sourced from
//! `https://publicsuffix.org/list/public_suffix_list.dat`) and parsed once on first use.

use std::collections::HashSet;
use std::sync::LazyLock;

use url::Host;

const PSL_ZST: &[u8] = include_bytes!("psl.txt.zst");

struct PublicSuffixList {
    exact: HashSet<String>,
    wildcards: HashSet<String>,
    exceptions: HashSet<String>,
}

impl PublicSuffixList {
    fn load() -> Self {
        let mut exact = HashSet::new();
        let mut wildcards = HashSet::new();
        let mut exceptions = HashSet::new();
        let Ok(raw) = zstd::bulk::decompress(PSL_ZST, 512 * 1024) else {
            return Self {
                exact,
                wildcards,
                exceptions,
            };
        };
        let Ok(text) = std::str::from_utf8(&raw) else {
            return Self {
                exact,
                wildcards,
                exceptions,
            };
        };
        for line in text.lines() {
            let rule = line.trim();
            if rule.is_empty() || rule.starts_with("//") {
                continue;
            }
            if let Some(exc) = rule.strip_prefix('!') {
                exceptions.insert(exc.to_owned());
            } else if let Some(wild) = rule.strip_prefix("*.") {
                wildcards.insert(wild.to_owned());
            } else {
                exact.insert(rule.to_owned());
            }
        }
        Self {
            exact,
            wildcards,
            exceptions,
        }
    }

    fn suffix_label_count(&self, labels: &[&str]) -> Option<usize> {
        let n = labels.len();
        if n == 0 {
            return None;
        }
        for start in 0..n {
            let Some(tail) = labels.get(start..) else {
                continue;
            };
            let cand = tail.join(".");
            if self.exceptions.contains(&cand) {
                return Some((n - start).saturating_sub(1));
            }
        }
        for start in 0..n {
            let Some(tail) = labels.get(start..) else {
                continue;
            };
            let cand = tail.join(".");
            if self.exact.contains(&cand) {
                return Some(n - start);
            }
            if start + 1 < n {
                if let Some(parent_tail) = labels.get(start + 1..) {
                    let parent = parent_tail.join(".");
                    if self.wildcards.contains(&parent) {
                        return Some(n - start);
                    }
                }
            }
        }
        None
    }
}

static PSL: LazyLock<PublicSuffixList> = LazyLock::new(PublicSuffixList::load);

/// Computes the registrable domain (eTLD+1) using the full Mozilla Public Suffix List.
/// Returns `None` if `host` is empty, malformed, or itself a public suffix (e.g. `co.uk`, `github.io`).
pub(crate) fn registrable_domain(host: &str) -> Option<String> {
    let host = host.trim().trim_end_matches('.');
    if host.is_empty() {
        return None;
    }
    if host.parse::<std::net::IpAddr>().is_ok() {
        return Some(host.to_owned());
    }
    let ascii = match Host::parse(host).ok()? {
        Host::Ipv4(ip) => return Some(ip.to_string()),
        Host::Ipv6(ip) => return Some(ip.to_string()),
        Host::Domain(domain) => domain,
    };
    let labels: Vec<&str> = ascii.split('.').collect();
    if labels.is_empty() || labels.iter().any(|label| label.is_empty()) {
        return None;
    }
    let n = labels.len();
    let suffix_len = match PSL.suffix_label_count(&labels) {
        Some(len) => len,
        None if n == 1 => return Some(ascii),
        None => 1,
    };
    if n <= suffix_len {
        return None;
    }
    let start = n.checked_sub(suffix_len + 1)?;
    labels.get(start..).map(|slice| slice.join("."))
}
