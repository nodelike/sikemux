//! The tool surface: tools/tools.json and the guide, as the running core
//! serves them, or as this binary was built when the core cannot be asked.

use std::collections::HashSet;
use std::sync::OnceLock;

use serde::Deserialize;
use serde_json::{json, Map, Value};
use sikemux_core::cli::manifest::{
    compact_family_action_signature, compact_tool_signature, format_tool_line_with_signature,
    gateway_instructions_for_workspace, git_only_properties, is_tool_offered, GATEWAY_CALL, GUIDE,
    TOOLS,
};
use sikemux_core::cli::protocol::{
    ADVISOR_OFFER, GIT_OFFER, ORG_PROJECT_CHIEF_OFFER, ORG_SPACE_CHIEF_OFFER, RESOURCES_OFFER,
    SPACE_CHIEF_OFFER,
};

use super::family::{self, Chosen, Family};

/// A tool from tools/tools.json, or one a plugin offers, which the app
/// describes in the same shape.
#[derive(Deserialize)]
pub struct Tool {
    pub name: String,
    pub method: String,
    description: String,
    properties: Map<String, Value>,
    required: Vec<String>,
    /// Set on tools listed only where they can work, such as `simulator` for
    /// the device tools on a Mac with Xcode or a computer with the Android SDK.
    #[serde(default)]
    pub offered: Option<String>,
    /// How the agent is shown the app's answer when it is not plain JSON:
    /// `screenshot` or `image`.
    #[serde(default)]
    pub answer: Option<String>,
    /// How the app shows a call of it, which says whether it changes anything.
    #[serde(default)]
    row: Row,
    /// The tool a plugin offers its tools as, which the core says beside each.
    #[serde(default)]
    family: Option<Family>,
    /// Set on the few tools nearly every chat calls, so Claude Code lists them up front
    /// instead of spending a round trip to look each one up.
    #[serde(default, rename = "alwaysLoad")]
    always_load: bool,
    /// Set on lower-frequency tools or folded family actions omitted from the upfront
    /// Hybrid Gateway `tools/list`; still callable directly or via `call` and inspectable via `guide`.
    #[serde(default, rename = "gatewayOnly")]
    pub gateway_only: bool,
}

#[derive(Default, Deserialize)]
struct Row {
    kind: Option<String>,
    verb: Option<String>,
}

#[derive(Deserialize)]
struct Guide {
    name: String,
    description: String,
}

pub struct Manifest {
    guide: Guide,
    guide_text: String,
    tools: Vec<Tool>,
    families: Vec<Family>,
    git: bool,
}

