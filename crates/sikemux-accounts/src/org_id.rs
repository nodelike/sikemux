//! Compile-time distinct newtypes for server-local (`RawOrgId`) vs cross-server canonical
//! (`CanonicalOrgId`) organization identifiers.
//!
//! - [`RawOrgId`] is always a single validated path segment (e.g. `"org_abc"` or a UUID) used in
//!   HTTP API paths (`/v1/orgs/{raw}`, `/ee/v1/orgs/{raw}`), `org_space_key`/`org_project_key`
//!   hashing, and per-server storage maps. It never contains `'/'`.
//! - [`CanonicalOrgId`] is always a cross-server canonical key: bare `"<raw>"` for Sikemux Cloud
//!   and `"srv_<16hex>/<raw>"` for self-hosted servers.
//!
//! Neither type implements `Deref<Target = str>`, `PartialEq` with the other, or implicit `From`
//! conversions between the two, so passing a `CanonicalOrgId` where a `RawOrgId` is expected (or
//! vice versa) is a compile-time error.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use sikemux_client::accounts::config::{OrgRef, ServerId};

/// Server-local bare organization identifier (never prefixed with `<server_id>/`).
#[repr(transparent)]
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(transparent)]
pub struct RawOrgId(String);

impl RawOrgId {
    /// Parses and validates a bare server-local org ID.
    /// Rejects empty values, path traversal segments, slashes, query/fragment delimiters,
    /// whitespace, and control characters (including any `<server_id>/<raw>` canonical string).
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty()
            || trimmed == "."
            || trimmed == ".."
            || trimmed.contains('/')
            || trimmed.contains('\\')
            || trimmed.contains('?')
            || trimmed.contains('#')
            || trimmed
                .chars()
                .any(|ch| ch.is_control() || ch.is_whitespace())
        {
            return None;
        }
        Some(Self(trimmed.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn into_inner(self) -> String {
        self.0
    }

    /// Scopes this bare org ID to `server_id`, producing a [`CanonicalOrgId`].
    pub fn scope_to(&self, server_id: &ServerId) -> CanonicalOrgId {
        CanonicalOrgId::from_parts(server_id, self)
    }

    /// Normalizes this raw org ID for hashed project/space key derivation:
    /// UUIDs normalize to lowercase hyphenated; non-UUIDs preserve case (e.g. Cloud Clerk IDs).
    pub fn normalized_for_key(&self) -> String {
        if let Ok(parsed) = uuid::Uuid::parse_str(&self.0) {
            parsed.hyphenated().to_string()
        } else {
            self.0.clone()
        }
    }

    /// Normalizes this raw org ID for hashed key derivation on `server_id`:
    /// UUIDs normalize to lowercase hyphenated; non-Cloud non-UUID IDs lowercase; Cloud Clerk
    /// org IDs preserve case for compatibility with existing Cloud peers.
    pub fn normalized_for_server_key(&self, server_id: &ServerId) -> String {
        if let Ok(parsed) = uuid::Uuid::parse_str(&self.0) {
            parsed.hyphenated().to_string()
        } else if !server_id.is_cloud() {
            self.0.to_ascii_lowercase()
        } else {
            self.0.clone()
        }
    }

    /// Compares two bare org IDs within the same server plane.
    pub fn same_on_server(&self, other: &Self, is_non_cloud: bool) -> bool {
        if self.0 == other.0 {
            return true;
        }
        if is_non_cloud || uuid::Uuid::parse_str(&self.0).is_ok() {
            self.0.eq_ignore_ascii_case(&other.0)
        } else {
            false
        }
    }
}

impl fmt::Display for RawOrgId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for RawOrgId {
    type Err = &'static str;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s).ok_or("invalid raw org id")
    }
}

impl<'de> Deserialize<'de> for RawOrgId {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).ok_or_else(|| serde::de::Error::custom("invalid raw org id"))
    }
}

/// Cross-server canonical organization identifier:
/// bare `"<raw>"` for Sikemux Cloud, `"srv_<16hex>/<raw>"` for self-hosted servers.
#[repr(transparent)]
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(transparent)]
pub struct CanonicalOrgId(String);

impl CanonicalOrgId {
    /// Parses a canonical org identifier (`"<raw>"`, `"cloud/<raw>"`, or `"srv_<16hex>/<raw>"`)
    /// and validates the inner org segment as a [`RawOrgId`].
    pub fn parse(raw: &str) -> Option<Self> {
        let parsed = OrgRef::parse(raw)?;
        let validated_raw = RawOrgId::parse(&parsed.org_id)?;
        Some(Self::from_parts(&parsed.server_id, &validated_raw))
    }

    /// Builds a canonical org identifier from a validated `(server_id, raw_org_id)` pair.
    pub fn from_parts(server_id: &ServerId, raw: &RawOrgId) -> Self {
        if server_id.is_cloud() {
            Self(raw.0.clone())
        } else {
            Self(format!("{}/{}", server_id.as_str(), raw.0))
        }
    }

