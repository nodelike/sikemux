//! Every agent learns about Sikemux's tools a different way: a config file
//! named on the command line, a dotted override, an extension, its own home
//! directory, or for a chat the protocol itself. These are those ways; each
//! agent's `AgentOps` picks its own.
//!
//! An agent's existing MCP servers are never disturbed. Each integration either
//! adds to what the person already configured or works on a private copy of the
//! agent's home, so an agent launched outside Sikemux is unaffected.

use sikemux_process::command::Stdio;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{json, Value};
use sikemux_process::vars;

use crate::acp::schema::v1::{EnvVariable, McpServer, McpServerStdio};
use crate::agent_catalog::AgentKind;
use crate::cli::protocol::is_tool_agent_id;
use crate::launch::{homes, skills};

type EnvironmentVariable = (String, String);

const CONFIG_TIMEOUT: Duration = Duration::from_secs(5);
const TOOLS_MCP_FLAG: &str = "--tools-mcp";
const TOOLS_MCP_GATEWAY_FLAG: &str = "--gateway";
const TOOLS_MCP_NO_INSTRUCTIONS_FLAG: &str = "--no-init-instructions";
/// The tools' server name, and the one for agents whose config keys take no hyphen.
pub const TOOLS_SERVER: &str = "sikemux-tools";
const TOOLS_KEY: &str = "sikemux_tools";

/// Where an agent's Sikemux tools run from, and where Sikemux keeps what it
/// gives each agent.
pub struct Tools {
    /// The Sikemux program, run as the tools' MCP server.
    pub executable: PathBuf,
    /// Where the tools reach the core.
    pub endpoint: PathBuf,
    /// The data folder, which holds the skills library and the agents'
    /// private homes; without one agents get only the tools.
    pub data_dir: Option<PathBuf>,
}

/// What a terminal agent starts with: arguments in front of the ones its
/// launch already has, and environment for its process.
#[derive(Debug, Default)]
pub struct TerminalTools {
    pub args_prefix: Vec<String>,
    pub environment: Vec<(String, String)>,
}

impl TerminalTools {
    /// Folds these arguments into `args`, and hands back the environment.
    /// Sikemux's go first: an agent that takes a subcommand wants its options
    /// before it.
    pub fn apply(mut self, args: &mut Vec<String>) -> Vec<(String, String)> {
        self.args_prefix.append(args);
        *args = self.args_prefix;
        self.environment
    }
}

pub struct McpLaunch {
    command: String,
    args: Vec<String>,
}

/// One terminal agent's launch while its tools are set up: what the tools' server
/// is started with, and the environment its process gets.
pub struct TerminalSetup<'a> {
    pub tools: &'a Tools,
    pub agent_id: &'a str,
    pub program: &'a str,
    pub launch: McpLaunch,
    pub environment: Vec<(String, String)>,
    /// The data folder with the skills library ready in it.
    pub data_dir: Option<&'a Path>,
    pub library: Option<PathBuf>,
    pub instructions: Option<&'a str>,
}