impl Manifest {
    /// The copy this binary was built with, which must read in full.
    pub fn load() -> Self {
        #[derive(Deserialize)]
        struct Built {
            guide: Guide,
            tools: Vec<Tool>,
            #[serde(default)]
            families: Vec<Family>,
        }
        #[expect(
            clippy::expect_used,
            reason = "tools.json is built into the binary and checked before every release"
        )]
        let built: Built =
            sikemux_base::json::from_str(TOOLS).expect("tools/tools.json is a valid tool manifest");
        Self {
            guide: built.guide,
            guide_text: GUIDE.to_owned(),
            tools: built.tools,
            families: built.families,
            git: true,
        }
    }

    /// Whether a call of `method` only reads, searches or waits, so sending it a second time
    /// does no more than the first.
    pub fn repeatable(method: &str) -> bool {
        static METHODS: OnceLock<HashSet<String>> = OnceLock::new();
        METHODS
            .get_or_init(|| {
                (Self::load().tools.into_iter())
                    .filter(|tool| {
                        let Row { kind, verb } = &tool.row;
                        match (kind.as_deref(), verb.as_deref()) {
                            (_, Some("scroll" | "show")) => false,
                            (_, Some("wait")) | (Some("read" | "search"), _) => true,
                            _ => false,
                        }
                    })
                    .map(|tool| tool.method)
                    .collect()
            })
            .contains(method)
    }

    /// What the core answers `tools.manifest` with. A tool this binary cannot
    /// read is left out rather than losing the rest.
    pub fn served(answer: &Value) -> Option<Self> {
        let manifest = answer.get("manifest")?;
        Some(Self {
            guide: Guide::deserialize(manifest.get("guide")?).ok()?,
            guide_text: answer.get("guide")?.as_str()?.to_owned(),
            tools: manifest
                .get("tools")?
                .as_array()?
                .iter()
                .filter_map(|tool| Tool::deserialize(tool).ok())
                .collect(),
            families: manifest
                .get("families")
                .and_then(|families| Vec::<Family>::deserialize(families).ok())
                .unwrap_or_default(),
            git: true,
        })
    }

    /// Leaves out the simulator tools unless the app said this Mac can run
    /// them, and tools offered on a condition this binary does not know.
    pub fn offering(mut self, simulator: bool) -> Self {
        self.tools
            .retain(|tool| is_tool_offered(tool.offered.as_deref(), simulator, false, true));
        self
    }

    /// Offers the tools for things only one agent uses at a time, such as `hold`, as any other
    /// when `resources`, and leaves them out otherwise; call it before [`Self::offering`].
    pub fn with_resources(mut self, resources: bool) -> Self {
        self.tools.retain_mut(|tool| match tool.offered.as_deref() {
            Some(RESOURCES_OFFER) if resources => {
                tool.offered = None;
                true
            }
            Some(RESOURCES_OFFER) => false,
            _ => true,
        });
        self
    }

    /// Offers Git-specific tools (`git_commit`, `who_wrote`, `why`) and Git-specific parameters
    /// (`checkout`, `branch`, `repo`, `uncommitted`, `ci`, `commit`) only inside a Git-backed
    /// workspace so repo-free workspaces never pay for Git tool schemas or wording (Rule #134).
    pub fn with_git(mut self, git: bool) -> Self {
        self.git = git;
        self.tools.retain_mut(|tool| match tool.offered.as_deref() {
            Some(GIT_OFFER) if git => {
                tool.offered = None;
                true
            }
            Some(GIT_OFFER) => false,
            _ => true,
        });
        if !git {
            for tool in &mut self.tools {
                for key in git_only_properties(&tool.name) {
                    tool.properties.remove(*key);
                    tool.required.retain(|req| req != key);
                }
            }
            for family in &mut self.families {
                if family.name == "wait" {
                    family.description = family.description.replace("CI, ", "");
                }
            }
        }
        self
    }

    /// Offers the mid-turn frontier advisor (`consult`) only for eligible fast-tier executors or
    /// standing work; frontier executors never pay for the tool schema unless explicitly opted in.
    pub fn with_advisor(mut self, advisor: bool) -> Self {
        self.tools.retain_mut(|tool| match tool.offered.as_deref() {
            Some(ADVISOR_OFFER) if advisor => {
                tool.offered = None;
                true
            }
            Some(ADVISOR_OFFER) => false,
            _ => true,
        });
        self
    }

    /// Offers Space `@Chief`-only tools (folded `project` workspace management) only to Space
    /// `@Chief` sessions so workers and Project `@Chief` never pay for the schema.
    pub fn with_space_chief(mut self, space_chief: bool) -> Self {
        self.tools.retain_mut(|tool| match tool.offered.as_deref() {
            Some(SPACE_CHIEF_OFFER) if space_chief => {
                tool.offered = None;
                true
            }
            Some(SPACE_CHIEF_OFFER) => false,
            _ => true,
        });
        self
    }

    /// Offers Org Space `@Chief`-only tools (folded `org` governance) ONLY to Org Space `@Chief`
    /// sessions (`0 B` for Personal Space `@Chief`, Project `@Chief`, and regular workers).
    pub fn with_org_space_chief(mut self, org_space_chief: bool) -> Self {
        self.tools.retain_mut(|tool| match tool.offered.as_deref() {
            Some(ORG_SPACE_CHIEF_OFFER) if org_space_chief => {
                tool.offered = None;
                true
            }
            Some(ORG_SPACE_CHIEF_OFFER) => false,
            _ => true,
        });
        self
    }

    /// Offers the lazy `gatewayOnly` `org_project_access` slice ONLY to org-linked Project
    /// `@Chief` sessions (`0 B` upfront in `tools/list`, and `0 B` everywhere else).
    pub fn with_org_project_chief(mut self, org_project_chief: bool) -> Self {
        self.tools.retain_mut(|tool| match tool.offered.as_deref() {
            Some(ORG_PROJECT_CHIEF_OFFER) if org_project_chief => {
                tool.offered = None;
                true
            }
            Some(ORG_PROJECT_CHIEF_OFFER) => false,
            _ => true,
        });
        self
    }

    fn offers_simulator(&self) -> bool {
        self.tools
            .iter()
            .any(|tool| tool.offered.as_deref() == Some("simulator"))
    }

    pub fn guide_name(&self) -> &str {
        &self.guide.name
    }

    /// The guide's opening, which every agent reads, or one topic of it.
    pub fn guide_text(&self, topic: Option<&str>) -> Result<&str, String> {
        let guide = self.guide_text.as_str();
        let sections = guide_topics(guide);
        match topic {
            None => Ok(without_front_matter(
                sections
                    .first()
                    .map_or(guide, |(_, start)| guide.get(..*start).unwrap_or(guide)),
            )),
            Some(wanted) => {
                let alias = match wanted.trim().to_ascii_lowercase().as_str() {
                    "agents-spawn" | "agents-team" => "agents",
                    _ => wanted,
                };
                sections
                    .iter()
                    .enumerate()
                    .find(|(_, (name, _))| *name == wanted || *name == alias)
                    .or_else(|| {
                        [true, false].into_iter().find_map(|whole| {
                            let close: Vec<_> = sections
                                .iter()
                                .enumerate()
                                .filter(|(_, (name, _))| near(name, alias, whole))
                                .collect();
                            match close.as_slice() {
                                [one] => Some(*one),
                                _ => None,
                            }
                        })
                    })
                    .map(|(index, (_, start))| {
                        let end = sections
                            .get(index + 1)
                            .map_or(guide.len(), |(_, next)| *next);
                        guide.get(*start..end).unwrap_or_default().trim_end()
                    })
                    .ok_or_else(|| {
                        let names: Vec<&str> = sections.iter().map(|(name, _)| *name).collect();
                        format!("No guide topic '{wanted}'. Topics: {}", names.join(", "))
                    })
            }
        }
    }

    /// The parts of the guide that read differently from `before`: `None`
    /// for the opening, else a topic by name.
    pub fn guide_changes(&self, before: &str) -> Vec<Option<String>> {
        let earlier = guide_parts(before);
        guide_parts(&self.guide_text)
            .into_iter()
            .filter(|(name, text)| earlier.get(name) != Some(text))
            .map(|(name, _)| name.map(str::to_owned))
            .collect()
    }

    pub fn guide_source(&self) -> &str {
        &self.guide_text
    }

    pub fn instructions(&self) -> String {
        sikemux_core::cli::manifest::instructions_for_workspace(
            &self.guide.name,
            self.offers_simulator(),
            self.git,
        )
    }

    pub fn gateway_instructions(&self, plugins: &[Tool], setup: bool) -> String {
        gateway_instructions_for_workspace(
            &self.guide.name,
            self.offers_simulator(),
            self.git,
            &self.offered_summary(plugins, setup),
        )
    }

    fn guide_declaration(&self) -> Value {
        let mut guide_props = guide_properties(&self.guide_text);
        guide_props.insert(
            "tool".into(),
            json!({
                "type": "string",
                "description": "Tool name to inspect parameters."
            }),
        );
        guide_props.insert(
            "connector".into(),
            json!({
                "type": "string",
                "description": "Connector/family name to list actions."
            }),
        );
        guide_props.insert(
            "query".into(),
            json!({
                "type": "string",
                "description": "Search tools and connectors by keyword."
            }),
        );
        declaration(
            None,
            &self.guide.name,
            &self.guide.description,
            &guide_props,
            &[],
        )
    }

    fn call_declaration(&self) -> Value {
        let mut call_props = Map::new();
        call_props.insert(
            "name".into(),
            json!({ "type": "string", "description": "Sikemux tool name." }),
        );
        call_props.insert(
            "arguments".into(),
            json!({ "type": "object", "description": "Arguments for that tool." }),
        );
        declaration(
            None,
            GATEWAY_CALL,
            &format!(
                "Invoke any Sikemux tool or folded action by name. Use {} with tool/query if unsure of parameters.",
                self.guide.name
            ),
            &call_props,
            &["name".to_owned()],
        )
    }

    pub fn gateway_declarations(&self) -> Vec<Value> {
        vec![
            always_load_antigravity(self.guide_declaration()),
            always_load_antigravity(self.call_declaration()),
        ]
    }

    pub fn offered_summary(&self, plugins: &[Tool], setup: bool) -> String {
        self.all_declarations(plugins, setup)
            .into_iter()
            .filter_map(|decl| {
                let name = decl.get("name")?.as_str()?;
                if name == self.guide.name {
                    return None;
                }
                let description = decl
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let action_labels: Vec<String> = decl
                    .pointer("/inputSchema/properties/action/enum")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(|action| {
                        let full = format!("{name}_{action}");
                        let sig = self
                            .tools
                            .iter()
                            .chain(plugins.iter())
                            .find(|tool| tool.name == full)
                            .and_then(|tool| {
                                let req: Vec<&str> =
                                    tool.required.iter().map(String::as_str).collect();
                                compact_family_action_signature(
                                    name,
                                    action,
                                    &tool.properties,
                                    &req,
                                )
                            });
                        match sig {
                            Some(sig) => format!("{action}{sig}"),
                            None => action.to_owned(),
                        }
                    })
                    .collect();
                let actions: Vec<&str> = action_labels.iter().map(String::as_str).collect();
                let required: Vec<&str> = decl
                    .pointer("/inputSchema/required")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect();
                let signature = actions
                    .is_empty()
                    .then(|| {
                        decl.pointer("/inputSchema/properties")
                            .and_then(Value::as_object)
                            .and_then(|props| compact_tool_signature(name, props, &required))
                    })
                    .flatten();
                Some(format_tool_line_with_signature(
                    name,
                    &actions,
                    signature.as_deref(),
                    description,
                ))
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn is_offered(&self, plugins: &[Tool], setup: bool, name: &str) -> bool {
        name != self.guide.name
            && name != GATEWAY_CALL
            && self
                .all_declarations(plugins, setup)
                .iter()
                .any(|decl| decl.get("name").and_then(Value::as_str) == Some(name))
    }

    /// Expects `name` with any single MCP prefix already stripped by the caller so double-prefixed
    /// names cannot slip through a second strip.
    pub fn family_hint(
        &self,
        plugins: &[Tool],
        setup: bool,
        name: &str,
    ) -> Option<(String, String)> {
        self.all_declarations(plugins, setup)
            .into_iter()
            .find_map(|decl| {
                let family = decl.get("name")?.as_str()?;
                let rest = name.strip_prefix(family)?;
                let action = rest.strip_prefix('_').or_else(|| rest.strip_prefix('.'))?;
                let actions = decl
                    .pointer("/inputSchema/properties/action/enum")
                    .and_then(Value::as_array)?;
                actions
                    .iter()
                    .filter_map(Value::as_str)
                    .any(|listed| listed == action)
                    .then(|| (family.to_owned(), action.to_owned()))
            })
    }

    pub fn infer_family_action(
        &self,
        plugins: &[Tool],
        name: &str,
        arguments: &Value,
    ) -> Option<String> {
        let object = arguments.as_object()?;
        if object.contains_key(family::ACTION) {
            return None;
        }
        let tools = self.with(plugins);
        let families = self.families_with(plugins);
        let family = families.iter().find(|family| family.name == name)?;
        let members = family.members(&tools);
        family::infer_action(&members, object).map(|(action, _)| action.to_owned())
    }

    pub fn tool_schema_text(
        &self,
        plugins: &[Tool],
        setup: bool,
        name: &str,
    ) -> Result<String, String> {
        let name = strip_mcp_prefix(name);
        if !self.is_offered(plugins, setup, name) {
            if let Some((family, action)) = self.family_hint(plugins, setup, name) {
                let tools = self.with(plugins);
                let families = self.families_with(plugins);
                if let Some(found) = families.iter().find(|item| item.name == family) {
                    let members = found.members(&tools);
                    if let Some((resolved, tool)) = family::named(&found.name, &members, &action) {
                        return Ok(format_action_schema(&found.name, resolved, tool));
                    }
                }
            }
            return Err(format!(
                "Tool '{name}' is not available here. Call {} with no arguments to list available tools.",
                self.guide.name
            ));
        }
        let tools = self.with(plugins);
        let families = self.families_with(plugins);
        if let Some(family) = families.iter().find(|family| family.name == name) {
            let members = family.members(&tools);
            return Ok(format_family_schema(family, &members));
        }
        if let Some(tool) = tools.iter().find(|tool| tool.name == name) {
            return Ok(format_tool_schema(tool));
        }
        Err(format!(
            "Tool '{name}' is not available here. Call {} with no arguments to list available tools.",
            self.guide.name
        ))
    }

    /// Compact schema for one tool, or for the named action of a family tool,
    /// appended inline to gateway validation errors for 1-step recovery.
    pub fn error_schema_text(
        &self,
        plugins: &[Tool],
        setup: bool,
        name: &str,
        arguments: &Value,
    ) -> Option<String> {
        if !self.is_offered(plugins, setup, name) {
            return None;
        }
        let tools = self.with(plugins);
        let families = self.families_with(plugins);
        if let Some(family) = families.iter().find(|family| family.name == name) {
            let members = family.members(&tools);
            if let Some(asked) = arguments.get(family::ACTION).and_then(Value::as_str) {
                if let Some((action, tool)) = family::named(&family.name, &members, asked) {
                    return Some(format_action_schema(&family.name, action, tool));
                }
            }
            return Some(format_family_schema(family, &members));
        }
        tools
            .iter()
            .find(|tool| tool.name == name)
            .map(|tool| format_tool_schema(tool))
    }

    pub fn connector_schema_text(
        &self,
        plugins: &[Tool],
        connector: &str,
    ) -> Result<String, String> {
        let wanted = connector.trim().to_ascii_lowercase();
        let tools = self.with(plugins);
        let families = self.families_with(plugins);
        if let Some(family) = families.iter().find(|f| {
            f.name.eq_ignore_ascii_case(&wanted)
                || f.name
                    .strip_prefix("mcp_")
                    .is_some_and(|s| s.eq_ignore_ascii_case(&wanted))
        }) {
            let members = family.members(&tools);
            if !members.is_empty() {
                return Ok(format_family_schema(family, &members));
            }
        }
        let matching: Vec<&Tool> = tools
            .iter()
            .copied()
            .filter(|t| {
                t.name.eq_ignore_ascii_case(&wanted)
                    || t.name
                        .to_ascii_lowercase()
                        .starts_with(&format!("{wanted}_"))
            })
            .collect();
        if !matching.is_empty() {
            let lines: Vec<String> = matching.iter().map(|t| format_tool_schema(t)).collect();
            return Ok(lines.join("\n\n"));
        }
        let available: Vec<&str> = families.iter().map(|f| f.name.as_str()).collect();
        Err(format!(
            "No connected connector '{connector}'. Connected tool families: {}. If you need a disconnected connector, call sign_in with it.",
            if available.is_empty() {
                "none".to_owned()
            } else {
                available.join(", ")
            }
        ))
    }

    pub fn search_tools_text(&self, plugins: &[Tool], query: &str) -> String {
        let tools = self.with(plugins);
        let families = self.families_with(plugins);
        let hits = super::search::search_tools(&families, &tools, query);
        if hits.is_empty() {
            return format!(
                "No available tools match '{query}'. Call {} with no arguments to list available tools, or call sign_in if a connector is not connected yet.",
                self.guide.name
            );
        }
        let mut lines = Vec::with_capacity(hits.len() + 1);
        lines.push(format!("Tools matching '{query}':"));
        for hit in hits {
            let summary = hit
                .tool
                .description()
                .lines()
                .next()
                .unwrap_or_default()
                .trim();
            match hit.action {
                Some(action) => lines.push(format!(
                    "- {} (action: \"{}\") — {summary}",
                    hit.call_name, action
                )),
                None => lines.push(format!("- {} — {summary}", hit.call_name)),
            }
        }
        lines.push(format!(
            "Call {} with tool: \"<name>\" to inspect full parameters before calling {GATEWAY_CALL}.",
            self.guide.name
        ));
        lines.join("\n")
    }

    pub fn tool(&self, name: &str) -> Option<&Tool> {
        self.tools.iter().find(|tool| tool.name == name)
    }

    /// Whether a name is already taken here, so a plugin tool can neither shadow it
    /// nor join one of these families.
    pub fn declares(&self, name: &str) -> bool {
        name == self.guide.name
            || name == GATEWAY_CALL
            || self.tool(name).is_some()
            || self.families.iter().any(|family| family.owns(name))
    }

    /// The built-in tools, then those of `plugins` that take no name of theirs.
    fn with<'a>(&'a self, plugins: &'a [Tool]) -> Vec<&'a Tool> {
        self.tools
            .iter()
            .chain(plugins.iter().filter(|tool| !self.declares(&tool.name)))
            .collect()
    }

    fn families_with(&self, plugins: &[Tool]) -> Vec<Family> {
        let mut families = self.families.clone();
        for family in plugins.iter().filter_map(|tool| tool.family.as_ref()) {
            if !families.contains(family) && !self.declares(&family.name) {
                families.push(family.clone());
            }
        }
        families
    }

    /// The tool a call of `name` runs, without checking its arguments: a family's member
    /// by the action it names, or the built-in tool of that name.
    pub fn member(&self, name: &str, arguments: &Value) -> Option<&Tool> {
        family::member(&self.families, &self.with(&[]), name, arguments).or_else(|| self.tool(name))
    }

    /// The tool a call of a family's name means, with its arguments as that tool takes them.
    pub fn chosen<'a>(
        &'a self,
        plugins: &'a [Tool],
        name: &str,
        arguments: &Value,
    ) -> Option<Result<Chosen<'a>, String>> {
        family::choose(
            &self.families_with(plugins),
            &self.with(plugins),
            name,
            arguments,
        )
    }

    /// Every offered built-in tool/family (including `gatewayOnly` tools and folded actions),
    /// the guide, and plugin tools. Used for gateway summaries, lookup, and full-surface checks.
    pub fn all_declarations(&self, plugins: &[Tool], _setup: bool) -> Vec<Value> {
        let tools = self.with(plugins);
        let (built_in, theirs) = tools.split_at(self.tools.len());
        let families = self.families_with(plugins);
        let mut declared = family::declarations(&families, built_in);
        declared.push(self.guide_declaration());
        declared.extend(family::declarations(&families, theirs));
        declared
    }

    /// What `tools/list` gives in Hybrid Gateway mode: the eager core tools/actions,
    /// `call` for gateway-only tools and folded actions, `guide`, and plugin tools.
    pub fn declarations(&self, plugins: &[Tool], _setup: bool) -> Vec<Value> {
        let tools = self.with(plugins);
        let (built_in, theirs) = tools.split_at(self.tools.len());
        let eager_built_in: Vec<&Tool> = built_in
            .iter()
            .copied()
            .filter(|tool| !tool.gateway_only)
            .collect();
        let families = self.families_with(plugins);
        let mut declared = family::declarations(&families, &eager_built_in);
        declared.push(self.call_declaration());
        declared.push(self.guide_declaration());
        for decl in &mut declared {
            if decl
                .get("name")
                .and_then(Value::as_str)
                .is_some_and(|name| {
                    ANTIGRAVITY_ALWAYS_LOAD.contains(&name)
                        || ANTIGRAVITY_SCOPED_ALWAYS_LOAD.contains(&name)
                })
            {
                merge_always_load_antigravity(decl);
            }
        }
        let eager_plugins: Vec<&Tool> = theirs
            .iter()
            .copied()
            .filter(|tool| !tool.gateway_only && !tool.is_external_mcp())
            .collect();
        declared.extend(family::declarations(&families, &eager_plugins));
        declared
    }
}

