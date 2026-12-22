//! The session options a Claude chat offers: its model, how hard that model
//! thinks and whether it runs in fast mode, read from the models the CLI lists
//! when it starts.

use crate::launch::claude_model;
use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{json, Map, Value};

use super::super::json::text;
use crate::acp::pickers;
use crate::launch::PermissionMode;

pub const DEFAULT: &str = "default";
pub(crate) const FAST: &str = "fast";
pub(crate) const BASH_MAX_OUTPUT_CHARS: u64 = 10_000;

/// The effort Claude Code runs each model at when none is set, which its model list does not
/// say, by the model's full name.
const OWN_EFFORTS: &[(&str, &str)] = &[
    ("claude-fable-5-2", "medium"),
    ("claude-fable-5-1", "medium"),
    ("claude-fable-5", "medium"),
    ("claude-opus-5-5", "medium"),
    ("claude-opus-5", "high"),
    ("claude-opus-4-8", "high"),
    ("claude-opus-4-7", "xhigh"),
    ("claude-opus-4-6", "high"),
    ("claude-opus-4-5", "high"),
    ("claude-sonnet-5-5", "high"),
    ("claude-sonnet-5", "high"),
    ("claude-sonnet-4-6", "high"),
    ("claude-haiku-5-5", "medium"),
];

const DEFAULT_WINDOW: u64 = 200_000;

/// How long Claude keeps a chat's prompt cached, where neither the person's settings nor their
/// environment say: an hour for the conversation, which often waits minutes on the person, a
/// build or a teammate, and five minutes for its subagents, whose requests come seconds apart.
/// A provider other than Anthropic keeps its own default.
pub(crate) fn cache_lifetimes(
    settings: &Value,
    env: &BTreeMap<String, String>,
    routed: bool,
) -> Map<String, Value> {
    let set = |name: &str| {
        env.contains_key(name)
            || settings["env"].get(name).is_some()
            || sikemux_process::user_environment::var(name).is_some()
    };
    let mut lifetimes = Map::new();
    if !routed && settings.get("promptCacheTtl").is_none() && !set("CLAUDE_CODE_PROMPT_CACHE_TTL") {
        lifetimes.insert("promptCacheTtl".into(), json!("1h"));
    }
    if settings.get("subagentPromptCacheTtl").is_none()
        && !set("CLAUDE_CODE_SUBAGENT_PROMPT_CACHE_TTL")
        && !set("ENABLE_PROMPT_CACHING_1H")
    {
        lifetimes.insert("subagentPromptCacheTtl".into(), json!("5m"));
    }
    lifetimes
}

pub(crate) fn bash_output_limit(settings: &Value, env: &BTreeMap<String, String>) -> Option<u64> {
    let env_set = env.contains_key("BASH_MAX_OUTPUT_LENGTH")
        || settings["env"].get("BASH_MAX_OUTPUT_LENGTH").is_some()
        || sikemux_process::user_environment::var("BASH_MAX_OUTPUT_LENGTH").is_some();
    if settings.get("bashOutputMaxChars").is_none() && !env_set {
        Some(BASH_MAX_OUTPUT_CHARS)
    } else {
        None
    }
}

/// The auto-compact window the person chose for Claude Code themselves, in its
/// order: `CLAUDE_CODE_AUTO_COMPACT_WINDOW`, else `autoCompactWindow` for the
/// model, else for every model. Without one, Sikemux picks the window.
pub fn chosen_compact_window(
    account_root: Option<&Path>,
    env: &BTreeMap<String, String>,
    model: Option<&str>,
) -> Option<u64> {
    const VARIABLE: &str = "CLAUDE_CODE_AUTO_COMPACT_WINDOW";
    let settings = account_root
        .map(|root| root.join("settings.json"))
        .or_else(|| Some(sikemux_process::paths::home()?.join(".claude/settings.json")))
        .and_then(|path| read(&path))
        .unwrap_or(Value::Null);
    let for_model = model.and_then(|model| {
        settings
            .get("modelSettings")?
            .get(model)?
            .get("autoCompactWindow")
            .cloned()
    });
    [
        settings
            .get("env")
            .and_then(|env| env.get(VARIABLE))
            .cloned(),
        env.get(VARIABLE).map(|value| json!(value)),
        sikemux_process::user_environment::var(VARIABLE).map(|value| json!(value)),
        for_model,
        settings.get("autoCompactWindow").cloned(),
    ]
    .into_iter()
    .flatten()
    .find_map(|value| window_size(&value))
}