impl TerminalSetup<'_> {
    /// Claude Code merges `--mcp-config` with the servers the person already
    /// has, so this adds the tools without hiding anything else.
    pub(crate) fn claude_args(&self) -> Result<Vec<String>, String> {
        let mut args = self.tools.claude_args(&self.launch)?;
        args.extend(skills::skill_args(self.data_dir, skills::claude_args));
        Ok(args)
    }

    pub(crate) fn codex_args(&self) -> Result<Vec<String>, String> {
        codex_args(&self.launch)
    }

    /// Pi and OMP load the tools through Sikemux's extension, which reads the
    /// server from the environment, beside the skill arguments `skills` makes.
    pub(crate) fn extension_args(
        &mut self,
        skills: impl FnOnce(Option<&Path>) -> Vec<String>,
    ) -> Result<Vec<String>, String> {
        self.environment
            .push((vars::TOOLS_MCP_COMMAND.into(), self.launch.command.clone()));
        self.environment.push((
            vars::TOOLS_MCP_ARGS.into(),
            serde_json::to_string(&self.launch.args).map_err(|error| error.to_string())?,
        ));
        let mut args = vec![
            "--extension".into(),
            self.tools.pi_extension()?.to_string_lossy().into_owned(),
        ];
        args.extend(skills(self.data_dir));
        Ok(args)
    }

    pub(crate) async fn hermes_home(&mut self) -> Result<Vec<String>, String> {
        let home = self
            .tools
            .hermes_home(
                "hermes",
                self.agent_id,
                self.program,
                Some(&self.launch),
                self.library.as_deref(),
                self.instructions.map(|text| ("cli", text)),
            )
            .await?;
        self.environment.push(home);
        Ok(Vec::new())
    }

    pub(crate) async fn grok_home(&mut self) -> Result<Vec<String>, String> {
        let home = self
            .tools
            .grok_home(
                "grok",
                self.agent_id,
                self.program,
                Some(&self.launch),
                self.library.as_deref(),
            )
            .await?;
        self.environment.extend(home);
        Ok(Vec::new())
    }

    pub(crate) fn muse_args(&self) -> Result<Vec<String>, String> {
        muse_args(&self.launch, &self.environment)
    }

    pub(crate) fn opencode_config(&mut self) -> Result<Vec<String>, String> {
        let config = opencode_config(
            skills::inherited_opencode_config().as_deref(),
            &self.launch,
            self.library
                .clone()
                .map(|library| (skills::opencode_user_paths(), library)),
        )?;
        self.environment
            .push(("OPENCODE_CONFIG_CONTENT".into(), config));
        Ok(Vec::new())
    }
}

impl Tools {
    fn mcp(&self) -> McpLaunch {
        McpLaunch {
            command: self.executable.to_string_lossy().into_owned(),
            args: vec![TOOLS_MCP_FLAG.into()],
        }
    }

    fn state_dir(&self) -> Result<PathBuf, String> {
        let data_dir = self
            .data_dir
            .as_ref()
            .ok_or("Sikemux keeps no data folder here")?;
        Ok(data_dir.join("browser"))
    }

    /// The data folder with the skills library ready in it. Without one,
    /// agents launch without Sikemux skills rather than pointed at a missing folder.
    fn skills_dir(&self) -> Option<&Path> {
        skills::ready(self.data_dir.as_deref()?)
    }

    /// What `agent_type` running `agent_program` in a terminal needs to reach
    /// the tools. Agents Sikemux does not know launch untouched.
    pub async fn terminal(
        &self,
        agent_id: &str,
        agent_type: &str,
        agent_program: &str,
        instructions: Option<&str>,
    ) -> Result<TerminalTools, String> {
        self.terminal_for_workspace(agent_id, agent_type, agent_program, instructions, true)
            .await
    }

    /// What `agent_type` running `agent_program` in a terminal needs to reach
    /// the tools, tagged with whether its project is Git-backed.
    pub async fn terminal_for_workspace(
        &self,
        agent_id: &str,
        agent_type: &str,
        agent_program: &str,
        instructions: Option<&str>,
        git: bool,
    ) -> Result<TerminalTools, String> {
        let Some(kind) = AgentKind::from_name(agent_type) else {
            return Ok(TerminalTools::default());
        };
        valid_agent_id(agent_id)?;
        let data_dir = self.skills_dir();
        let mut environment = self.base_environment(agent_id);
        environment.push((vars::PROJECT_GIT.into(), if git { "1" } else { "0" }.into()));
        let mut setup = TerminalSetup {
            tools: self,
            agent_id,
            program: agent_program,
            launch: self.mcp(),
            environment,
            data_dir,
            library: data_dir.map(crate::skills::library),
            instructions,
        };
        let args_prefix = kind.ops().terminal_tools(&mut setup).await?;
        Ok(TerminalTools {
            args_prefix,
            environment: setup.environment,
        })
    }

    /// The tools as a chat is handed them, over the protocol itself.
    pub fn chat_server(
        &self,
        agent_id: &str,
        gateway: bool,
        omit_instructions: bool,
    ) -> Result<Value, String> {
        self.chat_server_for_workspace(agent_id, gateway, omit_instructions, true, None)
    }

