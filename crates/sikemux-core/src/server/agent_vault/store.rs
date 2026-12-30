use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine;
use serde::{Deserialize, Serialize};
use sikemux_calls::vault::{
    VaultAuditEntry, VaultAuditLogParams, VaultAuditStatus, VaultCategory, VaultDeliveryMode,
    VaultDocumentInput, VaultDocumentSummary, VaultEntryDetail, VaultEntrySummary, VaultFieldInput,
    VaultFieldKind, VaultFieldRevealed, VaultFieldSummary, VaultListParams, VaultLoginAction,
    VaultLoginCandidate, VaultLoginMatchParams, VaultLoginMatchResult, VaultLoginUpdateParams,
    VaultScope, VaultSource, VaultUpsertParams,
};
use sikemux_process::clock::epoch_ms;

use super::crypto::{
    candidate_domain_matches, constant_time_eq, mask_value, normalize_domain, open, parse_op_ref,
    seal, sha256_prefix, valid_entry_id, Key,
};

const VAULT_DIR: &str = "agent-vault";
const ENTRIES_FILE: &str = "entries.enc";
const AUDIT_FILE: &str = "audit.json";
const DOCS_DIR: &str = "docs";
const STAGING_DIR: &str = "staging";
const STALE_STAGING_MAX_AGE: Duration = Duration::from_secs(10 * 60);
const ENTRIES_AAD: &str = "sikemux-agent-vault-entries|v1";
const MAX_AUDIT_ENTRIES: usize = 500;
pub(crate) const MAX_DOCUMENT_BYTES: usize = 25 * 1024 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StoredField {
    pub(crate) key: String,
    pub(crate) label: String,
    pub(crate) kind: VaultFieldKind,
    pub(crate) sensitive: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) op_ref: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StoredEntry {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) category: VaultCategory,
    pub(crate) scope: VaultScope,
    pub(crate) source: VaultSource,
    pub(crate) delivery_mode: VaultDeliveryMode,
    #[serde(default)]
    pub(crate) domains: Vec<String>,
    #[serde(default)]
    pub(crate) fields: Vec<StoredField>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) document: Option<VaultDocumentSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) subtitle: Option<String>,
    pub(crate) created_at: u64,
    pub(crate) updated_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) last_used_at: Option<u64>,
    /// Stays on this host, out of the person's own vault on the account.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) local_only: bool,
    /// Where the person's own vault keeps it, as this host last wrote or read it there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) synced: Option<Synced>,
    /// Explicit opt-in allowing agents to read non-secret fields/text of a `Documents` entry.
    /// Strictly forbidden on Secrets, Payments, Details, 1Password items, or private keys.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) agent_readable: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Synced {
    /// The random id the account knows it by.
    pub(crate) id: String,
    pub(crate) revision: i64,
    /// The entry's `updated_at` when it was last the same here and on the account.
    pub(crate) at: u64,
    /// The key its document is sealed under, which travels inside the item.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) doc_key: Option<String>,
    /// The document sealed under `doc_key` is on the account.
    #[serde(default)]
    pub(crate) doc_sent: bool,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EntriesFile {
    entries: BTreeMap<String, StoredEntry>,
    /// The account whose own vault this host keeps its entries in, once the person moved them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    personal: Option<String>,
    /// Items deleted here, by their id on the account, with the revision this host last read.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    removed: BTreeMap<String, i64>,
    /// Exact normalized site hosts the person chose "Never for this site" on.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    never_sites: BTreeSet<String>,
}

pub(crate) struct VaultStore {
    root: Option<PathBuf>,
    key: Option<Key>,
    pub(crate) entries: BTreeMap<String, StoredEntry>,
    pub(crate) never_sites: BTreeSet<String>,
    ephemeral_entries: BTreeMap<String, (StoredEntry, u64)>,
    ephemeral_docs: BTreeMap<String, Vec<u8>>,
    in_memory_docs: BTreeMap<String, Vec<u8>>,
    audit: Vec<VaultAuditEntry>,
    loaded: bool,
    pub(crate) personal: Option<String>,
    pub(crate) removed: BTreeMap<String, i64>,
    /// This host keeps the person's own vault on demand: what is on the account stays off disk.
    pub(crate) memory_only: bool,
    /// Documents read from the account for one use, by entry.
    pub(crate) fetched_docs: BTreeMap<String, Vec<u8>>,
    /// Entries changed here and on the account since this host last read it.
    pub(crate) conflicts: std::collections::BTreeSet<String>,
    /// Bytes the person's own vault holds on the account, and how many it may.
    pub(crate) usage: (i64, i64),
}

impl VaultStore {
    pub(crate) fn new(data_dir: Option<&Path>, key: Option<Key>) -> Self {
        Self {
            root: data_dir.map(|dir| dir.join(VAULT_DIR)),
            key,
            entries: BTreeMap::new(),
            never_sites: BTreeSet::new(),
            ephemeral_entries: BTreeMap::new(),
            ephemeral_docs: BTreeMap::new(),
            in_memory_docs: BTreeMap::new(),
            audit: Vec::new(),
            loaded: false,
            personal: None,
            removed: BTreeMap::new(),
            memory_only: false,
            fetched_docs: BTreeMap::new(),
            conflicts: Default::default(),
            usage: (0, 0),
        }
    }

    fn prune_ephemeral(&mut self) {
        let now = epoch_ms();
        let expired: Vec<String> = self
            .ephemeral_entries
            .iter()
            .filter(|(_, (_, exp))| *exp <= now)
            .map(|(id, _)| id.clone())
            .collect();
        for id in expired {
            self.ephemeral_entries.remove(&id);
            self.ephemeral_docs.remove(&id);
        }
    }

    fn ensure_key(&mut self) -> Result<Key, String> {
        if let Some(key) = self.key {
            return Ok(key);
        }
        let key = if self.root.is_some() {
            super::crypto::load_or_create_master_key()?
        } else {
            super::crypto::random_key()?
        };
        self.key = Some(key);
        Ok(key)
    }