/// A size as Claude Code takes one: tokens, or such as `400k` or `1m`, of at least 100K.
/// `auto` and smaller sizes, which Claude ignores, are none.
fn window_size(value: &Value) -> Option<u64> {
    let tokens = match value {
        Value::Number(number) => number.as_u64()?,
        Value::String(text) => {
            let text = text.trim().to_ascii_lowercase();
            let (number, scale) = if let Some(number) = text.strip_suffix('k') {
                (number, 1_000.0)
            } else if let Some(number) = text.strip_suffix('m') {
                (number, 1_000_000.0)
            } else {
                (text.as_str(), 1.0)
            };
            (number.trim().parse::<f64>().ok()? * scale) as u64
        }
        _ => return None,
    };
    (tokens >= 100_000).then_some(tokens)
}

pub(crate) fn worker_disabled_plugins(account_root: Option<&Path>) -> Option<String> {
    let settings_path = account_root
        .map(|root| root.join("settings.json"))
        .or_else(|| Some(sikemux_process::paths::home()?.join(".claude/settings.json")))?;
    let enabled = read(&settings_path)?
        .get("enabledPlugins")?
        .as_object()?
        .clone();
    let disabled: Map<String, Value> = enabled
        .into_iter()
        .filter(|(name, on)| {
            on.as_bool() == Some(true)
                && !name
                    .split_once('@')
                    .map_or(name.as_str(), |(plugin, _)| plugin)
                    .contains("lsp")
        })
        .map(|(name, _)| (name, json!(false)))
        .collect();
    (!disabled.is_empty()).then(|| json!({ "enabledPlugins": disabled }).to_string())
}

pub(crate) fn worker_skill_overrides(commands: &[Value]) -> Map<String, Value> {
    let mut overrides = Map::new();
    for command in commands {
        let Some(name) = text(command, "name") else {
            continue;
        };
        let description = text(command, "description").unwrap_or_default().trim_end();
        // Turning off workflow-authoring causes Claude Code to inline ~17 KB into the Workflow tool schema.
        if name.starts_with("sikemux:")
            || description.ends_with("(project)")
            || name == "workflow-authoring"
        {
            continue;
        }
        overrides.insert(name.to_owned(), json!("off"));
    }
    overrides
}

/// The environment a Claude terminal starts with to cache its prompt as a chat does, reading the
/// settings Claude Code would: local, then project, then the account's. Its subagents keep the
/// CLI's own default.
pub fn terminal_cache_env(cwd: &Path, account_root: Option<&Path>) -> Option<(String, String)> {
    let files = [
        Some(cwd.join(".claude/settings.local.json")),
        Some(cwd.join(".claude/settings.json")),
        account_root.map(|root| root.join("settings.json")),
    ];
    let mut settings = Map::new();
    let mut env = Map::new();
    for found in files.into_iter().flatten().filter_map(|file| read(&file)) {
        if !settings.contains_key("promptCacheTtl") {
            if let Some(ttl) = found.get("promptCacheTtl") {
                settings.insert("promptCacheTtl".to_owned(), ttl.clone());
            }
        }
        if let Some(ttl) = found
            .get("env")
            .and_then(|env| env.get("CLAUDE_CODE_PROMPT_CACHE_TTL"))
        {
            env.insert("CLAUDE_CODE_PROMPT_CACHE_TTL".to_owned(), ttl.clone());
        }
    }
    settings.insert("env".to_owned(), Value::Object(env));
    let settings = Value::Object(settings);
    let ttl = cache_lifetimes(&settings, &BTreeMap::new(), false).remove("promptCacheTtl")?;
    Some((
        "CLAUDE_CODE_PROMPT_CACHE_TTL".to_owned(),
        ttl.as_str()?.to_owned(),
    ))
}