    /// The tools as a chat is handed them, tagged with whether its project is Git-backed
    /// and its workspace folder when known.
    pub fn chat_server_for_workspace(
        &self,
        agent_id: &str,
        gateway: bool,
        omit_instructions: bool,
        git: bool,
        cwd: Option<&Path>,
    ) -> Result<Value, String> {
        valid_agent_id(agent_id)?;
        let mut server = McpServerStdio::new(TOOLS_SERVER, absolute_command(&self.executable)?);
        let mut args = vec![TOOLS_MCP_FLAG.into()];
        if gateway {
            args.push(TOOLS_MCP_GATEWAY_FLAG.into());
        }
        if omit_instructions {
            args.push(TOOLS_MCP_NO_INSTRUCTIONS_FLAG.into());
        }
        server.args = args;
        let mut env = self.base_environment(agent_id);
        push_env(&mut env, vars::AGENT_ID, agent_id);
        push_env(&mut env, vars::PROJECT_GIT, if git { "1" } else { "0" });
        if let Some(cwd) = cwd {
            push_env(&mut env, vars::PROJECT, &cwd.to_string_lossy());
        }
        if let Ok(config_dir) = std::env::var(vars::CONFIG_DIR) {
            push_env(&mut env, vars::CONFIG_DIR, &config_dir);
        }
        server.env = env
            .into_iter()
            .map(|(name, value)| EnvVariable::new(name, value))
            .collect();
        serde_json::to_value(McpServer::Stdio(server)).map_err(|error| error.to_string())
    }

    /// Gives a chat of an agent that takes the skills library or tool instructions in a
    /// home of its own a private home holding them, since the tools reach it over the protocol.
    pub async fn chat_home(
        &self,
        agent_id: &str,
        provider: &str,
        program: &Path,
        instructions: Option<&str>,
        env: &mut BTreeMap<String, String>,
    ) {
        let library = self.skills_dir().map(crate::skills::library);
        let program = program.to_string_lossy();
        let Some(home) = AgentKind::from_name(provider).and_then(|kind| {
            kind.ops()
                .chat_home(self, agent_id, &program, library.as_deref(), instructions)
        }) else {
            return;
        };
        match home.await {
            Ok(home) => env.extend(home),
            Err(error) => {
                eprintln!("Sikemux skills are unavailable to this {provider} chat: {error}")
            }
        }
    }

    /// What the MCP server reads once the agent starts it. It inherits this
    /// through the agent's process, so it never appears in a config file.
    fn base_environment(&self, agent_id: &str) -> Vec<(String, String)> {
        vec![
            (vars::TOOLS_AGENT_ID.into(), agent_id.to_owned()),
            (
                vars::CLI_ENDPOINT.into(),
                self.endpoint.to_string_lossy().into_owned(),
            ),
        ]
    }

    /// Claude Code's `--mcp-config` takes a list, so it is written as one `=` token:
    /// given a separate one it would swallow whatever plain word came next.
    fn claude_args(&self, launch: &McpLaunch) -> Result<Vec<String>, String> {
        let directory = self.state_dir()?;
        std::fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
        let path = directory.join("claude-mcp.json");
        let document = json!({ "mcpServers": { TOOLS_SERVER: mcp_server_document(launch) } });
        let bytes =
            sikemux_base::json::to_vec_pretty(&document).map_err(|error| error.to_string())?;
        sikemux_process::files::write_atomic(&path, &bytes, false)
            .map_err(|error| error.to_string())?;
        Ok(vec![format!("--mcp-config={}", path.to_string_lossy())])
    }

