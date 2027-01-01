//! The agents' built-in tools and the guide they read, as this build declares
//! them. The core serves them to agents' tool servers, so a tool server that
//! outlived an update still offers what the running Sikemux handles.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use serde_json::{json, Value};
use sikemux_base::cli::protocol::{
    ADVISOR_OFFER, GIT_OFFER, ORG_PROJECT_CHIEF_OFFER, ORG_SPACE_CHIEF_OFFER, RESOURCES_OFFER,
    SETUP_OFFER, SPACE_CHIEF_OFFER,
};

pub static TOOLS: &str = include_str!("../../../../tools/tools.json");
pub static GUIDE: &str = include_str!("../../../../tools/SIKEMUX_GUIDE.md");
pub const GATEWAY_CALL: &str = "call";
/// Top hot tools whose compact parameter signatures are inlined in gateway instructions so
/// models avoid extra `guide` round-trips and schema-mismatch retries.
pub const HOT_GATEWAY_TOOLS: &[&str] = &[
    "git_commit",
    "ask",
    "decide",
    "ui_open",
    "workspace_inspect",
];
pub const HOT_FAMILY_ACTIONS: &[(&str, &str, &[&str])] = &[
    (
        "browser",
        "navigate",
        &["url", "tabId", "newTab", "profile"],
    ),
    ("browser", "state", &["tabId", "selector", "fullText"]),
    ("browser", "drive", &["tabId", "timeoutMs"]),
    ("browser", "screenshot", &["tabId", "fullPage", "path"]),
    ("agent", "list", &["models", "full", "allProjects"]),
    ("agent", "send", &[]),
    (
        "agent",
        "spawn",
        &["role", "cli", "model", "effort", "checkout"],
    ),
    ("agent", "read", &["cursor", "question"]),
    ("page", "preview", &["width", "picture", "fullPage"]),
    ("page", "show", &["path", "title", "id"]),
    (
        "process",
        "start",
        &["command", "processId", "cwd", "readyWhen", "wake"],
    ),
    ("process", "read", &["executionId", "processId", "tail"]),
    ("process", "stop", &["executionId", "processId"]),
    (
        "trigger",
        "add",
        &["in", "at", "every", "ci", "process", "agent"],
    ),
    ("trigger", "remove", &[]),
    ("task", "add", &["details", "claim"]),
    ("task", "claim", &[]),
    ("task", "update", &["task", "status", "result"]),
];

static PARSED: LazyLock<Result<Value, String>> =
    LazyLock::new(|| sikemux_base::json::from_str(TOOLS).map_err(|error| error.to_string()));

static SERVED: LazyLock<Result<Value, String>> = LazyLock::new(|| {
    PARSED
        .clone()
        .map(|manifest| json!({ "manifest": manifest, "guide": GUIDE }))
});

static TOOL_METHODS: LazyLock<HashMap<String, String>> = LazyLock::new(|| {
    let mut map = HashMap::new();
    if let Ok(manifest) = PARSED.as_ref() {
        if let Some(tools) = manifest.get("tools").and_then(Value::as_array) {
            for tool in tools {
                if let (Some(name), Some(method)) = (
                    tool.get("name").and_then(Value::as_str),
                    tool.get("method").and_then(Value::as_str),
                ) {
                    map.insert(name.to_owned(), method.to_owned());
                }
            }
        }
    }
    map
});

static TOOL_NAMES: LazyLock<Vec<String>> = LazyLock::new(|| {
    let mut names = Vec::new();
    if let Ok(manifest) = PARSED.as_ref() {
        if let Some(tools) = manifest.get("tools").and_then(Value::as_array) {
            for tool in tools {
                if let Some(name) = tool.get("name").and_then(Value::as_str) {
                    names.push(name.to_owned());
                }
            }
        }
    }
    names
});