/// Whether a topic asked for by a near name, such as `page` for `pages`, or
/// `input` for `browser-input` when not `whole`, means `name`.
fn near(name: &str, wanted: &str, whole: bool) -> bool {
    let wanted = wanted.trim().to_lowercase();
    let same = |part: &str| {
        !wanted.is_empty() && part.trim_end_matches('s') == wanted.trim_end_matches('s')
    };
    match whole {
        true => same(name),
        false => name.split('-').any(same),
    }
}

/// Leaves out the name and description atop the guide file, which only matter to tools that read it as a skill.
fn without_front_matter(opening: &str) -> &str {
    opening
        .strip_prefix("---\n")
        .and_then(|rest| rest.split_once("\n---\n"))
        .map_or(opening, |(_, body)| body.trim_start())
}

/// Each `## name: Title` heading of the guide, with where its section starts.
/// Headings without a name belong to the opening every agent reads.
fn guide_topics(guide: &str) -> Vec<(&str, usize)> {
    let mut start = 0;
    let mut topics = Vec::new();
    for line in guide.split_inclusive('\n') {
        if let Some((name, _)) = line
            .strip_prefix("## ")
            .and_then(|heading| heading.split_once(": "))
        {
            topics.push((name, start));
        }
        start += line.len();
    }
    topics
}

