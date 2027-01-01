//! The environment variables Sikemux sets for the programs it starts.

/// The folder of the hooks the core hands agents.
pub const AGENT_HOOKS: &str = "SIKEMUX_AGENT_HOOKS";
/// The folder of the skills library an agent reads.
pub const SKILLS_DIR: &str = "SIKEMUX_SKILLS_DIR";
/// The socket of a core other than the usual one.
pub const CORE_SOCKET: &str = "SIKEMUX_CORE_SOCKET";
/// The accounts server of a build pointed at another.
pub const API_URL: &str = "SIKEMUX_API_URL";
pub const AGENT_ID: &str = "SIKEMUX_AGENT_ID";
pub const AGENT_TYPE: &str = "SIKEMUX_AGENT_TYPE";
pub const TOOLS_AGENT_ID: &str = "SIKEMUX_TOOLS_AGENT_ID";
pub const TOOLS_TOKEN: &str = "SIKEMUX_TOOLS_TOKEN";
pub const CLI_ENDPOINT: &str = "SIKEMUX_CLI_ENDPOINT";
pub const CONFIG_DIR: &str = "SIKEMUX_CONFIG_DIR";
/// The file listing the person's own ACP agents, in place of `custom-agents.json` in the config folder.
pub const CUSTOM_AGENTS_PATH: &str = "SIKEMUX_CUSTOM_AGENTS_PATH";
/// Set when the app opens, it opens its window without coming in front of the app in use.
pub const LAUNCH_BEHIND: &str = "SIKEMUX_LAUNCH_BEHIND";
pub const CLI_ENDPOINT_PUBLISH: &str = "SIKEMUX_CLI_ENDPOINT_PUBLISH";
pub const REAL_GIT: &str = "SIKEMUX_REAL_GIT";
/// Set for what a build runs while it holds its turn, so a build it starts does not wait for one.
pub const BUILD_TURN: &str = "SIKEMUX_BUILD_TURN";
/// `final` puts a heavy command ahead of others waiting, as a check before a commit; `normal`
/// makes one the project marks final wait as any other.
pub const PRIORITY: &str = "SIKEMUX_PRIORITY";
pub const USER_ZDOTDIR: &str = "SIKEMUX_USER_ZDOTDIR";
/// Set on an agent whose repository's remote has an identity of the agents' own, for its shell
/// to drop [`PERSON_GITHUB_TOKENS`] again after the person's startup files set them.
pub const GITHUB_TOKENS_WITHHELD: &str = "SIKEMUX_GITHUB_TOKENS_WITHHELD";
pub const PERSON_GITHUB_TOKENS: [&str; 4] = [
    "GH_TOKEN",
    "GITHUB_TOKEN",
    "GH_ENTERPRISE_TOKEN",
    "GITHUB_ENTERPRISE_TOKEN",
];
/// Set on the git the core starts to forward a push, naming the credential that push may have.
pub const PUSH_GRANT: &str = "SIKEMUX_PUSH_GRANT";
pub const PROJECT: &str = "SIKEMUX_PROJECT";
/// Whether the agent's project has a Git repository attached (`"1"` or `"0"`).
pub const PROJECT_GIT: &str = "SIKEMUX_PROJECT_GIT";
pub const SHELL: &str = "SIKEMUX_SHELL";
pub const TOOLS_MCP_COMMAND: &str = "SIKEMUX_TOOLS_MCP_COMMAND";
pub const PI_EXTENSION: &str = "SIKEMUX_PI_EXTENSION";
pub const PI_PERMISSIONS: &str = "SIKEMUX_PI_PERMISSIONS";
pub const TOOLS_MCP_ARGS: &str = "SIKEMUX_TOOLS_MCP_ARGS";
pub const TASK_EXECUTION_ID: &str = "SIKEMUX_TASK_EXECUTION_ID";
pub const TASK_TERMINAL_KEY: &str = "SIKEMUX_TASK_TERMINAL_KEY";
pub const TASK_ID: &str = "SIKEMUX_TASK_ID";
pub const TASK_SOURCE: &str = "SIKEMUX_TASK_SOURCE";
pub const VERSION: &str = "SIKEMUX_VERSION";
pub const SESSION_ID: &str = "SIKEMUX_SESSION_ID";
pub const SESSION_NAME: &str = "SIKEMUX_SESSION_NAME";
pub const SESSION_KIND: &str = "SIKEMUX_SESSION_KIND";
pub const WINDOW_ID: &str = "SIKEMUX_WINDOW_ID";
pub const PANE_ID: &str = "SIKEMUX_PANE_ID";
pub const BIN_PATH: &str = "SIKEMUX_BIN_PATH";
pub const SHELL_INTEGRATION: &str = "SIKEMUX_SHELL_INTEGRATION";
/// `path` in a sandbox's own environment: agent CLIs are looked up only on the PATH it was
/// started with, never in the person's login shell or the folders installers use.
pub const AGENT_SEARCH: &str = "SIKEMUX_AGENT_SEARCH";
/// Set to a truthy value (`1`, `true`, `yes`, `on`) to disable local inference runner
/// discovery (`local-models.d` manifests and loopback port probing).
pub const DISABLE_LOCAL_MODEL_DISCOVERY: &str = "SIKEMUX_DISABLE_LOCAL_MODEL_DISCOVERY";