    pub(crate) fn ensure_loaded(&mut self) -> Result<(), String> {
        if self.loaded {
            return Ok(());
        }
        let Some(root) = self.root.clone() else {
            self.loaded = true;
            return Ok(());
        };
        let entries_path = root.join(ENTRIES_FILE);
        if entries_path.is_file() {
            let key = self.ensure_key()?;
            let sealed = std::fs::read(&entries_path)
                .map_err(|error| format!("could not read Agentic Vault: {error}"))?;
            let plain = open(&key, ENTRIES_AAD, &sealed)?;
            let parsed: EntriesFile = sikemux_base::json::from_slice(&plain)
                .map_err(|error| format!("could not parse Agentic Vault: {error}"))?;
            self.entries = parsed.entries;
            self.personal = parsed.personal;
            self.removed = parsed.removed;
            self.never_sites = parsed.never_sites;
        }
        let audit_path = root.join(AUDIT_FILE);
        if audit_path.is_file() {
            if let Ok(bytes) = std::fs::read(&audit_path) {
                if let Ok(audit) = sikemux_base::json::from_slice::<Vec<VaultAuditEntry>>(&bytes) {
                    self.audit = audit;
                }
            }
        }
        sweep_stale_staging(&root.join(STAGING_DIR), STALE_STAGING_MAX_AGE);
        self.loaded = true;
        Ok(())
    }

    pub(crate) fn persist_entries(&mut self) -> Result<(), String> {
        let Some(root) = self.root.clone() else {
            return Ok(());
        };
        let key = self.ensure_key()?;
        std::fs::create_dir_all(&root)
            .map_err(|error| format!("could not create Agentic Vault folder: {error}"))?;
        let memory_only = self.memory_only;
        let entries = (self.entries.iter())
            .filter(|(_, entry)| !(memory_only && entry.in_step()))
            .map(|(id, entry)| (id.clone(), entry.clone()))
            .collect();
        let payload = serde_json::to_vec(&EntriesFile {
            entries,
            personal: self.personal.clone(),
            removed: self.removed.clone(),
            never_sites: self.never_sites.clone(),
        })
        .map_err(|error| format!("could not encode Agentic Vault: {error}"))?;
        let sealed = seal(&key, ENTRIES_AAD, &payload)?;
        sikemux_process::files::write_atomic(&root.join(ENTRIES_FILE), &sealed, true)
            .map_err(|error| format!("could not save Agentic Vault: {error}"))?;
        Ok(())
    }

    fn persist_audit(&self) {
        let Some(root) = &self.root else {
            return;
        };
        if std::fs::create_dir_all(root).is_err() {
            return;
        }
        if let Ok(bytes) = sikemux_base::json::to_vec_pretty(&self.audit) {
            let _ = sikemux_process::files::write_atomic(&root.join(AUDIT_FILE), &bytes, true);
        }
    }

    fn doc_aad(id: &str) -> String {
        format!("sikemux-agent-vault-doc|v1|{id}")
    }

    pub(crate) fn doc_path(&self, id: &str) -> Option<PathBuf> {
        self.root
            .as_ref()
            .map(|root| root.join(DOCS_DIR).join(format!("{id}.enc")))
    }