/// The guide's opening, under `None`, and each topic by name, with its text.
fn guide_parts(guide: &str) -> std::collections::BTreeMap<Option<&str>, &str> {
    let topics = guide_topics(guide);
    let mut parts = std::collections::BTreeMap::new();
    parts.insert(
        None,
        topics
            .first()
            .map_or(guide, |(_, start)| guide.get(..*start).unwrap_or(guide)),
    );
    for (index, (name, start)) in topics.iter().enumerate() {
        let end = topics.get(index + 1).map_or(guide.len(), |(_, next)| *next);
        parts.insert(
            Some(*name),
            guide.get(*start..end).unwrap_or_default().trim_end(),
        );
    }
    parts
}

fn guide_properties(guide: &str) -> Map<String, Value> {
    let topics: Vec<&str> = guide_topics(guide)
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    let mut properties = Map::new();
    properties.insert("topic".into(), json!({ "enum": topics }));
    properties
}

fn keep_advertised_max_length(tool: Option<&str>, field: &str) -> bool {
    matches!(
        (tool, field),
        (Some("decide"), "text" | "why")
            | (Some("memory_add"), "text")
            | (Some("memory_update"), "text" | "wrong")
            | (Some("process_start"), "command")
    )
}

/// Length limits are stripped from advertised schemas except on hard-rejected prose/command fields.
fn advertised(schema: &Value, keep_max_length: bool) -> Value {
    match schema {
        Value::Object(fields) => Value::Object(
            fields
                .iter()
                .filter(|(key, _)| match key.as_str() {
                    "minLength" => false,
                    "maxLength" => keep_max_length,
                    _ => true,
                })
                .map(|(key, value)| (key.clone(), advertised(value, false)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(|v| advertised(v, false)).collect()),
        other => other.clone(),
    }
}

fn advertised_properties(tool: Option<&str>, properties: &Map<String, Value>) -> Value {
    Value::Object(
        properties
            .iter()
            .map(|(field, schema)| {
                (
                    field.clone(),
                    advertised(schema, keep_advertised_max_length(tool, field)),
                )
            })
            .collect(),
    )
}

fn merge_always_load_antigravity(declared: &mut Value) {
    let Some(fields) = declared.as_object_mut() else {
        return;
    };
    let meta = fields
        .entry("_meta".to_owned())
        .or_insert_with(|| json!({}));
    if let Some(meta_obj) = meta.as_object_mut() {
        meta_obj.insert("antigravity/alwaysLoad".to_owned(), json!(true));
    }
}

fn always_load_antigravity(mut declared: Value) -> Value {
    merge_always_load_antigravity(&mut declared);
    declared
}

fn declaration(
    tool: Option<&str>,
    name: &str,
    description: &str,
    properties: &Map<String, Value>,
    required: &[String],
) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": {
            "type": "object",
            "properties": advertised_properties(tool, properties),
            "required": required,
            "additionalProperties": false,
        },
    })
}

impl Tool {
    pub fn is_external_mcp(&self) -> bool {
        self.method.starts_with("run:")
    }

    pub fn description(&self) -> &str {
        &self.description
    }

    pub fn property_names(&self) -> impl Iterator<Item = &str> {
        self.properties.keys().map(String::as_str)
    }

    pub fn takes(&self, argument: &str) -> bool {
        self.properties.contains_key(argument)
    }

    pub fn declaration(&self) -> Value {
        let mut declared = declaration(
            Some(&self.name),
            &self.name,
            &self.description,
            &self.properties,
            &self.required,
        );
        if let Some(fields) = declared.as_object_mut().filter(|_| self.always_load) {
            fields.insert("_meta".into(), json!({ "anthropic/alwaysLoad": true }));
        }
        declared
    }

    /// The wording matches what the agent used to read from the Python server,
    /// so a model that learned to recover from one of these still can.
    pub fn validate(&self, arguments: &Value) -> Result<(), String> {
        let Some(object) = arguments.as_object() else {
            return Err(format!("{} is not of type 'object'", describe(arguments)));
        };
        for (name, schema) in &self.properties {
            if let Some(value) = object.get(name) {
                check(value, schema, name, false)?;
            }
        }
        let unexpected: Vec<&String> = object
            .keys()
            .filter(|name| !self.properties.contains_key(*name))
            .collect();
        let hints: Vec<String> = unexpected
            .iter()
            .filter_map(|name| {
                if let Some(field) = object
                    .get(*name)
                    .and_then(Value::as_str)
                    .filter(|value| self.properties.contains_key(*value))
                {
                    return Some(format!("'{name}': '{field}' should be '{field}': <value>"));
                }
                self.closest(name)
                    .map(|known| format!("'{name}' should be '{known}'"))
            })
            .collect();
        let hint = if hints.is_empty() {
            String::new()
        } else {
            format!("; {}", hints.join(", "))
        };
        let has_batch_tasks = self.name == "worker_spawn"
            && object
                .get("tasks")
                .and_then(Value::as_array)
                .is_some_and(|tasks| !tasks.is_empty());
        for name in &self.required {
            // Batch spawns supply per-worker title/prompt inside `tasks`; top-level ones are optional.
            if has_batch_tasks && matches!(name.as_str(), "title" | "prompt") {
                continue;
            }
            if !object.contains_key(name) {
                return Err(format!("'{name}' is a required property{hint}"));
            }
        }
        if unexpected.is_empty() {
            return Ok(());
        }
        let verb = if unexpected.len() == 1 { "was" } else { "were" };
        let listed: Vec<String> = unexpected.iter().map(|name| format!("'{name}'")).collect();
        Err(format!(
            "Additional properties are not allowed ({} {verb} unexpected){hint}",
            listed.join(", ")
        ))
    }

    /// The arguments as this tool takes them, so a call an agent got nearly right runs rather
    /// than coming back refused: a name it commonly uses for one of this tool's is renamed,
    /// `repo: "owner/name"` is split where the tool takes `owner` and `name`, a listed value
    /// written in another case or spelling is matched, a number past a bound is held at it, and one
    /// name given where a list is taken, or a list where one name is, is fitted to the field.
    pub fn settle(&self, arguments: Value) -> Value {
        let Value::Object(mut object) = arguments else {
            return arguments;
        };
        self.settle_named(&mut object);
        let unknown: Vec<String> = object
            .keys()
            .filter(|name| !self.properties.contains_key(*name))
            .cloned()
            .collect();
        for name in unknown {
            let Some(value) = object.get(&name) else {
                continue;
            };
            if let Some((owner, repo)) = self.split_repo(&name, value) {
                object.remove(&name);
                if let Some(owner) = owner {
                    object.entry("owner").or_insert(owner.into());
                }
                object.entry("name").or_insert(repo.into());
                continue;
            }
            let Some(meant) = self.alias(&name) else {
                continue;
            };
            if object.contains_key(meant) {
                continue;
            }
            let Some(mut value) = object.remove(&name) else {
                continue;
            };
            if meant == "timeoutMs" && in_seconds(&name, &value) {
                value =
                    numeric_f64(&value).map_or(value, |seconds| json!((seconds * 1000.0) as u64));
            }
            object.insert(meant.to_owned(), value);
        }
        if let Some(Value::Array(names)) = object.get("to") {
            if self.properties.contains_key("to") && names.iter().all(Value::is_string) {
                let names: Vec<&str> = names.iter().filter_map(Value::as_str).collect();
                let joined = names.join(", ");
                object.insert("to".into(), joined.into());
            }
        }
        for (name, value) in object.iter_mut() {
            if let Some(schema) = self.properties.get(name) {
                settle_value(value, schema);
            }
        }
        if self.properties.contains_key("work_id") {
            if let Some(value) = object.get("work_id").cloned() {
                if let Some(normalized) = normalize_work_id_value(&value) {
                    object.insert("work_id".into(), Value::String(normalized));
                }
            }
        }
        Value::Object(object)
    }