pub fn permission_mode(mode: PermissionMode) -> &'static str {
    match mode {
        PermissionMode::Bypass => "bypassPermissions",
        PermissionMode::Auto => "auto",
        PermissionMode::WorkspaceWrite => "acceptEdits",
    }
}

fn find<'a>(models: &'a [Value], value: &str) -> Option<&'a Value> {
    models
        .iter()
        .find(|model| text(model, "value") == Some(value))
}

/// The row the picker shows for a model the transcript names by its full id,
/// such as `claude-opus-5-5`: the default when it resolves to that model.
pub(crate) fn row_for_resolved(models: &[Value], resolved: &str) -> Option<String> {
    models
        .iter()
        .find(|model| {
            text(model, "value") == Some(DEFAULT) && text(model, "resolvedModel") == Some(resolved)
        })
        .or_else(|| {
            models
                .iter()
                .find(|model| text(model, "resolvedModel") == Some(resolved))
        })
        .or_else(|| find(models, resolved))
        .and_then(|model| text(model, "value"))
        .map(str::to_owned)
}

/// How big a resumed session's window is, which Claude's transcript does not
/// say. A model named for a 1M window has one, and so does a session already
/// past 200K; otherwise it is the one its model last ran with on the account.
pub fn saved_window(
    setup: &Value,
    launched_with: Option<&str>,
    used: u64,
    learned: Option<u64>,
) -> u64 {
    let current = pickers::current_choice(setup, "model");
    let label = current.as_deref().and_then(|value| {
        setup["configOptions"]
            .as_array()?
            .iter()
            .find(|option| option["id"] == "model")?["options"]
            .as_array()?
            .iter()
            .find(|option| option["value"] == value)?["name"]
            .as_str()
    });
    let names_long = [current.as_deref(), label, launched_with]
        .into_iter()
        .flatten()
        .any(claude_model::names_long_window);
    if names_long || used > DEFAULT_WINDOW {
        claude_model::LONG_WINDOW
    } else {
        learned.unwrap_or(DEFAULT_WINDOW)
    }
}

/// The row for a model named by its full id, such as `claude-sonnet-5-5`, or by a
/// name Claude Code runs but does not list, such as `opus[1m]`: for the latter the row
/// it extends where that model already runs at 1M on the account, as `window` says,
/// else a row like it named for its larger context. Answers with the row's value.
pub(crate) fn named_model(
    models: &mut Vec<Value>,
    named: &str,
    window: impl Fn(&str) -> Option<u64>,
) -> Option<String> {
    if find(models, named).is_some() {
        return Some(named.to_owned());
    }
    if let Some(row) = row_for_resolved(models, named) {
        return Some(row);
    }
    let base = claude_model::long_of(named)?;
    let mut row = find(models, base).cloned().or_else(|| {
        row_for_resolved(models, base).and_then(|value| find(models, &value).cloned())
    })?;
    let resolved = text(&row, "resolvedModel").unwrap_or(base);
    if window(resolved) == Some(claude_model::LONG_WINDOW) {
        return row_for_resolved(models, resolved)
            .or_else(|| text(&row, "value").map(str::to_owned));
    }
    let name = text(&row, "displayName").unwrap_or(base).to_owned();
    let resolved = text(&row, "resolvedModel").map(claude_model::long);
    if let Some(fields) = row.as_object_mut() {
        fields.insert("value".to_owned(), json!(named));
        fields.insert(
            "displayName".to_owned(),
            json!(format!("{name} (1M context)")),
        );
        if let Some(resolved) = resolved {
            fields.insert("resolvedModel".to_owned(), json!(resolved));
        }
    }
    models.push(row);
    Some(named.to_owned())
}

