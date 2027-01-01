//! StakeholderIndex: freeform ownership metadata (`focus`, `owns`, `delegateTo`) for org groups
//! and members (Rule #134: strictly user/org-defined, zero hardcoded department enums), opaque
//! resolvable IDs (`member:<id>`, `group:<id>`, `contact:<id>`) that keep raw email PII out of
//! UI/logs (Rule #15), and a persisted scoped External Contacts store.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;

use crate::server::kept::Kept as KeptFile;

use super::http::mask_email;

const FILE: &str = "stakeholders.json";
const MAX_CONTACTS_PER_SCOPE: usize = 500;
const MAX_META_ENTRIES_PER_ORG: usize = MAX_CONTACTS_PER_SCOPE;
const MAX_ENTITY_ID_CHARS: usize = 128;
const MAX_FOCUS_CHARS: usize = 200;
const MAX_OWNS_ITEMS: usize = 32;
const MAX_OWNS_ITEM_CHARS: usize = 120;
const MAX_DELEGATE_CHARS: usize = 160;
const MAX_LABEL_CHARS: usize = 120;
const MAX_NOTES_CHARS: usize = 1_000;
const MAX_CHANNEL_CHARS: usize = 64;

/// Ensures a member ID is canonically prefixed with `member:`.
pub(crate) fn opaque_member_id(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("member:") {
        format!("member:{}", rest.trim())
    } else {
        format!("member:{trimmed}")
    }
}

/// Ensures a group ID is canonically prefixed with `group:`.
pub(crate) fn opaque_group_id(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("group:") {
        format!("group:{}", rest.trim())
    } else {
        format!("group:{trimmed}")
    }
}

/// Ensures a contact ID is canonically prefixed with `contact:`.
pub(crate) fn opaque_contact_id(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("contact:") {
        format!("contact:{}", rest.trim())
    } else {
        format!("contact:{trimmed}")
    }
}

/// Strips a `member:`, `group:`, or `contact:` prefix, returning the bare ID.
pub(crate) fn bare_id(raw: &str) -> &str {
    let trimmed = raw.trim();
    trimmed
        .strip_prefix("member:")
        .or_else(|| trimmed.strip_prefix("group:"))
        .or_else(|| trimmed.strip_prefix("contact:"))
        .unwrap_or(trimmed)
        .trim()
}

pub(crate) fn mask_handle(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.contains('@') {
        return mask_email(trimmed);
    }
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= 2 {
        return "***".to_owned();
    }
    let prefix: String = chars.iter().take(2).collect();
    let suffix: String = chars
        .iter()
        .rev()
        .take(2)
        .copied()
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    format!("{prefix}***{suffix}")
}

/// Validates a group or member identifier (`groupId` / `memberId`) after stripping any
/// `group:` / `member:` prefix.
pub(crate) fn validate_entity_id(field: &str, raw: &str) -> Result<String, String> {
    let bare = bare_id(raw);
    if bare.is_empty() {
        return Err(format!("`{field}` must not be empty."));
    }
    if bare.chars().count() > MAX_ENTITY_ID_CHARS {
        return Err(format!(
            "`{field}` must be at most {MAX_ENTITY_ID_CHARS} characters."
        ));
    }
    if !bare
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
    {
        return Err(format!(
            "`{field}` may only contain ASCII letters, digits, `.`, `_`, or `-`."
        ));
    }
    Ok(bare.to_owned())
}

fn contains_raw_email(text: &str) -> bool {
    text.split_whitespace().any(|word| {
        let cleaned = word.trim_matches(|c: char| {
            matches!(
                c,
                '<' | '>' | '(' | ')' | '[' | ']' | ',' | ';' | '"' | '\''
            )
        });
        if let Some((local, domain)) = cleaned.split_once('@') {
            !local.is_empty() && domain.contains('.') && !domain.ends_with('.')
        } else {
            false
        }
    })
}

fn sanitize_member_display_text(raw: &str, fallback: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return fallback.to_owned();
    }
    if !contains_raw_email(trimmed) {
        return trimmed.to_owned();
    }
    let kept: Vec<&str> = trimmed
        .split_whitespace()
        .filter(|word| !contains_raw_email(word))
        .collect();
    let joined = kept.join(" ");
    let cleaned = joined
        .trim_matches(|c: char| matches!(c, '-' | ':' | ',' | '(' | ')' | '<' | '>' | ' '))
        .trim();
    if cleaned.is_empty() {
        fallback.to_owned()
    } else {
        cleaned.to_owned()
    }
}

fn clean_single_line(field: &str, raw: &str, max_chars: usize) -> Result<Option<String>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.contains('\n') || trimmed.contains('\r') {
        return Err(format!("`{field}` must be a single line."));
    }
    if trimmed.chars().count() > max_chars {
        return Err(format!("`{field}` must be at most {max_chars} characters."));
    }
    Ok(Some(trimmed.to_owned()))
}