    fn settle_named(&self, object: &mut Map<String, Value>) {
        match self.name.as_str() {
            "ask" => {
                if let Some(Value::Array(items)) = object.get_mut("choices") {
                    for item in items.iter_mut() {
                        if let Value::String(label) = item {
                            let label = std::mem::take(label);
                            *item = json!({ "label": label });
                        }
                    }
                }
                if let Some(Value::String(title)) = object.get_mut("title") {
                    let trimmed = title.trim();
                    if trimmed.chars().count() > 30 {
                        let clipped: String = trimmed.chars().take(29).collect();
                        *title = format!("{}…", clipped.trim_end());
                    }
                }
            }
            "wait_schedule" => {
                for field in ["in", "every"] {
                    if let Some(Value::String(text)) = object.get(field) {
                        if let Some(secs) = parse_compact_duration_secs(text) {
                            object.insert(field.to_owned(), json!(secs));
                        }
                    }
                }
                coerce_id_field(
                    object,
                    "ci",
                    &[
                        "runId", "run_id", "run", "id", "url", "commit", "sha", "branch", "ref",
                    ],
                );
                coerce_id_field(
                    object,
                    "process",
                    &[
                        "executionId",
                        "execution_id",
                        "processId",
                        "process_id",
                        "id",
                        "name",
                    ],
                );
                coerce_id_field(
                    object,
                    "rundeck",
                    &["executionId", "execution_id", "id", "url"],
                );
            }
            "worker_list" => match object.get("models") {
                Some(Value::Bool(true)) => {
                    object.insert("models".to_owned(), json!("all"));
                }
                Some(Value::Bool(false)) => {
                    object.remove("models");
                }
                _ => {}
            },
            "who_wrote" => {
                if let Some(Value::Number(n)) = object.get("target") {
                    if n.is_i64() || n.is_u64() {
                        object.insert("target".to_owned(), Value::String(n.to_string()));
                    }
                }
            }
            "process_start" if object.contains_key("command") => {
                if let Some(value) = object.remove("name") {
                    object.entry("label").or_insert(value);
                }
            }
            "decide" if !object.contains_key("text") => {
                let is_text = object
                    .get("decision")
                    .and_then(Value::as_str)
                    .is_some_and(|text| text.trim().parse::<i64>().is_err());
                if is_text {
                    if let Some(value) = object.remove("decision") {
                        object.insert("text".into(), value);
                    }
                }
            }
            "worker_read" => {
                for extra in ["limit", "last", "tail"] {
                    if !self.properties.contains_key(extra) {
                        object.remove(extra);
                    }
                }
                if !object.contains_key("agent") {
                    if let Some(value) = object.remove("name") {
                        object.insert("agent".into(), value);
                    }
                }
            }
            "worker_spawn" => {
                if !object.contains_key("role") {
                    for alias in ["capability", "focus"] {
                        if let Some(value) = object.remove(alias) {
                            object.insert("role".into(), value);
                            break;
                        }
                    }
                }
                if object
                    .get("resume")
                    .and_then(Value::as_str)
                    .is_some_and(|session| !session.trim().is_empty())
                {
                    object.remove("checkout");
                } else if object
                    .get("checkout")
                    .and_then(Value::as_str)
                    .is_some_and(|mode| mode.eq_ignore_ascii_case("inherit"))
                {
                    object.insert("checkout".into(), json!("shared"));
                }
            }
            "browser_dialog" => {
                if !object.contains_key("accept") {
                    if let Some(Value::Bool(dismiss)) = object.remove("dismiss") {
                        object.insert("accept".into(), json!(!dismiss));
                    } else if object.contains_key("text")
                        || object.contains_key("username")
                        || object.contains_key("password")
                    {
                        object.insert("accept".into(), json!(true));
                    }
                }
            }
            "work_update" | "work_claim" | "work_read" | "work_close"
                if !object.contains_key("work_id") =>
            {
                for alias in [
                    "id",
                    "task",
                    "taskId",
                    "task_id",
                    "workId",
                    "workRequestId",
                    "requestId",
                    "work",
                ] {
                    if let Some(value) = object.remove(alias) {
                        object.insert("work_id".into(), value);
                        break;
                    }
                }
            }
            name if name.starts_with("sim_") && !self.properties.contains_key("platform") => {
                object.remove("platform");
            }
            _ => {}
        }
    }

    fn split_repo(&self, name: &str, value: &Value) -> Option<(Option<String>, String)> {
        let takes = |field: &str| self.properties.contains_key(field);
        if !matches!(name, "repo" | "repository" | "slug") || !takes("owner") || !takes("name") {
            return None;
        }
        let slug = value.as_str()?.trim_matches('/');
        Some(match slug.rsplit_once('/') {
            Some((owner, repo)) => (Some(owner.to_owned()), repo.to_owned()),
            None => (None, slug.to_owned()),
        })
    }

    /// A name agents use for one of this tool's properties, from habits other tools taught them.
    fn alias(&self, name: &str) -> Option<&'static str> {
        const SAME_MEANING: &[(&str, &[&str])] = &[
            (
                "work_id",
                &[
                    "task",
                    "taskid",
                    "task_id",
                    "workid",
                    "workrequestid",
                    "work_request_id",
                    "requestid",
                    "request_id",
                    "work",
                ],
            ),
            ("thread", &["threadid", "thread_id"]),
            (
                "script",
                &["expression", "code", "js", "javascript", "function"],
            ),
            ("selector", &["query", "css"]),
            ("expression", &["query", "filter", "where"]),
            ("tail", &["lines"]),
            ("processId", &["name", "process", "task", "taskid", "id"]),
            ("executionId", &["id", "execution", "execution_id"]),
            (
                "timeoutMs",
                &[
                    "timeout",
                    "timeout_ms",
                    "timeoutms",
                    "timeoutseconds",
                    "timeout_s",
                ],
            ),
            ("deltaY", &["y", "dy", "amount", "pixels"]),
            ("url", &["href", "link"]),
            (
                "to",
                &[
                    "agent",
                    "agents",
                    "agentid",
                    "agent_id",
                    "agentids",
                    "agent_ids",
                    "recipient",
                ],
            ),
            ("agent", &["to", "agents", "agentid", "agent_id"]),
            (
                "agents",
                &[
                    "to",
                    "agent",
                    "agentid",
                    "agent_id",
                    "agentids",
                    "agent_ids",
                ],
            ),
            ("text", &["value", "content", "message", "body"]),
            ("prompt", &["message", "text", "instructions"]),
            ("paths", &["files", "file", "path"]),
            ("index", &["element", "ref", "number"]),
            ("trigger", &["id", "triggerid", "trigger_id"]),
            ("target", &["run", "commit", "test", "path"]),
            ("process", &["processid", "executionid", "execution_id"]),
            ("words", &["query"]),
            ("result", &["note"]),
            ("device", &["udid"]),
        ];
        let lowered = name.to_ascii_lowercase();
        SAME_MEANING
            .iter()
            .find(|(meant, others)| {
                self.properties.contains_key(*meant) && others.contains(&lowered.as_str())
            })
            .map(|(meant, _)| *meant)
    }

    /// The property an agent most likely meant by a name this tool lacks.
    fn closest(&self, name: &str) -> Option<&str> {
        let lowered = name.to_ascii_lowercase();
        self.alias(name).or_else(|| {
            self.properties
                .keys()
                .map(|candidate| {
                    (
                        candidate,
                        distance(&lowered, &candidate.to_ascii_lowercase()),
                    )
                })
                .filter(|(candidate, apart)| *apart <= 2 && *apart < candidate.len())
                .min_by_key(|(_, apart)| *apart)
                .map(|(candidate, _)| candidate.as_str())
        })
    }
}

fn numeric_f64(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_str()?.trim().parse::<f64>().ok())
}