    pub(crate) fn save_document_bytes(&mut self, id: &str, bytes: &[u8]) -> Result<(), String> {
        if bytes.len() > MAX_DOCUMENT_BYTES {
            return Err(format!(
                "document exceeds the {} MB vault limit",
                MAX_DOCUMENT_BYTES / (1024 * 1024)
            ));
        }
        let key = self.ensure_key()?;
        let sealed = seal(&key, &Self::doc_aad(id), bytes)?;
        if let Some(path) = self.doc_path(id) {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|error| format!("could not create vault documents folder: {error}"))?;
            }
            sikemux_process::files::write_atomic(&path, &sealed, true)
                .map_err(|error| format!("could not store encrypted document: {error}"))?;
        } else {
            self.in_memory_docs.insert(id.to_owned(), sealed);
        }
        Ok(())
    }

    pub(crate) fn read_document_bytes(&mut self, id: &str) -> Result<Vec<u8>, String> {
        self.ensure_loaded()?;
        if let Some(bytes) = self.fetched_docs.get(id) {
            return Ok(bytes.clone());
        }
        let key = self.ensure_key()?;
        let sealed = if let Some(path) = self.doc_path(id) {
            std::fs::read(&path)
                .map_err(|error| format!("could not read encrypted document: {error}"))?
        } else {
            self.in_memory_docs
                .get(id)
                .cloned()
                .ok_or_else(|| "vault document blob not found".to_owned())?
        };
        open(&key, &Self::doc_aad(id), &sealed)
    }

    pub(crate) fn read_entry_document_bytes(&mut self, id: &str) -> Result<Vec<u8>, String> {
        self.ensure_loaded()?;
        self.prune_ephemeral();
        if self.entries.contains_key(id) {
            let bytes = self.read_document_bytes(id)?;
            self.fetched_docs.remove(id);
            Ok(bytes)
        } else if self.ephemeral_entries.contains_key(id) {
            self.ephemeral_docs
                .get(id)
                .cloned()
                .ok_or_else(|| "ephemeral document payload not found".to_owned())
        } else {
            Err(format!("vault entry {id} does not hold a document"))
        }
    }

    pub(crate) fn stage_document_file(&mut self, id: &str) -> Result<(PathBuf, String), String> {
        self.ensure_loaded()?;
        self.prune_ephemeral();
        let (doc, bytes) = if let Some(entry) = self.entries.get(id) {
            let doc = entry
                .document
                .clone()
                .ok_or_else(|| format!("vault entry {id} does not hold a document"))?;
            let bytes = self.read_document_bytes(id)?;
            (doc, bytes)
        } else if let Some((entry, _)) = self.ephemeral_entries.get(id) {
            let doc = entry
                .document
                .clone()
                .ok_or_else(|| format!("vault entry {id} does not hold a document"))?;
            let bytes = self
                .ephemeral_docs
                .get(id)
                .cloned()
                .ok_or_else(|| "ephemeral document payload not found".to_owned())?;
            (doc, bytes)
        } else {
            return Err(format!("vault entry {id} does not hold a document"));
        };
        let safe_name = sanitize_filename(&doc.filename);
        let stage_base = self
            .root
            .as_ref()
            .map(|root| root.join(STAGING_DIR))
            .unwrap_or_else(|| std::env::temp_dir().join("sikemux-agent-vault-staging"));
        sweep_stale_staging(&stage_base, STALE_STAGING_MAX_AGE);
        let nonce_dir = stage_base.join(uuid::Uuid::new_v4().simple().to_string());
        std::fs::create_dir_all(&nonce_dir).map_err(|error| {
            format!("could not create private document staging folder: {error}")
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&nonce_dir, std::fs::Permissions::from_mode(0o700));
        }
        let staged = nonce_dir.join(&safe_name);
        sikemux_process::files::write_atomic(&staged, &bytes, true)
            .map_err(|error| format!("could not stage private document: {error}"))?;
        self.fetched_docs.remove(id);
        Ok((staged, safe_name))
    }

    pub(crate) fn list(
        &mut self,
        params: &VaultListParams,
    ) -> Result<Vec<VaultEntrySummary>, String> {
        self.ensure_loaded()?;
        let query = params
            .query
            .as_deref()
            .map(str::trim)
            .filter(|q| !q.is_empty())
            .map(str::to_lowercase);
        let domain = params
            .domain
            .as_deref()
            .map(normalize_domain)
            .filter(|d| !d.is_empty());
        let mut out: Vec<VaultEntrySummary> = self
            .entries
            .values()
            .filter(|entry| params.category.is_none_or(|cat| entry.category == cat))
            .filter(|entry| {
                params
                    .scope
                    .as_ref()
                    .is_none_or(|scope| entry.scope.key() == scope.key())
            })
            .filter(|entry| {
                let Some(ref target) = domain else {
                    return true;
                };
                entry.category == VaultCategory::Payments
                    || entry.domains.is_empty()
                    || entry
                        .domains
                        .iter()
                        .any(|pattern| candidate_domain_matches(pattern, target))
            })
            .filter(|entry| {
                let Some(ref q) = query else {
                    return true;
                };
                entry.title.to_lowercase().contains(q)
                    || entry
                        .subtitle
                        .as_deref()
                        .is_some_and(|s| s.to_lowercase().contains(q))
                    || entry.domains.iter().any(|d| d.to_lowercase().contains(q))
                    || entry.fields.iter().any(|f| {
                        f.key.to_lowercase().contains(q) || f.label.to_lowercase().contains(q)
                    })
            })
            .map(StoredEntry::summary)
            .collect();
        sikemux_base::sort::by(&mut out, |a, b| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| a.title.cmp(&b.title))
        });
        Ok(out)
    }

    pub(crate) fn entry(&mut self, id: &str) -> Result<Option<StoredEntry>, String> {
        self.ensure_loaded()?;
        self.prune_ephemeral();
        Ok(self
            .entries
            .get(id)
            .or_else(|| self.ephemeral_entries.get(id).map(|(entry, _)| entry))
            .cloned())
    }

    pub(crate) fn upsert_ephemeral(
        &mut self,
        params: VaultUpsertParams,
        ttl_ms: u64,
    ) -> Result<VaultEntrySummary, String> {
        self.ensure_loaded()?;
        self.prune_ephemeral();
        let title = params.title.trim();
        if title.is_empty() {
            return Err("vault entry title is required".to_owned());
        }
        if let VaultSource::OnePassword { ref reference } = params.source {
            parse_op_ref(reference)?;
        }
        let now = epoch_ms();
        let id = format!("vlt_once_{}", uuid::Uuid::new_v4().simple());
        let fields = build_fields(params.category, params.fields, None)?;
        let agent_readable = params.agent_readable.unwrap_or(false);
        let doc_data = match params.document {
            Some(doc_input) => Some(read_document_input(doc_input)?),
            None => None,
        };
        if params.category == VaultCategory::Documents && doc_data.is_none() {
            return Err("a Documents vault entry requires a document attachment".to_owned());
        }
        if agent_readable {
            validate_agent_readable(
                params.category,
                &params.source,
                &fields,
                doc_data.as_ref().map(|(bytes, _)| bytes.as_slice()),
            )?;
        }
        let document = match doc_data {
            Some((bytes, doc_summary)) => {
                self.ephemeral_docs.insert(id.clone(), bytes);
                Some(doc_summary)
            }
            None => None,
        };
        if params.category == VaultCategory::Documents && document.is_none() {
            return Err("a Documents vault entry requires a document attachment".to_owned());
        }
        let domains = normalize_domains(params.domains)?;
        let delivery_mode = params.delivery_mode.unwrap_or(match params.category {
            VaultCategory::Documents => VaultDeliveryMode::PrivateTempFile,
            _ => VaultDeliveryMode::BlindFill,
        });
        let subtitle = params
            .subtitle
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                default_subtitle(params.category, &fields, document.as_ref(), &params.source)
            });
        let entry = StoredEntry {
            id: id.clone(),
            title: title.to_owned(),
            category: params.category,
            scope: params.scope,
            source: params.source,
            delivery_mode,
            domains,
            fields,
            document,
            subtitle,
            created_at: now,
            updated_at: now,
            last_used_at: None,
            local_only: false,
            synced: None,
            agent_readable,
        };
        let summary = entry.summary();
        self.ephemeral_entries
            .insert(id, (entry, now.saturating_add(ttl_ms)));
        Ok(summary)
    }

    pub(crate) fn get(&mut self, id: &str, reveal: bool) -> Result<VaultEntryDetail, String> {
        self.ensure_loaded()?;
        let entry = self
            .entries
            .get(id)
            .cloned()
            .ok_or_else(|| format!("vault entry {id} was not found"))?;
        let summary = entry.summary();
        let fields = entry
            .fields
            .iter()
            .map(|field| {
                let masked = field
                    .value
                    .as_deref()
                    .map(|val| mask_value(field.kind, field.sensitive, val))
                    .or_else(|| field.op_ref.as_ref().map(|_| "1Password".to_owned()))
                    .unwrap_or_default();
                let value = if reveal || (!field.sensitive && !field.kind.is_inherently_sensitive())
                {
                    field.value.clone()
                } else {
                    None
                };
                VaultFieldRevealed {
                    key: field.key.clone(),
                    label: field.label.clone(),
                    kind: field.kind,
                    sensitive: field.sensitive,
                    masked,
                    value,
                    op_ref: field.op_ref.clone(),
                }
            })
            .collect();
        Ok(VaultEntryDetail {
            summary,
            revealed: reveal,
            fields,
        })
    }

    pub(crate) fn upsert(
        &mut self,
        params: VaultUpsertParams,
        actor: &str,
    ) -> Result<VaultEntrySummary, String> {
        self.ensure_loaded()?;
        let title = params.title.trim();
        if title.is_empty() {
            return Err("vault entry title is required".to_owned());
        }
        if let VaultSource::OnePassword { ref reference } = params.source {
            parse_op_ref(reference)?;
        }
        let now = epoch_ms();
        let (id, existing) = match params.id {
            Some(id) => {
                let trimmed = id.trim().to_owned();
                if !valid_entry_id(&trimmed) {
                    return Err("vault entry id must be letters, digits, - or _".to_owned());
                }
                let prev = self.entries.get(&trimmed).cloned();
                (trimmed, prev)
            }
            None => (format!("vlt_{}", uuid::Uuid::new_v4().simple()), None),
        };
        let is_new = existing.is_none();
        let fields = build_fields(params.category, params.fields, existing.as_ref())?;
        let agent_readable = params
            .agent_readable
            .unwrap_or_else(|| existing.as_ref().is_some_and(|e| e.agent_readable));
        let new_document = params.document.is_some();
        let new_doc_data = match params.document {
            Some(doc_input) => Some(read_document_input(doc_input)?),
            None => None,
        };
        if params.category == VaultCategory::Documents
            && new_doc_data.is_none()
            && existing
                .as_ref()
                .and_then(|e| e.document.as_ref())
                .is_none()
        {
            return Err("a Documents vault entry requires a document attachment".to_owned());
        }
        if agent_readable {
            let existing_bytes = if new_doc_data.is_none()
                && existing.as_ref().is_some_and(|e| e.document.is_some())
            {
                self.read_document_bytes(&id).ok()
            } else {
                None
            };
            let check_bytes = new_doc_data
                .as_ref()
                .map(|(bytes, _)| bytes.as_slice())
                .or(existing_bytes.as_deref());
            validate_agent_readable(params.category, &params.source, &fields, check_bytes)?;
        }
        let document = match new_doc_data {
            Some((bytes, doc_summary)) => {
                self.save_document_bytes(&id, &bytes)?;
                Some(doc_summary)
            }
            None => existing.as_ref().and_then(|e| e.document.clone()),
        };
        if params.category == VaultCategory::Documents && document.is_none() {
            return Err("a Documents vault entry requires a document attachment".to_owned());
        }
        let domains = normalize_domains(params.domains)?;
        let delivery_mode = params.delivery_mode.unwrap_or(match params.category {
            VaultCategory::Documents => VaultDeliveryMode::PrivateTempFile,
            _ => VaultDeliveryMode::BlindFill,
        });
        let created_at = existing.as_ref().map_or(now, |e| e.created_at);
        let last_used_at = existing.as_ref().and_then(|e| e.last_used_at);
        let local_only = existing.as_ref().is_some_and(|e| e.local_only);
        let mut synced = existing.as_ref().and_then(|e| e.synced.clone());
        if new_document {
            if let Some(synced) = synced.as_mut() {
                synced.doc_key = None;
                synced.doc_sent = false;
            }
        }
        let subtitle = params
            .subtitle
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                default_subtitle(params.category, &fields, document.as_ref(), &params.source)
            });

        let entry = StoredEntry {
            id: id.clone(),
            title: title.to_owned(),
            category: params.category,
            scope: params.scope,
            source: params.source,
            delivery_mode,
            domains,
            fields,
            document,
            subtitle,
            created_at,
            updated_at: now,
            last_used_at,
            local_only,
            synced,
            agent_readable,
        };
        let summary = entry.summary();
        let field_keys: Vec<String> = entry.fields.iter().map(|f| f.key.clone()).collect();
        self.entries.insert(id.clone(), entry);
        self.persist_entries()?;
        self.record_audit_inner(
            &summary.id,
            &summary.title,
            summary.category,
            field_keys,
            actor,
            None,
            "vault.upsert",
            summary.delivery_mode,
            if is_new {
                VaultAuditStatus::Created
            } else {
                VaultAuditStatus::Updated
            },
        );
        Ok(summary)
    }

    pub(crate) fn delete(&mut self, id: &str, actor: &str) -> Result<(), String> {
        self.ensure_loaded()?;
        let removed = self
            .entries
            .remove(id)
            .ok_or_else(|| format!("vault entry {id} was not found"))?;
        if let Some(path) = self.doc_path(id) {
            let _ = std::fs::remove_file(path);
        }
        self.in_memory_docs.remove(id);
        self.fetched_docs.remove(id);
        self.conflicts.remove(id);
        if let (Some(_), Some(synced)) = (&self.personal, &removed.synced) {
            self.removed.insert(synced.id.clone(), synced.revision);
        }
        self.persist_entries()?;
        self.record_audit_inner(
            &removed.id,
            &removed.title,
            removed.category,
            Vec::new(),
            actor,
            None,
            "vault.delete",
            removed.delivery_mode,
            VaultAuditStatus::Deleted,
        );
        Ok(())
    }

    pub(crate) fn mark_used(&mut self, id: &str) {
        if let Some(entry) = self.entries.get_mut(id) {
            entry.last_used_at = Some(epoch_ms());
            let _ = self.persist_entries();
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn record_audit(
        &mut self,
        entry_id: &str,
        entry_title: &str,
        category: VaultCategory,
        field_keys: Vec<String>,
        actor: &str,
        domain: Option<String>,
        tool: &str,
        delivery_mode: VaultDeliveryMode,
        status: VaultAuditStatus,
    ) {
        let _ = self.ensure_loaded();
        self.record_audit_inner(
            entry_id,
            entry_title,
            category,
            field_keys,
            actor,
            domain,
            tool,
            delivery_mode,
            status,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn record_audit_inner(
        &mut self,
        entry_id: &str,
        entry_title: &str,
        category: VaultCategory,
        field_keys: Vec<String>,
        actor: &str,
        domain: Option<String>,
        tool: &str,
        delivery_mode: VaultDeliveryMode,
        status: VaultAuditStatus,
    ) {
        let entry = VaultAuditEntry {
            id: format!("va_{}", uuid::Uuid::new_v4().simple()),
            entry_id: entry_id.to_owned(),
            entry_title: entry_title.to_owned(),
            category,
            field_keys,
            actor: actor.to_owned(),
            domain: domain
                .map(|d| normalize_domain(&d))
                .filter(|d| !d.is_empty()),
            tool: tool.to_owned(),
            delivery_mode,
            status,
            at: epoch_ms(),
        };
        self.audit.push(entry);
        if self.audit.len() > MAX_AUDIT_ENTRIES {
            let drain = self.audit.len() - MAX_AUDIT_ENTRIES;
            self.audit.drain(..drain);
        }
        self.persist_audit();
    }

    pub(crate) fn audit_log(
        &mut self,
        params: &VaultAuditLogParams,
    ) -> Result<Vec<VaultAuditEntry>, String> {
        self.ensure_loaded()?;
        let limit = params.limit.unwrap_or(100).min(MAX_AUDIT_ENTRIES);
        let mut entries: Vec<VaultAuditEntry> = self
            .audit
            .iter()
            .rev()
            .filter(|row| {
                params
                    .entry_id
                    .as_deref()
                    .is_none_or(|id| row.entry_id == id)
            })
            .take(limit)
            .cloned()
            .collect();
        sikemux_base::sort::by_key(&mut entries, |entry| std::cmp::Reverse(entry.at));
        Ok(entries)
    }

    /// Collects literal redaction tokens from locally stored Vault fields (never calls 1Password
    /// or writes audit rows), sorted longest-first for deterministic scrubbing.
    pub(crate) fn local_redaction_tokens(&mut self) -> Vec<String> {
        if !self.loaded {
            let has_file = self
                .root
                .as_ref()
                .is_some_and(|root| root.join(ENTRIES_FILE).is_file());
            if has_file && self.ensure_loaded().is_err() {
                return Vec::new();
            }
        }
        self.prune_ephemeral();
        let mut tokens = Vec::new();
        for entry in self
            .entries
            .values()
            .chain(self.ephemeral_entries.values().map(|(entry, _)| entry))
        {
            for field in &entry.fields {
                if let Some(value) = field.value.as_deref() {
                    tokens.extend(super::crypto::redaction_tokens(value, field.kind));
                }
            }
        }
        sikemux_base::sort::by(&mut tokens, |a, b| {
            b.len().cmp(&a.len()).then_with(|| a.cmp(b))
        });
        tokens.dedup();
        tokens
    }

    pub(crate) fn never_list(&mut self) -> Result<Vec<String>, String> {
        self.ensure_loaded()?;
        Ok(self.never_sites.iter().cloned().collect())
    }

    pub(crate) fn never_set(&mut self, site: &str, never: bool) -> Result<Vec<String>, String> {
        self.ensure_loaded()?;
        let normalized = normalize_domain(site);
        if normalized.is_empty() {
            return Err("site is required".to_owned());
        }
        let changed = if never {
            self.never_sites.insert(normalized)
        } else {
            self.never_sites.remove(&normalized)
        };
        if changed {
            self.persist_entries()?;
        }
        Ok(self.never_sites.iter().cloned().collect())
    }

    pub(crate) fn login_match(
        &mut self,
        params: &VaultLoginMatchParams,
        exclude_personal: bool,
    ) -> Result<VaultLoginMatchResult, String> {
        self.ensure_loaded()?;
        let site = normalize_domain(&params.site);
        if site.is_empty() {
            return Err("site is required".to_owned());
        }
        let never = self.never_sites.contains(&site);
        let target_user = params.username.trim();
        let target_password = params.password.as_deref().filter(|p| !p.is_empty());

        let mut matched: Vec<(&StoredEntry, VaultLoginCandidate)> = self
            .entries
            .values()
            .filter(|entry| entry.category == VaultCategory::Secrets)
            .filter(|entry| !(exclude_personal && matches!(entry.scope, VaultScope::Personal)))
            .filter(|entry| {
                !entry.domains.is_empty()
                    && entry
                        .domains
                        .iter()
                        .any(|pattern| candidate_domain_matches(pattern, &site))
            })
            .map(|entry| {
                let user_field = entry_username_field(entry);
                let pass_field = entry_password_field(entry);
                let entry_user = user_field
                    .and_then(|f| f.value.as_deref())
                    .map(str::trim)
                    .filter(|u| !u.is_empty());
                let username_hint = entry_user.map(|u| mask_value(VaultFieldKind::Email, true, u));
                let username_matches = !target_user.is_empty()
                    && entry_user.is_some_and(|u| u.eq_ignore_ascii_case(target_user));
                let read_only = matches!(entry.source, VaultSource::OnePassword { .. })
                    || pass_field.is_some_and(|f| f.op_ref.is_some() && f.value.is_none());
                let password_differs = match (target_password, read_only) {
                    (Some(given), false) => pass_field
                        .and_then(|f| f.value.as_deref())
                        .map(|saved| !constant_time_eq(saved.as_bytes(), given.as_bytes())),
                    _ => None,
                };
                let candidate = VaultLoginCandidate {
                    id: entry.id.clone(),
                    title: entry.title.clone(),
                    scope: entry.scope.clone(),
                    source: entry.source.clone(),
                    domains: entry.domains.clone(),
                    username_hint,
                    username_matches,
                    read_only,
                    password_differs,
                };
                (entry, candidate)
            })
            .collect();

        sikemux_base::sort::by(&mut matched, |(a, ca), (b, cb)| {
            cb.username_matches
                .cmp(&ca.username_matches)
                .then_with(|| b.updated_at.cmp(&a.updated_at))
                .then_with(|| a.title.cmp(&b.title))
        });

        let candidates: Vec<VaultLoginCandidate> =
            matched.into_iter().map(|(_, cand)| cand).collect();

        let (action, update_entry_id, password_differs) = if never {
            (VaultLoginAction::Never, None, false)
        } else if target_password.is_none() {
            if candidates.is_empty() {
                (VaultLoginAction::SaveNew, None, false)
            } else {
                (VaultLoginAction::Linked, None, false)
            }
        } else if candidates
            .iter()
            .any(|c| c.username_matches && c.password_differs == Some(false))
        {
            (VaultLoginAction::Linked, None, false)
        } else if let Some(writable) = candidates
            .iter()
            .find(|c| c.username_matches && !c.read_only && c.password_differs != Some(false))
        {
            (
                VaultLoginAction::Update,
                Some(writable.id.clone()),
                writable.password_differs.unwrap_or(true),
            )
        } else if candidates.iter().any(|c| c.username_matches && c.read_only) {
            (VaultLoginAction::Linked, None, false)
        } else {
            (VaultLoginAction::SaveNew, None, false)
        };

        Ok(VaultLoginMatchResult {
            site,
            never,
            action,
            update_entry_id,
            password_differs,
            matches: candidates,
        })
    }

    pub(crate) fn login_update(
        &mut self,
        params: &VaultLoginUpdateParams,
        actor: &str,
    ) -> Result<VaultEntrySummary, String> {
        self.ensure_loaded()?;
        if params.password.is_empty() {
            return Err("password is required".to_owned());
        }
        let id = params.id.trim();
        let entry = self
            .entries
            .get_mut(id)
            .ok_or_else(|| format!("vault entry '{id}' was not found"))?;
        if entry.category != VaultCategory::Secrets {
            return Err("only Secrets entries can be updated via login update".to_owned());
        }
        if matches!(entry.source, VaultSource::OnePassword { .. }) {
            return Err(
                "1Password entries are read-only and cannot be updated by Sikemux".to_owned(),
            );
        }
        let field_key = if let Some(field) = entry_password_field_mut(entry) {
            if field.op_ref.is_some() && field.value.is_none() {
                return Err(
                    "1Password-backed password fields cannot be updated by Sikemux".to_owned(),
                );
            }
            field.value = Some(params.password.clone());
            field.sensitive = true;
            field.key.clone()
        } else {
            entry.fields.push(StoredField {
                key: "password".to_owned(),
                label: "Password".to_owned(),
                kind: VaultFieldKind::Password,
                sensitive: true,
                value: Some(params.password.clone()),
                op_ref: None,
            });
            "password".to_owned()
        };
        entry.updated_at = epoch_ms();
        let summary = entry.summary();
        let audit_title = entry.title.clone();
        let audit_category = entry.category;
        let audit_delivery = entry.delivery_mode;
        let audit_domain = entry.domains.first().cloned();
        let entry_id = entry.id.clone();
        self.persist_entries()?;
        self.record_audit_inner(
            &entry_id,
            &audit_title,
            audit_category,
            vec![field_key],
            actor,
            audit_domain,
            "vault.login_update",
            audit_delivery,
            VaultAuditStatus::Updated,
        );
        Ok(summary)
    }

    /// Collects literal sensitive secret values (passwords, API keys, cards, tax/account IDs)
    /// for outbound secret-leak checks, skipping short tokens and non-sensitive detail fields.
    pub(crate) fn sensitive_secret_tokens(&mut self) -> Vec<String> {
        if !self.loaded {
            let has_file = self
                .root
                .as_ref()
                .is_some_and(|root| root.join(ENTRIES_FILE).is_file());
            if has_file && self.ensure_loaded().is_err() {
                return Vec::new();
            }
        }
        self.prune_ephemeral();
        let mut tokens = Vec::new();
        for entry in self
            .entries
            .values()
            .chain(self.ephemeral_entries.values().map(|(entry, _)| entry))
        {
            for field in &entry.fields {
                if !field.sensitive && !field.kind.is_inherently_sensitive() {
                    continue;
                }
                if let Some(value) = field.value.as_deref() {
                    for token in super::crypto::redaction_tokens(value, field.kind) {
                        if token.chars().count() >= 6 {
                            tokens.push(token);
                        }
                    }
                }
            }
        }
        sikemux_base::sort::by(&mut tokens, |a, b| {
            b.len().cmp(&a.len()).then_with(|| a.cmp(b))
        });
        tokens.dedup();
        tokens
    }

    /// Returns saved persistent Vault domain patterns visible to the caller's scope for
    /// HTTPS browser navigation allowlisting under taint.
    pub(crate) fn saved_navigation_domains(
        &mut self,
        org_shed: bool,
        allowed_org_id: Option<&str>,
    ) -> Vec<String> {
        if !self.loaded {
            let has_file = self
                .root
                .as_ref()
                .is_some_and(|root| root.join(ENTRIES_FILE).is_file());
            if has_file && self.ensure_loaded().is_err() {
                return Vec::new();
            }
        }
        let allowed_org = allowed_org_id
            .map(crate::server::space::taint::canonical_org_key)
            .filter(|org| !org.is_empty());
        let mut domains = Vec::new();
        for entry in self.entries.values() {
            let scope_ok = match &entry.scope {
                VaultScope::Personal => !org_shed,
                VaultScope::Org { org_id, .. } => allowed_org.as_deref().is_some_and(|allowed| {
                    crate::server::space::taint::canonical_org_key(org_id) == allowed
                }),
            };
            if !scope_ok {
                continue;
            }
            for domain in &entry.domains {
                let trimmed = domain.trim();
                if !trimmed.is_empty() && !domains.iter().any(|d| d == trimmed) {
                    domains.push(trimmed.to_owned());
                }
            }
        }
        domains
    }
}

fn entry_username_field(entry: &StoredEntry) -> Option<&StoredField> {
    entry
        .fields
        .iter()
        .find(|f| {
            matches!(
                f.key.to_ascii_lowercase().as_str(),
                "username" | "user" | "login" | "email"
            )
        })
        .or_else(|| {
            entry
                .fields
                .iter()
                .find(|f| f.kind == VaultFieldKind::Email)
        })
}

fn entry_password_field(entry: &StoredEntry) -> Option<&StoredField> {
    entry
        .fields
        .iter()
        .find(|f| {
            matches!(
                f.key.to_ascii_lowercase().as_str(),
                "password" | "pass" | "passcode" | "passphrase" | "pwd" | "secret"
            )
        })
        .or_else(|| {
            entry
                .fields
                .iter()
                .find(|f| matches!(f.kind, VaultFieldKind::Password | VaultFieldKind::Secret))
        })
}

fn entry_password_field_mut(entry: &mut StoredEntry) -> Option<&mut StoredField> {
    if let Some(pos) = entry.fields.iter().position(|f| {
        matches!(
            f.key.to_ascii_lowercase().as_str(),
            "password" | "pass" | "passcode" | "passphrase" | "pwd" | "secret"
        )
    }) {
        return entry.fields.get_mut(pos);
    }
    let pos = entry
        .fields
        .iter()
        .position(|f| matches!(f.kind, VaultFieldKind::Password | VaultFieldKind::Secret))?;
    entry.fields.get_mut(pos)
}

impl StoredEntry {
    /// The same here as on the account, document and all, so a host that keeps the person's
    /// own vault on demand holds it in memory only.
    pub(crate) fn in_step(&self) -> bool {
        self.synced.as_ref().is_some_and(|synced| {
            synced.at == self.updated_at && (self.document.is_none() || synced.doc_sent)
        })
    }

    pub(crate) fn summary(&self) -> VaultEntrySummary {
        VaultEntrySummary {
            id: self.id.clone(),
            title: self.title.clone(),
            category: self.category,
            scope: self.scope.clone(),
            source: self.source.clone(),
            delivery_mode: self.delivery_mode,
            delivery_note: self.delivery_mode.badge().to_owned(),
            domains: self.domains.clone(),
            fields: self
                .fields
                .iter()
                .map(|field| VaultFieldSummary {
                    key: field.key.clone(),
                    label: field.label.clone(),
                    kind: field.kind,
                    sensitive: field.sensitive,
                    has_value: field.value.is_some() || field.op_ref.is_some(),
                    masked_hint: field
                        .value
                        .as_deref()
                        .map(|val| mask_value(field.kind, field.sensitive, val))
                        .or_else(|| field.op_ref.as_ref().map(|_| "1Password".to_owned())),
                    op_ref: field.op_ref.clone(),
                })
                .collect(),
            document: self.document.clone(),
            subtitle: self.subtitle.clone(),
            created_at: self.created_at,
            updated_at: self.updated_at,
            last_used_at: self.last_used_at,
            agent_readable: self.agent_readable,
        }
    }
}

pub(crate) fn is_credential_or_payment_field(kind: VaultFieldKind) -> bool {
    matches!(
        kind,
        VaultFieldKind::Password
            | VaultFieldKind::Secret
            | VaultFieldKind::Totp
            | VaultFieldKind::CardNumber
            | VaultFieldKind::Cvc
            | VaultFieldKind::AccountNumber
    )
}

fn contains_ascii_case_insensitive(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() || haystack.len() < needle.len() {
        return false;
    }
    haystack
        .windows(needle.len())
        .any(|window| window.eq_ignore_ascii_case(needle))
}

pub(crate) fn looks_like_private_key(bytes: &[u8]) -> bool {
    (contains_ascii_case_insensitive(bytes, b"-----BEGIN ")
        && contains_ascii_case_insensitive(bytes, b"PRIVATE KEY"))
        || contains_ascii_case_insensitive(bytes, b"PUTTY-USER-KEY-FILE")
        || contains_ascii_case_insensitive(bytes, b"AGE-SECRET-KEY-")
}

/// Enforces that `agent_readable` may only ever be enabled on non-secret Sikemux `Documents`
/// entries without credential/payment fields or private key material.
pub(crate) fn validate_agent_readable(
    category: VaultCategory,
    source: &VaultSource,
    fields: &[StoredField],
    doc_bytes: Option<&[u8]>,
) -> Result<(), String> {
    if category != VaultCategory::Documents {
        return Err(format!(
            "agentReadable is only allowed on non-secret Documents entries, never on '{}' entries",
            category.as_str()
        ));
    }
    if !matches!(source, VaultSource::Sikemux) {
        return Err("agentReadable is not allowed on external 1Password vault entries".into());
    }
    if fields
        .iter()
        .any(|f| is_credential_or_payment_field(f.kind) || f.op_ref.is_some())
    {
        return Err(
            "agentReadable is not allowed on entries containing password, secret, TOTP, payment, or 1Password fields"
                .into(),
        );
    }
    if doc_bytes.is_some_and(looks_like_private_key) {
        return Err("agentReadable is not allowed on private key files".into());
    }
    Ok(())
}

fn build_fields(
    category: VaultCategory,
    inputs: Vec<VaultFieldInput>,
    existing: Option<&StoredEntry>,
) -> Result<Vec<StoredField>, String> {
    let mut fields = Vec::with_capacity(inputs.len());
    for input in inputs {
        let key = sanitize_field_key(&input.key)?;
        let label = if input.label.trim().is_empty() {
            key.clone()
        } else {
            input.label.trim().to_owned()
        };
        let op_ref = input
            .op_ref
            .map(|r| r.trim().to_owned())
            .filter(|r| !r.is_empty());
        if let Some(ref reference) = op_ref {
            parse_op_ref(reference)?;
        }
        let is_identity_field = matches!(
            input.kind,
            VaultFieldKind::Email
                | VaultFieldKind::Url
                | VaultFieldKind::Address
                | VaultFieldKind::Phone
        ) || matches!(
            key.to_ascii_lowercase().as_str(),
            "username"
                | "user"
                | "login"
                | "email"
                | "cardholder"
                | "cardholder_name"
                | "card_brand"
                | "account_name"
                | "public_key"
                | "postal_pin"
        );
        let sensitive = input.sensitive
            || input.kind.is_inherently_sensitive()
            || (matches!(category, VaultCategory::Secrets | VaultCategory::Payments)
                && !is_identity_field);
        let value = match input.value {
            Some(val) if !val.is_empty() => Some(val),
            Some(_) => None,
            None => existing
                .and_then(|prev| prev.fields.iter().find(|f| f.key == key))
                .and_then(|prev| prev.value.clone()),
        };
        fields.push(StoredField {
            key,
            label,
            kind: input.kind,
            sensitive,
            value,
            op_ref,
        });
    }
    Ok(fields)
}

fn sanitize_field_key(raw: &str) -> Result<String, String> {
    let key = raw.trim();
    if key.is_empty() || key.len() > 128 {
        return Err("field key must be 1 to 128 characters".to_owned());
    }
    if !key
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
    {
        return Err(format!(
            "field key '{key}' may only contain ASCII letters, digits, _ or -"
        ));
    }
    Ok(key.to_owned())
}

fn normalize_domains(domains: Vec<String>) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for raw in domains {
        if raw.trim().is_empty() {
            continue;
        }
        let normalized = normalize_domain(&raw);
        if normalized.is_empty() {
            return Err(format!("invalid domain '{raw}'"));
        }
        if !out.contains(&normalized) {
            out.push(normalized);
        }
    }
    Ok(out)
}

fn read_document_input(
    input: VaultDocumentInput,
) -> Result<(Vec<u8>, VaultDocumentSummary), String> {
    let filename = sanitize_filename(&input.filename);
    let bytes = match (input.data_base64, input.source_path) {
        (Some(encoded), _) => BASE64_STANDARD
            .decode(encoded.trim())
            .map_err(|error| format!("invalid base64 document payload: {error}"))?,
        (None, Some(path)) => {
            let trimmed = path.trim();
            let path_ref = Path::new(trimmed);
            let meta = std::fs::metadata(path_ref)
                .map_err(|error| format!("could not read document at {trimmed}: {error}"))?;
            if !meta.is_file() {
                return Err(format!("document at {trimmed} is not a regular file"));
            }
            if meta.len() == 0 {
                return Err("document file is empty".to_owned());
            }
            if meta.len() > MAX_DOCUMENT_BYTES as u64 {
                return Err(format!(
                    "document exceeds the {} MB vault limit",
                    MAX_DOCUMENT_BYTES / (1024 * 1024)
                ));
            }
            std::fs::read(path_ref)
                .map_err(|error| format!("could not read document at {trimmed}: {error}"))?
        }
        (None, None) => return Err("document requires either sourcePath or dataBase64".to_owned()),
    };
    if bytes.is_empty() {
        return Err("document file is empty".to_owned());
    }
    if bytes.len() > MAX_DOCUMENT_BYTES {
        return Err(format!(
            "document exceeds the {} MB vault limit",
            MAX_DOCUMENT_BYTES / (1024 * 1024)
        ));
    }
    let mime_type = input
        .mime_type
        .map(|m| m.trim().to_owned())
        .filter(|m| !m.is_empty())
        .unwrap_or_else(|| guess_mime_type(&filename).to_owned());
    let summary = VaultDocumentSummary {
        filename,
        mime_type,
        byte_len: bytes.len() as u64,
        sha256_prefix: sha256_prefix(&bytes),
    };
    Ok((bytes, summary))
}

pub(crate) fn sanitize_filename(raw: &str) -> String {
    let base = Path::new(raw.trim())
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let cleaned: String = base
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '/' | '\\' | '\0'))
        .take(160)
        .collect();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        "document.bin".to_owned()
    } else {
        cleaned
    }
}