static BUILT_IN_METHODS: LazyLock<HashSet<String>> =
    LazyLock::new(|| TOOL_METHODS.values().cloned().collect());

pub fn served() -> Result<Value, String> {
    SERVED.clone()
}

pub fn tool_method(name: &str) -> Option<&'static str> {
    TOOL_METHODS.get(name).map(String::as_str)
}

pub fn is_built_in_method(method: &str) -> bool {
    BUILT_IN_METHODS.contains(method)
}

pub fn built_in_tool_names() -> &'static [String] {
    &TOOL_NAMES
}

pub fn instructions_for(guide: &str, simulator: bool) -> String {
    instructions_for_workspace(guide, simulator, true)
}

pub fn instructions_for_workspace(guide: &str, simulator: bool, git: bool) -> String {
    let processes_line = if git {
        "- Processes & waits: `process` (`start`) for servers/builds/watchers (workspace-only); `trigger` (`add`) + end turn for waits >1 min (never sleep/poll)."
    } else {
        "- Background work & waits: `trigger` (`add`) + end turn for waits >1 min (never sleep/poll); `process` (`start`) for local scripts or background tasks."
    };
    let agents_line = if git {
        "- Agents & Git: reach agents via `agent` (`@` prefix, never CLI SendMessage). Commit only via `git_commit` (never raw `git commit`/hand staging; on refusal, follow its error or report)."
    } else {
        "- Agents: reach agents via `agent` (`@` prefix, never CLI SendMessage)."
    };
    let mut instructions = format!(
        "Sikemux runs the workspace and desk browser. Use `{guide}` for topics/schemas and `{GATEWAY_CALL}` for unlisted tools; habits live in `sikemux-workflows`.\n\
         {processes_line}\n\
         - Browser & auth: `browser` (`navigate`/`drive`, WebKit signed in; never headless Chromium/curl). Check desk profiles + `vault` (`list`/`fill`, passwords/TOTP) first; open non-connector CLI auth URLs via `browser` (`navigate`; `desktop_drive` only for external-only sessions).\n\
         - Visuals: `page` (`show` `.md`, `preview`->`show` `.html`) Artifacts + 2-3 line summary (`[title](sikemux://artifact/<id>)`) for plans/specs/reports/mockups; inline `![caption](/abs/path.png)` (never raw paths or `page` `show`), `mermaid`/`dbml`, tables, `$math$`, `<details>`.\n\
         - Connectors & skills: connector & AWS SSO auth use `call` `sign_in` (`connectors`, `why`; never `aws sso login`, `browser`, `ask`, or prose). Manage skills via `skills`.\n\
         {agents_line}\n\
         - Human & secret gates (never prose): missing secrets -> `vault` (`request` after `list`); CAPTCHA (never bypass), passkey/Touch ID, non-Vault 2FA, payment, unexpected OAuth scope, or choice -> `ask` (lead else person; end turn). Pass `tabId` on `ask` for live takeover after pre-filling known fields/checkboxes; for disruptive local actions, offer a choice to run it yourself."
    );
    if simulator {
        instructions.push_str(
            "\n- Mobile simulator: `sim` (`attach`) attaches iOS/Android live on your desk (never Simulator.app/`simctl`/`adb install`); read `state`, act `tap`/`type`/`swipe`, install `install`/`launch` (never `expo`/`react-native`/`flutter run`).",
        );
    }
    instructions
}

pub fn instructions(simulator: bool) -> String {
    instructions_for_workspace(guide_name(), simulator, true)
}

pub fn instructions_for_project(simulator: bool, git: bool) -> String {
    instructions_for_workspace(guide_name(), simulator, git)
}

pub fn gateway_instructions_with_list(guide: &str, simulator: bool, tool_list: &str) -> String {
    gateway_instructions_for_workspace(guide, simulator, true, tool_list)
}