/// Whether a timeout given under another name counts seconds. A bare `timeout` under 1000
/// does too: nobody waits less than a second on purpose, and shells and Python taught seconds.
/// Eager 6-verb core tools/families plus `git_commit`, `call`, and `guide` stamped with
/// `antigravity/alwaysLoad` so Antigravity gets native typed schemas while admin/specialist tools stay lazy.
pub const ANTIGRAVITY_ALWAYS_LOAD: &[&str] = &[
    "work",
    "ask",
    "message",
    "worker",
    "wait",
    "page",
    "git_commit",
    "call",
    "guide",
];

/// Scoped Space/Org `@Chief`-only families are now lazy (`gatewayOnly: true`), so 0 upfront bytes.
pub const ANTIGRAVITY_SCOPED_ALWAYS_LOAD: &[&str] = &[];

pub fn strip_mcp_prefix(name: &str) -> &str {
    name.strip_prefix("mcp__sikemux-tools__")
        .or_else(|| name.strip_prefix("mcp_sikemux-tools_"))
        .unwrap_or(name)
}

/// Parses compact human duration strings like `"90s"`, `"4m"`, `"2h"`, `"1h30m"`, `"1d"`,
/// or `"5 min"` into whole seconds. Plain integer strings return `None` so normal parsing handles them.
fn parse_compact_duration_secs(text: &str) -> Option<i64> {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let bytes = trimmed.as_bytes();
    let mut i = 0;
    let mut total: i64 = 0;
    let mut parts = 0;
    while i < bytes.len() {
        while bytes.get(i).is_some_and(u8::is_ascii_whitespace) {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let num_start = i;
        while bytes
            .get(i)
            .is_some_and(|b| b.is_ascii_digit() || *b == b'.')
        {
            i += 1;
        }
        if i == num_start {
            return None;
        }
        let amount: f64 = trimmed.get(num_start..i)?.parse().ok()?;
        if !amount.is_finite() || amount < 0.0 {
            return None;
        }
        while bytes.get(i).is_some_and(u8::is_ascii_whitespace) {
            i += 1;
        }
        let unit_start = i;
        while bytes.get(i).is_some_and(u8::is_ascii_alphabetic) {
            i += 1;
        }
        if i == unit_start {
            return None;
        }
        let unit = trimmed.get(unit_start..i)?.to_ascii_lowercase();
        let multiplier: f64 = match unit.as_str() {
            "s" | "sec" | "secs" | "second" | "seconds" => 1.0,
            "m" | "min" | "mins" | "minute" | "minutes" => 60.0,
            "h" | "hr" | "hrs" | "hour" | "hours" => 3_600.0,
            "d" | "day" | "days" => 86_400.0,
            _ => return None,
        };
        let added = (amount * multiplier).round();
        if !added.is_finite() || added > (i64::MAX as f64) {
            return None;
        }
        total = total.checked_add(added as i64)?;
        parts += 1;
    }
    (parts > 0).then_some(total)
}

fn normalize_work_id_value(value: &Value) -> Option<String> {
    match value {
        Value::Number(n) => n
            .as_i64()
            .filter(|id| *id > 0)
            .map(|id| format!("work_{id}")),
        Value::Array(items) if items.len() == 1 => items.first().and_then(normalize_work_id_value),
        Value::String(raw) => {
            let trimmed = raw.trim();
            if let Some(digits) = trimmed
                .strip_prefix('#')
                .filter(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
                .or_else(|| {
                    (!trimmed.is_empty() && trimmed.bytes().all(|b| b.is_ascii_digit()))
                        .then_some(trimmed)
                })
            {
                let id = digits.parse::<i64>().ok().filter(|id| *id > 0)?;
                return Some(format!("work_{id}"));
            }
            None
        }
        _ => None,
    }
}

fn coerce_id_field(object: &mut Map<String, Value>, field: &str, keys: &[&str]) {
    let replacement = match object.get(field) {
        Some(Value::Number(n)) if n.is_i64() || n.is_u64() => Some(Value::String(n.to_string())),
        Some(Value::Object(map)) => keys.iter().find_map(|key| match map.get(*key) {
            Some(Value::String(s)) if !s.trim().is_empty() => {
                Some(Value::String(s.trim().to_owned()))
            }
            Some(Value::Number(n)) if n.is_i64() || n.is_u64() => {
                Some(Value::String(n.to_string()))
            }
            _ => None,
        }),
        _ => None,
    };
    if let Some(value) = replacement {
        object.insert(field.to_owned(), value);
    }
}

fn in_seconds(name: &str, value: &Value) -> bool {
    let name = name.to_ascii_lowercase();
    name.ends_with("seconds")
        || name.ends_with("_s")
        || (name == "timeout" && numeric_f64(value).is_some_and(|number| number < 1000.0))
}

fn expects_only_integer(schema: &Value) -> bool {
    match schema.get("type") {
        Some(Value::String(kind)) => kind == "integer",
        Some(Value::Array(kinds)) => {
            let mut has_int = false;
            for kind in kinds.iter().filter_map(Value::as_str) {
                if kind == "string" {
                    return false;
                }
                if kind == "integer" {
                    has_int = true;
                }
            }
            has_int
        }
        _ => false,
    }
}

fn settle_value(value: &mut Value, schema: &Value) {
    match value {
        Value::Number(number) => {
            let Some(given) = number.as_f64() else {
                return;
            };
            let bound = |key: &str| schema.get(key).and_then(Value::as_f64);
            let held = match (bound("minimum"), bound("maximum")) {
                (Some(least), _) if given < least => least,
                (_, Some(most)) if given > most => most,
                _ => return,
            };
            *value = if held.fract() == 0.0 && (number.is_i64() || number.is_u64()) {
                json!(held as i64)
            } else {
                json!(held)
            };
        }
        Value::String(text) if expects_only_integer(schema) => {
            if let Ok(parsed) = text.trim().parse::<i64>() {
                *value = json!(parsed);
                settle_value(value, schema);
            }
        }
        Value::String(text) if schema.get("type") == Some(&json!("array")) => {
            *value = json!([std::mem::take(text)]);
            settle_value(value, schema);
        }
        Value::Array(items)
            if expects_only_integer(schema)
                && items.len() == 1
                && items.first().is_some_and(|item| {
                    item.is_i64()
                        || item.is_u64()
                        || item
                            .as_str()
                            .is_some_and(|s| s.trim().parse::<i64>().is_ok())
                }) =>
        {
            *value = items.remove(0);
            settle_value(value, schema);
        }
        Value::Array(items)
            if schema.get("type") == Some(&json!("string"))
                && items.len() == 1
                && items.first().is_some_and(Value::is_string) =>
        {
            *value = items.remove(0);
        }
        Value::String(text) => {
            let Some(choices) = schema.get("enum").and_then(Value::as_array) else {
                return;
            };
            if choices.iter().any(|choice| choice == text.as_str()) {
                return;
            }
            let wanted = spelled(text);
            if let Some(found) = choices
                .iter()
                .filter_map(Value::as_str)
                .find(|choice| spelled(choice) == wanted)
            {
                *text = found.to_owned();
            }
        }
        Value::Array(items) => {
            if let Some(schema) = schema.get("items") {
                items.iter_mut().for_each(|item| settle_value(item, schema));
            }
        }
        Value::Object(fields) => {
            let Some(properties) = schema.get("properties").and_then(Value::as_object) else {
                return;
            };
            for (name, field) in fields.iter_mut() {
                if let Some(schema) = properties.get(name) {
                    settle_value(field, schema);
                }
            }
        }
        _ => {}
    }
}

/// A listed value as agents may write it: in any case, with `-`, `_` or a space between words,
/// or as an operator such as `=` and `!=`.
pub(super) fn spelled(value: &str) -> String {
    let words: String = value
        .chars()
        .filter(|letter| !matches!(letter, '-' | '_' | ' '))
        .flat_map(char::to_lowercase)
        .collect();
    match words.as_str() {
        "=" | "==" | "eq" | "is" => "equals".into(),
        "!=" | "<>" | "ne" | "neq" | "isnot" => "notequals".into(),
        _ => words,
    }
}

fn distance(from: &str, to: &str) -> usize {
    let to: Vec<char> = to.chars().collect();
    let mut previous: Vec<usize> = (0..=to.len()).collect();
    for (row, left) in from.chars().enumerate() {
        let mut current = vec![row + 1];
        for ((right, diagonal), above) in to.iter().zip(&previous).zip(previous.iter().skip(1)) {
            let before = current.last().copied().unwrap_or_default();
            let substitute = diagonal + usize::from(left != *right);
            current.push(substitute.min(above + 1).min(before + 1));
        }
        previous = current;
    }
    previous.last().copied().unwrap_or_default()
}

/// `label` names the value for nested errors; the top level keeps the wording
/// agents already know, so it is `shown` only once inside an array or object.
fn check(value: &Value, schema: &Value, label: &str, shown: bool) -> Result<(), String> {
    let fail = |message: String| {
        if shown {
            format!("{label}: {message}")
        } else {
            message
        }
    };
    let types: Vec<&str> = match schema.get("type") {
        Some(Value::String(expected)) => vec![expected.as_str()],
        Some(Value::Array(expected)) => expected.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    };
    if !types.is_empty() && !types.iter().any(|expected| has_type(value, expected)) {
        let listed: Vec<String> = types
            .iter()
            .map(|expected| format!("'{expected}'"))
            .collect();
        return Err(fail(format!(
            "{} is not of type {}",
            describe(value),
            listed.join(", ")
        )));
    }
    if let (Some(items), Some(values)) = (schema.get("items"), value.as_array()) {
        for (index, item) in values.iter().enumerate() {
            check(item, items, &format!("{label}[{index}]"), true)?;
        }
    }
    if let Some(object) = value.as_object() {
        check_object(object, schema, label, shown)?;
    }
    if let Some(choices) = schema.get("enum").and_then(Value::as_array) {
        if !choices.contains(value) {
            let listed: Vec<String> = choices.iter().map(describe).collect();
            return Err(fail(format!(
                "{} is not one of [{}]",
                describe(value),
                listed.join(", ")
            )));
        }
    }
    if let Some(number) = value.as_f64() {
        if let Some(limit) = schema.get("minimum") {
            if limit.as_f64().is_some_and(|bound| number < bound) {
                return Err(fail(format!(
                    "{} is less than the minimum of {limit}",
                    describe(value)
                )));
            }
        }
        if let Some(limit) = schema.get("maximum") {
            if limit.as_f64().is_some_and(|bound| number > bound) {
                return Err(fail(format!(
                    "{} is greater than the maximum of {limit}",
                    describe(value)
                )));
            }
        }
    }
    if let Some(text) = value.as_str() {
        let length = text.chars().count() as u64;
        if let Some(most) = schema
            .get("maxLength")
            .and_then(Value::as_u64)
            .filter(|most| length > *most)
        {
            return Err(format!(
                "{label} is {length} characters, over the {most} it takes; shorten it and call again"
            ));
        }
        if let Some(least) = schema.get("minLength").and_then(Value::as_u64) {
            if length < least {
                let complaint = if least == 1 {
                    "should be non-empty"
                } else {
                    "is too short"
                };
                return Err(fail(format!("{} {complaint}", describe(value))));
            }
        }
    }
    Ok(())
}

fn check_object(
    object: &Map<String, Value>,
    schema: &Value,
    label: &str,
    shown: bool,
) -> Result<(), String> {
    let properties = schema.get("properties").and_then(Value::as_object);
    for (name, value) in object {
        let field = format!("{label}.{name}");
        match (
            properties.and_then(|properties| properties.get(name)),
            schema.get("additionalProperties"),
        ) {
            (Some(described), _) => check(value, described, &field, true)?,
            (None, Some(Value::Bool(false))) => {
                return Err(format!("{field}: is not allowed here"));
            }
            (None, Some(rest)) if rest.is_object() => check(value, rest, &field, true)?,
            _ => {}
        }
    }
    for name in schema
        .get("required")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        if !object.contains_key(name) {
            let message = format!("'{name}' is a required property");
            return Err(if shown {
                format!("{label}: {message}")
            } else {
                message
            });
        }
    }
    Ok(())
}

fn has_type(value: &Value, expected: &str) -> bool {
    match expected {
        "string" => value.is_string(),
        "integer" => value.is_i64() || value.is_u64(),
        "number" => value.is_number(),
        "boolean" => value.is_boolean(),
        "object" => value.is_object(),
        "array" => value.is_array(),
        "null" => value.is_null(),
        _ => true,
    }
}

fn variant_note(tool_name: &str, prop: &str) -> Option<&'static str> {
    match (tool_name, prop) {
        ("memory_add", "about" | "check") => Some("only with kind: \"knowledge\""),
        ("memory_add", "goal") => Some("only with kind: \"rule\""),
        ("worker_spawn", "checkout") => Some("omit with resume"),
        ("process_start", "label" | "cwd" | "needs") => Some("only with command"),
        ("process_start", "uncontained") => Some("one-time unsandboxed launch; prompts person"),
        ("ask", "withdraw") => Some("only with edit"),
        ("vault_request", "fields") => Some(
            "omit for category defaults; kind: text|email|phone|address|secret|password|totp|cardNumber|expiry|cvc|taxId|accountNumber|document|url",
        ),
        ("vault_request", "waitMs") => Some(
            "wait inline ms; 0=return now, default 50000, max 55000; card stays open on timeout",
        ),
        _ => None,
    }
}