    /// Pi's extension ships beside the Sikemux program: in the app bundle's
    /// resources, or the source tree's in a development build.
    pub fn pi_extension(&self) -> Result<PathBuf, String> {
        const NAME: &str = "sikemux_pi_tools.ts";
        let beside = self
            .executable
            .parent()
            .map(|folder| [folder.join("../Resources").join(NAME), folder.join(NAME)]);
        let development = cfg!(debug_assertions).then(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("resources")
                .join(NAME)
        });
        beside
            .into_iter()
            .flatten()
            .chain(development)
            .find(|path| path.is_file())
            .ok_or_else(|| "the Pi tools extension is missing".to_owned())
    }

    /// A private Hermes home for `agent_id`, kept under `host`, given the tools
    /// when `tools` names them, the skills `library`, and `(platform, instructions)`.
    pub(crate) async fn hermes_home(
        &self,
        host: &str,
        agent_id: &str,
        program: &str,
        tools: Option<&McpLaunch>,
        library: Option<&Path>,
        instructions: Option<(&str, &str)>,
    ) -> Result<(String, String), String> {
        let (variable, home, _) = self.private_home(AgentKind::Hermes, host, agent_id)?;
        let set = |key: &str, value: &str| {
            let args = ["config", "set", key, value, "--force"].map(str::to_owned);
            run_config_command(program, args.to_vec(), (variable, home.clone()), "Hermes")
        };
        if let Some(launch) = tools {
            let server = json!({
                "command": launch.command,
                "args": launch.args,
                "enabled": true,
            })
            .to_string();
            set(&format!("mcp_servers.{TOOLS_KEY}"), &server).await?;
        }
        if let Some(library) = library {
            let yaml = std::fs::read_to_string(home.join("config.yaml")).unwrap_or_default();
            let dirs = hermes_external_dirs(&yaml, library);
            if let Err(error) = set("skills.external_dirs", &dirs).await {
                eprintln!("Sikemux skills are unavailable to Hermes: {error}");
            }
        }
        if let Some((platform, instructions)) = instructions
            .map(|(platform, text)| (platform, text.trim()))
            .filter(|(_, text)| !text.is_empty())
        {
            let yaml = std::fs::read_to_string(home.join("config.yaml")).unwrap_or_default();
            let (key, value) = hermes_platform_hint(&yaml, platform, instructions);
            if let Err(error) = set(&key, &value).await {
                eprintln!("Sikemux tool instructions are unavailable to Hermes: {error}");
            }
        }
        Ok((variable.to_owned(), home.to_string_lossy().into_owned()))
    }

    /// A private Grok home for `agent_id`, kept under `host`, given the tools
    /// when `tools` names them and the skills `library`, as the variables that
    /// name it and the sign-in it shares with the person's own home.
    pub(crate) async fn grok_home(
        &self,
        host: &str,
        agent_id: &str,
        program: &str,
        tools: Option<&McpLaunch>,
        library: Option<&Path>,
    ) -> Result<Vec<(String, String)>, String> {
        let (variable, home, login) = self.private_home(AgentKind::Grok, host, agent_id)?;
        if let Some(launch) = tools {
            let mut args = ["mcp", "add", TOOLS_KEY, "--"].map(str::to_owned).to_vec();
            args.push(launch.command.clone());
            args.extend(launch.args.iter().cloned());
            run_config_command(program, args, (variable, home.clone()), "Grok").await?;
        }
        if let Some(library) = library {
            let path = home.join("config.toml");
            let config = std::fs::read_to_string(&path).unwrap_or_default();
            match grok_config(&config, library) {
                Ok(config) => std::fs::write(&path, config).map_err(|error| error.to_string())?,
                Err(error) => eprintln!("Sikemux skills are unavailable to Grok: {error}"),
            }
        }
        Ok([(variable.to_owned(), home.to_string_lossy().into_owned())]
            .into_iter()
            .chain(login)
            .collect())
    }

    /// A private copy of `kind`'s home for `agent_id`, which Sikemux can add a
    /// server to without touching the person's own config, the variable that
    /// names it, and the one that keeps its sign-in in the person's own home.
    fn private_home(
        &self,
        kind: AgentKind,
        host: &str,
        agent_id: &str,
    ) -> Result<(&'static str, PathBuf, Option<EnvironmentVariable>), String> {
        let (home, _) = homes::private(kind).ok_or("the agent keeps no private home")?;
        let destination = self.state_dir()?.join(host).join(agent_id);
        let login = homes::private_home(kind, &destination, None)?;
        Ok((home.variable, destination, login))
    }
}

fn push_env(env: &mut Vec<(String, String)>, name: &str, value: &str) {
    if value.trim().is_empty() {
        return;
    }
    if let Some((_, existing)) = env.iter_mut().find(|(key, _)| key == name) {
        *existing = value.to_owned();
    } else {
        env.push((name.to_owned(), value.to_owned()));
    }
}

fn valid_agent_id(agent_id: &str) -> Result<(), String> {
    if is_tool_agent_id(agent_id) {
        Ok(())
    } else {
        Err("invalid agent id".into())
    }
}