pub fn gateway_instructions_for_workspace(
    guide: &str,
    simulator: bool,
    git: bool,
    tool_list: &str,
) -> String {
    let mut text = instructions_for_workspace(guide, simulator, git);
    text.push_str(&format!(
        "\n\nSikemux exposes all tools below through two MCP tools: `{guide}` and `{GATEWAY_CALL}`.\n\
         - Call `{GATEWAY_CALL}` with `name` (exact tool name below) and `arguments` (object). For a family tool with actions in parentheses, pass `action` inside `arguments`. Inline `{{a*, b?}}` lists required (`*`) and optional (`?`) arguments.\n\
         - Call `{guide}` with `tool: \"<name>\"` to inspect any tool's exact parameters before calling it, or `topic: \"<topic>\"` for workflow guides."
    ));
    if !tool_list.is_empty() {
        text.push_str("\n\nAvailable Sikemux tools:\n");
        text.push_str(tool_list);
    }
    text
}

pub fn gateway_instructions(simulator: bool, resources: bool, plugins: &[Value]) -> String {
    gateway_instructions_for_project(simulator, resources, true, plugins)
}

pub fn gateway_instructions_for_project(
    simulator: bool,
    resources: bool,
    git: bool,
    plugins: &[Value],
) -> String {
    let guide = guide_name();
    let list = PARSED
        .as_ref()
        .map(|manifest| gateway_tool_list_for(manifest, simulator, resources, false, git, plugins))
        .unwrap_or_default();
    gateway_instructions_for_workspace(guide, simulator, git, &list)
}

fn guide_name() -> &'static str {
    static GUIDE_NAME: LazyLock<String> = LazyLock::new(|| {
        PARSED
            .as_ref()
            .ok()
            .and_then(|manifest| {
                manifest
                    .get("guide")
                    .and_then(|guide| guide.get("name"))
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| "guide".to_owned())
    });
    &GUIDE_NAME
}

fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or_default().trim()
}

pub fn is_tool_offered(
    offered: Option<&str>,
    simulator: bool,
    resources: bool,
    setup: bool,
) -> bool {
    is_tool_offered_for(offered, simulator, resources, setup, true)
}

pub fn is_tool_offered_for(
    offered: Option<&str>,
    simulator: bool,
    resources: bool,
    setup: bool,
    git: bool,
) -> bool {
    is_tool_offered_with_advisor(offered, simulator, resources, setup, git, false)
}

pub fn is_tool_offered_with_advisor(
    offered: Option<&str>,
    simulator: bool,
    resources: bool,
    setup: bool,
    git: bool,
    advisor: bool,
) -> bool {
    is_tool_offered_all(offered, simulator, resources, setup, git, advisor, false)
}