fn format_object_fields(schema: &Value) -> Option<String> {
    let props = schema.get("properties").and_then(Value::as_object)?;
    if props.is_empty() {
        return None;
    }
    let required: Vec<&str> = schema
        .get("required")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let fields: Vec<String> = props
        .iter()
        .map(|(key, prop_schema)| {
            let star = if required.contains(&key.as_str()) {
                "*"
            } else {
                ""
            };
            let summary = format_schema_meta(prop_schema, None, false);
            if summary.is_empty() {
                format!("{key}{star}")
            } else {
                format!("{key}{star} ({summary})")
            }
        })
        .collect();
    let strict = if schema.get("additionalProperties") == Some(&Value::Bool(false)) {
        "; no extra keys"
    } else {
        ""
    };
    Some(format!("{{{}{strict}}}", fields.join(", ")))
}

fn format_schema_meta(schema: &Value, note: Option<&str>, is_required: bool) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut kind = match schema.get("type") {
        Some(Value::String(kind)) => kind.clone(),
        Some(Value::Array(kinds)) => kinds
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join("|"),
        _ => String::new(),
    };
    if kind == "array" {
        if let Some(items) = schema.get("items") {
            let item_type = items.get("type").and_then(Value::as_str);
            if item_type == Some("object") {
                kind = match format_object_fields(items) {
                    Some(fields) => format!("object[] {fields}"),
                    None => "object[]".to_owned(),
                };
            } else if let Some(item_type) = item_type {
                kind = format!("{item_type}[]");
                if let Some(choices) = items.get("enum").and_then(Value::as_array) {
                    let listed = enum_values(choices);
                    if !listed.is_empty() {
                        kind.push_str(&format!(" of {}", listed.join("|")));
                    }
                }
            }
        }
    } else if kind == "object" {
        if let Some(fields) = format_object_fields(schema) {
            kind = format!("object {fields}");
        }
    }
    if !kind.is_empty() {
        parts.push(kind);
    }
    if let Some(choices) = schema.get("enum").and_then(Value::as_array) {
        let listed = enum_values(choices);
        if !listed.is_empty() {
            parts.push(format!("one of: {}", listed.join(", ")));
        }
    }
    if let Some(most) = schema
        .get("maxLength")
        .and_then(Value::as_u64)
        .filter(|most| *most <= 1000)
    {
        parts.push(format!("max {most} chars"));
    }
    if let Some(note) = note {
        parts.push(note.to_owned());
    }
    if is_required {
        parts.push("required".to_owned());
    }
    parts.join(", ")
}

fn enum_values(choices: &[Value]) -> Vec<String> {
    choices
        .iter()
        .map(|choice| match choice.as_str() {
            Some(text) => text.to_owned(),
            None => choice.to_string(),
        })
        .collect()
}

