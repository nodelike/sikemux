use sikemux_process::command::Stdio;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use uuid::Uuid;

use sikemux_core::cli::client::{self, attempt, Failure, Session};
use sikemux_core::cli::protocol::{
    CliClientCommand, CliCloseReason, CliEndpointDescriptor, CliOpenRequest, CliOpenTarget,
    CliServerResponse, CliTargetKind, CLI_PROTOCOL_VERSION, TOOLS_REPLY_TIMEOUT,
};
use sikemux_core::waiting;
use sikemux_process::vars;

use crate::cli_paths::endpoint_to_read;

mod a2a;
mod bug;
mod chat;
mod doctor;
mod endpoint;
mod friction;
pub mod git_credential;
mod host;
mod open;
mod org_catalog;
mod project;
mod safety;
mod shed;
mod triage;
mod work;
mod worktree;

use doctor::*;
pub use endpoint::window_open;
use endpoint::*;
use open::*;
pub use open::{current_project, project_root};

/// Starts this binary as the MCP server agents use to reach their tools, instead of the editor.
pub const TOOLS_MCP_FLAG: &str = "--tools-mcp";
pub const TOOLS_MCP_GATEWAY_FLAG: &str = "--gateway";
pub const TOOLS_MCP_NO_INSTRUCTIONS_FLAG: &str = "--no-init-instructions";
pub fn run() -> i32 {
    match run_inner() {
        Ok(code) => code,
        Err(message) => {
            sikemux_hostkit::errln!("sikemux: {message}");
            1
        }
    }
}

fn run_inner() -> Result<i32, String> {
    let mut args: Vec<String> = env::args().skip(1).collect();
    let Some((command, rest)) = args.split_first() else {
        sikemux_hostkit::out!("{}", overview());
        return Ok(0);
    };
    let command = command.as_str();
    let wants_help = rest.iter().any(|arg| arg == "-h" || arg == "--help");
    match command {
        "--version" | "-V" | "version" => {
            sikemux_hostkit::outln!("sikemux {}", env!("CARGO_PKG_VERSION"));
            return Ok(0);
        }
        "--help" | "-h" | "help" => {
            match rest.first() {
                Some(topic) => {
                    sikemux_hostkit::out!("{}", command_help(topic).ok_or_else(|| unknown(topic))?);
                }
                None => sikemux_hostkit::out!("{}", overview()),
            }
            return Ok(0);
        }
        _ if wants_help && command_help(command).is_some() => {
            sikemux_hostkit::out!("{}", command_help(command).unwrap_or_default());
            return Ok(0);
        }
        "tool" => return execute_tool(rest),
        "chat" => return chat::chat(rest),
        "worktree" => return worktree::worktree(rest),
        "project" => return project::project(rest),
        "org-catalog" => return org_catalog::org_catalog(rest),
        "git-credential" => return git_credential::git_credential(rest),
        "doctor" => return doctor(),
        "friction" => return friction::friction(rest),
        "host" => return host::host(rest),
        "a2a" => return a2a::a2a(rest),
        "bug" => return bug::bug(rest),
        "safety" => return safety::safety(rest),
        "shed" => return shed::shed(rest),
        "triage" => return triage::triage(rest),
        "work" => return work::work(rest),
        "prune-target" => return prune_target(rest),
        _ if crate::headless::COMMANDS.contains(&command) => {
            return Ok(crate::headless::run(command, rest));
        }
        "open" => {
            args.remove(0);
        }
        word if looks_like_command(word) => return Err(unknown_word(word)),
        _ => {}
    }
    let Some(open) = parse_open_args(args)? else {
        return Ok(0);
    };
    execute_open(open)
}

/// What `sikemux help` prints. The docs' CLI page is generated from it.
const HELP: &str = r#"Usage: sikemux <command> [options]
       sikemux <path[:line[:column]]>...

This host
  status       Show the core, its account and devices      [--json]
  login        Sign this host in to your Sikemux account
  logout       Take this host off your account
  plugins      Sign this host in to a plugin's service       [login PLUGIN]
  start        Start the core
  stop         Stop the core and everything it runs
  restart      Restart the core, keeping what it runs
  enable       Start the core at boot
  disable      Stop starting the core at boot
  update       Update the core to the newest release       [--on|--off]
  host         Audit this host, tune limits, and manage headless browser
               [doctor|browser]