pub fn is_tool_offered_all(
    offered: Option<&str>,
    simulator: bool,
    resources: bool,
    setup: bool,
    git: bool,
    advisor: bool,
    space_chief: bool,
) -> bool {
    is_tool_offered_with_org(
        offered,
        simulator,
        resources,
        setup,
        git,
        advisor,
        space_chief,
        false,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn is_tool_offered_with_org(
    offered: Option<&str>,
    simulator: bool,
    resources: bool,
    _setup: bool,
    git: bool,
    advisor: bool,
    space_chief: bool,
    org_space_chief: bool,
    org_project_chief: bool,
) -> bool {
    match offered {
        None => true,
        Some("simulator") => simulator,
        Some(flag) if flag == RESOURCES_OFFER => resources,
        Some(flag) if flag == SETUP_OFFER => true,
        Some(flag) if flag == GIT_OFFER => git,
        Some(flag) if flag == ADVISOR_OFFER => advisor,
        Some(flag) if flag == SPACE_CHIEF_OFFER => space_chief,
        Some(flag) if flag == ORG_SPACE_CHIEF_OFFER => org_space_chief,
        Some(flag) if flag == ORG_PROJECT_CHIEF_OFFER => org_project_chief,
        Some(_) => false,
    }
}

/// Properties stripped from multi-purpose tools when a workspace has no Git repository attached.
pub fn git_only_properties(tool_name: &str) -> &'static [&'static str] {
    match tool_name {
        "agent_spawn" => &["checkout", "branch", "repo", "uncommitted"],
        "trigger_add" => &["ci"],
        "task_update" => &["commit"],
        _ => &[],
    }
}

pub fn compact_tool_signature(
    name: &str,
    properties: &serde_json::Map<String, Value>,
    required: &[&str],
) -> Option<String> {
    if !HOT_GATEWAY_TOOLS.contains(&name) || properties.is_empty() {
        return None;
    }
    let format_param = |key: &str, schema: &Value, is_required: bool| -> String {
        let mark = if is_required { "*" } else { "?" };
        let choices: Vec<&str> = schema
            .get("enum")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        if !choices.is_empty() && choices.len() <= 4 {
            format!("{key}{mark}({})", choices.join("|"))
        } else {
            format!("{key}{mark}")
        }
    };
    let mut params = Vec::with_capacity(properties.len());
    for (key, schema) in properties {
        if required.contains(&key.as_str()) {
            params.push(format_param(key, schema, true));
        }
    }
    for (key, schema) in properties {
        if !required.contains(&key.as_str()) {
            params.push(format_param(key, schema, false));
        }
    }
    Some(format!("{{{}}}", params.join(", ")))
}

pub fn compact_family_action_signature(
    family: &str,
    action: &str,
    properties: &serde_json::Map<String, Value>,
    required: &[&str],
) -> Option<String> {
    let (_, _, key_optionals) = HOT_FAMILY_ACTIONS
        .iter()
        .find(|(f, a, _)| *f == family && *a == action)?;
    if properties.is_empty() {
        return None;
    }
    let mut params = Vec::new();
    for key in properties.keys() {
        if required.contains(&key.as_str()) {
            params.push(format!("{key}*"));
        }
    }
    for key in *key_optionals {
        if properties.contains_key(*key) && !required.contains(key) {
            params.push(format!("{key}?"));
        }
    }
    if params.len() < properties.len() {
        params.push("...".to_owned());
    }
    Some(format!("{{{}}}", params.join(", ")))
}

pub fn format_tool_line(name: &str, actions: &[&str], description: &str) -> String {
    format_tool_line_with_signature(name, actions, None, description)
}

pub fn format_tool_line_with_signature(
    name: &str,
    actions: &[&str],
    signature: Option<&str>,
    description: &str,
) -> String {
    let summary = first_line(description);
    if !actions.is_empty() {
        format!("- {name} ({}): {summary}", actions.join(", "))
    } else if let Some(signature) = signature {
        format!("- {name} {signature}: {summary}")
    } else {
        format!("- {name}: {summary}")
    }
}

fn family_action<'a>(family: &str, tool: &'a str) -> Option<&'a str> {
    tool.strip_prefix(family)?.strip_prefix('_')
}

pub fn gateway_tool_list(
    manifest: &Value,
    simulator: bool,
    resources: bool,
    setup: bool,
    plugins: &[Value],
) -> String {
    gateway_tool_list_for(manifest, simulator, resources, setup, true, plugins)
}