fn clean_owns(items: &[String]) -> Result<Vec<String>, String> {
    if items.len() > MAX_OWNS_ITEMS {
        return Err(format!(
            "`owns` may contain at most {MAX_OWNS_ITEMS} freeform items."
        ));
    }
    let mut out: Vec<String> = Vec::with_capacity(items.len());
    for raw in items {
        let Some(cleaned) = clean_single_line("owns", raw, MAX_OWNS_ITEM_CHARS)? else {
            continue;
        };
        if !out.iter().any(|e| e.eq_ignore_ascii_case(&cleaned)) {
            out.push(cleaned);
        }
    }
    Ok(out)
}

fn clean_delegate(raw: &str) -> Result<Option<String>, String> {
    let Some(cleaned) = clean_single_line("delegateTo", raw, MAX_DELEGATE_CHARS)? else {
        return Ok(None);
    };
    if contains_raw_email(&cleaned) {
        return Err(
            "`delegateTo` must use an opaque stakeholder ID (`member:<id>`, `group:<id>`, or `contact:<id>`) or label, not a raw email address."
                .to_owned(),
        );
    }
    Ok(Some(cleaned))
}

/// Optional freeform ownership/routing metadata attached to an org group or member.
/// Strictly user/org-defined text & tags — never hardcoded department enums (Rule #134).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StakeholderMeta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focus: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub owns: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delegate_to: Option<String>,
    #[serde(default)]
    pub updated_at: u64,
}

impl StakeholderMeta {
    pub(crate) fn is_empty(&self) -> bool {
        self.focus.is_none() && self.owns.is_empty() && self.delegate_to.is_none()
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct StakeholderMetaPatch {
    pub focus: Option<Option<String>>,
    pub owns: Option<Vec<String>>,
    pub delegate_to: Option<Option<String>>,
}

impl StakeholderMetaPatch {
    pub(crate) fn from_params(params: &Value) -> Result<Self, String> {
        let focus = match params.get("focus") {
            None => None,
            Some(Value::Null) => Some(None),
            Some(Value::String(s)) => Some(clean_single_line("focus", s, MAX_FOCUS_CHARS)?),
            Some(_) => return Err("`focus` must be a string or null.".to_owned()),
        };
        let owns = match params.get("owns") {
            None => None,
            Some(Value::Null) => Some(Vec::new()),
            Some(Value::Array(arr)) => {
                let mut raw = Vec::with_capacity(arr.len());
                for item in arr {
                    let Some(s) = item.as_str() else {
                        return Err("`owns` entries must be strings.".to_owned());
                    };
                    raw.push(s.to_owned());
                }
                Some(clean_owns(&raw)?)
            }
            Some(_) => return Err("`owns` must be an array of freeform strings.".to_owned()),
        };
        let delegate_to = match params.get("delegateTo") {
            None => None,
            Some(Value::Null) => Some(None),
            Some(Value::String(s)) => Some(clean_delegate(s)?),
            Some(_) => return Err("`delegateTo` must be a string or null.".to_owned()),
        };
        if focus.is_none() && owns.is_none() && delegate_to.is_none() {
            return Err(
                "Specify at least one of `focus`, `owns`, or `delegateTo` to update metadata."
                    .to_owned(),
            );
        }
        Ok(Self {
            focus,
            owns,
            delegate_to,
        })
    }
}

/// Persisted external stakeholder record (vendors, clients, advisors, partners).
/// Raw `email` and `channel_handle` stay internal for Core resolution and are NEVER returned
/// directly in directory/list/search/UI responses (Rule #15).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ExternalContact {
    pub id: String,
    pub scope: String,
    pub display_label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub organization: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred_channel: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focus: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub owns: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delegate_to: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    channel_handle: Option<String>,
    pub created_at: u64,
    pub updated_at: u64,
}

impl ExternalContact {
    /// Zero-PII view safe for agent tool outputs, logs, and UI display (Rule #15).
    pub(crate) fn to_public_view(&self) -> ExternalContactView {
        ExternalContactView {
            id: self.id.clone(),
            stakeholder_id: self.id.clone(),
            scope: self.scope.clone(),
            display_label: self.display_label.clone(),
            organization: self.organization.clone(),
            role: self.role.clone(),
            notes: self.notes.clone(),
            preferred_channel: self.preferred_channel.clone(),
            focus: self.focus.clone(),
            owns: self.owns.clone(),
            delegate_to: self.delegate_to.clone(),
            email_masked: self.email.as_deref().map(mask_email),
            has_email: self.email.is_some(),
            channel_handle_masked: self.channel_handle.as_deref().map(mask_handle),
            has_channel_handle: self.channel_handle.is_some(),
            created_at: self.created_at,
            updated_at: self.updated_at,
        }
    }