Files and projects
  open         Open files, or folders as projects, in the app
               (the same as `sikemux <path>`)
  worktree     Sync parallel worker worktrees in a project
               [sync-all]
  project      Manage attached git repositories and folders on a project
               [repos|attach-repo|detach-repo|primary-repo|attach-folder|detach-folder]
  org-catalog  List org projects, clone catalog repos and inspect RBAC
               [list|clone|break-glass|rbac-settings]
  git-credential
               Mint short-lived credentials for org catalog repos
               [get|store|erase]

Chats
  chat         List, start, message, read and stop chats
               [list|start|send|read|stop]
  safety       Swarm governor, burn rate and global freeze
               [status|freeze|unfreeze|config|force|cancel]
  work         Inspect and steer Standing and Finite Work
               [runs|pause|resume|run-now|promote|lifecycle]
  a2a          Inspect and control same-org A2A threads and teammate trust
               [threads|control|trust|set-trust]

Troubleshooting
  doctor       Show the latest hang report
  bug          Collect scrubbed diagnostics or manage bug reports
  friction     Summarize local zero-prompt workflow friction signals
               [digest]
  triage       Hand Sikemux's logs to your own agent to find what is wrong
  tool         Call one of Sikemux's agent tools
  core         Run the core in the foreground, as the service does
  shed         Enroll and run a self-hosted Org Shed host
               [enroll|run|drain|status|doctor]

  help [command], -h, --help    Show help
  version, -V, --version        Show the version

To open a file named like a command, write ./name.
"#;

fn overview() -> String {
    format!("Sikemux {}\n\n{HELP}", env!("CARGO_PKG_VERSION"))
}

