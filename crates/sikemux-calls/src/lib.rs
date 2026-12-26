macro_rules! calls {
    ($($name:literal $marker:ident ($takes:ty) -> $gives:ty;)*) => {
        $(
            pub struct $marker;

            impl $crate::Call for $marker {
                const METHOD: &'static str = $name;
                type Params = $takes;
                type Answer = $gives;
            }
        )*
    };
}
pub(crate) use calls;

pub mod about;
pub mod account;
pub mod activity_log;
pub mod agent_accounts;
pub mod agent_sign_in;
pub mod agent_updates;
pub mod agent_view;
pub mod attachments;
pub mod attention;
pub mod baton;
pub mod board;
pub mod browser_profiles;
pub mod browser_stream;
pub mod bug_reports;
pub mod call;
pub mod chat;
pub mod chat_find;
pub mod chief;
pub mod cli_install;
pub mod codehost;
pub mod custom_agents;
pub mod custom_command;
pub mod desktop;
pub mod diagnosis;
pub mod diagrams;
pub mod drafts;
pub mod faces;
pub mod git;
pub mod harness;
pub mod host_stats;
pub mod hosts;
pub mod inbox;
pub mod landing;
pub mod launching;
pub mod layout;
pub mod lsp;
pub mod mcp_apps;
pub mod memory;
pub mod merge_projects;
pub mod messages;
pub mod model_providers;
pub mod mods;
pub mod move_agent;
pub mod names;
pub mod new_project;
pub mod notify;
pub mod open_files;
pub mod org_catalog;
pub mod outside;
pub mod params;
pub mod peer_a2a;
pub mod pictures;
pub mod playbook;
pub mod plugins;
pub mod ports;
pub mod preferences;
pub mod project_files;
pub mod project_roots;
pub mod questions;
pub mod remote;
pub mod remote_image;
pub mod saved;
pub mod saved_sessions;
pub mod seen;
pub mod send_teammate;
pub mod servers;
pub mod session;
pub mod settling;
pub mod setup;
pub mod share;
pub mod skill_library;
pub mod space_context;
pub mod spare;
pub mod ssh;
pub mod stash;
pub mod streams;
pub mod swarm_safety;
pub mod tailscale;
pub mod tasks;
pub mod themes;
pub mod triage;
pub mod triggers;
pub mod turn_state;
pub mod updates;
pub mod usage;
pub mod vault;
pub mod voice;
pub mod wallpaper;
pub mod work;
pub mod workspace;
pub mod worktree;

pub trait Call {
    const METHOD: &'static str;
    type Params;
    type Answer;
}
