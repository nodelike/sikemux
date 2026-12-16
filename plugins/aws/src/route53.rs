use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::common::{aws_json, cli_value, Target};
use crate::error::{AwsError, AwsResult};

const MAX_LISTED: usize = 100;
const MAX_UPSERT_VALUES: usize = 100;
const DEFAULT_TTL: u64 = 300;
const MAX_TTL: u64 = i32::MAX as u64;
const TXT_CHUNK_BYTES: usize = 255;

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ListHostedZonesResp {
    #[serde(default)]
    hosted_zones: Vec<AwsHostedZone>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct GetHostedZoneResp {
    hosted_zone: AwsHostedZone,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct AwsHostedZone {
    id: String,
    name: String,
    #[serde(default)]
    config: Option<AwsHostedZoneConfig>,
    #[serde(default)]
    resource_record_set_count: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct AwsHostedZoneConfig {
    comment: Option<String>,
    #[serde(default)]
    private_zone: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ListRecordSetsResp {
    #[serde(default)]
    resource_record_sets: Vec<AwsRecordSet>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct AwsRecordSet {
    name: String,
    #[serde(rename = "Type")]
    kind: String,
    #[serde(rename = "TTL")]
    ttl: Option<u64>,
    #[serde(default)]
    resource_records: Vec<AwsResourceRecord>,
    alias_target: Option<AwsAliasTarget>,
    set_identifier: Option<String>,
    weight: Option<u64>,
    region: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct AwsResourceRecord {
    value: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct AwsAliasTarget {
    #[serde(rename = "DNSName")]
    dns_name: String,
    hosted_zone_id: String,
    #[serde(default)]
    evaluate_target_health: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ChangeRecordSetsResp {
    change_info: AwsChangeInfo,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct AwsChangeInfo {
    id: String,
    status: String,
}

#[derive(Serialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct HostedZoneSummary {
    pub id: String,
    pub name: String,
    pub private: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub record_count: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
}

#[derive(Serialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ZonesResponse {
    pub zones: Vec<HostedZoneSummary>,
    pub total: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Serialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AliasSummary {
    pub dns_name: String,
    pub hosted_zone_id: String,
    pub evaluate_target_health: bool,
}

#[derive(Serialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RecordSetSummary {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ttl: Option<u64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub values: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alias: Option<AliasSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub set_identifier: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weight: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,
}

#[derive(Serialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RecordsResponse {
    pub zone: String,
    pub zone_id: String,
    pub records: Vec<RecordSetSummary>,
    pub total: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ResolvedZone {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) private: bool,
}

pub(crate) struct UpsertRequest {
    pub(crate) zone: String,
    pub(crate) record_type: String,
    pub(crate) name: String,
    pub(crate) values: Vec<String>,
    pub(crate) ttl: Option<u64>,
    pub(crate) comment: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PreparedUpsert {
    pub(crate) fqdn: String,
    pub(crate) record_type: String,
    pub(crate) ttl: u64,
    pub(crate) values: Vec<String>,
    pub(crate) comment: Option<String>,
}

fn route53_target(target: &Target) -> Target {
    Target {
        region: target
            .region
            .clone()
            .or_else(|| Some("us-east-1".to_owned())),
        ..target.clone()
    }
}

pub(crate) fn strip_zone_prefix(id: &str) -> &str {
    id.trim().strip_prefix("/hostedzone/").unwrap_or(id.trim())
}

pub(crate) fn strip_change_prefix(id: &str) -> &str {
    id.trim().strip_prefix("/change/").unwrap_or(id.trim())
}

pub(crate) fn normalize_domain(name: &str) -> String {
    name.trim().trim_end_matches('.').to_ascii_lowercase()
}

pub(crate) fn looks_like_zone_id(input: &str) -> bool {
    let trimmed = input.trim();
    if let Some(rest) = trimmed.strip_prefix("/hostedzone/") {
        return !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_alphanumeric());
    }
    trimmed.len() >= 8
        && trimmed.starts_with('Z')
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
}

pub(crate) fn unescape_route53_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut rest = name;
    while !rest.is_empty() {
        if let [b'\\', d0 @ b'0'..=b'7', d1 @ b'0'..=b'7', d2 @ b'0'..=b'7', ..] = rest.as_bytes() {
            let value = u16::from(d0 - b'0') * 64 + u16::from(d1 - b'0') * 8 + u16::from(d2 - b'0');
            if (0x20..=0x7e).contains(&value) {
                if let Some(tail) = rest.get(4..) {
                    out.push(value as u8 as char);
                    rest = tail;
                    continue;
                }
            }
        }
        let mut chars = rest.chars();
        if let Some(ch) = chars.next() {
            out.push(ch);
            rest = chars.as_str();
        } else {
            break;
        }
    }
    out
}

pub(crate) fn expand_record_name(name: &str, zone_name: &str) -> AwsResult<String> {
    let zone = normalize_domain(zone_name);
    if zone.is_empty() {
        return Err(AwsError::BadArg("hosted zone name is empty"));
    }
    let trimmed = name.trim();
    if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(AwsError::BadArg(
            "DNS record name cannot contain whitespace or control characters",
        ));
    }
    if trimmed.is_empty() || trimmed == "@" {
        return Ok(format!("{zone}."));
    }
    cli_value(trimmed)?;
    let explicit_fqdn = trimmed.ends_with('.');
    let bare = trimmed.trim_end_matches('.').to_ascii_lowercase();
    if bare.is_empty() {
        return Err(AwsError::BadArg("DNS record name is empty"));
    }
    let suffix = format!(".{zone}");
    if bare == zone || bare.ends_with(&suffix) {
        return Ok(format!("{bare}."));
    }
    if explicit_fqdn {
        return Err(AwsError::BadInput(format!(
            "record name {trimmed} is outside hosted zone {zone}"
        )));
    }
    Ok(format!("{bare}.{zone}."))
}

fn normalize_filter_type(raw: &str) -> AwsResult<String> {
    let kind = raw.trim().to_ascii_uppercase();
    match kind.as_str() {
        "A" | "AAAA" | "CAA" | "CNAME" | "DS" | "HTTPS" | "MX" | "NAPTR" | "NS" | "PTR" | "SOA"
        | "SPF" | "SRV" | "SSHFP" | "SVCB" | "TLSA" | "TXT" => Ok(kind),
        _ => Err(AwsError::BadInput(format!(
            "unsupported Route 53 record type: {raw}"
        ))),
    }
}

fn normalize_upsert_type(raw: &str) -> AwsResult<String> {
    let kind = normalize_filter_type(raw)?;
    if kind == "SOA" {
        return Err(AwsError::BadArg("SOA records cannot be upserted"));
    }
    Ok(kind)
}

fn is_valid_route53_txt(trimmed: &str) -> bool {
    let mut rest = trimmed.as_bytes();
    if rest.is_empty() {
        return false;
    }
    let mut segments = 0usize;
    while !rest.is_empty() {
        if segments > 0 {
            let Some(after_space) = rest.strip_prefix(b" ") else {
                return false;
            };
            rest = after_space;
            while let Some(tail) = rest.strip_prefix(b" ") {
                rest = tail;
            }
            if rest.is_empty() {
                return false;
            }
        }
        let Some(after_open) = rest.strip_prefix(b"\"") else {
            return false;
        };
        rest = after_open;
        let mut chunk_bytes = 0usize;
        let mut closed = false;
        while !rest.is_empty() {
            match rest {
                [b'"', tail @ ..] => {
                    rest = tail;
                    closed = true;
                    break;
                }
                [b'\\', b'\\' | b'"', tail @ ..] => {
                    rest = tail;
                    chunk_bytes += 1;
                }
                [b'\\', d0 @ b'0'..=b'7', d1 @ b'0'..=b'7', d2 @ b'0'..=b'7', tail @ ..] => {
                    let octal =
                        u16::from(d0 - b'0') * 64 + u16::from(d1 - b'0') * 8 + u16::from(d2 - b'0');
                    if octal > 255 {
                        return false;
                    }
                    rest = tail;
                    chunk_bytes += 1;
                }
                [b'\\', ..] | [b'\r' | b'\n', ..] => return false,
                [_, tail @ ..] => {
                    rest = tail;
                    chunk_bytes += 1;
                }
                [] => break,
            }
            if chunk_bytes > TXT_CHUNK_BYTES {
                return false;
            }
        }
        if !closed {
            return false;
        }
        segments += 1;
    }
    segments > 0
}

pub(crate) fn format_txt_value(raw: &str) -> AwsResult<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AwsError::BadArg("DNS record value cannot be empty"));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(AwsError::BadArg(
            "DNS record value cannot contain control characters",
        ));
    }
    if is_valid_route53_txt(trimmed) {
        return Ok(trimmed.to_owned());
    }
    let mut chunks = Vec::new();
    let mut current = String::new();
    let mut current_raw_bytes = 0usize;
    for ch in trimmed.chars() {
        let ch_bytes = ch.len_utf8();
        if current_raw_bytes + ch_bytes > TXT_CHUNK_BYTES {
            chunks.push(format!("\"{current}\""));
            current.clear();
            current_raw_bytes = 0;
        }
        match ch {
            '\\' => current.push_str("\\\\"),
            '"' => current.push_str("\\\""),
            other => current.push(other),
        }
        current_raw_bytes += ch_bytes;
    }
    chunks.push(format!("\"{current}\""));
    Ok(chunks.join(" "))
}

fn format_record_value(record_type: &str, raw: &str) -> AwsResult<String> {
    if matches!(record_type, "TXT" | "SPF") {
        return format_txt_value(raw);
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AwsError::BadArg("DNS record value cannot be empty"));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(AwsError::BadArg(
            "DNS record value cannot contain control characters",
        ));
    }
    Ok(trimmed.to_owned())
}