fn command_help(command: &str) -> Option<&'static str> {
    Some(match command {
        "status" => "Usage: sikemux status [--json]\n\nShows whether the core is running, whether it starts at boot, the account this\nhost is signed in to and its devices. Exits with 3 while the core is not running.\n--json prints the same as one JSON object.\n",
        "login" => "Usage: sikemux login\n\nSigns this host in to your Sikemux account without a browser: it prints a code to\nenter at app.sikemux.com or in Sikemux on your phone. Then your devices and hosts\non the account reach it with nothing more to set up. On a signed Mac, sign in from\nSikemux's window or run `sudo sikemux login` so agents cannot change the account.\n",
        "logout" => "Usage: sikemux logout\n\nTakes this host off your account. Devices already paired stay paired. On a signed\nMac, sign out from Sikemux's window or run `sudo sikemux logout`.\n",
        "plugins" => "Usage: sikemux plugins login PLUGIN\n\nSigns this host in to a plugin's service, such as linear, jira, bitbucket or vercel,\nso its agents can use it. It prints a link to open in a browser on any machine. A\nbrowser on another machine then lands on a page that does not load; paste that\npage's address back here to finish.\n",
        "start" => "Usage: sikemux start\n\nStarts the core, through the service that starts it at boot when there is one.\n",
        "stop" => "Usage: sikemux stop\n\nStops the core and the terminals and agents it runs. Its chats stay open asleep,\nto start again on their saved conversations when you open or write to one. A\ncore set to start at boot stays stopped until `sikemux start` or the next boot.\n",
        "restart" => "Usage: sikemux restart\n\nRestarts the core from its binary, so an updated sikemux takes over, the way an\nupdate does: its terminals and agents keep running through it. A chat in the\nmiddle of a request holds the restart until it can hand its agent over. To end\neverything instead, use `sikemux stop`.\n",
        "enable" => "Usage: sikemux enable\n\nStarts the core at boot and again if it crashes: a systemd user service on Linux,\na LaunchAgent on macOS. On Linux, `loginctl enable-linger` keeps it running\nafter you log out.\n",
        "disable" => "Usage: sikemux disable\n\nStops starting the core at boot. The core keeps running until `sikemux stop`.\n",
        "update" => "Usage: sikemux update [--on | --off]\n\nOn a Linux host, installs the newest signed release on its channel, stable or\nnightly, and restarts the core into it, keeping its terminals and chats. The\nhost also does this by itself once no chat is in a turn. Only you can turn that\noff or back on, so agents cannot: from the host's ⋯ in Sikemux, or with\n`sudo sikemux update --off` or `--on`. While updates are off, nothing installs,\nnot even with `sikemux update`.\n",
        "open" => "Usage: sikemux open [--wait] [--project DIR] <path[:line[:column]]>...\n       sikemux <path[:line[:column]]>...\n\nOpens files, or folders as projects, in the app, starting it when needed.\nLINE and COLUMN are one-based.\n\n  -w, --wait         Wait until every opened file tab is closed\n  -p, --project DIR  Open files that belong to no project in this one\n",
        "doctor" => "Usage: sikemux doctor\n\nShows the latest reports Sikemux wrote when its window stopped answering or a\nprocess panicked, and where the rest of them are. It reads them from disk, so it\nworks while the app is stuck or gone.\n",
        "host" => "Usage: sikemux host doctor [--smoke] [--self-test] [--json]\n       sikemux host doctor --tune [--dry-run] [--yes] [--json]\n       sikemux host browser status [--json]\n       sikemux host browser restart [--json]\n       sikemux host browser install [--yes] [--dry-run] [--channel stable|nightly] [--version VER]\n\nRuns read-only readiness checks on this host, tests or manages the standalone\nheadless Linux browser companion (`sikemux-browserd`), and optionally tunes\nbenign always-on Linux kernel and sleep limits.\n\n  --smoke      Run the compact 5-check post-install verification table\n  --self-test  Run an offline WebKitGTK + Xvfb smoke check via sikemux-browserd\n  --json       Print the report or status as JSON\n  --tune       Opt in to applying benign always-on Linux limits (sysctl drop-in,\n               systemd linger, headless sleep masking) with rollback commands;\n               never modifies sudoers or disables AppArmor\n  --dry-run    Print the --tune or browser install plan without applying changes\n  -y, --yes    Apply --tune or browser install changes without prompting\n",
        "bug" => "Usage: sikemux bug diagnose [--previous]\n       sikemux bug pending\n       sikemux bug submit (--approval ID | --title TEXT --body TEXT) [--area AREA] [--no-diagnostics] [--credit HANDLE]\n       sikemux bug cancel ID [--reason TEXT]\n\nCollects pre-scrubbed Sikemux diagnostics or manages pending bug reports.\n",
        "friction" => "Usage: sikemux friction digest [--window 7d | --days N] [--data-dir PATH] [--json]\n\nPrints a local summary of zero-prompt workflow friction signals (work reopens,\ncheck overrides, ask rubber-stamps, browser takeovers, Work -> Chat bounces,\nexecutor switches, baton hops, and abandoned drafts) from this host's SQLite\nWork Graph and Evolution Ledger.\n\n  -w, --window 7d    Lookback window in days (default: 7d)\n  --days N           Lookback window as an integer number of days\n  --data-dir PATH    Override the Sikemux core data directory\n  --json             Print the digest as JSON\n",
        "worktree" => "Usage: sikemux worktree sync-all [PROJECT] [--skip-dirty] [--include-busy] [--fetch]\n\nSyncs all active worker worktrees in a project onto the latest base branch or snapshot source.\n",
        "project" => "Usage: sikemux project repos [--project DIR]\n       sikemux project attach-repo PATH [--project DIR] [--name NAME] [--primary]\n       sikemux project detach-repo REPO [--project DIR]\n       sikemux project primary-repo REPO [--project DIR]\n       sikemux project attach-folder PATH [--project DIR] [--name NAME]\n       sikemux project detach-folder FOLDER [--project DIR]\n\nLists, attaches, detaches, or promotes git repositories and local folders on a project.\n",
        "org-catalog" => "Usage: sikemux org-catalog list --org ORG_ID\n       sikemux org-catalog sync [--org ORG_ID]\n       sikemux org-catalog clone --org ORG_ID --project PROJECT_ID [--repo ALIAS | --repo-id ID] [--space SPACE] [--dir PATH]\n       sikemux org-catalog link-repo --project LOCAL_PROJECT_ID --repo-id ORG_REPO_ID [--path PATH | --scan]\n       sikemux org-catalog scan-and-link --root DIR [--org ORG_ID] [--max-depth N] [--dry-run]\n       sikemux org-catalog connect-project --local-project LOCAL_PROJECT_ID --org ORG_ID --project ORG_PROJECT_ID\n       sikemux org-catalog keep-local --project LOCAL_PROJECT_ID\n       sikemux org-catalog break-glass --org ORG_ID --project PROJECT_ID --reason TEXT\n       sikemux org-catalog rbac-settings --org ORG_ID [--project-creation POLICY] [--bitbucket-local-mode MODE]\n       sikemux org-catalog requests --org ORG_ID [--status STATUS] [--kind KIND] [--mine]\n       sikemux org-catalog approve-request --org ORG_ID --request REQUEST_ID [--resolution-kind KIND] [--target-project PROJECT_ID] [--name NAME] [--slug SLUG] [--description TEXT] [--default-access ACCESS] [--discoverable] [--repos-json JSON] [--role ROLE] [--add-repo-rules] [--note TEXT]\n       sikemux org-catalog reject-request --org ORG_ID --request REQUEST_ID [--note TEXT]\n\nLists your org's project catalog, clones or links repo-backed projects with\nautomatic short-lived Git credentials, detaches archived/revoked projects as\npersonal local copies, performs audited break-glass joins, manages incoming\norg project requests, or inspects and updates org RBAC settings.\n",
        "git-credential" => "Usage: sikemux git-credential [--org ORG_ID] [--project PROJECT_ID] [--repo ALIAS | --repo-id ID] [--delivery-path local|shed] [--device-id ID] [get|store|erase]\n\nGit credential helper for Sikemux org catalog repositories. Reads Git's\ncredential request from stdin and emits a short-lived, repo-scoped HTTPS token\nwithout storing secrets on disk. Also works when invoked as git-credential-sikemux.\n",
        "safety" => "Usage: sikemux safety status\n       sikemux safety freeze [--local-only] [--keep-queued] [--reason TEXT]\n       sikemux safety unfreeze [--local-only] [--reset-spend] [--raise-limit USD]\n       sikemux safety config [--max-workers N] [--warn USD] [--limit USD]\n       sikemux safety force QUEUED_ID\n       sikemux safety cancel QUEUED_ID\n\nInspects the RAM spawn governor and live burn rate, freezes or resumes all\nrunning agents across projects and linked hosts, and adjusts safety caps.\n",
        "work" => "Usage: sikemux work runs WORK_ID [--project DIR] [--limit N] [--before RUN_ID] [--filter all|escalated|failed]\n       sikemux work pause WORK_ID [--project DIR] [--reason TEXT]\n       sikemux work resume WORK_ID [--project DIR] [--reason TEXT]\n       sikemux work run-now WORK_ID [--project DIR] [--prompt TEXT]\n       sikemux work promote WORK_ID RUN_ID [--project DIR] [--title TEXT] [--details TEXT]\n       sikemux work lifecycle WORK_ID finite|standing [--project DIR] [--reason TEXT]\n       sikemux work approve-batch CALL_ID... [--note TEXT]\n       sikemux work decline-batch CALL_ID... [--note TEXT]\n\nInspects sidecar runs, pauses or resumes standing works, triggers a manual run,\npromotes a run into a finite child work, switches a work between finite and\nstanding lifecycles, or resolves a homogeneous batch of pending approvals.\n",
        "a2a" => "Usage: sikemux a2a threads [--project DIR] [--org ORG_ID] [--include-closed]\n       sikemux a2a feed THREAD_ID [--before CURSOR] [--turns N]\n       sikemux a2a reply THREAD_ID TEXT...\n       sikemux a2a stop THREAD_ID\n       sikemux a2a control THREAD_ID pause|resume|close|escalate\n       sikemux a2a trust [--org ORG_ID]\n       sikemux a2a set-trust ORG_ID MEMBER pending|pull_only|direct_chief|direct_worker|paused|revoked [--name NAME]\n\nInspects and controls same-org bounded agent-to-agent (A2A) threads and\nper-teammate trust levels on this host.\n",
        "chat" => "Usage: sikemux chat list [--all]\n       sikemux chat start PROJECT MESSAGE [--title TASK] [--agent NAME] [--model NAME] [--wait]\n       sikemux chat send CHAT MESSAGE [--wait]\n       sikemux chat read CHAT\n       sikemux chat stop CHAT\n\nDrives Sikemux's chats from a terminal or a script. PROJECT is a project's name\nor folder, or . for the one that holds this folder. CHAT is a chat's name or id.\nA MESSAGE of - is read from stdin. A busy chat gets a message as its next turn.\n\nThe first time, outside an agent's terminal, it asks you to allow this terminal in\nSikemux, with read-only or full access, and keeps the sign-in for 30 days. In an\nagent's terminal it acts as that agent instead.\n\n  --all         List chats in every project, not only this folder's\n  --agent NAME  Start this agent, such as claude or codex\n  --model NAME  Start it on this model\n  --title TASK  Name the task in a few words; an agent's terminal needs it\n  -w, --wait    Wait for the chat's turn to end, then print what it said\n  --json        Print the answer as JSON\n\nExits with 1 when the chat stopped.\n",
        "triage" => "Usage: sikemux triage [--agent claude|codex] [--print]\n\nGathers the end of Sikemux's logs and its latest crash and hang reports, with\ntokens, keys, email addresses and your home folder taken out, into a private\ntemporary folder. Then it starts Claude Code, or Codex, in this terminal with a\nplaybook for finding what went wrong. It asks you what happened, reads the logs\nand Sikemux's source for your version, and asks before it fixes or posts anything.\n\n  --agent NAME  Start claude or codex, rather than the first one on PATH\n  --print       Only gather, then print the folder and the prompt to give an agent\n",
        "tool" => "Usage: sikemux tool METHOD [JSON_PARAMS]\n\nCalls one of the tools Sikemux gives agents by its method, such as\nbrowser.navigate, as the agent in this terminal.\n",
        "core" => "Usage: sikemux core [--socket PATH] [--cli-endpoint PATH] [--data-dir PATH]\n\nRuns the core in the foreground. The service and the app start it this way; to\nmanage it, use `sikemux start`, `stop` and `status` instead.\n",
        "shed" => "Usage: sikemux shed enroll --org-id ORG_ID [--org-name NAME] [--name NAME] [--api-url URL] [--health-bind ADDR] [--data-dir PATH] [--json]\n       sikemux shed run [--data-dir PATH] [--socket PATH] [--cli-endpoint PATH] [--org-id ORG_ID] [--health-bind ADDR]\n       sikemux shed drain [--data-dir PATH] [--socket PATH] [--json]\n       sikemux shed status [--data-dir PATH] [--socket PATH] [--json]\n       sikemux shed doctor [--data-dir PATH] [--json]\n\nEnrolls, runs, inspects, drains, and verifies a self-hosted Org Shed core in\nyour own VPC or on-prem infrastructure. An Org Shed runs with personal scopes\nhard-disabled and serves /healthz and /readyz probes.\n",
        _ => return None,
    })
}