/// The protocol asks for an absolute path, and a development launch runs
/// through a program found on PATH.
fn absolute_command(command: &Path) -> Result<PathBuf, String> {
    if command.is_absolute() {
        return Ok(command.to_path_buf());
    }
    let name = command.to_string_lossy();
    sikemux_process::user_environment::find_executable(&name)
        .ok_or_else(|| format!("{name} is not on PATH"))
}

fn mcp_server_document(launch: &McpLaunch) -> Value {
    json!({
        "type": "stdio",
        "command": launch.command,
        "args": launch.args,
    })
}

fn codex_args(launch: &McpLaunch) -> Result<Vec<String>, String> {
    let command = serde_json::to_string(&launch.command).map_err(|error| error.to_string())?;
    let args = serde_json::to_string(&launch.args).map_err(|error| error.to_string())?;
    Ok(vec![
        "-c".into(),
        format!("mcp_servers.{TOOLS_KEY}.command={command}"),
        "-c".into(),
        format!("mcp_servers.{TOOLS_KEY}.args={args}"),
    ])
}

/// Muse adds one named server from a `-c` override to the ones it already
/// has. It starts tool servers with only the environment it is given, so the
/// server's is named in the server itself.
fn muse_args(launch: &McpLaunch, environment: &[(String, String)]) -> Result<Vec<String>, String> {
    let server = json!({
        "transport": "stdio",
        "command": launch.command,
        "args": launch.args,
        "env": environment
            .iter()
            .map(|(name, value)| (name.clone(), Value::from(value.as_str())))
            .collect::<serde_json::Map<String, Value>>(),
        "mode": "optional",
    });
    let server = serde_json::to_string(&server).map_err(|error| error.to_string())?;
    Ok(vec![
        "-c".into(),
        format!("mcpServers.{TOOLS_SERVER}={server}"),
    ])
}

fn opencode_config(
    existing: Option<&str>,
    launch: &McpLaunch,
    skills: Option<(Vec<String>, PathBuf)>,
) -> Result<String, String> {
    let mut config = match existing.map(str::trim).filter(|value| !value.is_empty()) {
        Some(existing) => serde_json::from_str::<Value>(existing)
            .map_err(|_| "invalid OPENCODE_CONFIG_CONTENT".to_owned())?,
        None => json!({}),
    };
    let root = config
        .as_object_mut()
        .ok_or("invalid OPENCODE_CONFIG_CONTENT")?;
    let mcp = root
        .entry("mcp")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or("invalid OpenCode MCP config")?;
    let mut command = vec![launch.command.clone()];
    command.extend(launch.args.iter().cloned());
    mcp.insert(
        TOOLS_KEY.into(),
        json!({ "type": "local", "command": command, "enabled": true }),
    );
    if let Some((own_paths, library)) = skills {
        skills::add_opencode_paths(&mut config, &own_paths, &library);
    }
    serde_json::to_string(&config).map_err(|error| error.to_string())
}

async fn run_config_command(
    program: &str,
    args: Vec<String>,
    home: (&str, PathBuf),
    label: &str,
) -> Result<(), String> {
    let output = tokio::time::timeout(
        CONFIG_TIMEOUT,
        sikemux_process::command::Command::into_async(
            sikemux_process::user_environment::agent_command(program),
        )
        .args(args)
        .env(home.0, home.1)
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output(),
    )
    .await
    .map_err(|_| format!("{label} tools config timed out"))?
    .map_err(|error| format!("{label} tools config failed: {error}"))?;
    if output.status.success() {
        return Ok(());
    }
    let detail = String::from_utf8_lossy(&output.stderr)
        .chars()
        .take(512)
        .collect::<String>();
    Err(format!("{label} tools config failed: {}", detail.trim()))
}

/// The `skills.external_dirs` a Hermes `config.yaml` already lists, with the
/// library added, ready for `hermes config set`.
fn hermes_external_dirs(config_yaml: &str, library: &Path) -> String {
    let mut dirs = yaml_list(config_yaml, "skills", "external_dirs");
    let library = library.to_string_lossy().into_owned();
    if !dirs.contains(&library) {
        dirs.push(library);
    }
    json!(dirs).to_string()
}

