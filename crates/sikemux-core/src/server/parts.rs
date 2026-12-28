//! What each feature of the core keeps for as long as the core runs, and how the rest reads it:
//! `core.boards()`, never a field.

use super::connection::ClientId as GoneClient;
use super::part::Part;
use crate::server::board_state::BoardParts;
use crate::server::chat_state::ChatParts;
use crate::server::remote_state::RemoteParts;
use crate::server::repo_state::RepoParts;
use crate::server::serving::ServeParts;
use crate::server::workspace_state::WorkspaceParts;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use tokio::task::JoinHandle;

use tokio::sync::Notify;

use super::{streams, themes, ServerConfig};

use super::{
    action_mandate, agent_vault, auto_classifier, batons, bug_reports, chief, device_view,
    egress_proxy, evidence_gate, finished, git, goal_summary, goals, harness, headless_browser,
    hooks, host_mode, host_stats, hosts, inbox, intake, layout, lifecycle, line, m365, mail,
    mcp_discovery, mcp_export, memory, mods, notch, now, org_catalog, org_ops, outside, pictures,
    pins, project_cards, project_mgmt, remote_image, saas_ingest, session_watch, settling, space,
    spare, stalls, swarm_safety, tailscale, tasks, tool_wal, tools, triggers, updates, voice,
    work_graph, Core,
};

pub(crate) struct Fields {
    pub(super) config: ServerConfig,
    pub(super) manifest_folder: Mutex<Option<PathBuf>>,
    /// Rings when a window opens, so the day's usage counts it at once.
    pub(super) usage_wake: Notify,
    /// Watches the SSH config once a client has listed its hosts.
    pub(super) ssh_watch: OnceLock<Option<super::watch_hub::WatchHandle>>,
    /// Answers in parts on the connections that asked for them.
    pub(super) streams: streams::Streams,
    pub(super) look: themes::Look,
    pub(super) harness: harness::Harness,
    pub(super) headless_browser: headless_browser::HeadlessBrowser,
    pub(super) tools: Mutex<Option<tools::ToolEndpoint>>,
    /// Programs Sikemux did not start that the person lets drive its chats.
    pub(super) outside: outside::Outside,
    pub(super) hooks: hooks::Hooks,
    pub(super) settling: settling::Settling,
    pub(super) stalls: stalls::Stalls,
    pub(super) lifecycle: lifecycle::Lifecycle,
    pub(super) pins: pins::Pins,
    /// Builds agents start, taking turns.
    pub(super) line: line::Line,
    pub(super) session_watch: session_watch::SessionWatch,
    pub(super) device_view: device_view::DeviceViews,
    pub(super) host_watch: host_stats::HostWatch,
    pub(super) goal_summaries: goal_summary::Summaries,
    pub(super) goals: goals::Goals,
    pub(super) mail: mail::Mail,
    pub(super) m365: m365::M365,
    pub(super) memory: memory::Memory,
    pub(super) triggers: triggers::Triggers,
    pub(super) pictures: pictures::Pictures,
    pub(super) spares: spare::Spares,
    pub(super) updates: updates::Updates,
    pub(super) remote_images: remote_image::RemoteImages,
    pub(super) tasks: tasks::Tasks,
    pub(super) git: git::Projects,
    pub(super) layouts: layout::Layouts,
    pub(super) inbox: inbox::Turns,
    /// Hosts linked with this one, and the agents of teams shared with them.
    pub(super) hosts: hosts::Hosts,
    pub(super) tailscale: tailscale::Tailscale,
    pub(super) mods: mods::Mods,
    pub(super) notch: notch::Notch,
    pub(super) chiefs: chief::Chiefs,
    pub(super) now: now::Now,
    pub(super) finishing: finished::Finishing,
    pub(super) peer: super::peer::Peer,
    pub(super) agent_vault: agent_vault::AgentVault,
    pub(super) bug_reports: bug_reports::BugReports,
    pub(super) space: space::SharedSpace,
    pub(super) batons: batons::Batons,
    pub(super) project_cards: project_cards::ProjectCards,
    pub(super) swarm_safety: swarm_safety::SwarmSafety,
    pub(super) auto_classifier: auto_classifier::AutoClassifier,
    pub(super) action_mandates: action_mandate::ActionMandates,
    pub(super) egress_proxy: egress_proxy::EgressProxy,
    pub(super) voice: voice::Voice,
    pub(super) host_mode: host_mode::HostModeState,
    pub(super) leases: hosts::lease::LeaseStore,
    pub(super) tool_wal: tool_wal::ToolWal,
    pub(super) evidence_gate: evidence_gate::EvidenceLedger,
    pub(super) intake: intake::Intake,
    pub(super) exact_call_auth: sikemux_trust::ExactCallAuthGate,
    pub(super) mcp_discovery: mcp_discovery::McpDiscoveryIndex,
    pub(super) org_catalog_sync: org_catalog::sync::CatalogSync,
    pub(super) org_ops: org_ops::OrgOps,
    pub(super) project_mgmt: project_mgmt::ProjectMgmt,
    pub(super) work_graph: work_graph::WorkGraph,
    pub(super) saas_ingest: saas_ingest::SaasIngest,
    pub(super) mcp_export: mcp_export::McpExport,
}