/// A bare lowercase word that is not a file here was meant as a command.
fn looks_like_command(word: &str) -> bool {
    !word.is_empty()
        && word.chars().all(|c| c.is_ascii_lowercase() || c == '-')
        && !Path::new(word).exists()
}

fn unknown_word(word: &str) -> String {
    format!("no command or file named {word}; run `sikemux help` for the commands")
}

fn unknown(word: &str) -> String {
    format!("no command named {word}; run `sikemux help` for the list")
}

fn prune_target(args: &[String]) -> Result<i32, String> {
    let mut throttled = false;
    let mut dry_run = false;
    let mut target: Option<PathBuf> = None;
    for arg in args {
        match arg.as_str() {
            "--throttled" => throttled = true,
            "--dry-run" => dry_run = true,
            value if value.starts_with("--") => {
                return Err(format!("unknown option for prune-target: {value}"));
            }
            value if target.is_none() => target = Some(PathBuf::from(value)),
            value => return Err(format!("unexpected argument for prune-target: {value}")),
        }
    }
    let target = target.unwrap_or_else(|| PathBuf::from("target"));
    let Some(freed) =
        sikemux_core::server::worktree::stale_builds::prune_target(&target, throttled, dry_run)
    else {
        return Ok(0);
    };
    let verb = if dry_run { "Would free" } else { "Freed" };
    sikemux_hostkit::outln!(
        "{verb} {:.1} GB from {}",
        freed as f64 / (1024.0 * 1024.0 * 1024.0),
        target.display()
    );
    Ok(0)
}