pub(crate) fn guess_mime_type(filename: &str) -> &'static str {
    let lower = filename.to_lowercase();
    if lower.ends_with(".pdf") {
        "application/pdf"
    } else if lower.ends_with(".docx") {
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
    } else if lower.ends_with(".xlsx") {
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"
    } else if lower.ends_with(".png") {
        "image/png"
    } else if lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
        "image/jpeg"
    } else if lower.ends_with(".webp") {
        "image/webp"
    } else if lower.ends_with(".txt") || lower.ends_with(".md") || lower.ends_with(".markdown") {
        "text/plain"
    } else if lower.ends_with(".csv") {
        "text/csv"
    } else if lower.ends_with(".json") {
        "application/json"
    } else {
        "application/octet-stream"
    }
}

fn default_subtitle(
    category: VaultCategory,
    fields: &[StoredField],
    document: Option<&VaultDocumentSummary>,
    source: &VaultSource,
) -> Option<String> {
    if let VaultSource::OnePassword { .. } = source {
        return Some("1Password reference".to_owned());
    }
    match category {
        VaultCategory::Payments => {
            let masked = fields
                .iter()
                .find(|f| {
                    f.kind == VaultFieldKind::CardNumber || f.kind == VaultFieldKind::AccountNumber
                })
                .and_then(|f| f.value.as_deref().map(|v| mask_value(f.kind, true, v)));
            masked.or_else(|| Some("Payment method".to_owned()))
        }
        VaultCategory::Documents => document.map(|doc| {
            let kb = (doc.byte_len / 1024).max(1);
            format!("{} · {} KB · encrypted", doc.filename, kb)
        }),
        VaultCategory::Secrets => {
            let user = fields
                .iter()
                .find(|f| {
                    matches!(f.kind, VaultFieldKind::Email)
                        || f.key == "username"
                        || f.key == "email"
                })
                .and_then(|f| f.value.as_deref())
                .map(|v| mask_value(VaultFieldKind::Email, true, v));
            user.or_else(|| Some(format!("{} fields · sealed", fields.len())))
        }
        VaultCategory::Details => Some(format!("{} fields", fields.len())),
    }
}

pub(crate) fn sweep_stale_staging(stage_base: &Path, max_age: Duration) {
    let Ok(entries) = std::fs::read_dir(stage_base) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() {
            continue;
        }
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        let is_stale = metadata
            .modified()
            .ok()
            .and_then(|modified| modified.elapsed().ok())
            .is_some_and(|age| age >= max_age);
        if !is_stale {
            continue;
        }
        let path = entry.path();
        if file_type.is_dir() {
            let _ = std::fs::remove_dir_all(path);
        } else {
            let _ = std::fs::remove_file(path);
        }
    }
}