pub(crate) fn prepare_upsert(
    zone: &ResolvedZone,
    request: &UpsertRequest,
) -> AwsResult<PreparedUpsert> {
    let record_type = normalize_upsert_type(&request.record_type)?;
    let fqdn = expand_record_name(&request.name, &zone.name)?;
    if request.values.is_empty() {
        return Err(AwsError::BadArg("provide at least one DNS record value"));
    }
    if request.values.len() > MAX_UPSERT_VALUES {
        return Err(AwsError::BadArg(
            "at most 100 values are allowed in one record set",
        ));
    }
    let ttl = request.ttl.unwrap_or(DEFAULT_TTL);
    if ttl > MAX_TTL {
        return Err(AwsError::BadArg("TTL must be at most 2147483647 seconds"));
    }
    let values = request
        .values
        .iter()
        .map(|value| format_record_value(&record_type, value))
        .collect::<AwsResult<Vec<_>>>()?;
    let comment = request
        .comment
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned);
    Ok(PreparedUpsert {
        fqdn,
        record_type,
        ttl,
        values,
        comment,
    })
}

pub(crate) fn build_change_batch(prepared: &PreparedUpsert) -> Value {
    let records: Vec<Value> = prepared
        .values
        .iter()
        .map(|value| json!({ "Value": value }))
        .collect();
    let mut batch = serde_json::Map::new();
    if let Some(comment) = &prepared.comment {
        batch.insert("Comment".into(), json!(comment));
    }
    batch.insert(
        "Changes".into(),
        json!([
            {
                "Action": "UPSERT",
                "ResourceRecordSet": {
                    "Name": prepared.fqdn,
                    "Type": prepared.record_type,
                    "TTL": prepared.ttl,
                    "ResourceRecords": records,
                }
            }
        ]),
    );
    Value::Object(batch)
}