fn execute_tool(args: &[String]) -> Result<i32, String> {
    let (Some(method), params, None) = (args.first(), args.get(1), args.get(2)) else {
        return Err("usage: sikemux tool METHOD [JSON_PARAMS]".into());
    };
    let params = params
        .map(|value| serde_json::from_str(value))
        .transpose()
        .map_err(|_| "invalid JSON params")?
        .unwrap_or(serde_json::json!({}));
    let agent_id = env::var(vars::AGENT_ID).ok();
    let value = attempt(
        &endpoint_to_read()?,
        &current_project()?,
        agent_id.as_deref(),
        method,
        &params,
        TOOLS_REPLY_TIMEOUT,
    )
    .map_err(|(Failure::NotSent(message) | Failure::Sent(message))| message)?;
    sikemux_hostkit::outln!("{value}");
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::Ipv4Addr;

    use sikemux_core::cli::client::STALE_ENDPOINT;
    use sikemux_core::cli::protocol::CliClientHello;

    fn answer_hello_with(token: &'static str) -> CliEndpointDescriptor {
        let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut hello = String::new();
            BufReader::new(&stream).read_line(&mut hello).unwrap();
            let Ok(CliClientHello::Hello { nonce, .. }) = serde_json::from_str(&hello) else {
                panic!("the client did not open with a hello: {hello}");
            };
            let proof = sikemux_core::cli::auth::server_proof(token, port, &nonce);
            let mut reply = serde_json::to_vec(&CliServerResponse::Hello { proof }).unwrap();
            reply.push(b'\n');
            (&stream).write_all(&reply).unwrap();
        });
        CliEndpointDescriptor {
            protocol: CLI_PROTOCOL_VERSION,
            pid: 1,
            port,
            token: "endpoint-token".into(),
            version: "test".into(),
        }
    }

    #[test]
    fn only_a_server_holding_the_endpoint_token_gets_a_session() {
        assert!(session(&answer_hello_with("endpoint-token")).is_ok());
        assert_eq!(
            session(&answer_hello_with("squatter-token"))
                .err()
                .as_deref(),
            Some(STALE_ENDPOINT)
        );
    }

    #[test]
    fn parses_one_based_locations_into_zero_based_positions() {
        assert_eq!(
            split_location("src/main.rs:42:8").unwrap(),
            ("src/main.rs", Some(41), Some(7))
        );
        assert_eq!(
            split_location("src/main.rs:42").unwrap(),
            ("src/main.rs", Some(41), None)
        );
        assert_eq!(
            split_location(r"C:\repo\main.rs:42:8").unwrap(),
            (r"C:\repo\main.rs", Some(41), Some(7))
        );
        assert_eq!(
            split_location("notes:today.md").unwrap(),
            ("notes:today.md", None, None)
        );
        assert!(split_location("src/main.rs:0").is_err());
    }

    #[test]
    fn exact_colon_filename_wins_before_location_parsing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("report:12");
        fs::write(&path, "ok").unwrap();
        let target = resolve_target("report:12", dir.path(), None, 0).unwrap();
        assert_eq!(
            Path::new(&target.path),
            sikemux_process::files::real_path(path).unwrap()
        );
        assert_eq!(target.line, None);
    }

    #[test]
    fn nearest_git_root_becomes_project_root() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join(".git")).unwrap();
        fs::create_dir(dir.path().join("src")).unwrap();
        let file = dir.path().join("src/main.rs");
        fs::write(&file, "fn main() {}").unwrap();
        let target = resolve_target(
            file.to_str().unwrap(),
            dir.path().join("src").as_path(),
            None,
            0,
        )
        .unwrap();
        assert_eq!(
            Path::new(&target.project_root),
            sikemux_process::files::real_path(dir.path()).unwrap()
        );
    }

    #[test]
    fn doctor_names_the_latest_hang_and_where_its_stacks_are() {
        let reports = [
            crate::hang_reports::HangReportSummary {
                directory: "/autopsy/hang-20260918-142233-471".to_owned(),
                report: "/autopsy/hang-20260918-142233-471/report.json".to_owned(),
                captured_at: "2026-09-18T14:22:33.471Z".to_owned(),
                captured_at_ms: 1_789_000_000_000,
                delay_ms: 4_200,
                summary: "ui froze for 4.2s · focus editor".to_owned(),
                stacks: vec!["/autopsy/hang-20260918-142233-471/webcontent.sample.txt".to_owned()],
            },
            crate::hang_reports::HangReportSummary {
                directory: "/autopsy/hang-20260918-140000-000".to_owned(),
                report: "/autopsy/hang-20260918-140000-000/report.json".to_owned(),
                captured_at: "2026-09-18T14:00:00.000Z".to_owned(),
                captured_at_ms: 1_788_000_000_000,
                delay_ms: 2_500,
                summary: "ui froze for 2.5s".to_owned(),
                stacks: Vec::new(),
            },
        ];

        let rendered = doctor_report(Path::new("/autopsy"), &[], &reports);
        assert!(rendered.contains("Latest hang 2026-09-18T14:22:33.471Z"));
        assert!(rendered.contains("ui froze for 4.2s · focus editor"));
        assert!(rendered.contains("report /autopsy/hang-20260918-142233-471/report.json"));
        assert!(rendered.contains("stack  /autopsy/hang-20260918-142233-471/webcontent.sample.txt"));
        assert!(rendered.contains("Earlier hangs"));
        assert!(rendered.contains("2026-09-18T14:00:00.000Z ui froze for 2.5s"));
    }
}