fn hermes_platform_hint(config_yaml: &str, platform: &str, instructions: &str) -> (String, String) {
    let (bare, existing) = yaml_platform_append(config_yaml, platform);
    let merged = match existing {
        Some(existing) if existing.contains(instructions) => existing,
        Some(existing) if !existing.is_empty() => format!("{existing}\n\n{instructions}"),
        _ => instructions.to_owned(),
    };
    if bare {
        (
            format!("platform_hints.{platform}"),
            json!({ "append": merged }).to_string(),
        )
    } else {
        (format!("platform_hints.{platform}.append"), merged)
    }
}

fn yaml_platform_append(text: &str, platform: &str) -> (bool, Option<String>) {
    let mut lines = text
        .lines()
        .skip_while(|line| line.trim_end() != "platform_hints:");
    if lines.next().is_none() {
        return (false, None);
    }
    let mut inside = lines
        .take_while(|line| line.is_empty() || line.starts_with(' '))
        .peekable();
    let prefix = format!("{platform}:");
    while let Some(line) = inside.next() {
        let trimmed = line.trim_start();
        let indent = line.len() - trimmed.len();
        let Some(rest) = trimmed.strip_prefix(&prefix) else {
            continue;
        };
        let rest = rest.trim();
        if !rest.is_empty() && !rest.starts_with('{') {
            return (true, Some(unquote_yaml_scalar(rest)));
        }
        for child in inside.by_ref() {
            let child_trimmed = child.trim_start();
            if !child_trimmed.is_empty() && child.len() - child_trimmed.len() <= indent {
                break;
            }
            if let Some(append) = child_trimmed.strip_prefix("append:") {
                let append = append.trim();
                if !append.is_empty() {
                    return (false, Some(unquote_yaml_scalar(append)));
                }
            }
        }
        break;
    }
    (false, None)
}

fn unquote_yaml_scalar(value: &str) -> String {
    if value.starts_with('"') && value.ends_with('"') {
        sikemux_base::json::from_str::<String>(value)
            .unwrap_or_else(|_| value.trim_matches('"').to_owned())
    } else {
        value.trim_matches('\'').to_owned()
    }
}

/// Reads `parent: { key: [...] }` from YAML in its block or flow form. Hermes
/// writes this file itself, so these two forms cover it.
fn yaml_list(text: &str, parent: &str, key: &str) -> Vec<String> {
    let mut lines = text
        .lines()
        .skip_while(|line| line.trim_end() != format!("{parent}:"));
    if lines.next().is_none() {
        return Vec::new();
    }
    let mut inside = lines.take_while(|line| line.is_empty() || line.starts_with(' '));
    let Some(line) = inside.find(|line| line.trim_start().starts_with(&format!("{key}:"))) else {
        return Vec::new();
    };
    let rest = line
        .trim_start()
        .trim_start_matches(&format!("{key}:"))
        .trim();
    let unquote = |item: &str| item.trim().trim_matches('"').trim_matches('\'').to_string();
    if let Some(flow) = rest
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
    {
        return flow
            .split(',')
            .map(unquote)
            .filter(|item| !item.is_empty())
            .collect();
    }
    inside
        .map(str::trim)
        .take_while(|line| line.starts_with("- "))
        .filter_map(|line| line.strip_prefix("- "))
        .map(unquote)
        .collect()
}

/// Grok's copied `config.toml` with the library added to `[skills] paths`.
fn grok_config(config_toml: &str, library: &Path) -> Result<String, String> {
    let mut config: toml::Table = config_toml.parse().map_err(|error| format!("{error}"))?;
    let skills = config
        .entry("skills")
        .or_insert_with(|| toml::Value::Table(toml::Table::new()));
    let skills = skills
        .as_table_mut()
        .ok_or("[skills] in config.toml is not a table")?;
    let paths = skills
        .entry("paths")
        .or_insert_with(|| toml::Value::Array(Vec::new()));
    let paths = paths
        .as_array_mut()
        .ok_or("skills.paths in config.toml is not a list")?;
    let library = toml::Value::String(library.to_string_lossy().into_owned());
    if !paths.contains(&library) {
        paths.push(library);
    }
    toml::to_string(&config).map_err(|error| error.to_string())
}

#[cfg(test)]
#[path = "tools_tests.rs"]
mod tests;