pub(crate) fn build_approval_proposal(
    target: &Target,
    zone: &ResolvedZone,
    prepared: &PreparedUpsert,
    existing: Option<&RecordSetSummary>,
) -> Value {
    let visibility = if zone.private { "private" } else { "public" };
    let mut lines = vec![
        format!("Profile: {}", target.label()),
        format!("Zone: {} ({}, {visibility})", zone.name, zone.id),
        format!(
            "Action: UPSERT {} {} (TTL {}s)",
            prepared.record_type, prepared.fqdn, prepared.ttl
        ),
    ];
    if let Some(comment) = &prepared.comment {
        lines.push(format!("Comment: {comment}"));
    }
    lines.push("Values:".into());
    for value in &prepared.values {
        lines.push(format!("  {value}"));
    }
    if let Some(current) = existing {
        let ttl_note = current
            .ttl
            .map(|ttl| format!("TTL {ttl}s, "))
            .unwrap_or_default();
        lines.push(format!(
            "Replaces existing {} record set ({}{} value{}):",
            current.kind,
            ttl_note,
            current.values.len(),
            if current.values.len() == 1 { "" } else { "s" }
        ));
        for value in &current.values {
            lines.push(format!("  {value}"));
        }
        if let Some(alias) = &current.alias {
            lines.push(format!("  ALIAS -> {}", alias.dns_name));
        }
    }
    json!({
        "header": "Route 53 DNS change",
        "text": lines.join("\n"),
        "choices": [
            {
                "label": "Apply DNS change",
                "detail": format!("UPSERT {} {} in {}", prepared.record_type, prepared.fqdn, zone.name),
                "does": "approve",
            },
            {
                "label": "Cancel",
                "does": "decline",
            },
        ],
    })
}

