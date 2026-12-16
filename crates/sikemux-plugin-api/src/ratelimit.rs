//! A service's rate limit, as its answers describe it. Once a limit is spent,
//! requests are refused here until it resets without reaching the service,
//! since services treat requests made into a spent limit as abuse and hold
//! the account back for longer.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::Duration;

use reqwest::header::HeaderMap;
use reqwest::StatusCode;
use sikemux_process::clock::epoch_secs;
use sikemux_process::sync::Locked;

use crate::service::ServiceError;

/// The wait after a refusal that names none, doubled for each refusal in a row.
const FIRST_WAIT_SECS: u64 = 60;
const LONGEST_WAIT_SECS: u64 = 15 * 60;
/// A wait this short is sat out and the request sent again, rather than failing it.
const SHORT_WAIT_SECS: u64 = 3;

/// The headers a service reports its limit in.
pub struct LimitHeaders {
    pub remaining: Option<&'static str>,
    /// When the count starts again, in seconds since the epoch.
    pub reset: Option<&'static str>,
    /// Which separate limit bucket the answer belongs to, such as GitHub's `core` or `search`.
    pub resource: Option<&'static str>,
}

impl LimitHeaders {
    pub const RETRY_AFTER: Self = Self {
        remaining: None,
        reset: None,
        resource: None,
    };
}

#[derive(Clone, Copy, Default)]
struct State {
    /// Requests are held back until this, in seconds since the epoch.
    held_until: Option<u64>,
    /// Refusals in a row, which lengthen the wait.
    strikes: u32,
}

/// Each account, and each separate limit bucket it reports, has a limit of its own.
pub struct RateLimits {
    headers: LimitHeaders,
    states: Mutex<BTreeMap<String, BTreeMap<String, State>>>,
}

fn number(headers: &HeaderMap, name: &str) -> Option<u64> {
    headers.get(name)?.to_str().ok()?.trim().parse().ok()
}

fn backoff(strikes: u32) -> u64 {
    FIRST_WAIT_SECS
        .saturating_mul(1 << strikes.saturating_sub(1).min(6))
        .min(LONGEST_WAIT_SECS)
}

impl RateLimits {
    pub const fn new(headers: LimitHeaders) -> Self {
        Self {
            headers,
            states: Mutex::new(BTreeMap::new()),
        }
    }

    /// How long to hold off after this answer, if it says a limit is spent. A
    /// 403 counts only when it says so, since it may just mean the account may not.
    fn spent(
        &self,
        status: StatusCode,
        headers: &HeaderMap,
        body: &[u8],
        strikes: u32,
    ) -> Option<u64> {
        if !matches!(status.as_u16(), 403 | 429) {
            return None;
        }
        if let Some(after) = number(headers, "retry-after") {
            return Some(after);
        }
        let named = |name: Option<&str>| name.and_then(|name| number(headers, name));
        let remaining = named(self.headers.remaining);
        let none_left = remaining == Some(0);
        // A 429 with requests still left is a burst limit; the reset names the hourly one.
        let hourly_spent = none_left || (status == 429 && remaining.is_none());
        if let Some(at) = named(self.headers.reset).filter(|_| hourly_spent) {
            return Some(at.saturating_sub(epoch_secs()));
        }
        let secondary = String::from_utf8_lossy(body)
            .to_ascii_lowercase()
            .contains("secondary rate limit");
        (status == StatusCode::TOO_MANY_REQUESTS || secondary || none_left)
            .then(|| backoff(strikes.saturating_add(1)))
    }

    fn resource<'a>(&self, headers: &'a HeaderMap, bucket: &'a str) -> &'a str {
        self.headers
            .resource
            .and_then(|name| headers.get(name)?.to_str().ok())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or(bucket)
    }