/// Lists a model Claude Code itself does not, such as one another provider serves.
pub(crate) fn provider_model(models: &mut Vec<Value>, value: &str) {
    if find(models, value).is_none() {
        models.push(json!({ "value": value, "displayName": value }));
    }
}

pub(crate) fn offers_model(models: &[Value], value: &str) -> bool {
    find(models, value).is_some()
}

/// The effort levels `model` takes, without the default.
pub(crate) fn effort_levels(models: &[Value], model: &str) -> Vec<String> {
    let Some(row) = find(models, model) else {
        return Vec::new();
    };
    if row.get("supportsEffort").and_then(Value::as_bool) != Some(true) {
        return Vec::new();
    }
    row.get("supportedEffortLevels")
        .and_then(Value::as_array)
        .map(|levels| {
            levels
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

pub(crate) fn supports_fast(models: &[Value], model: &str) -> bool {
    find(models, model).is_some_and(|row| row["supportsFastMode"] == true)
}

/// The models to pick from, one row each: Claude Code's default row goes by the name of the
/// model it stands for and is marked as the default, in place of that model's own row, which
/// shows instead only while it is the one picked.
fn model_option(models: &[Value], current: &str) -> Value {
    let resolved = find(models, DEFAULT).and_then(|row| text(row, "resolvedModel"));
    let twin = |row: &Value| {
        resolved.is_some()
            && text(row, "value") != Some(DEFAULT)
            && text(row, "resolvedModel") == resolved
    };
    let twin_picked = models
        .iter()
        .any(|row| twin(row) && text(row, "value") == Some(current));
    let choices = models
        .iter()
        .filter_map(|model| {
            let value = text(model, "value")?;
            let is_twin = twin(model);
            if value == DEFAULT {
                if twin_picked {
                    return None;
                }
                let named = models.iter().find(|other| twin(other)).unwrap_or(model);
                let name = text(named, "displayName").unwrap_or(value);
                let choice = pickers::choice(value, name, text(named, "description"));
                return Some(pickers::as_default(with_efforts(models, value, choice)));
            }
            if is_twin && !twin_picked {
                return None;
            }
            let name = text(model, "displayName").unwrap_or(value);
            let choice = pickers::choice(value, name, text(model, "description"));
            let choice = with_efforts(models, value, choice);
            Some(match is_twin {
                true => pickers::as_default(choice),
                false => choice,
            })
        })
        .collect();
    let select = pickers::model_select(Some("AI model to use"), current, choices);
    pickers::with_effort_row(select, "effort", "Effort", EFFORT_ABOUT)
}

/// `choice` with the efforts `model` takes, as `effort_option` would offer them.
fn with_efforts(models: &[Value], model: &str, choice: Value) -> Value {
    let levels = effort_levels(models, model);
    if levels.is_empty() {
        return pickers::with_efforts(choice, &[], None);
    }
    let own = own_effort(models, model).filter(|own| levels.iter().any(|level| level == own));
    let mut offered: Vec<&str> = levels.iter().map(String::as_str).collect();
    if own.is_none() {
        offered.insert(0, DEFAULT);
    }
    pickers::with_efforts(choice, &offered, Some(own.unwrap_or(DEFAULT)))
}

const EFFORT_ABOUT: &str = "Available effort levels for this model";

/// The effort `model` runs at when none is set, when it is one this knows.
fn own_effort(models: &[Value], model: &str) -> Option<&'static str> {
    let named = find(models, model)
        .and_then(|row| text(row, "resolvedModel"))
        .unwrap_or(model);
    let named = claude_model::api_name(named);
    let named = match named.rsplit_once('-') {
        Some((name, date)) if date.len() == 8 && date.bytes().all(|b| b.is_ascii_digit()) => name,
        _ => named,
    };
    OWN_EFFORTS
        .iter()
        .find(|(known, _)| *known == named)
        .map(|(_, effort)| *effort)
}

/// The levels to pick from, the model's own marked as the default; a model whose own level is
/// not known offers Auto, which leaves it to Claude Code.
fn effort_option(levels: &[String], current: &str, own: Option<&str>) -> Value {
    let own = own.filter(|own| levels.iter().any(|level| level == own));
    let mut choices: Vec<Value> = levels
        .iter()
        .map(|level| {
            let choice = pickers::choice(level, &pickers::level_name(level), None);
            match Some(level.as_str()) == own {
                true => pickers::as_default(choice),
                false => choice,
            }
        })
        .collect();
    if own.is_none() {
        choices.insert(
            0,
            pickers::as_default(pickers::choice(DEFAULT, "Auto", None)),
        );
    }
    let current = if levels.iter().any(|level| level == current) {
        current
    } else {
        own.unwrap_or(DEFAULT)
    };
    pickers::effort_select("effort", "Effort", EFFORT_ABOUT, current, choices)
}

/// The chat's options for `model` at `effort`, in fast mode or not. A model that takes no
/// effort setting has no effort option, and one Claude Code cannot run fast has no speed.
pub fn options(models: &[Value], model: &str, effort: &str, fast: bool) -> Value {
    let mut options = vec![model_option(models, model)];
    let levels = effort_levels(models, model);
    if !levels.is_empty() {
        options.push(effort_option(&levels, effort, own_effort(models, model)));
    }
    if supports_fast(models, model) {
        let current = if fast { FAST } else { pickers::STANDARD };
        let tier = pickers::choice(FAST, "Fast", Some("Faster output, at a higher price"));
        options.push(pickers::speed_select(current, vec![tier]));
    }
    Value::Array(options)
}

fn read(file: &Path) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(file).ok()?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn models_named(current: &str, options: &[(&str, &str)]) -> Value {
        let options: Vec<Value> = options
            .iter()
            .map(|(value, name)| json!({ "value": value, "name": name }))
            .collect();
        json!({ "configOptions": [{ "id": "model", "type": "select", "currentValue": current, "options": options }] })
    }

    #[test]
    fn a_saved_session_past_the_standard_window_or_named_for_the_long_one_has_it() {
        let long = claude_model::LONG_WINDOW;
        assert_eq!(
            saved_window(&models_named("opus[1m]", &[]), None, 0, None),
            long
        );
        assert_eq!(
            saved_window(
                &models_named("default", &[("default", "Opus (1M context)")]),
                None,
                0,
                None
            ),
            long
        );
        assert_eq!(saved_window(&json!({}), Some("sonnet[1m]"), 0, None), long);
        assert_eq!(
            saved_window(&json!({}), Some("claude-opus-5-5"), 515_222, None),
            long
        );
        assert_eq!(
            saved_window(&json!({}), Some("claude-opus-5-5"), 150_000, None),
            DEFAULT_WINDOW
        );
        assert_eq!(
            saved_window(&models_named("claude-1mini", &[]), None, 0, None),
            DEFAULT_WINDOW
        );
    }

    fn models() -> Vec<Value> {
        vec![
            json!({ "value": "default", "resolvedModel": "claude-opus-5-5", "displayName": "Default (recommended)",
                    "description": "Opus 5.5 · Best for everyday, complex tasks", "supportsEffort": true,
                    "supportedEffortLevels": ["low", "medium", "high", "xhigh", "max"] }),
            json!({ "value": "opus", "resolvedModel": "claude-opus-5-5", "displayName": "Opus 5.5",
                    "description": "For complex work and everyday tasks", "supportsEffort": true,
                    "supportedEffortLevels": ["low", "medium", "high", "xhigh", "max"] }),
            json!({ "value": "haiku", "resolvedModel": "claude-haiku-4-5-20251001", "displayName": "Haiku 4.5",
                    "description": "Fastest for quick answers" }),
        ]
    }

    #[test]
    fn the_default_model_goes_by_the_model_it_resolves_to_in_that_models_place() {
        let options = options(&models(), "default", "high", false);
        let rows = options[0]["options"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["value"], "default");
        assert_eq!(rows[0]["name"], "Opus 5.5");
        assert_eq!(rows[0]["isDefault"], true);
        assert_eq!(options[1]["category"], "thought_level");
        assert_eq!(options[1]["currentValue"], "high");
        assert_eq!(options[1]["options"][1]["isDefault"], true);
        assert_eq!(options[1]["options"][3]["name"], "Extra high");
    }

    #[test]
    fn a_settings_model_with_a_larger_context_gets_its_own_row() {
        let mut models = models();
        assert_eq!(
            named_model(&mut models, "opus[1m]", |_| None).as_deref(),
            Some("opus[1m]")
        );
        let options = options(&models, "opus[1m]", "high", false);
        let row = &options[0]["options"][2];
        assert_eq!(row["value"], "opus[1m]");
        assert_eq!(row["name"], "Opus 5.5 (1M context)");
        assert_eq!(options[1]["currentValue"], "high");
        assert_eq!(
            named_model(&mut models, "haiku", |_| None).as_deref(),
            Some("haiku")
        );
        assert_eq!(
            named_model(&mut models, "claude-opus-5-5", |_| None).as_deref(),
            Some("default")
        );
        assert_eq!(named_model(&mut models, "gpt-9", |_| None), None);
    }

    #[test]
    fn a_model_without_effort_has_no_effort_option() {
        let options = options(&models(), "haiku", "high", false);
        assert_eq!(options.as_array().map(Vec::len), Some(1));
    }

    #[test]
    fn an_effort_the_model_does_not_take_falls_back_to_the_models_own() {
        assert_eq!(
            options(&models(), "opus", "ultra", false)[1]["currentValue"],
            "medium"
        );
    }

    #[test]
    fn a_resolved_model_reads_as_the_default_row_first() {
        assert_eq!(
            row_for_resolved(&models(), "claude-opus-5-5").as_deref(),
            Some("default")
        );
        assert_eq!(
            row_for_resolved(&models(), "claude-haiku-4-5-20251001").as_deref(),
            Some("haiku")
        );
        assert_eq!(row_for_resolved(&models(), "gpt"), None);
    }

    #[test]
    fn fable_5_2_uses_medium_as_its_own_default_effort() {
        let models = vec![json!({
            "value": "fable",
            "resolvedModel": "claude-fable-5-2",
            "displayName": "Fable 5.2",
            "supportsEffort": true,
            "supportedEffortLevels": ["low", "medium", "high", "max"]
        })];
        let options = options(&models, "fable", "default", false);
        assert_eq!(options[1]["currentValue"], "medium");
        assert_eq!(options[1]["options"][1]["value"], "medium");
        assert_eq!(options[1]["options"][1]["isDefault"], true);
    }

    #[test]
    fn the_window_the_person_set_for_claude_is_the_one_it_runs_with() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("settings.json"),
            r#"{"env":{"CLAUDE_CODE_AUTO_COMPACT_WINDOW":"433k"},"autoCompactWindow":"auto"}"#,
        )
        .unwrap();
        let launch_env = BTreeMap::from([(
            "CLAUDE_CODE_AUTO_COMPACT_WINDOW".to_owned(),
            "300000".to_owned(),
        )]);
        assert_eq!(
            chosen_compact_window(Some(dir.path()), &launch_env, Some("claude-opus-5-5")),
            Some(433_000)
        );
    }
}