fn summarize_zone(zone: AwsHostedZone) -> HostedZoneSummary {
    let private = zone.config.as_ref().is_some_and(|cfg| cfg.private_zone);
    let comment = zone
        .config
        .and_then(|cfg| cfg.comment)
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty());
    HostedZoneSummary {
        id: strip_zone_prefix(&zone.id).to_owned(),
        name: normalize_domain(&zone.name),
        private,
        record_count: zone.resource_record_set_count,
        comment,
    }
}

fn summarize_record(record: AwsRecordSet) -> RecordSetSummary {
    let name = normalize_domain(&unescape_route53_name(&record.name));
    let values = record
        .resource_records
        .into_iter()
        .map(|rr| rr.value)
        .collect();
    let alias = record.alias_target.map(|alias| AliasSummary {
        dns_name: normalize_domain(&alias.dns_name),
        hosted_zone_id: alias.hosted_zone_id,
        evaluate_target_health: alias.evaluate_target_health,
    });
    RecordSetSummary {
        name,
        kind: record.kind,
        ttl: record.ttl,
        values,
        alias,
        set_identifier: record.set_identifier,
        weight: record.weight,
        region: record.region,
    }
}

fn parse_zones_response(resp: ListHostedZonesResp, filter: Option<&str>) -> ZonesResponse {
    let needle = filter
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(|text| text.trim_end_matches('.').to_ascii_lowercase());
    let mut zones: Vec<HostedZoneSummary> = resp
        .hosted_zones
        .into_iter()
        .map(summarize_zone)
        .filter(|zone| {
            needle.as_deref().is_none_or(|needle| {
                zone.name.contains(needle) || zone.id.to_ascii_lowercase().contains(needle)
            })
        })
        .collect();
    zones.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));
    let total = zones.len();
    zones.truncate(MAX_LISTED);
    let note = (total > MAX_LISTED)
        .then(|| format!("{MAX_LISTED} of {total}; narrow them with the name filter."));
    ZonesResponse { zones, total, note }
}