pub(crate) trait Parts {
    fn config(&self) -> &ServerConfig;
    fn manifest_folder(&self) -> &Mutex<Option<PathBuf>>;
    fn usage_wake(&self) -> &Notify;
    fn ssh_watch(&self) -> &OnceLock<Option<super::watch_hub::WatchHandle>>;
    fn streams(&self) -> &streams::Streams;
    fn look(&self) -> &themes::Look;
    fn harness(&self) -> &harness::Harness;
    fn headless_browser(&self) -> &headless_browser::HeadlessBrowser;
    fn tools(&self) -> &Mutex<Option<tools::ToolEndpoint>>;
    fn outside(&self) -> &outside::Outside;
    fn hooks(&self) -> &hooks::Hooks;
    fn settling(&self) -> &settling::Settling;
    fn stalls(&self) -> &stalls::Stalls;
    fn lifecycle(&self) -> &lifecycle::Lifecycle;
    fn pins(&self) -> &pins::Pins;
    fn line(&self) -> &line::Line;
    fn session_watch(&self) -> &session_watch::SessionWatch;
    fn device_view(&self) -> &device_view::DeviceViews;
    fn host_watch(&self) -> &host_stats::HostWatch;
    fn goal_summaries(&self) -> &goal_summary::Summaries;
    fn goals(&self) -> &goals::Goals;
    fn mail(&self) -> &mail::Mail;
    fn m365(&self) -> &m365::M365;
    fn memory(&self) -> &memory::Memory;
    fn triggers(&self) -> &triggers::Triggers;
    fn pictures(&self) -> &pictures::Pictures;
    fn spares(&self) -> &spare::Spares;
    fn updates(&self) -> &updates::Updates;
    fn remote_images(&self) -> &remote_image::RemoteImages;
    fn tasks(&self) -> &tasks::Tasks;
    fn git(&self) -> &git::Projects;
    fn layouts(&self) -> &layout::Layouts;
    fn inbox(&self) -> &inbox::Turns;
    fn hosts(&self) -> &hosts::Hosts;
    fn tailscale(&self) -> &tailscale::Tailscale;
    fn mods(&self) -> &mods::Mods;
    fn notch(&self) -> &notch::Notch;
    fn chiefs(&self) -> &chief::Chiefs;
    fn now(&self) -> &now::Now;
    fn finishing(&self) -> &finished::Finishing;
    fn peer(&self) -> &super::peer::Peer;
    fn agent_vault(&self) -> &agent_vault::AgentVault;
    fn bug_reports(&self) -> &bug_reports::BugReports;
    fn space(&self) -> &space::SharedSpace;
    fn batons(&self) -> &batons::Batons;
    fn project_cards(&self) -> &project_cards::ProjectCards;
    fn swarm_safety(&self) -> &swarm_safety::SwarmSafety;
    fn auto_classifier(&self) -> &auto_classifier::AutoClassifier;
    fn action_mandates(&self) -> &action_mandate::ActionMandates;
    fn egress_proxy(&self) -> &egress_proxy::EgressProxy;
    fn voice(&self) -> &voice::Voice;
    fn host_mode(&self) -> &host_mode::HostModeState;
    fn leases(&self) -> &hosts::lease::LeaseStore;
    fn tool_wal(&self) -> &tool_wal::ToolWal;
    fn evidence_gate(&self) -> &evidence_gate::EvidenceLedger;
    fn intake(&self) -> &intake::Intake;
    fn exact_call_auth(&self) -> &sikemux_trust::ExactCallAuthGate;
    fn mcp_discovery(&self) -> &mcp_discovery::McpDiscoveryIndex;
    fn org_catalog_sync(&self) -> &org_catalog::sync::CatalogSync;
    fn org_ops(&self) -> &org_ops::OrgOps;
    fn project_mgmt(&self) -> &project_mgmt::ProjectMgmt;
    fn work_graph(&self) -> &work_graph::WorkGraph;
    fn saas_ingest(&self) -> &saas_ingest::SaasIngest;
    fn mcp_export(&self) -> &mcp_export::McpExport;
}

