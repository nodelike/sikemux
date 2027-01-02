use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

pub const DEFAULT_TERMINAL_FONT_SIZE: u32 = 13;
pub const MIN_TERMINAL_FONT_SIZE: u32 = 8;
pub const MAX_TERMINAL_FONT_SIZE: u32 = 32;
pub const DEFAULT_TEXT_SCALE: f64 = 1.0;
pub const MIN_TEXT_SCALE: f64 = 0.7;
pub const MAX_TEXT_SCALE: f64 = 2.0;
pub const UI_TEXT_SCALES: [f64; 3] = [1.0, 1.1, 1.25];
pub const DEFAULT_THEME_ID: &str = "aura-noir";
pub const MAX_PROJECT_DEPTH: u32 = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CustomCommandPlacement {
    Background,
    Terminal,
    Split,
    Popup,
    Replace,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomCommand {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub detail: String,
    pub command: String,
    #[serde(default)]
    pub contexts: Vec<String>,
    pub placement: CustomCommandPlacement,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectRoot {
    pub path: String,
    pub depth: u32,
    #[serde(default)]
    pub self_index: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Preferences {
    pub mid_turn_send: MidTurnSend,
    pub chief_rotation: bool,
    pub ui_text_scale: f64,
    pub scrollbars: Scrollbars,
    pub contrast: Contrast,
    pub motion: Motion,
    pub terminal_font_size: u32,
    pub chat_text_scale: f64,
    pub chat_width: ChatWidth,
    pub chat_detail: ChatDetail,
    pub editor_text_scale: f64,
    pub theme_id: String,
    pub last_agent_type: Option<String>,
    pub agent_worktree_defaults: BTreeMap<String, bool>,
    pub restore_agent_tabs: bool,
    pub agent_notifications: bool,
    pub goal_notifications: bool,
    pub project_roots: Vec<ProjectRoot>,
    pub default_git_repos: BTreeMap<String, String>,
    pub language_server_trust: BTreeMap<String, bool>,
    pub custom_commands: Vec<CustomCommand>,
    pub ios_simulator: bool,
    pub notch: crate::notch::NotchSettings,
    pub voice_dictation: bool,
    pub update_channel: UpdateChannel,
    pub update_when_idle: Option<bool>,
    pub share_usage_data: bool,
    pub onboarding_complete: bool,
    // phone-compat: 0.2.0, phone-compat: 0.2.4
    pub onboarding_tried: bool,
    pub last_seen_version: String,
    pub notifications_introduced: bool,
    pub kept_running_notice_shown: bool,
    pub star_asked: bool,
    pub pane_backdrop: PaneBackdrop,
    pub pane_image: Option<String>,
    pub pane_image_follows_omarchy: bool,
    pub pane_strength: f64,
    pub pane_colours: PaneColours,
    pub pane_inks: Vec<String>,
    pub pane_pattern: PanePattern,
    pub pane_dot_size: f64,
    pub pane_contrast: f64,
    pub pane_brightness: f64,
    pub pane_glow: f64,
    pub pane_glow_size: f64,
    pub pane_coverage: PaneCoverage,
    pub window_opacity: f64,
    pub window_blur: f64,
    pub chat_box_opacity: f64,
    pub rail_density: RailDensity,
    pub top_bar_tabs: bool,
    pub screen_reader: ScreenReader,
    pub language: Option<String>,
    pub simulator_frame: bool,
    pub keybinding_overrides: BTreeMap<String, Option<String>>,
    pub side_rail_open: bool,
    pub side_rail_width: f64,
    pub tab_rail_open: bool,
    pub tab_rail_width: f64,
    pub tab_rail_page: TabRailPage,
    pub tab_rail_scope: TabRailScope,
    pub tab_rail_all_agents: bool,
    pub folded_rail_groups: Vec<String>,
    /// The accounts Plan limits keeps in its fold and out of the rail. An account's id can be
    /// someone else's on another computer, so each computer keeps its own.
    pub hidden_limit_accounts: Vec<String>,
    pub project_sort: ProjectSort,
    pub recent_command_keys: Vec<String>,
    pub front_copies: BTreeMap<String, String>,
    pub elsewhere_spaces: BTreeMap<String, String>,
    pub project_order: Vec<String>,
    pub build_runs: u32,
    pub sync_across_hosts: bool,
    pub browser_profiles: Vec<crate::browser_profiles::BrowserProfile>,
    pub default_browser_profile: Option<String>,
    pub project_browser_profiles: BTreeMap<String, String>,
    pub swarm_max_workers: u32,
    pub swarm_spend_warn_usd: Option<f64>,
    pub swarm_spend_limit_usd: Option<f64>,
    pub reaction_gifs: ReactionGifs,
}

macro_rules! preference_changes {
    ($($variant:ident $field:ident: $type:ty => $belongs:ident,)*) => {
        #[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
        #[serde(tag = "key", content = "value", rename_all = "camelCase")]
        pub enum PreferenceChange {
            $($variant($type),)*
        }

        impl PreferenceChange {
            pub fn apply(self, preferences: &mut Preferences) {
                match self {
                    $(Self::$variant(value) => preferences.$field = value,)*
                }
            }

            pub fn is_in(&self, preferences: &Preferences) -> bool {
                match self {
                    $(Self::$variant(value) => *value == preferences.$field,)*
                }
            }

            pub fn belongs(&self) -> Belongs {
                match self {
                    $(Self::$variant(_) => Belongs::$belongs,)*
                }
            }

            pub fn of_person(preferences: &Preferences) -> Vec<Self> {
                [$(Self::$variant(preferences.$field.clone()),)*]
                    .into_iter()
                    .filter(|change| change.belongs() == Belongs::Person)
                    .collect()
            }
        }

        const _: fn(&Preferences) = |preferences| {
            let Preferences { $($field: _,)* } = preferences;
        };
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Belongs {
    Person,
    Host,
}

preference_changes! {
    MidTurnSend mid_turn_send: MidTurnSend => Person,
    ChiefRotation chief_rotation: bool => Person,
    UiTextScale ui_text_scale: f64 => Person,
    Scrollbars scrollbars: Scrollbars => Person,
    Contrast contrast: Contrast => Person,
    Motion motion: Motion => Person,
    TerminalFontSize terminal_font_size: u32 => Person,
    ChatTextScale chat_text_scale: f64 => Person,
    ChatWidth chat_width: ChatWidth => Person,
    ChatDetail chat_detail: ChatDetail => Person,
    EditorTextScale editor_text_scale: f64 => Person,
    ThemeId theme_id: String => Host,
    LastAgentType last_agent_type: Option<String> => Host,
    AgentWorktreeDefaults agent_worktree_defaults: BTreeMap<String, bool> => Host,
    RestoreAgentTabs restore_agent_tabs: bool => Person,
    AgentNotifications agent_notifications: bool => Person,
    GoalNotifications goal_notifications: bool => Person,
    ProjectRoots project_roots: Vec<ProjectRoot> => Host,
    DefaultGitRepos default_git_repos: BTreeMap<String, String> => Host,
    LanguageServerTrust language_server_trust: BTreeMap<String, bool> => Host,
    CustomCommands custom_commands: Vec<CustomCommand> => Person,
    IosSimulator ios_simulator: bool => Host,
    Notch notch: crate::notch::NotchSettings => Host,
    VoiceDictation voice_dictation: bool => Host,
    UpdateChannel update_channel: UpdateChannel => Host,
    UpdateWhenIdle update_when_idle: Option<bool> => Host,
    ShareUsageData share_usage_data: bool => Person,
    OnboardingComplete onboarding_complete: bool => Host,
    OnboardingTried onboarding_tried: bool => Host,
    LastSeenVersion last_seen_version: String => Person,
    NotificationsIntroduced notifications_introduced: bool => Host,
    KeptRunningNoticeShown kept_running_notice_shown: bool => Host,
    StarAsked star_asked: bool => Host,
    PaneBackdrop pane_backdrop: PaneBackdrop => Person,
    PaneImage pane_image: Option<String> => Host,
    PaneImageFollowsOmarchy pane_image_follows_omarchy: bool => Host,
    PaneStrength pane_strength: f64 => Person,
    PaneColours pane_colours: PaneColours => Person,
    PaneInks pane_inks: Vec<String> => Person,
    PanePattern pane_pattern: PanePattern => Person,
    PaneDotSize pane_dot_size: f64 => Person,
    PaneContrast pane_contrast: f64 => Person,
    PaneBrightness pane_brightness: f64 => Person,
    PaneGlow pane_glow: f64 => Person,
    PaneGlowSize pane_glow_size: f64 => Person,
    PaneCoverage pane_coverage: PaneCoverage => Person,
    WindowOpacity window_opacity: f64 => Person,
    WindowBlur window_blur: f64 => Person,
    ChatBoxOpacity chat_box_opacity: f64 => Person,
    RailDensity rail_density: RailDensity => Person,
    TopBarTabs top_bar_tabs: bool => Person,
    ScreenReader screen_reader: ScreenReader => Person,
    Language language: Option<String> => Person,
    SimulatorFrame simulator_frame: bool => Host,
    KeybindingOverrides keybinding_overrides: BTreeMap<String, Option<String>> => Person,
    SideRailOpen side_rail_open: bool => Host,
    SideRailWidth side_rail_width: f64 => Host,
    TabRailOpen tab_rail_open: bool => Host,
    TabRailWidth tab_rail_width: f64 => Host,
    TabRailPage tab_rail_page: TabRailPage => Host,
    TabRailScope tab_rail_scope: TabRailScope => Host,
    TabRailAllAgents tab_rail_all_agents: bool => Host,
    FoldedRailGroups folded_rail_groups: Vec<String> => Host,
    HiddenLimitAccounts hidden_limit_accounts: Vec<String> => Host,
    ProjectSort project_sort: ProjectSort => Host,
    RecentCommandKeys recent_command_keys: Vec<String> => Host,
    FrontCopies front_copies: BTreeMap<String, String> => Host,
    ElsewhereSpaces elsewhere_spaces: BTreeMap<String, String> => Host,
    ProjectOrder project_order: Vec<String> => Host,
    BuildRuns build_runs: u32 => Host,
    SyncAcrossHosts sync_across_hosts: bool => Host,
    BrowserProfiles browser_profiles: Vec<crate::browser_profiles::BrowserProfile> => Person,
    DefaultBrowserProfile default_browser_profile: Option<String> => Person,
    ProjectBrowserProfiles project_browser_profiles: BTreeMap<String, String> => Host,
    SwarmMaxWorkers swarm_max_workers: u32 => Host,
    SwarmSpendWarnUsd swarm_spend_warn_usd: Option<f64> => Person,
    SwarmSpendLimitUsd swarm_spend_limit_usd: Option<f64> => Person,
    ReactionGifs reaction_gifs: ReactionGifs => Person,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TabRailPage {
    #[default]
    Agents,
    Terminals,
    Files,
    Pages,
    Mods,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ProjectSort {
    #[default]
    Recent,
    Created,
    Manual,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TabRailScope {
    #[default]
    Project,
    All,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PaneColours {
    #[default]
    Theme,
    Picture,
    Custom,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PaneBackdrop {
    #[default]
    Theme,
    Grain,
    Gradient,
    Stars,
    Grid,
    Picture,
    None,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PanePattern {
    Bayer2,
    Bayer4,
    #[default]
    Bayer8,
    Noise,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PaneCoverage {
    #[default]
    Band,
    Full,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChatWidth {
    #[default]
    Comfortable,
    Wide,
    Full,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChatDetail {
    #[default]
    Quiet,
    Compact,
    Full,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Scrollbars {
    #[default]
    Scrolling,
    Hover,
    Always,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Contrast {
    #[default]
    Normal,
    More,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Motion {
    #[default]
    System,
    Reduced,
    Off,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RailDensity {
    #[default]
    Comfortable,
    Compact,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ScreenReader {
    #[default]
    Status,
    Messages,
    Everything,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum UpdateChannel {
    #[default]
    Stable,
    Nightly,
    Staff,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            mid_turn_send: MidTurnSend::default(),
            chief_rotation: true,
            ui_text_scale: UI_TEXT_SCALES[0],
            scrollbars: Scrollbars::default(),
            contrast: Contrast::default(),
            motion: Motion::default(),
            terminal_font_size: DEFAULT_TERMINAL_FONT_SIZE,
            chat_text_scale: DEFAULT_TEXT_SCALE,
            chat_width: ChatWidth::default(),
            chat_detail: ChatDetail::default(),
            editor_text_scale: DEFAULT_TEXT_SCALE,
            theme_id: DEFAULT_THEME_ID.to_owned(),
            last_agent_type: None,
            agent_worktree_defaults: BTreeMap::new(),
            restore_agent_tabs: true,
            agent_notifications: true,
            goal_notifications: true,
            project_roots: Vec::new(),
            default_git_repos: BTreeMap::new(),
            language_server_trust: BTreeMap::new(),
            custom_commands: Vec::new(),
            ios_simulator: true,
            notch: crate::notch::NotchSettings::default(),
            voice_dictation: false,
            update_channel: UpdateChannel::default(),
            update_when_idle: None,
            share_usage_data: true,
            onboarding_complete: false,
            onboarding_tried: false,
            last_seen_version: String::new(),
            notifications_introduced: false,
            kept_running_notice_shown: false,
            star_asked: false,
            pane_backdrop: PaneBackdrop::default(),
            pane_image: None,
            pane_image_follows_omarchy: false,
            pane_strength: 1.0,
            pane_colours: PaneColours::default(),
            pane_inks: vec![
                "#0f1214".to_owned(),
                "#e673af".to_owned(),
                "#fff0fa".to_owned(),
            ],
            pane_pattern: PanePattern::default(),
            pane_dot_size: 2.0,
            pane_contrast: 0.0,
            pane_brightness: 0.0,
            pane_glow: 0.4,
            pane_glow_size: 0.4,
            pane_coverage: PaneCoverage::default(),
            window_opacity: 1.0,
            window_blur: 0.0,
            chat_box_opacity: 1.0,
            rail_density: RailDensity::default(),
            top_bar_tabs: false,
            screen_reader: ScreenReader::default(),
            language: None,
            simulator_frame: true,
            keybinding_overrides: BTreeMap::new(),
            side_rail_open: true,
            side_rail_width: 258.0,
            tab_rail_open: true,
            tab_rail_width: 288.0,
            tab_rail_page: TabRailPage::default(),
            tab_rail_scope: TabRailScope::default(),
            tab_rail_all_agents: false,
            folded_rail_groups: vec!["settled".to_owned()],
            hidden_limit_accounts: Vec::new(),
            project_sort: ProjectSort::default(),
            recent_command_keys: Vec::new(),
            front_copies: BTreeMap::new(),
            elsewhere_spaces: BTreeMap::new(),
            project_order: Vec::new(),
            build_runs: 0,
            sync_across_hosts: false,
            browser_profiles: Vec::new(),
            default_browser_profile: None,
            project_browser_profiles: BTreeMap::new(),
            swarm_max_workers: 0,
            swarm_spend_warn_usd: Some(25.0),
            swarm_spend_limit_usd: None,
            reaction_gifs: ReactionGifs::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ReactionGifs {
    #[default]
    PersonalOnly,
    Always,
    Off,
}

impl ReactionGifs {
    pub fn enabled(self, is_org_project: bool) -> bool {
        match self {
            Self::PersonalOnly => !is_org_project,
            Self::Always => true,
            Self::Off => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chief_rotation_defaults_true_and_preserves_explicit_false() {
        assert!(Preferences::default().chief_rotation);
        let omitted: Preferences = serde_json::from_str("{}").unwrap();
        assert!(omitted.chief_rotation);
        let opted_out: Preferences = serde_json::from_str(r#"{"chiefRotation":false}"#).unwrap();
        assert!(!opted_out.chief_rotation);
    }

    #[test]
    fn reaction_gifs_default_disables_org_and_keeps_personal() {
        let prefs: Preferences = serde_json::from_str("{}").unwrap();
        assert_eq!(prefs.reaction_gifs, ReactionGifs::PersonalOnly);
        assert!(ReactionGifs::PersonalOnly.enabled(false));
        assert!(!ReactionGifs::PersonalOnly.enabled(true));
        assert!(ReactionGifs::Always.enabled(false));
        assert!(ReactionGifs::Always.enabled(true));
        assert!(!ReactionGifs::Off.enabled(false));
        assert!(!ReactionGifs::Off.enabled(true));
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MidTurnSend {
    #[default]
    Steer,
    Queue,
}