fn filter_record_sets(
    records: Vec<AwsRecordSet>,
    wanted_name: Option<&str>,
    wanted_type: Option<&str>,
) -> Vec<RecordSetSummary> {
    let wanted_domain = wanted_name.map(normalize_domain);
    records
        .into_iter()
        .map(summarize_record)
        .filter(|record| {
            wanted_domain
                .as_deref()
                .is_none_or(|name| record.name == name)
        })
        .filter(|record| wanted_type.is_none_or(|kind| record.kind.eq_ignore_ascii_case(kind)))
        .collect()
}

pub(crate) async fn zones(target: &Target, name: Option<&str>) -> AwsResult<ZonesResponse> {
    let target = route53_target(target);
    let resp: ListHostedZonesResp = aws_json(&target, &["route53", "list-hosted-zones"]).await?;
    Ok(parse_zones_response(resp, name))
}

async fn resolve_zone(target: &Target, zone: &str) -> AwsResult<ResolvedZone> {
    let trimmed = zone.trim();
    if trimmed.is_empty() {
        return Err(AwsError::BadArg("zone is required"));
    }
    cli_value(trimmed)?;
    let target = route53_target(target);
    if looks_like_zone_id(trimmed) {
        let id = strip_zone_prefix(trimmed);
        let resp: GetHostedZoneResp =
            aws_json(&target, &["route53", "get-hosted-zone", "--id", id])
                .await
                .map_err(|error| match error {
                    AwsError::Aws(message) if message.contains("NoSuchHostedZone") => {
                        AwsError::NotFound(format!("No Route 53 hosted zone {id}."))
                    }
                    other => other,
                })?;
        let summary = summarize_zone(resp.hosted_zone);
        return Ok(ResolvedZone {
            id: summary.id,
            name: summary.name,
            private: summary.private,
        });
    }

    let wanted = normalize_domain(trimmed);
    let resp: ListHostedZonesResp = aws_json(&target, &["route53", "list-hosted-zones"]).await?;
    let mut matches: Vec<ResolvedZone> = resp
        .hosted_zones
        .into_iter()
        .map(summarize_zone)
        .filter(|entry| entry.name == wanted)
        .map(|entry| ResolvedZone {
            id: entry.id,
            name: entry.name,
            private: entry.private,
        })
        .collect();
    match matches.len() {
        0 => Err(AwsError::NotFound(format!(
            "No Route 53 hosted zone for {wanted}."
        ))),
        1 => Ok(matches.remove(0)),
        _ => {
            matches.sort_by(|a, b| a.id.cmp(&b.id));
            let choices = matches
                .iter()
                .map(|z| {
                    format!(
                        "{} ({})",
                        z.id,
                        if z.private { "private" } else { "public" }
                    )
                })
                .collect::<Vec<_>>()
                .join(", ");
            Err(AwsError::BadInput(format!(
                "multiple Route 53 hosted zones match {wanted}; pass the hosted zone ID: {choices}"
            )))
        }
    }
}

async fn fetch_record_sets(
    target: &Target,
    zone_id: &str,
    start_name: Option<&str>,
    start_type: Option<&str>,
) -> AwsResult<Vec<AwsRecordSet>> {
    let target = route53_target(target);
    let mut args = vec![
        "route53",
        "list-resource-record-sets",
        "--hosted-zone-id",
        zone_id,
    ];
    let use_cursor = start_name.is_some_and(|name| !name.contains('*'));
    if use_cursor {
        if let Some(name) = start_name {
            args.extend(["--start-record-name", name]);
            if let Some(kind) = start_type {
                args.extend(["--start-record-type", kind]);
            }
            args.extend(["--max-items", "100"]);
        }
    }
    let resp: ListRecordSetsResp = aws_json(&target, &args).await?;
    Ok(resp.resource_record_sets)
}