    /// The wait this answer means, when it says a limit is spent.
    pub fn wait_for(
        &self,
        account: &str,
        bucket: &str,
        status: StatusCode,
        headers: &HeaderMap,
        body: &[u8],
    ) -> Option<u64> {
        let bucket = self.resource(headers, bucket);
        let strikes = self
            .states
            .locked()
            .get(account)
            .and_then(|buckets| buckets.get(bucket))
            .map_or(0, |state| state.strikes);
        self.spent(status, headers, body, strikes)
    }

    /// A wait short enough to sit out before sending the request again.
    pub fn short_wait(
        &self,
        account: &str,
        bucket: &str,
        status: StatusCode,
        headers: &HeaderMap,
        body: &[u8],
    ) -> Option<Duration> {
        self.wait_for(account, bucket, status, headers, body)
            .filter(|secs| *secs <= SHORT_WAIT_SECS)
            .map(|secs| Duration::from_secs(secs.max(1)))
    }

    /// Refuses a request while a spent limit has not yet reset.
    pub fn check<S>(&self, account: &str, bucket: &str) -> Result<(), ServiceError<S>> {
        let now = epoch_secs();
        match self
            .states
            .locked()
            .get(account)
            .and_then(|buckets| buckets.get(bucket))
            .and_then(|state| state.held_until)
        {
            Some(until) if until > now => Err(ServiceError::RateLimited {
                resets_in_secs: Some(until - now),
            }),
            _ => Ok(()),
        }
    }