fn tool_extra_guide_doc(tool_name: &str) -> Option<&'static str> {
    match tool_name {
        "org_plan" => Some(
            "\nSupported `ops` items (* = required; `$ref` chaining: set `ref` on `group_create`, then pass `\"$<ref>\"` as `groupId` in later ops):\n\
- group_create: name* (<=80), ref (optional handle, e.g. \"team_a\" -> \"$team_a\")\n\
- group_rename: groupId* (or $ref), name* (<=80)\n\
- group_delete: groupId* (or $ref)\n\
- group_add_members / group_remove_members: groupId* (or $ref), memberId or memberIds (string[])\n\
- grant_set: projectId*, role* (viewer|contributor|lead), subjectType (member|team|group; inferred if omitted), memberId or groupId (or $ref), canApproveProduction (bool)\n\
- grant_revoke: projectId*, grantId or (subjectType + memberId|groupId)\n\
- project_request_create: kind* (create_project|attach_repo|access_project), targetProjectId (required for attach_repo/access_project), slug, name, description, defaultAccess, discoverable, repos, requestedRole, reason\n\
- project_request_cancel: requestId*, reason\n\
- project_request_approve: requestId*, decisionNote, roleOverride, addRepoRules, resolutionKind\n\
- project_request_reject: requestId*, decisionNote\n\
- repo_request_create: target*, reason\n\
- repo_request_approve / repo_request_deny: requestId*, decisionNote\n\
- invite_create: role (owner|admin|member|guest; default member), email\n\
- invite_revoke: inviteId*\n\
- member_role_set: memberId*, role* (owner|admin|member|guest)\n\
- member_remove: memberId*\n\
- project_break_glass: projectId*, reason* (>=5 chars)\n\
- shed_enroll_token_create: label (<=120), ttlSecs (60..3600)\n\
- shed_revoke: shedId*, reason\n\
- shed_revoke_member: memberId (omit to revoke all org shed tickets)\n\
- lease_takeover: projectIdentity*, holderHost*, holderName, ttlMs (5000..300000), activeRuns\n\
- device_approve / device_reject / device_revoke: deviceId*\n\
- repo_rule_add: target* (e.g. github.com/org or github.com/org/repo)\n\
- repo_rule_remove: ruleId*\n\
- git_connection_delete: connectionId*\n\
- federation_create: label* (<=128), projectBinding* ({kind, value}), allowedCaps, maxDailyWakes (1..500), ttlSecs (60..2592000)\n\
- federation_accept: inviteToken*, label* (<=128), projectBinding* ({kind, value})\n\
- federation_revoke: federationId*",
        ),
        "org_project_access" => Some(
            "\nSupported `ops` items when `op: \"plan\"` (strictly scoped to this project):\n\
- grant_set: role* (viewer|contributor|lead), subjectType (member|team|group), memberId or groupId, canApproveProduction (bool)\n\
- grant_revoke: grantId or (subjectType + memberId|groupId)",
        ),
        "project_plan" => Some(
            "\nOperation fields by `op` (* = required; `create` supports `ref`, referenced as `\"$<ref>\"` in downstream `projectId`/`targetProjectId`/`sourceProjectIds`/`orgProjectId`):\n\
- create (scope: local|org): name*, ref, folder, initGit (local); slug, description, defaultAccess (all_members|assigned_only), defaultProjectRole (viewer|contributor), discoverable, repos (org)\n\
- rename (scope: local|org): projectId* (or orgProjectId for org), name*\n\
- attach_repo / detach_repo / set_primary_repo: projectId*, repoPath/repoId, alias, primary\n\
- merge: targetProjectId*, sourceProjectIds*, stopChief\n\
- connect_org: projectId*, orgProjectId*\n\
- keep_local: projectId*\n\
- publish_org: projectId*, name, slug, description, defaultAccess (all_members|assigned_only), defaultProjectRole (viewer|contributor), discoverable, repos\n\
- org_update: orgProjectId (or projectId), name, description, defaultAccess (all_members|assigned_only), defaultProjectRole (viewer|contributor), discoverable\n\
- org_attach_repo: orgProjectId (or projectId), provider*, remoteUrl*, repoSlug*, alias, defaultBranch, isPrimary\n\
- org_detach_repo: orgProjectId (or projectId), orgRepoId*\n\
- org_archive / org_restore: orgProjectId (or projectId)",
        ),
        _ => None,
    }
}

fn format_tool_schema(tool: &Tool) -> String {
    let mut out = format!("{}: {}", tool.name, tool.description);
    if tool.properties.is_empty() {
        out.push_str("\nParameters: none");
        if let Some(extra) = tool_extra_guide_doc(&tool.name) {
            out.push_str(extra);
        }
        return out;
    }
    if tool.required.is_empty() {
        out.push_str("\nParameters:");
    } else {
        out.push_str(&format!(
            "\nParameters (required: {}):",
            tool.required.join(", ")
        ));
    }
    for (prop, schema) in &tool.properties {
        let is_required = tool.required.iter().any(|req| req == prop);
        let meta = format_schema_meta(schema, variant_note(&tool.name, prop), is_required);
        let desc = schema
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let meta = if meta.is_empty() {
            String::new()
        } else {
            format!(" ({meta})")
        };
        if desc.is_empty() {
            out.push_str(&format!("\n- {prop}{meta}"));
        } else {
            out.push_str(&format!("\n- {prop}{meta}: {desc}"));
        }
    }
    if let Some(extra) = tool_extra_guide_doc(&tool.name) {
        out.push_str(extra);
    }
    out
}

fn format_action_schema(family: &str, action: &str, tool: &Tool) -> String {
    let mut out = format!("{family} (action: \"{action}\"): {}", tool.description);
    let mut required = vec!["action".to_owned()];
    required.extend(tool.required.iter().cloned());
    out.push_str(&format!(
        "\nParameters (required: {}):",
        required.join(", ")
    ));
    out.push_str(&format!("\n- action (string, required): \"{action}\""));
    for (prop, schema) in &tool.properties {
        let is_required = tool.required.iter().any(|req| req == prop);
        let meta = format_schema_meta(schema, variant_note(&tool.name, prop), is_required);
        let desc = schema
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let meta = if meta.is_empty() {
            String::new()
        } else {
            format!(" ({meta})")
        };
        if desc.is_empty() {
            out.push_str(&format!("\n- {prop}{meta}"));
        } else {
            out.push_str(&format!("\n- {prop}{meta}: {desc}"));
        }
    }
    if let Some(extra) = tool_extra_guide_doc(&tool.name) {
        out.push_str(extra);
    }
    out
}

fn format_family_schema(family: &Family, members: &[(&str, &Tool)]) -> String {
    let mut out = format!(
        "{}: {}\nPass 'action' in arguments.",
        family.name, family.description
    );
    let shared: Vec<(&str, &Value, bool)> = match members.split_first() {
        Some(((_, first), rest)) if !rest.is_empty() => first
            .properties
            .iter()
            .filter_map(|(prop, schema)| {
                let req = first.required.iter().any(|item| item == prop);
                let all_match = rest.iter().all(|(_, other)| {
                    other.properties.get(prop) == Some(schema)
                        && other.required.iter().any(|item| item == prop) == req
                });
                all_match.then_some((prop.as_str(), schema, req))
            })
            .collect(),
        _ => Vec::new(),
    };
    if !shared.is_empty() {
        let listed: Vec<String> = shared
            .iter()
            .map(|(prop, schema, req)| {
                let star = if *req { "*" } else { "" };
                let meta = format_schema_meta(schema, None, false);
                if meta.is_empty() {
                    format!("{prop}{star}")
                } else {
                    format!("{prop}{star} ({meta})")
                }
            })
            .collect();
        out.push_str(&format!("\nShared parameters: {}", listed.join(", ")));
    }
    out.push_str("\nActions (* = required):");
    for (action, tool) in members {
        out.push_str(&format!("\n- {action}: {}", tool.description));
        let params: Vec<String> = tool
            .properties
            .iter()
            .filter(|(prop, _)| !shared.iter().any(|(common, _, _)| common == prop))
            .map(|(prop, schema)| {
                let star = if tool.required.iter().any(|req| req == prop) {
                    "*"
                } else {
                    ""
                };
                let meta = format_schema_meta(schema, variant_note(&tool.name, prop), false);
                if meta.is_empty() {
                    format!("{prop}{star}")
                } else {
                    format!("{prop}{star} ({meta})")
                }
            })
            .collect();
        if !params.is_empty() {
            out.push_str(&format!("\n  params: {}", params.join(", ")));
        }
    }
    out
}

fn describe(value: &Value) -> String {
    match value {
        Value::String(text) => format!("'{text}'"),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Null => "None".into(),
        other => other.to_string(),
    }
}