pub(crate) async fn records(
    target: &Target,
    zone: &str,
    name: Option<&str>,
    record_type: Option<&str>,
) -> AwsResult<RecordsResponse> {
    let resolved = resolve_zone(target, zone).await?;
    let wanted_type = record_type
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(normalize_filter_type)
        .transpose()?;
    let wanted_name = name
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(|text| expand_record_name(text, &resolved.name))
        .transpose()?;

    let raw = fetch_record_sets(
        target,
        &resolved.id,
        wanted_name.as_deref(),
        wanted_type.as_deref(),
    )
    .await?;
    let mut filtered = filter_record_sets(raw, wanted_name.as_deref(), wanted_type.as_deref());
    let total = filtered.len();
    filtered.truncate(MAX_LISTED);
    let note = (total > MAX_LISTED)
        .then(|| format!("{MAX_LISTED} of {total}; narrow them with name or type."));
    Ok(RecordsResponse {
        zone: resolved.name,
        zone_id: resolved.id,
        records: filtered,
        total,
        note,
    })
}

pub(crate) async fn upsert_check(target: &Target, request: UpsertRequest) -> AwsResult<Value> {
    let resolved = resolve_zone(target, &request.zone).await?;
    let prepared = prepare_upsert(&resolved, &request)?;
    let existing = fetch_record_sets(
        target,
        &resolved.id,
        Some(&prepared.fqdn),
        Some(&prepared.record_type),
    )
    .await
    .ok()
    .and_then(|sets| {
        filter_record_sets(sets, Some(&prepared.fqdn), Some(&prepared.record_type))
            .into_iter()
            .next()
    });
    Ok(build_approval_proposal(
        target,
        &resolved,
        &prepared,
        existing.as_ref(),
    ))
}