impl Parts for Core {
    fn config(&self) -> &ServerConfig {
        &self.kept::<Fields>().config
    }

    fn manifest_folder(&self) -> &Mutex<Option<PathBuf>> {
        &self.kept::<Fields>().manifest_folder
    }

    fn usage_wake(&self) -> &Notify {
        &self.kept::<Fields>().usage_wake
    }

    fn ssh_watch(&self) -> &OnceLock<Option<super::watch_hub::WatchHandle>> {
        &self.kept::<Fields>().ssh_watch
    }

    fn streams(&self) -> &streams::Streams {
        &self.kept::<Fields>().streams
    }

    fn look(&self) -> &themes::Look {
        &self.kept::<Fields>().look
    }

    fn harness(&self) -> &harness::Harness {
        &self.kept::<Fields>().harness
    }

    fn headless_browser(&self) -> &headless_browser::HeadlessBrowser {
        &self.kept::<Fields>().headless_browser
    }

    fn tools(&self) -> &Mutex<Option<tools::ToolEndpoint>> {
        &self.kept::<Fields>().tools
    }

    fn outside(&self) -> &outside::Outside {
        &self.kept::<Fields>().outside
    }

    fn hooks(&self) -> &hooks::Hooks {
        &self.kept::<Fields>().hooks
    }

    fn settling(&self) -> &settling::Settling {
        &self.kept::<Fields>().settling
    }

    fn stalls(&self) -> &stalls::Stalls {
        &self.kept::<Fields>().stalls
    }

    fn lifecycle(&self) -> &lifecycle::Lifecycle {
        &self.kept::<Fields>().lifecycle
    }

    fn pins(&self) -> &pins::Pins {
        &self.kept::<Fields>().pins
    }

    fn line(&self) -> &line::Line {
        &self.kept::<Fields>().line
    }

    fn session_watch(&self) -> &session_watch::SessionWatch {
        &self.kept::<Fields>().session_watch
    }

    fn device_view(&self) -> &device_view::DeviceViews {
        &self.kept::<Fields>().device_view
    }

    fn host_watch(&self) -> &host_stats::HostWatch {
        &self.kept::<Fields>().host_watch
    }

    fn goal_summaries(&self) -> &goal_summary::Summaries {
        &self.kept::<Fields>().goal_summaries
    }

    fn goals(&self) -> &goals::Goals {
        &self.kept::<Fields>().goals
    }

    fn mail(&self) -> &mail::Mail {
        &self.kept::<Fields>().mail
    }

    fn m365(&self) -> &m365::M365 {
        &self.kept::<Fields>().m365
    }

    fn memory(&self) -> &memory::Memory {
        &self.kept::<Fields>().memory
    }

    fn triggers(&self) -> &triggers::Triggers {
        &self.kept::<Fields>().triggers
    }

    fn pictures(&self) -> &pictures::Pictures {
        &self.kept::<Fields>().pictures
    }

    fn spares(&self) -> &spare::Spares {
        &self.kept::<Fields>().spares
    }

    fn updates(&self) -> &updates::Updates {
        &self.kept::<Fields>().updates
    }