pub fn gateway_tool_list_for(
    manifest: &Value,
    simulator: bool,
    resources: bool,
    setup: bool,
    git: bool,
    plugins: &[Value],
) -> String {
    let guide = manifest
        .get("guide")
        .and_then(|guide| guide.get("name"))
        .and_then(Value::as_str)
        .unwrap_or("guide");
    let built_in_families: Vec<(&str, &str)> = manifest
        .get("families")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|family| {
            Some((
                family.get("name")?.as_str()?,
                family.get("description")?.as_str()?,
            ))
        })
        .collect();
    let kept_built_in: Vec<&Value> = manifest
        .get("tools")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|tool| {
            is_tool_offered_for(
                tool.get("offered").and_then(Value::as_str),
                simulator,
                resources,
                true,
                git,
            )
        })
        .collect();
    let mut reserved: HashSet<&str> = HashSet::new();
    reserved.insert(guide);
    for tool in &kept_built_in {
        if let Some(name) = tool.get("name").and_then(Value::as_str) {
            reserved.insert(name);
        }
    }
    for (family, _) in &built_in_families {
        reserved.insert(family);
    }
    let offered_built_in: Vec<&Value> = kept_built_in
        .into_iter()
        .filter(|tool| {
            is_tool_offered_for(
                tool.get("offered").and_then(Value::as_str),
                simulator,
                resources,
                setup,
                git,
            )
        })
        .collect();
    let mut lines: Vec<String> = Vec::new();
    let mut emitted_families: HashSet<&str> = HashSet::new();
    for tool in &offered_built_in {
        let Some(name) = tool.get("name").and_then(Value::as_str) else {
            continue;
        };
        if let Some((family, description)) = built_in_families
            .iter()
            .find(|(family, _)| family_action(family, name).is_some())
        {
            if emitted_families.insert(*family) {
                let action_labels: Vec<String> =
                    offered_built_in
                        .iter()
                        .filter_map(|other| {
                            let other_name = other.get("name")?.as_str()?;
                            let action = family_action(family, other_name)?;
                            let required: Vec<&str> = other
                                .get("required")
                                .and_then(Value::as_array)
                                .into_iter()
                                .flatten()
                                .filter_map(Value::as_str)
                                .collect();
                            let sig = other.get("properties").and_then(Value::as_object).and_then(
                                |props| {
                                    let drop_keys = if git {
                                        &[][..]
                                    } else {
                                        git_only_properties(other_name)
                                    };
                                    if drop_keys.is_empty() {
                                        compact_family_action_signature(
                                            family, action, props, &required,
                                        )
                                    } else {
                                        let filtered: serde_json::Map<String, Value> = props
                                            .iter()
                                            .filter(|(k, _)| !drop_keys.contains(&k.as_str()))
                                            .map(|(k, v)| (k.clone(), v.clone()))
                                            .collect();
                                        let filtered_req: Vec<&str> = required
                                            .iter()
                                            .copied()
                                            .filter(|k| !drop_keys.contains(k))
                                            .collect();
                                        compact_family_action_signature(
                                            family,
                                            action,
                                            &filtered,
                                            &filtered_req,
                                        )
                                    }
                                },
                            );
                            Some(match sig {
                                Some(sig) => format!("{action}{sig}"),
                                None => action.to_owned(),
                            })
                        })
                        .collect();
                let actions: Vec<&str> = action_labels.iter().map(String::as_str).collect();
                let description = if !git && *family == "trigger" {
                    description.replace("CI, ", "")
                } else {
                    (*description).to_owned()
                };
                lines.push(format_tool_line(family, &actions, &description));
            }
        } else {
            let description = tool
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let actions: Vec<&str> = tool
                .pointer("/properties/action/enum")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            let required: Vec<&str> = tool
                .get("required")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            let signature = tool
                .get("properties")
                .and_then(Value::as_object)
                .and_then(|props| compact_tool_signature(name, props, &required));
            lines.push(format_tool_line_with_signature(
                name,
                &actions,
                signature.as_deref(),
                description,
            ));
        }
    }
    let offered_plugins: Vec<&Value> = plugins
        .iter()
        .filter(|tool| {
            tool.get("name")
                .and_then(Value::as_str)
                .is_some_and(|name| {
                    !reserved.contains(name)
                        && !built_in_families
                            .iter()
                            .any(|(family, _)| family_action(family, name).is_some())
                })
        })
        .collect();
    let mut plugin_families: Vec<(&str, &str)> = Vec::new();
    for tool in &offered_plugins {
        if let Some(family) = tool.get("family") {
            if let (Some(name), Some(description)) = (
                family.get("name").and_then(Value::as_str),
                family.get("description").and_then(Value::as_str),
            ) {
                if !reserved.contains(name)
                    && !plugin_families
                        .iter()
                        .any(|(existing, _)| *existing == name)
                {
                    plugin_families.push((name, description));
                }
            }
        }
    }
    for tool in &offered_plugins {
        let Some(name) = tool.get("name").and_then(Value::as_str) else {
            continue;
        };
        if let Some((family, description)) = plugin_families
            .iter()
            .find(|(family, _)| family_action(family, name).is_some())
        {
            if emitted_families.insert(*family) {
                let actions: Vec<&str> = offered_plugins
                    .iter()
                    .filter_map(|other| family_action(family, other.get("name")?.as_str()?))
                    .collect();
                let description = if !git && *family == "trigger" {
                    description.replace("CI, ", "")
                } else {
                    (*description).to_owned()
                };
                lines.push(format_tool_line(family, &actions, &description));
            }
        } else {
            let description = tool
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let actions: Vec<&str> = tool
                .pointer("/properties/action/enum")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            let required: Vec<&str> = tool
                .get("required")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            let signature = tool
                .get("properties")
                .and_then(Value::as_object)
                .and_then(|props| compact_tool_signature(name, props, &required));
            lines.push(format_tool_line_with_signature(
                name,
                &actions,
                signature.as_deref(),
                description,
            ));
        }
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instructions_enforce_auth_ladder_and_human_only_gates() {
        let text = instructions_for("guide", false);
        assert!(text.contains("`vault` (`list`/`fill`"), "{text}");
        assert!(text.contains("TOTP"), "{text}");
        assert!(
            text.contains("CLI auth URLs via `browser` (`navigate`"),
            "{text}"
        );
        assert!(text.contains("AWS SSO auth use `call` `sign_in`"), "{text}");
        assert!(text.contains("never `aws sso login`"), "{text}");
        assert!(text.contains("desktop_drive"), "{text}");
        assert!(!text.contains("login/CAPTCHA"), "{text}");
        assert!(text.contains("CAPTCHA (never bypass)"), "{text}");
        assert!(text.contains("passkey/Touch ID"), "{text}");
        assert!(text.contains("non-Vault 2FA"), "{text}");
        assert!(text.contains("payment"), "{text}");
        assert!(text.contains("unexpected OAuth scope"), "{text}");
        assert!(text.contains("Pass `tabId` on `ask`"), "{text}");
        assert!(
            text.contains("pre-filling known fields/checkboxes"),
            "{text}"
        );
        assert!(!text.contains("<=80 words"), "{text}");
        assert!(text.contains("offer a choice to run it yourself"), "{text}");
        assert!(text.contains("![caption](/abs/path.png)"), "{text}");
        assert!(text.contains("never raw paths or `page` `show`"), "{text}");
        assert!(text.contains("$math$"), "{text}");
        assert!(text.contains("tables"), "{text}");
        for flat in [
            "process_start",
            "trigger_add",
            "browser_navigate",
            "browser_drive",
            "vault_list",
            "vault_fill",
            "vault_request",
            "page_show",
            "page_preview",
            "agent_*",
        ] {
            assert!(
                !text.contains(flat),
                "instructions must use canonical family syntax instead of flat name {flat}: {text}"
            );
        }
        assert!(!text.contains('—'), "no em dashes in instructions: {text}");
        assert!(
            text.split_whitespace().count() <= 240,
            "static instructions grew past lean budget: {} words",
            text.split_whitespace().count()
        );

        let with_sim = instructions_for("guide", true);
        assert!(!with_sim.contains('—'), "{with_sim}");
        assert!(with_sim.contains("simctl"), "{with_sim}");
        assert!(with_sim.contains("adb install"), "{with_sim}");
    }
}