pub(crate) async fn upsert(target: &Target, request: UpsertRequest) -> AwsResult<String> {
    let resolved = resolve_zone(target, &request.zone).await?;
    let prepared = prepare_upsert(&resolved, &request)?;
    let batch = serde_json::to_string(&build_change_batch(&prepared))?;
    let target = route53_target(target);
    let resp: ChangeRecordSetsResp = aws_json(
        &target,
        &[
            "route53",
            "change-resource-record-sets",
            "--hosted-zone-id",
            &resolved.id,
            "--change-batch",
            &batch,
        ],
    )
    .await?;
    let change_id = strip_change_prefix(&resp.change_info.id);
    Ok(format!(
        "Upserted {} {} in {} ({}), TTL {}s; change {} is {}.",
        prepared.record_type,
        prepared.fqdn,
        resolved.name,
        resolved.id,
        prepared.ttl,
        change_id,
        resp.change_info.status
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_zone() -> ResolvedZone {
        ResolvedZone {
            id: "Z0123456789ABCDEF".into(),
            name: "example.com".into(),
            private: false,
        }
    }

    #[test]
    fn zone_id_detection_and_prefix_stripping() {
        assert_eq!(
            strip_zone_prefix("/hostedzone/Z0123456789ABC"),
            "Z0123456789ABC"
        );
        assert_eq!(strip_zone_prefix("Z0123456789ABC"), "Z0123456789ABC");
        assert_eq!(
            strip_change_prefix("/change/C0123456789ABC"),
            "C0123456789ABC"
        );

        assert!(looks_like_zone_id("/hostedzone/Z0123456789ABC"));
        assert!(looks_like_zone_id("Z0123456789ABCDEF"));
        assert!(!looks_like_zone_id("example.com"));
        assert!(!looks_like_zone_id("z0123456789abcdef"));
        assert!(!looks_like_zone_id("Z123"));
    }

    #[test]
    fn expands_apex_relative_fqdn_and_rejects_foreign_fqdn() {
        assert_eq!(
            expand_record_name("@", "example.com.").unwrap(),
            "example.com."
        );
        assert_eq!(
            expand_record_name("", "example.com").unwrap(),
            "example.com."
        );
        assert_eq!(
            expand_record_name("_dmarc", "example.com").unwrap(),
            "_dmarc.example.com."
        );
        assert_eq!(
            expand_record_name("api.example.com", "example.com").unwrap(),
            "api.example.com."
        );
        assert_eq!(
            expand_record_name("API.EXAMPLE.COM.", "example.com").unwrap(),
            "api.example.com."
        );
        assert_eq!(
            expand_record_name("*", "example.com").unwrap(),
            "*.example.com."
        );
        assert!(expand_record_name("other.org.", "example.com").is_err());
        assert!(expand_record_name("--flag", "example.com").is_err());
    }

    #[test]
    fn unescapes_route53_octal_wildcards() {
        assert_eq!(
            unescape_route53_name(r"\052.example.com."),
            "*.example.com."
        );
        assert_eq!(unescape_route53_name("example.com."), "example.com.");
    }

    #[test]
    fn formats_txt_values_without_double_quoting_and_chunks_long_values() {
        assert_eq!(
            format_txt_value("google-site-verification=abc123").unwrap(),
            "\"google-site-verification=abc123\""
        );
        assert_eq!(
            format_txt_value("\"google-site-verification=abc123\"").unwrap(),
            "\"google-site-verification=abc123\""
        );
        assert_eq!(
            format_txt_value("\"part1\" \"part2\"").unwrap(),
            "\"part1\" \"part2\""
        );
        assert_eq!(
            format_txt_value(r#"v=spf1 "a" \b"#).unwrap(),
            r#""v=spf1 \"a\" \\b""#
        );

        let long = "a".repeat(300);
        let chunked = format_txt_value(&long).unwrap();
        let expected = format!("\"{}\" \"{}\"", "a".repeat(255), "a".repeat(45));
        assert_eq!(chunked, expected);
        assert_eq!(format_txt_value(&chunked).unwrap(), expected);

        assert!(format_txt_value("   ").is_err());
        assert!(format_txt_value("line1\nline2").is_err());
    }

    #[test]
    fn builds_upsert_change_batch_json_and_validates_inputs() {
        let zone = sample_zone();
        let req = UpsertRequest {
            zone: zone.name.clone(),
            record_type: "txt".into(),
            name: "@".into(),
            values: vec![
                "google-site-verification=xyz".into(),
                "\"v=spf1 include:_spf.google.com ~all\"".into(),
            ],
            ttl: None,
            comment: Some("Verify domain for Play Console".into()),
        };
        let prepared = prepare_upsert(&zone, &req).unwrap();
        let batch = build_change_batch(&prepared);
        assert_eq!(batch["Comment"], "Verify domain for Play Console");
        assert_eq!(batch["Changes"][0]["Action"], "UPSERT");
        assert_eq!(
            batch["Changes"][0]["ResourceRecordSet"]["Name"],
            "example.com."
        );
        assert_eq!(batch["Changes"][0]["ResourceRecordSet"]["Type"], "TXT");
        assert_eq!(batch["Changes"][0]["ResourceRecordSet"]["TTL"], 300);
        assert_eq!(
            batch["Changes"][0]["ResourceRecordSet"]["ResourceRecords"],
            json!([
                { "Value": "\"google-site-verification=xyz\"" },
                { "Value": "\"v=spf1 include:_spf.google.com ~all\"" },
            ])
        );

        let soa = UpsertRequest {
            zone: zone.name.clone(),
            record_type: "SOA".into(),
            name: "@".into(),
            values: vec!["ns1.example.com.".into()],
            ttl: Some(300),
            comment: None,
        };
        assert!(prepare_upsert(&zone, &soa).is_err());

        let empty = UpsertRequest {
            zone: zone.name.clone(),
            record_type: "A".into(),
            name: "api".into(),
            values: vec![],
            ttl: Some(60),
            comment: None,
        };
        assert!(prepare_upsert(&zone, &empty).is_err());

        let huge_ttl = UpsertRequest {
            zone: zone.name.clone(),
            record_type: "A".into(),
            name: "api".into(),
            values: vec!["203.0.113.10".into()],
            ttl: Some(MAX_TTL + 1),
            comment: None,
        };
        assert!(prepare_upsert(&zone, &huge_ttl).is_err());
    }

    #[test]
    fn parses_zones_and_records_cli_json_responses() {
        let zones_json = json!({
            "HostedZones": [
                {
                    "Id": "/hostedzone/Z2222222222",
                    "Name": "shop.example.com.",
                    "Config": { "Comment": "Production", "PrivateZone": false },
                    "ResourceRecordSetCount": 14
                },
                {
                    "Id": "/hostedzone/Z1111111111",
                    "Name": "internal.local.",
                    "Config": { "Comment": "", "PrivateZone": true },
                    "ResourceRecordSetCount": 3
                }
            ]
        });
        let parsed: ListHostedZonesResp = serde_json::from_value(zones_json).unwrap();
        let all = parse_zones_response(parsed, None);
        assert_eq!(all.total, 2);
        assert_eq!(all.zones[0].name, "internal.local");
        assert!(all.zones[0].private);
        assert_eq!(all.zones[0].comment, None);
        assert_eq!(all.zones[1].id, "Z2222222222");
        assert_eq!(all.zones[1].name, "shop.example.com");
        assert_eq!(all.zones[1].comment.as_deref(), Some("Production"));

        let records_json = json!({
            "ResourceRecordSets": [
                {
                    "Name": "example.com.",
                    "Type": "TXT",
                    "TTL": 300,
                    "ResourceRecords": [
                        { "Value": "\"v=spf1 ~all\"" }
                    ]
                },
                {
                    "Name": "\\052.example.com.",
                    "Type": "A",
                    "AliasTarget": {
                        "DNSName": "d111111.cloudfront.net.",
                        "HostedZoneId": "Z2FDTNDATAQYW2",
                        "EvaluateTargetHealth": false
                    }
                }
            ]
        });
        let parsed_records: ListRecordSetsResp = serde_json::from_value(records_json).unwrap();
        let filtered = filter_record_sets(
            parsed_records.resource_record_sets,
            Some("*.example.com."),
            Some("A"),
        );
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].name, "*.example.com");
        assert_eq!(filtered[0].kind, "A");
        assert_eq!(
            filtered[0].alias.as_ref().map(|a| a.dns_name.as_str()),
            Some("d111111.cloudfront.net")
        );
    }

    #[test]
    fn builds_approval_proposal_with_existing_record_warning() {
        let target = Target::named("prod");
        let zone = sample_zone();
        let prepared = PreparedUpsert {
            fqdn: "example.com.".into(),
            record_type: "TXT".into(),
            ttl: 300,
            values: vec![
                "\"v=spf1 ~all\"".into(),
                "\"google-site-verification=token\"".into(),
            ],
            comment: None,
        };
        let existing = RecordSetSummary {
            name: "example.com".into(),
            kind: "TXT".into(),
            ttl: Some(300),
            values: vec!["\"v=spf1 ~all\"".into()],
            alias: None,
            set_identifier: None,
            weight: None,
            region: None,
        };
        let proposal = build_approval_proposal(&target, &zone, &prepared, Some(&existing));
        assert_eq!(proposal["header"], "Route 53 DNS change");
        let text = proposal["text"].as_str().unwrap();
        assert!(text.contains("Profile: prod"));
        assert!(text.contains("Zone: example.com (Z0123456789ABCDEF, public)"));
        assert!(text.contains("UPSERT TXT example.com. (TTL 300s)"));
        assert!(text.contains("Replaces existing TXT record set (TTL 300s, 1 value):"));
        assert_eq!(proposal["choices"][0]["does"], "approve");
        assert_eq!(proposal["choices"][1]["does"], "decline");
    }
}