    fn remote_images(&self) -> &remote_image::RemoteImages {
        &self.kept::<Fields>().remote_images
    }

    fn tasks(&self) -> &tasks::Tasks {
        &self.kept::<Fields>().tasks
    }

    fn git(&self) -> &git::Projects {
        &self.kept::<Fields>().git
    }

    fn layouts(&self) -> &layout::Layouts {
        &self.kept::<Fields>().layouts
    }

    fn inbox(&self) -> &inbox::Turns {
        &self.kept::<Fields>().inbox
    }

    fn hosts(&self) -> &hosts::Hosts {
        &self.kept::<Fields>().hosts
    }

    fn tailscale(&self) -> &tailscale::Tailscale {
        &self.kept::<Fields>().tailscale
    }

    fn mods(&self) -> &mods::Mods {
        &self.kept::<Fields>().mods
    }

    fn notch(&self) -> &notch::Notch {
        &self.kept::<Fields>().notch
    }

    fn chiefs(&self) -> &chief::Chiefs {
        &self.kept::<Fields>().chiefs
    }

    fn now(&self) -> &now::Now {
        &self.kept::<Fields>().now
    }

    fn finishing(&self) -> &finished::Finishing {
        &self.kept::<Fields>().finishing
    }

    fn peer(&self) -> &super::peer::Peer {
        &self.kept::<Fields>().peer
    }

    fn agent_vault(&self) -> &agent_vault::AgentVault {
        &self.kept::<Fields>().agent_vault
    }

    fn bug_reports(&self) -> &bug_reports::BugReports {
        &self.kept::<Fields>().bug_reports
    }

    fn space(&self) -> &space::SharedSpace {
        &self.kept::<Fields>().space
    }

    fn batons(&self) -> &batons::Batons {
        &self.kept::<Fields>().batons
    }

    fn project_cards(&self) -> &project_cards::ProjectCards {
        &self.kept::<Fields>().project_cards
    }

    fn swarm_safety(&self) -> &swarm_safety::SwarmSafety {
        &self.kept::<Fields>().swarm_safety
    }

    fn auto_classifier(&self) -> &auto_classifier::AutoClassifier {
        &self.kept::<Fields>().auto_classifier
    }

    fn egress_proxy(&self) -> &egress_proxy::EgressProxy {
        &self.kept::<Fields>().egress_proxy
    }

    fn voice(&self) -> &voice::Voice {
        &self.kept::<Fields>().voice
    }

    fn host_mode(&self) -> &host_mode::HostModeState {
        &self.kept::<Fields>().host_mode
    }

    fn leases(&self) -> &hosts::lease::LeaseStore {
        &self.kept::<Fields>().leases
    }

    fn tool_wal(&self) -> &tool_wal::ToolWal {
        &self.kept::<Fields>().tool_wal
    }

    fn evidence_gate(&self) -> &evidence_gate::EvidenceLedger {
        &self.kept::<Fields>().evidence_gate
    }

    fn intake(&self) -> &intake::Intake {
        &self.kept::<Fields>().intake
    }

    fn exact_call_auth(&self) -> &sikemux_trust::ExactCallAuthGate {
        &self.kept::<Fields>().exact_call_auth
    }

    fn mcp_discovery(&self) -> &mcp_discovery::McpDiscoveryIndex {
        &self.kept::<Fields>().mcp_discovery
    }

    fn org_catalog_sync(&self) -> &org_catalog::sync::CatalogSync {
        &self.kept::<Fields>().org_catalog_sync
    }

    fn org_ops(&self) -> &org_ops::OrgOps {
        &self.kept::<Fields>().org_ops
    }

    fn project_mgmt(&self) -> &project_mgmt::ProjectMgmt {
        &self.kept::<Fields>().project_mgmt
    }

    fn work_graph(&self) -> &work_graph::WorkGraph {
        &self.kept::<Fields>().work_graph
    }

    fn saas_ingest(&self) -> &saas_ingest::SaasIngest {
        &self.kept::<Fields>().saas_ingest
    }

    fn mcp_export(&self) -> &mcp_export::McpExport {
        &self.kept::<Fields>().mcp_export
    }