/// The Claude home of the agent session that started this process. No agent, terminal or task
/// Sikemux starts inherits it; an account's profile sets its own again.
pub const CLAUDE_HOME: &str = "CLAUDE_CONFIG_DIR";

/// The folder of the added Antigravity account an agent runs on.
pub const ANTIGRAVITY_HOME: &str = "SIKEMUX_ANTIGRAVITY_HOME";

/// Keeps Antigravity's sign-in in its folder rather than the macOS keychain.
pub const ANTIGRAVITY_FILE_STORE: &str = "AGY_CLI_FORCE_FILE_TOKEN_STORAGE";

/// The caller a headless Claude Code names on its requests. Plans count the SDK's own names
/// (`sdk-ts`, `sdk-cli`) against the 5-hour limit about twice as fast: anthropics/claude-code#97074.
pub const CLAUDE_ENTRYPOINT: (&str, &str) = ("CLAUDE_CODE_ENTRYPOINT", "sikemux");

/// What the agent session that started this process set for its own programs, which no agent,
/// terminal or task Sikemux starts may inherit: Claude Code's session markers, which turn a new
/// agent's transcript saving off and hand it the session's messaging socket, its Claude home, and
/// Sikemux's names for that session's agent, which Sikemux sets afresh for each program. Claude
/// Code's own settings, such as `CLAUDE_CODE_USE_BEDROCK`, are the person's and go through.
pub const LAUNCHING_SESSION: [&str; 24] = [
    "CLAUDECODE",
    "CLAUDE_CODE_CHILD_SESSION",
    "CLAUDE_CODE_ENTRYPOINT",
    "CLAUDE_CODE_EXECPATH",
    "CLAUDE_CODE_MESSAGING_SOCKET",
    "CLAUDE_CODE_MESSAGING_TOKEN",
    "CLAUDE_CODE_SESSION_ID",
    "CLAUDE_CODE_TMPDIR",
    "CLAUDE_EFFORT",
    "CLAUDE_PID",
    CLAUDE_HOME,
    ANTIGRAVITY_HOME,
    AGENT_ID,
    AGENT_TYPE,
    AGENT_HOOKS,
    TOOLS_AGENT_ID,
    TOOLS_TOKEN,
    CLI_ENDPOINT,
    SKILLS_DIR,
    REAL_GIT,
    BUILD_TURN,
    GITHUB_TOKENS_WITHHELD,
    PUSH_GRANT,
    PROJECT_GIT,
];

/// What the Linux AppImage sets so its own copies of GTK, GLib and GStreamer find their parts.
/// A program the person runs would load the AppImage's parts with them, or open its windows
/// through X11, so no terminal, agent or task Sikemux starts inherits them.
pub const APPIMAGE_RUNTIME: [&str; 16] = [
    "APPDIR",
    "GDK_BACKEND",
    "GDK_PIXBUF_MODULE_FILE",
    "GIO_MODULE_DIR",
    "GI_TYPELIB_PATH",
    "GSETTINGS_SCHEMA_DIR",
    "GST_PLUGIN_PATH_1_0",
    "GST_PLUGIN_SCANNER_1_0",
    "GST_PLUGIN_SYSTEM_PATH_1_0",
    "GST_PTP_HELPER_1_0",
    "GST_REGISTRY_REUSE_PLUGIN_SCANNER",
    "GTK_DATA_PREFIX",
    "GTK_EXE_PREFIX",
    "GTK_IM_MODULE_FILE",
    "GTK_PATH",
    "GTK_THEME",
];

/// Removed from every terminal before its own are set, so none inherits the
/// identity of the terminal the app was started from.
pub const OPTIONAL_PTY_ENV: &[&str] = &[
    "GPUI_X11_SCALE_FACTOR",
    SHELL,
    SESSION_ID,
    SESSION_NAME,
    SESSION_KIND,
    PROJECT,
    WINDOW_ID,
    PANE_ID,
    AGENT_ID,
    AGENT_TYPE,
    BIN_PATH,
    CORE_SOCKET,
    CLI_ENDPOINT,
    CLI_ENDPOINT_PUBLISH,
    SHELL_INTEGRATION,
    TASK_EXECUTION_ID,
    TASK_TERMINAL_KEY,
    TASK_ID,
    TASK_SOURCE,
    TOOLS_MCP_COMMAND,
    TOOLS_MCP_ARGS,
    TOOLS_AGENT_ID,
    TOOLS_TOKEN,
];