    fn matches_query(&self, query_lower: &str) -> bool {
        let contains =
            |opt: Option<&str>| opt.is_some_and(|s| s.to_ascii_lowercase().contains(query_lower));
        self.id.to_ascii_lowercase().contains(query_lower)
            || self
                .display_label
                .to_ascii_lowercase()
                .contains(query_lower)
            || contains(self.organization.as_deref())
            || contains(self.role.as_deref())
            || contains(self.notes.as_deref())
            || contains(self.preferred_channel.as_deref())
            || contains(self.focus.as_deref())
            || contains(self.delegate_to.as_deref())
            || self
                .owns
                .iter()
                .any(|tag| tag.to_ascii_lowercase().contains(query_lower))
    }
}

/// PII-safe external contact projection returned to agents and clients.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ExternalContactView {
    pub id: String,
    pub stakeholder_id: String,
    pub scope: String,
    pub display_label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub organization: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred_channel: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focus: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub owns: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delegate_to: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email_masked: Option<String>,
    #[serde(default)]
    pub has_email: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel_handle_masked: Option<String>,
    #[serde(default)]
    pub has_channel_handle: bool,
    pub created_at: u64,
    pub updated_at: u64,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ExternalContactUpsert {
    pub contact_id: Option<String>,
    pub display_label: Option<String>,
    pub organization: Option<Option<String>>,
    pub role: Option<Option<String>>,
    pub notes: Option<Option<String>>,
    pub preferred_channel: Option<Option<String>>,
    pub focus: Option<Option<String>>,
    pub owns: Option<Vec<String>>,
    pub delegate_to: Option<Option<String>>,
    pub email: Option<Option<String>>,
    pub channel_handle: Option<Option<String>>,
}

impl ExternalContactUpsert {
    pub(crate) fn from_params(params: &Value) -> Result<Self, String> {
        let contact_id = params
            .get("contactId")
            .or_else(|| params.get("id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(opaque_contact_id);
        let display_label = match params.get("displayLabel").or_else(|| params.get("name")) {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => {
                let cleaned = clean_single_line("displayLabel", s, MAX_LABEL_CHARS)?;
                if let Some(ref label) = cleaned {
                    if contains_raw_email(label) {
                        return Err(
                            "`displayLabel` must be a human-readable label (not a raw email address); pass email in the private `email` field instead."
                                .to_owned(),
                        );
                    }
                }
                cleaned
            }
            Some(_) => return Err("`displayLabel` must be a string.".to_owned()),
        };
        let opt_line = |key: &str, max: usize| -> Result<Option<Option<String>>, String> {
            match params.get(key) {
                None => Ok(None),
                Some(Value::Null) => Ok(Some(None)),
                Some(Value::String(s)) => Ok(Some(clean_single_line(key, s, max)?)),
                Some(_) => Err(format!("`{key}` must be a string or null.")),
            }
        };
        let notes = match params.get("notes") {
            None => None,
            Some(Value::Null) => Some(None),
            Some(Value::String(s)) => {
                let trimmed = s.trim();
                if trimmed.is_empty() {
                    Some(None)
                } else if trimmed.chars().count() > MAX_NOTES_CHARS {
                    return Err(format!(
                        "`notes` must be at most {MAX_NOTES_CHARS} characters."
                    ));
                } else {
                    Some(Some(trimmed.to_owned()))
                }
            }
            Some(_) => return Err("`notes` must be a string or null.".to_owned()),
        };
        let owns = match params.get("owns") {
            None => None,
            Some(Value::Null) => Some(Vec::new()),
            Some(Value::Array(arr)) => {
                let mut raw = Vec::with_capacity(arr.len());
                for item in arr {
                    let Some(s) = item.as_str() else {
                        return Err("`owns` entries must be strings.".to_owned());
                    };
                    raw.push(s.to_owned());
                }
                Some(clean_owns(&raw)?)
            }
            Some(_) => return Err("`owns` must be an array of freeform strings.".to_owned()),
        };
        let delegate_to = match params.get("delegateTo") {
            None => None,
            Some(Value::Null) => Some(None),
            Some(Value::String(s)) => Some(clean_delegate(s)?),
            Some(_) => return Err("`delegateTo` must be a string or null.".to_owned()),
        };
        let email = match params.get("email") {
            None => None,
            Some(Value::Null) => Some(None),
            Some(Value::String(s)) => {
                let trimmed = s.trim();
                if trimmed.is_empty() {
                    Some(None)
                } else if trimmed.len() > 320 || !trimmed.contains('@') || trimmed.contains(' ') {
                    return Err("`email` must be a valid email address.".to_owned());
                } else {
                    Some(Some(trimmed.to_ascii_lowercase()))
                }
            }
            Some(_) => return Err("`email` must be a string or null.".to_owned()),
        };
        Ok(Self {
            contact_id,
            display_label,
            organization: opt_line("organization", MAX_LABEL_CHARS)?,
            role: opt_line("role", MAX_LABEL_CHARS)?,
            notes,
            preferred_channel: opt_line("preferredChannel", MAX_CHANNEL_CHARS)?,
            focus: opt_line("focus", MAX_FOCUS_CHARS)?,
            owns,
            delegate_to,
            email,
            channel_handle: opt_line("channelHandle", MAX_LABEL_CHARS)?,
        })
    }
}

/// Core-internal resolved destination for sending mail, calendar invites, magic links, or asks
/// addressed to an opaque `member:<id>` or `contact:<id>`. Never serialize directly to UI/logs!
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ResolvedStakeholderTarget {
    pub stakeholder_id: String,
    pub display_label: String,
    pub email: Option<String>,
    pub channel_handle: Option<String>,
    pub preferred_channel: Option<String>,
    pub external: bool,
}

#[derive(Clone, Debug)]
struct CachedMemberTarget {
    display_label: String,
    email: Option<String>,
    role: Option<String>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OrgStakeholderMetaStore {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    groups: BTreeMap<String, StakeholderMeta>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    members: BTreeMap<String, StakeholderMeta>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredStakeholders {
    /// Per-org freeform `focus`/`owns`/`delegateTo` annotations keyed by canonical org ID.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    org_meta: BTreeMap<String, OrgStakeholderMetaStore>,
    /// External contacts keyed by scope (`org:<id>` or `project:<path>`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    contacts: BTreeMap<String, Vec<ExternalContact>>,
}

/// Persisted StakeholderIndex combining org group/member freeform ownership metadata,
/// opaque ID resolution, and scoped External Contacts.
pub(crate) struct StakeholderIndex {
    file: KeptFile,
    stored: Mutex<StoredStakeholders>,
    /// In-memory private cache of org member addresses for Core-internal opaque ID resolution.
    member_cache: Mutex<HashMap<(String, String), CachedMemberTarget>>,
}

impl Default for StakeholderIndex {
    fn default() -> Self {
        Self::new(None)
    }
}

impl StakeholderIndex {
    pub(crate) fn new(folder: Option<&Path>) -> Self {
        let file = KeptFile::new(folder, FILE);
        Self {
            stored: Mutex::new(file.load()),
            file,
            member_cache: Mutex::new(HashMap::new()),
        }
    }

    pub(crate) fn org_scope(org_id: &str) -> String {
        format!("org:{}", org_id.trim())
    }

    pub(crate) fn project_scope(project: &str) -> String {
        format!("project:{}", project.trim())
    }

    /// Sets or updates optional freeform `focus` / `owns` / `delegateTo` on an org group.
    pub(crate) fn set_group_meta(
        &self,
        org_id: &str,
        group_id: &str,
        patch: StakeholderMetaPatch,
    ) -> Result<StakeholderMeta, String> {
        let key = validate_entity_id("groupId", group_id)?;
        let now = epoch_ms();
        let (result, save) = {
            let mut guard = self.stored.locked();
            let org = guard.org_meta.entry(org_id.to_owned()).or_default();
            if !org.groups.contains_key(&key) && org.groups.len() >= MAX_META_ENTRIES_PER_ORG {
                return Err(format!(
                    "Reached limit of {MAX_META_ENTRIES_PER_ORG} group metadata entries for this org."
                ));
            }
            let entry = org.groups.entry(key.clone()).or_default();
            apply_meta_patch(entry, patch, now);
            let out = entry.clone();
            if out.is_empty() {
                org.groups.remove(&key);
            }
            let save = self.file.prepare(&*guard);
            (out, save)
        };
        if let Some(save) = save {
            save.write_blocking();
        }
        Ok(result)
    }

    /// Sets or updates optional freeform `focus` / `owns` / `delegateTo` on an org member.
    pub(crate) fn set_member_meta(
        &self,
        org_id: &str,
        member_id: &str,
        patch: StakeholderMetaPatch,
    ) -> Result<StakeholderMeta, String> {
        let key = validate_entity_id("memberId", member_id)?;
        let now = epoch_ms();
        let (result, save) = {
            let mut guard = self.stored.locked();
            let org = guard.org_meta.entry(org_id.to_owned()).or_default();
            if !org.members.contains_key(&key) && org.members.len() >= MAX_META_ENTRIES_PER_ORG {
                return Err(format!(
                    "Reached limit of {MAX_META_ENTRIES_PER_ORG} member metadata entries for this org."
                ));
            }
            let entry = org.members.entry(key.clone()).or_default();
            apply_meta_patch(entry, patch, now);
            let out = entry.clone();
            if out.is_empty() {
                org.members.remove(&key);
            }
            let save = self.file.prepare(&*guard);
            (out, save)
        };
        if let Some(save) = save {
            save.write_blocking();
        }
        Ok(result)
    }

    pub(crate) fn group_meta(&self, org_id: &str, group_id: &str) -> Option<StakeholderMeta> {
        let key = bare_id(group_id);
        let guard = self.stored.locked();
        guard
            .org_meta
            .get(org_id)
            .and_then(|o| o.groups.get(key))
            .cloned()
    }

    pub(crate) fn member_meta(&self, org_id: &str, member_id: &str) -> Option<StakeholderMeta> {
        let key = bare_id(member_id);
        let guard = self.stored.locked();
        guard
            .org_meta
            .get(org_id)
            .and_then(|o| o.members.get(key))
            .cloned()
    }

    /// Records a member's private address in memory so Core tools can resolve `member:<id>`
    /// without ever leaking raw emails into UI/tool responses (Rule #15).
    pub(crate) fn cache_member_from_raw(&self, org_id: &str, raw_member: &Value) {
        let Some(id) = raw_member.get("id").and_then(Value::as_str) else {
            return;
        };
        let bare = bare_id(id).to_owned();
        if bare.is_empty() {
            return;
        }
        let email = raw_member
            .get("email")
            .or_else(|| raw_member.get("seatEmail"))
            .or_else(|| raw_member.get("seat_email"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.contains('@'))
            .map(str::to_ascii_lowercase);
        let display_label = safe_member_display_label(raw_member, &bare);
        let role = raw_member
            .get("role")
            .and_then(Value::as_str)
            .map(str::to_owned);
        self.member_cache.locked().insert(
            (org_id.to_owned(), bare),
            CachedMemberTarget {
                display_label,
                email,
                role,
            },
        );
    }

    /// Enriches a raw org member JSON object with opaque `stakeholderId` (`member:<id>`),
    /// PII-safe `displayLabel` & `emailMasked` (stripping `email` and `seatEmail`), merged
    /// freeform `focus`/`owns`/`delegateTo`, and optional `groups` membership.
    pub(crate) fn enrich_member(
        &self,
        org_id: &str,
        raw_member: &Value,
        group_ids: Option<&[String]>,
    ) -> Value {
        self.cache_member_from_raw(org_id, raw_member);
        let mut obj = raw_member.as_object().cloned().unwrap_or_default();
        let id = obj
            .get("id")
            .and_then(Value::as_str)
            .map(bare_id)
            .unwrap_or_default()
            .to_owned();

        let raw_email = take_raw_email(&mut obj);
        if let Some(email) = raw_email {
            obj.insert("emailMasked".to_owned(), json!(mask_email(&email)));
            obj.insert("hasEmail".to_owned(), json!(true));
        } else {
            obj.entry("hasEmail".to_owned()).or_insert(json!(false));
        }

        let fallback = if id.is_empty() {
            "Member".to_owned()
        } else {
            fallback_member_label(&id)
        };
        for field in ["name", "displayName"] {
            if let Some(val) = obj.get(field).and_then(Value::as_str).map(str::to_owned) {
                if contains_raw_email(&val) {
                    let sanitized = sanitize_member_display_text(&val, &fallback);
                    obj.insert(field.to_owned(), json!(sanitized));
                }
            }
        }

        if !id.is_empty() {
            let opaque = opaque_member_id(&id);
            obj.insert("stakeholderId".to_owned(), json!(opaque));
            let label = safe_member_display_label(raw_member, &id);
            obj.insert("displayLabel".to_owned(), json!(label));
            if let Some(meta) = self.member_meta(org_id, &id) {
                merge_meta_into_object(&mut obj, &meta);
            }
        }
        if let Some(groups) = group_ids {
            let opaque_groups: Vec<String> = groups.iter().map(|g| opaque_group_id(g)).collect();
            obj.insert("groups".to_owned(), json!(opaque_groups));
        }
        Value::Object(obj)
    }

    /// Enriches a raw org group JSON object with opaque `stakeholderId` (`group:<id>`),
    /// visible group member lists (`memberIds` as `member:<id>` + PII-free `members` summaries),
    /// and merged freeform `focus`/`owns`/`delegateTo`.
    pub(crate) fn enrich_group(
        &self,
        org_id: &str,
        raw_group: &Value,
        member_directory: &HashMap<String, Value>,
    ) -> Value {
        let mut obj = raw_group.as_object().cloned().unwrap_or_default();
        let id = obj
            .get("id")
            .and_then(Value::as_str)
            .map(bare_id)
            .unwrap_or_default()
            .to_owned();

        let mut member_ids: Vec<String> = Vec::new();
        let mut member_entries: Vec<Value> = Vec::new();
        let raw_member_items = raw_group
            .get("members")
            .and_then(Value::as_array)
            .or_else(|| raw_group.get("memberIds").and_then(Value::as_array));
        if let Some(raw_members) = raw_member_items {
            for item in raw_members {
                let (mid, inline_obj) = match item {
                    Value::String(s) => (bare_id(s).to_owned(), None),
                    Value::Object(map) => {
                        let mid = map
                            .get("id")
                            .or_else(|| map.get("memberId"))
                            .and_then(Value::as_str)
                            .map(bare_id)
                            .unwrap_or_default()
                            .to_owned();
                        (mid, Some(item))
                    }
                    _ => continue,
                };
                if mid.is_empty() {
                    continue;
                }
                let opaque = opaque_member_id(&mid);
                if member_ids.contains(&opaque) {
                    continue;
                }
                member_ids.push(opaque.clone());

                if let Some(enriched) = member_directory.get(&mid) {
                    member_entries.push(compact_group_member_summary(enriched, &mid, &opaque));
                } else if let Some(inline) = inline_obj {
                    let sanitized = self.enrich_member(org_id, inline, None);
                    member_entries.push(compact_group_member_summary(&sanitized, &mid, &opaque));
                } else {
                    let cached = self
                        .member_cache
                        .locked()
                        .get(&(org_id.to_owned(), mid.clone()))
                        .cloned();
                    let label = cached
                        .as_ref()
                        .map(|c| c.display_label.clone())
                        .unwrap_or_else(|| fallback_member_label(&mid));
                    let role = cached.and_then(|c| c.role);
                    let mut entry = Map::new();
                    entry.insert("id".to_owned(), json!(mid));
                    entry.insert("stakeholderId".to_owned(), json!(opaque));
                    entry.insert("displayLabel".to_owned(), json!(label));
                    if let Some(r) = role {
                        entry.insert("role".to_owned(), json!(r));
                    }
                    member_entries.push(Value::Object(entry));
                }
            }
        }

        let member_count = obj
            .get("memberCount")
            .and_then(Value::as_u64)
            .map(|n| n.max(member_ids.len() as u64))
            .unwrap_or(member_ids.len() as u64);

        if !id.is_empty() {
            obj.insert("stakeholderId".to_owned(), json!(opaque_group_id(&id)));
            if let Some(meta) = self.group_meta(org_id, &id) {
                merge_meta_into_object(&mut obj, &meta);
            }
        }
        obj.insert("memberCount".to_owned(), json!(member_count));
        obj.insert("memberIds".to_owned(), json!(member_ids));
        obj.insert("members".to_owned(), Value::Array(member_entries));
        Value::Object(obj)
    }

    /// Creates or updates an External Contact in `scope` (`org:<id>` or `project:<path>`).
    /// Returns the PII-safe public view (never raw email).
    pub(crate) fn upsert_contact(
        &self,
        scope: &str,
        input: ExternalContactUpsert,
    ) -> Result<ExternalContactView, String> {
        let scope = scope.trim().to_owned();
        if scope.is_empty() {
            return Err("contact scope cannot be empty".to_owned());
        }
        let now = epoch_ms();
        let (view, save) = {
            let mut guard = self.stored.locked();
            let list = guard.contacts.entry(scope.clone()).or_default();
            if let Some(target_id) = input.contact_id.as_deref() {
                if let Some(existing) = list.iter_mut().find(|c| c.id == target_id) {
                    if let Some(label) = input.display_label {
                        existing.display_label = label;
                    }
                    if let Some(v) = input.organization {
                        existing.organization = v;
                    }
                    if let Some(v) = input.role {
                        existing.role = v;
                    }
                    if let Some(v) = input.notes {
                        existing.notes = v;
                    }
                    if let Some(v) = input.preferred_channel {
                        existing.preferred_channel = v;
                    }
                    if let Some(v) = input.focus {
                        existing.focus = v;
                    }
                    if let Some(v) = input.owns {
                        existing.owns = v;
                    }
                    if let Some(v) = input.delegate_to {
                        existing.delegate_to = v;
                    }
                    if let Some(v) = input.email {
                        existing.email = v;
                    }
                    if let Some(v) = input.channel_handle {
                        existing.channel_handle = v;
                    }
                    existing.updated_at = now;
                    let view = existing.to_public_view();
                    let save = self.file.prepare(&*guard);
                    (view, save)
                } else {
                    return Err(format!("External contact `{target_id}` was not found."));
                }
            } else {
                if list.len() >= MAX_CONTACTS_PER_SCOPE {
                    return Err(format!(
                        "Reached limit of {MAX_CONTACTS_PER_SCOPE} external contacts in this scope."
                    ));
                }
                let display_label = input.display_label.ok_or_else(|| {
                    "`displayLabel` (or `name`) is required to create an external contact."
                        .to_owned()
                })?;
                let suffix: String = uuid::Uuid::new_v4()
                    .simple()
                    .to_string()
                    .chars()
                    .take(16)
                    .collect();
                let id = format!("contact:c_{suffix}");
                let contact = ExternalContact {
                    id,
                    scope,
                    display_label,
                    organization: input.organization.flatten(),
                    role: input.role.flatten(),
                    notes: input.notes.flatten(),
                    preferred_channel: input.preferred_channel.flatten(),
                    focus: input.focus.flatten(),
                    owns: input.owns.unwrap_or_default(),
                    delegate_to: input.delegate_to.flatten(),
                    email: input.email.flatten(),
                    channel_handle: input.channel_handle.flatten(),
                    created_at: now,
                    updated_at: now,
                };
                let view = contact.to_public_view();
                list.push(contact);
                let save = self.file.prepare(&*guard);
                (view, save)
            }
        };
        if let Some(save) = save {
            save.write_blocking();
        }
        Ok(view)
    }

    /// Lists PII-safe external contacts visible across `scopes`, optionally filtered by `query`.
    pub(crate) fn list_contacts(
        &self,
        scopes: &[String],
        query: Option<&str>,
    ) -> Vec<ExternalContactView> {
        let query_lower = query
            .map(str::trim)
            .filter(|q| !q.is_empty())
            .map(str::to_ascii_lowercase);
        let guard = self.stored.locked();
        let mut out = Vec::new();
        for scope in scopes {
            let Some(list) = guard.contacts.get(scope) else {
                continue;
            };
            for contact in list {
                if let Some(ref q) = query_lower {
                    if !contact.matches_query(q) {
                        continue;
                    }
                }
                out.push(contact.to_public_view());
            }
        }
        sikemux_base::sort::by(&mut out, |a, b| {
            a.display_label
                .to_ascii_lowercase()
                .cmp(&b.display_label.to_ascii_lowercase())
                .then_with(|| a.id.cmp(&b.id))
        });
        out
    }

    /// Looks up one PII-safe external contact by opaque ID across `scopes`.
    pub(crate) fn get_contact(
        &self,
        scopes: &[String],
        contact_id: &str,
    ) -> Option<ExternalContactView> {
        let opaque = opaque_contact_id(contact_id);
        let guard = self.stored.locked();
        for scope in scopes {
            if let Some(contact) = guard
                .contacts
                .get(scope)
                .and_then(|list| list.iter().find(|c| c.id == opaque))
            {
                return Some(contact.to_public_view());
            }
        }
        None
    }

    /// Deletes an external contact by opaque ID from the first matching scope in `scopes`.
    pub(crate) fn delete_contact(&self, scopes: &[String], contact_id: &str) -> bool {
        let opaque = opaque_contact_id(contact_id);
        let (removed, save) = {
            let mut guard = self.stored.locked();
            let mut removed = false;
            for scope in scopes {
                if let Some(list) = guard.contacts.get_mut(scope) {
                    let before = list.len();
                    list.retain(|c| c.id != opaque);
                    if list.len() != before {
                        removed = true;
                        if list.is_empty() {
                            guard.contacts.remove(scope);
                        }
                        break;
                    }
                }
            }
            let save = removed.then(|| self.file.prepare(&*guard)).flatten();
            (removed, save)
        };
        if let Some(save) = save {
            save.write_blocking();
        }
        removed
    }

    /// Core-internal resolver turning an opaque `contact:<id>` or `member:<id>` into a concrete
    /// destination (email / channel handle) for outbound mail, invites, asks, or magic links.
    /// Never expose the returned `email` field directly in UI or agent logs (Rule #15).
    pub(crate) fn resolve_target(
        &self,
        org_id: Option<&str>,
        scopes: &[String],
        opaque_ref: &str,
    ) -> Option<ResolvedStakeholderTarget> {
        let trimmed = opaque_ref.trim();
        if let Some(rest) = trimmed.strip_prefix("contact:") {
            let id = opaque_contact_id(rest);
            let guard = self.stored.locked();
            for scope in scopes {
                if let Some(contact) = guard
                    .contacts
                    .get(scope)
                    .and_then(|list| list.iter().find(|c| c.id == id))
                {
                    return Some(ResolvedStakeholderTarget {
                        stakeholder_id: contact.id.clone(),
                        display_label: contact.display_label.clone(),
                        email: contact.email.clone(),
                        channel_handle: contact.channel_handle.clone(),
                        preferred_channel: contact.preferred_channel.clone(),
                        external: true,
                    });
                }
            }
            return None;
        }
        if let Some(rest) = trimmed.strip_prefix("member:") {
            let mid = rest.trim();
            let oid = org_id?;
            let cache = self.member_cache.locked();
            let entry = cache.get(&(oid.to_owned(), mid.to_owned()))?;
            return Some(ResolvedStakeholderTarget {
                stakeholder_id: opaque_member_id(mid),
                display_label: entry.display_label.clone(),
                email: entry.email.clone(),
                channel_handle: None,
                preferred_channel: Some("sikemux".to_owned()),
                external: false,
            });
        }
        None
    }

    /// Returns a PII-safe summary for resolving an opaque `contact:<id>` or `member:<id>` in
    /// agent tool responses (confirms resolvability & channel without exposing raw email).
    pub(crate) fn resolve_public(
        &self,
        org_id: Option<&str>,
        scopes: &[String],
        opaque_ref: &str,
    ) -> Option<Value> {
        let target = self.resolve_target(org_id, scopes, opaque_ref)?;
        Some(json!({
            "stakeholderId": target.stakeholder_id,
            "displayLabel": target.display_label,
            "external": target.external,
            "preferredChannel": target.preferred_channel,
            "emailMasked": target.email.as_deref().map(mask_email),
            "hasEmail": target.email.is_some(),
            "channelHandleMasked": target.channel_handle.as_deref().map(mask_handle),
            "hasChannelHandle": target.channel_handle.is_some(),
            "resolvable": target.email.is_some() || target.channel_handle.is_some() || !target.external,
        }))
    }

    /// Scoped PII-safe display label lookup for `contact:<id>` or `member:<id>` strictly bounded
    /// to the caller's `org_id` and `scopes` (never scans across unrelated orgs or projects).
    pub(crate) fn display_label_for_ref(
        &self,
        org_id: Option<&str>,
        scopes: &[String],
        opaque_ref: &str,
    ) -> Option<String> {
        let trimmed = opaque_ref.trim();
        if let Some(rest) = trimmed.strip_prefix("contact:") {
            let id = opaque_contact_id(rest);
            let guard = self.stored.locked();
            for scope in scopes {
                if let Some(contact) = guard
                    .contacts
                    .get(scope)
                    .and_then(|list| list.iter().find(|c| c.id == id))
                {
                    return Some(contact.display_label.clone());
                }
            }
            return None;
        }
        if let Some(rest) = trimmed.strip_prefix("member:") {
            let mid = rest.trim();
            let oid = org_id?;
            let cache = self.member_cache.locked();
            return cache
                .get(&(oid.to_owned(), mid.to_owned()))
                .map(|entry| entry.display_label.clone());
        }
        None
    }
}

fn apply_meta_patch(entry: &mut StakeholderMeta, patch: StakeholderMetaPatch, now: u64) {
    if let Some(focus) = patch.focus {
        entry.focus = focus;
    }
    if let Some(owns) = patch.owns {
        entry.owns = owns;
    }
    if let Some(delegate_to) = patch.delegate_to {
        entry.delegate_to = delegate_to;
    }
    entry.updated_at = now;
}

fn merge_meta_into_object(obj: &mut Map<String, Value>, meta: &StakeholderMeta) {
    if let Some(ref focus) = meta.focus {
        obj.insert("focus".to_owned(), json!(focus));
    }
    if !meta.owns.is_empty() {
        let mut combined: Vec<String> = obj
            .get("owns")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
        for tag in &meta.owns {
            if !combined.iter().any(|e| e.eq_ignore_ascii_case(tag)) {
                combined.push(tag.clone());
            }
        }
        obj.insert("owns".to_owned(), json!(combined));
    }
    if let Some(ref delegate) = meta.delegate_to {
        obj.insert("delegateTo".to_owned(), json!(delegate));
    }
}

fn take_raw_email(obj: &mut Map<String, Value>) -> Option<String> {
    let mut found = None;
    for key in ["email", "seatEmail", "seat_email"] {
        if let Some(val) = obj.remove(key) {
            if found.is_none() {
                if let Some(s) = val.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    found = Some(s.to_owned());
                }
            }
        }
    }
    found
}

fn fallback_member_label(id: &str) -> String {
    let short: String = id.chars().take(8).collect();
    format!("Member {short}")
}

fn safe_member_display_label(raw_member: &Value, bare_id: &str) -> String {
    let fallback = fallback_member_label(bare_id);
    if let Some(name) = raw_member
        .get("name")
        .or_else(|| raw_member.get("displayName"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return sanitize_member_display_text(name, &fallback);
    }
    fallback
}

fn compact_group_member_summary(member: &Value, bare_id: &str, opaque_id: &str) -> Value {
    let mut out = Map::new();
    out.insert("id".to_owned(), json!(bare_id));
    out.insert("stakeholderId".to_owned(), json!(opaque_id));
    if let Some(name) = member.get("name").and_then(Value::as_str) {
        if !contains_raw_email(name) {
            out.insert("name".to_owned(), json!(name));
        }
    }
    let label = member
        .get("displayLabel")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| safe_member_display_label(member, bare_id));
    out.insert("displayLabel".to_owned(), json!(label));
    if let Some(role) = member.get("role") {
        out.insert("role".to_owned(), role.clone());
    }
    if let Some(focus) = member.get("focus") {
        out.insert("focus".to_owned(), focus.clone());
    }
    if let Some(owns) = member.get("owns") {
        out.insert("owns".to_owned(), owns.clone());
    }
    if let Some(delegate_to) = member.get("delegateTo") {
        out.insert("delegateTo".to_owned(), delegate_to.clone());
    }
    Value::Object(out)
}

/// Returns true if a member or group JSON object matches a lowercase search query across IDs,
/// name/displayLabel, freeform `focus`/`owns`/`delegateTo`, or group member labels.
pub(crate) fn value_matches_stakeholder_query(val: &Value, query_lower: &str) -> bool {
    let field_hit = |key: &str| {
        val.get(key)
            .and_then(Value::as_str)
            .is_some_and(|s| s.to_ascii_lowercase().contains(query_lower))
    };
    if field_hit("id")
        || field_hit("stakeholderId")
        || field_hit("name")
        || field_hit("displayLabel")
        || field_hit("focus")
        || field_hit("delegateTo")
    {
        return true;
    }
    if val
        .get("owns")
        .and_then(Value::as_array)
        .is_some_and(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .any(|s| s.to_ascii_lowercase().contains(query_lower))
        })
    {
        return true;
    }
    if val
        .get("members")
        .and_then(Value::as_array)
        .is_some_and(|arr| {
            arr.iter().any(|m| {
                m.get("name")
                    .and_then(Value::as_str)
                    .is_some_and(|s| s.to_ascii_lowercase().contains(query_lower))
                    || m.get("displayLabel")
                        .and_then(Value::as_str)
                        .is_some_and(|s| s.to_ascii_lowercase().contains(query_lower))
                    || m.get("stakeholderId")
                        .and_then(Value::as_str)
                        .is_some_and(|s| s.to_ascii_lowercase().contains(query_lower))
            })
        })
    {
        return true;
    }
    false
}