    fn action_mandates(&self) -> &action_mandate::ActionMandates {
        &self.kept::<Fields>().action_mandates
    }
}

/// Walking every part of the core.
pub(crate) trait PartCore {
    fn parts(&self) -> [&dyn Part; 63];

    /// Every feature's tasks, to end when the core stops.
    fn start_parts(self: &Arc<Self>) -> Vec<JoinHandle<()>>;

    /// Waits until everything every feature changed is on disk.
    fn flush_parts(&self);

    /// Like [`PartCore::flush_parts`], bounded by `deadline`. Returns how many parts were still
    /// pending when `deadline` expired.
    fn flush_parts_until(&self, deadline: std::time::Instant) -> usize;

    fn tell_parts_client_gone(self: &Arc<Self>, client: GoneClient);
}

impl PartCore for Core {
    fn parts(&self) -> [&dyn Part; 63] {
        [
            self.harness(),
            self.action_mandates(),
            self.headless_browser(),
            self.outside(),
            self.person_calls(),
            self.attention(),
            self.layouts(),
            self.boards(),
            self.memory(),
            self.triggers(),
            self.pictures(),
            self.peer(),
            self.agent_vault(),
            self.bug_reports(),
            self.space(),
            self.batons(),
            self.project_cards(),
            self.swarm_safety(),
            self.voice(),
            self.leases(),
            self.tool_wal(),
            self.evidence_gate(),
            self.intake(),
            self.waits(),
            self.inbox(),
            self.collisions(),
            self.checks(),
            self.workspaces(),
            self.hosts(),
            self.tailscale(),
            self.ports(),
            self.spares(),
            self.device_view(),
            self.host_watch(),
            self.line(),
            self.lifecycle(),
            self.updates(),
            self.changes(),
            self.tasks(),
            self.notify(),
            self.window(),
            self.chats(),
            self.seen(),
            self.goals(),
            self.settling(),
            self.open_files(),
            self.mods(),
            self.notch(),
            self.diagrams(),
            self.preferences(),
            self.drafts(),
            self.code_host_lists(),
            self.look(),
            self.chiefs(),
            self.now(),
            self.finishing(),
            self.org_catalog_sync(),
            self.org_ops(),
            self.project_mgmt(),
            self.work_graph(),
            self.saas_ingest(),
            &super::lsp::Lsp,
            &super::fast_forward::FastForward,
        ]
    }

    fn start_parts(self: &Arc<Self>) -> Vec<JoinHandle<()>> {
        self.parts()
            .iter()
            .flat_map(|part| part.start(self))
            .collect()
    }

    fn flush_parts(&self) {
        for part in self.parts() {
            part.flush();
        }
    }

    fn flush_parts_until(&self, deadline: std::time::Instant) -> usize {
        let parts = self.parts();
        let mut unfinished = 0;
        for (index, part) in parts.iter().enumerate() {
            if std::time::Instant::now() >= deadline {
                unfinished += parts.len() - index;
                break;
            }
            if !part.flush_until(deadline) {
                unfinished += 1;
            }
        }
        unfinished
    }

    fn tell_parts_client_gone(self: &Arc<Self>, client: GoneClient) {
        for part in self.parts() {
            part.client_gone(self, client);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{PartCore, Parts};
    use crate::server::serving::ServeParts;
    use crate::server::{pictures, Core, ServerCore};

    #[test]
    fn flush_parts_persists_pictures_peer_waits_and_inbox_immediately() {
        let dir = tempfile::tempdir().expect("temp dir");
        let data = dir.path().join("data");
        std::fs::create_dir_all(&data).expect("data dir");
        let core = Core::new(
            sikemux_wire::protocol::BuildIdentity::default(),
            Some(&data),
        )
        .expect("core");

        pictures::tidy(&core, false);
        core.peer().save_soon_for_test();
        core.waits().took("ci:test", 1_250);
        core.inbox().started("agent-1");

        core.flush_parts();

        for file in [
            "pictures.json",
            "teammate-boards.json",
            "waits.json",
            "turns.json",
        ] {
            assert!(
                data.join(file).is_file(),
                "{file} must be flushed to disk by core.flush_parts()"
            );
        }
    }
}