    /// Keeps what an answer says about the limit, and holds requests back if
    /// it is spent, saying for how long.
    pub fn observe(
        &self,
        account: &str,
        bucket: &str,
        status: StatusCode,
        headers: &HeaderMap,
        body: &[u8],
    ) -> Option<u64> {
        let bucket = self.resource(headers, bucket);
        let mut states = self.states.locked();
        let buckets = match states.get_mut(account) {
            Some(buckets) => buckets,
            None => states.entry(account.to_owned()).or_default(),
        };
        let state = match buckets.get_mut(bucket) {
            Some(state) => state,
            None => buckets.entry(bucket.to_owned()).or_default(),
        };
        let spent = self
            .spent(status, headers, body, state.strikes)
            .map(|wait| wait.max(1));
        match spent {
            Some(wait) => {
                state.strikes = state.strikes.saturating_add(1);
                state.held_until = Some(epoch_secs() + wait);
            }
            None if status.is_success() => state.strikes = 0,
            None => {}
        }
        spent
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::HeaderValue;

    struct Test;

    impl crate::Service for Test {
        const ID: &'static str = "test";
        const NAME: &'static str = "Test";
    }

    const GITHUB: LimitHeaders = LimitHeaders {
        remaining: Some("x-ratelimit-remaining"),
        reset: Some("x-ratelimit-reset"),
        resource: Some("x-ratelimit-resource"),
    };

    fn headers(pairs: &[(&'static str, &str)]) -> Result<HeaderMap, String> {
        let mut map = HeaderMap::new();
        for (name, value) in pairs {
            map.insert(
                *name,
                HeaderValue::from_str(value).map_err(|error| error.to_string())?,
            );
        }
        Ok(map)
    }

    #[test]
    fn a_spent_limit_waits_until_it_resets() -> Result<(), String> {
        let limits = RateLimits::new(GITHUB);
        let reset = (epoch_secs() + 120).to_string();
        let spent = headers(&[
            ("x-ratelimit-remaining", "0"),
            ("x-ratelimit-reset", &reset),
        ])?;
        let wait = limits.wait_for("a", "core", StatusCode::FORBIDDEN, &spent, b"{}");
        assert!(
            wait.is_some_and(|wait| (118..=120).contains(&wait)),
            "{wait:?}"
        );
        Ok(())
    }

    #[test]
    fn a_plain_refusal_is_not_a_limit() -> Result<(), String> {
        let limits = RateLimits::new(GITHUB);
        let some_left = headers(&[("x-ratelimit-remaining", "4000")])?;
        let body = br#"{"message":"Resource not accessible by integration"}"#;
        assert_eq!(
            limits.wait_for("a", "core", StatusCode::FORBIDDEN, &some_left, body),
            None
        );
        let after = headers(&[("retry-after", "5")])?;
        assert_eq!(
            limits.wait_for("a", "core", StatusCode::OK, &after, b""),
            None
        );
        let secondary = br#"{"message":"You have exceeded a secondary rate limit."}"#;
        assert_eq!(
            limits.wait_for("a", "core", StatusCode::FORBIDDEN, &some_left, secondary),
            Some(60)
        );
        let reset = (epoch_secs() + 1800).to_string();
        let burst = headers(&[
            ("x-ratelimit-remaining", "4580"),
            ("x-ratelimit-reset", &reset),
        ])?;
        assert_eq!(
            limits.wait_for(
                "a",
                "core",
                StatusCode::TOO_MANY_REQUESTS,
                &burst,
                secondary
            ),
            Some(60)
        );
        Ok(())
    }

    #[test]
    fn once_refused_nothing_is_sent_until_the_wait_is_over_and_each_refusal_waits_longer(
    ) -> Result<(), String> {
        let limits = RateLimits::new(GITHUB);
        let some_left = headers(&[("x-ratelimit-remaining", "12")])?;
        limits.observe("a", "core", StatusCode::OK, &some_left, b"");
        assert!(limits.check::<Test>("a", "core").is_ok());
        limits.observe(
            "a",
            "core",
            StatusCode::TOO_MANY_REQUESTS,
            &HeaderMap::new(),
            b"",
        );
        assert!(matches!(
            limits.check::<Test>("a", "core"),
            Err(ServiceError::RateLimited { resets_in_secs: Some(secs) }) if (59..=60).contains(&secs)
        ));
        assert!(limits.check::<Test>("another", "core").is_ok());
        assert_eq!(
            limits.observe(
                "a",
                "core",
                StatusCode::TOO_MANY_REQUESTS,
                &HeaderMap::new(),
                b""
            ),
            Some(120)
        );
        assert_eq!(backoff(20), LONGEST_WAIT_SECS);
        Ok(())
    }

    #[test]
    fn spending_one_resource_bucket_does_not_hold_back_another() -> Result<(), String> {
        let limits = RateLimits::new(GITHUB);
        let reset = (epoch_secs() + 31).to_string();
        let search_spent = headers(&[
            ("x-ratelimit-limit", "30"),
            ("x-ratelimit-remaining", "0"),
            ("x-ratelimit-reset", &reset),
            ("x-ratelimit-resource", "search"),
        ])?;
        let wait = limits.observe(
            "github.com:",
            "search",
            StatusCode::FORBIDDEN,
            &search_spent,
            b"{}",
        );
        assert!(wait.is_some_and(|secs| (29..=31).contains(&secs)));
        assert!(matches!(
            limits.check::<Test>("github.com:", "search"),
            Err(ServiceError::RateLimited { resets_in_secs: Some(secs) }) if (29..=31).contains(&secs)
        ));
        assert!(limits.check::<Test>("github.com:", "core").is_ok());

        // Even when a caller defaults to `core`, a response naming a separate resource header
        // must not hold back `core`.
        let specialized = headers(&[
            ("x-ratelimit-remaining", "0"),
            ("x-ratelimit-reset", &reset),
            ("x-ratelimit-resource", "dependency_snapshots"),
        ])?;
        limits.observe(
            "github.com:",
            "core",
            StatusCode::FORBIDDEN,
            &specialized,
            b"{}",
        );
        assert!(limits.check::<Test>("github.com:", "core").is_ok());
        assert!(limits
            .check::<Test>("github.com:", "dependency_snapshots")
            .is_err());

        // Strikes in `search` do not escalate backoff in `core`.
        assert_eq!(
            limits.observe(
                "github.com:",
                "core",
                StatusCode::TOO_MANY_REQUESTS,
                &HeaderMap::new(),
                b""
            ),
            Some(60)
        );
        Ok(())
    }
}