    /// Builds a Cloud-scoped canonical org identifier from a bare [`RawOrgId`].
    pub fn cloud(raw: &RawOrgId) -> Self {
        Self(raw.0.clone())
    }

    /// Converts an [`OrgRef`] into a validated [`CanonicalOrgId`].
    pub fn from_org_ref(org_ref: &OrgRef) -> Option<Self> {
        let raw = RawOrgId::parse(&org_ref.org_id)?;
        Some(Self::from_parts(&org_ref.server_id, &raw))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn into_inner(self) -> String {
        self.0
    }

    pub fn to_org_ref(&self) -> OrgRef {
        match self.0.split_once('/') {
            Some((prefix, rest)) => OrgRef::new(
                ServerId::parse_id(prefix).unwrap_or_else(ServerId::cloud),
                rest,
            ),
            None => OrgRef::cloud(self.0.as_str()),
        }
    }

    pub fn server_id(&self) -> ServerId {
        self.to_org_ref().server_id
    }

    /// Extracts the server-local [`RawOrgId`] component.
    pub fn raw_org_id(&self) -> RawOrgId {
        match self.0.split_once('/') {
            Some((_, rest)) => RawOrgId(rest.to_owned()),
            None => RawOrgId(self.0.clone()),
        }
    }

    pub fn is_cloud(&self) -> bool {
        !self.0.contains('/')
    }

    pub fn is_explicitly_scoped(&self) -> bool {
        self.0.contains('/')
    }

    /// Normalizes the raw org segment for hashed key derivation (`org_space_key` / `org_project_key`).
    pub fn normalized_key_segment(&self) -> String {
        let server_id = self.server_id();
        self.raw_org_id().normalized_for_server_key(&server_id)
    }

    /// Strict same-server org equality check: never matches across different `ServerId`s,
    /// while handling UUID case-insensitivity and non-Cloud case normalization within a server.
    pub fn same_org(&self, other: &Self) -> bool {
        if self.0 == other.0 {
            return true;
        }
        let a = self.to_org_ref();
        let b = other.to_org_ref();
        if a.server_id != b.server_id {
            return false;
        }
        let ra = RawOrgId(a.org_id);
        let rb = RawOrgId(b.org_id);
        ra.same_on_server(&rb, !a.server_id.is_cloud())
    }
}

impl fmt::Display for CanonicalOrgId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for CanonicalOrgId {
    type Err = &'static str;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s).ok_or("invalid canonical org id")
    }
}

impl<'de> Deserialize<'de> for CanonicalOrgId {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).ok_or_else(|| serde::de::Error::custom("invalid canonical org id"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_org_id_rejects_prefixed_and_unsafe_values() {
        assert!(RawOrgId::parse("org_123").is_some());
        assert!(RawOrgId::parse("550e8400-e29b-41d4-a716-446655440000").is_some());
        assert!(RawOrgId::parse("").is_none());
        assert!(RawOrgId::parse("   ").is_none());
        assert!(RawOrgId::parse(".").is_none());
        assert!(RawOrgId::parse("..").is_none());
        assert!(RawOrgId::parse("srv_2a722a2712da58dc/org_123").is_none());
        assert!(RawOrgId::parse("cloud/org_123").is_none());
        assert!(RawOrgId::parse("org_123?foo=bar").is_none());
        assert!(RawOrgId::parse("org_123#frag").is_none());
        assert!(RawOrgId::parse("org 123").is_none());
    }

    #[test]
    fn canonical_org_id_isolates_servers_and_extracts_raw() {
        let ee_server = ServerId::from_origin("https://ee.acme.example").expect("ee server id");
        let raw = RawOrgId::parse("550E8400-E29B-41D4-A716-446655440000").expect("raw uuid");
        let cloud_canon = CanonicalOrgId::cloud(&raw);
        let ee_canon = raw.scope_to(&ee_server);

        assert!(cloud_canon.is_cloud());
        assert!(!ee_canon.is_cloud());
        assert!(ee_canon.is_explicitly_scoped());
        assert_ne!(cloud_canon, ee_canon);
        assert!(!cloud_canon.same_org(&ee_canon));
        assert_eq!(cloud_canon.raw_org_id(), raw);
        assert_eq!(ee_canon.raw_org_id(), raw);
        assert_eq!(ee_canon.server_id(), ee_server);

        let ee_lower =
            CanonicalOrgId::parse(&format!("{ee_server}/550e8400-e29b-41d4-a716-446655440000"))
                .expect("parsed lower");
        assert!(ee_canon.same_org(&ee_lower));

        let cloud_prefixed =
            CanonicalOrgId::parse("cloud/org_2AbCdEf").expect("cloud prefix normalizes");
        assert_eq!(cloud_prefixed.as_str(), "org_2AbCdEf");
        assert!(cloud_prefixed.is_cloud());

        let cloud_lower = CanonicalOrgId::parse("org_2abcdef").expect("cloud lower");
        assert!(!cloud_prefixed.same_org(&cloud_lower));
    }
}
