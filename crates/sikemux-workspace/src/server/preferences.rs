//! How the person wants Sikemux to behave, kept here so every app follows
//! the same choices. Each one's default is `Preferences::default()`.

use super::changed::Topic;
use crate::server::changed::ChangedCore;
use crate::server::changed::What;
use crate::server::workspace_state::WorkspaceParts;
pub use sikemux_calls::preferences::WorktreeDefaultParams;
use std::collections::HashSet;
use std::path::Path;
use std::sync::Mutex;

use serde_json::{Map, Value};
use sikemux_process::sync::Locked;

use super::kept::Kept;
use super::{Core, CoreError, CoreResult};
use sikemux_view::prefs::{
    CustomCommand, PaneBackdrop, PreferenceChange, Preferences, MAX_PROJECT_DEPTH,
    MAX_TERMINAL_FONT_SIZE, MAX_TEXT_SCALE, MIN_TERMINAL_FONT_SIZE, MIN_TEXT_SCALE, UI_TEXT_SCALES,
};

/// The id of the theme an Omarchy desktop sets.
pub const OMARCHY_THEME: &str = "omarchy";
/// The most heavy commands the person can let run at once.
pub const MOST_BUILD_RUNS: u32 = 64;
/// The most concurrent local swarm workers the person can configure.
pub const MOST_SWARM_WORKERS: u32 = 64;

const FILE: &str = "preferences.json";
const OLD_THEMES: &str = "customThemes";

pub struct Prefs {
    values: Mutex<Map<String, Value>>,
    /// What each preference is on this host until the person sets it.
    starting: Map<String, Value>,
    kept: Kept,
    /// The person's own themes as an older core kept them here, before themes were files.
    old_themes: Mutex<Vec<Value>>,
    /// Whether `shareUsageData` was explicitly saved or changed on this install.
    explicit_share_usage_data: Mutex<Option<bool>>,
}

impl Prefs {
    /// The preferences kept in `data_dir`; on an Omarchy desktop they start out wearing its theme.
    pub fn new(data_dir: Option<&Path>, omarchy: bool) -> Self {
        let kept = Kept::new(data_dir, FILE);
        let starting = defaults(omarchy);
        let mut values = starting.clone();
        let mut saved: Value = kept.load();
        let explicit_share_usage_data = saved
            .as_object()
            .and_then(|obj| obj.get("shareUsageData"))
            .and_then(Value::as_bool);
        let old_themes = match saved.get_mut(OLD_THEMES).map(Value::take) {
            Some(Value::Array(themes)) => themes,
            _ => Vec::new(),
        };
        if let Some(saved) = saved.as_object_mut() {
            backdrop_chosen(saved);
        }
        for (key, value) in saved.as_object().into_iter().flatten() {
            let _ = put(&mut values, key, value.clone());
        }
        Self {
            values: Mutex::new(values),
            starting,
            kept,
            old_themes: Mutex::new(old_themes),
            explicit_share_usage_data: Mutex::new(explicit_share_usage_data),
        }
    }

    /// Explicit `shareUsageData` choice on disk or changed at runtime (`None` when never set).
    pub fn explicit_share_usage_data(&self) -> Option<bool> {
        *self.explicit_share_usage_data.locked()
    }

    /// Hands the themes an older core kept here to `moved`, once. When it moves them all, the
    /// file is written again without them.
    pub fn move_old_themes(&self, moved: impl FnOnce(&[Value]) -> bool) {
        let mut old_themes = self.old_themes.locked();
        if old_themes.is_empty() || !moved(&old_themes) {
            return;
        }
        old_themes.clear();
        self.kept.save_soon(&*self.values.locked());
    }

    pub fn get(&self) -> Preferences {
        read(&self.values.locked())
    }

    /// The preferences as this host starts them, before the person sets any.
    pub fn starting(&self) -> Preferences {
        read(&self.starting)
    }

    /// Keeps what an older app's settings file says of the preference `key`, refusing a key
    /// there is none of or a value it cannot hold.
    pub fn carry(&self, key: &str, value: Value) -> CoreResult<Preferences> {
        let mut values = self.values.locked();
        let preferences = put(&mut values, key, value)?;
        self.kept.save_soon(&*values);
        Ok(preferences)
    }

    /// Keeps the change. A running core goes through [`set`], for what follows from it.
    pub fn change(&self, change: PreferenceChange) {
        if let PreferenceChange::ShareUsageData(value) = change {
            *self.explicit_share_usage_data.locked() = Some(value);
        }
        let mut values = self.values.locked();
        let mut preferences = read(&values);
        change.apply(&mut preferences);
        if let Ok(Value::Object(fields)) = serde_json::to_value(within_limits(preferences)) {
            *values = fields;
        }
        self.kept.save_soon(&*values);
    }

    pub fn rename_project(
        &self,
        old_root: &Path,
        new_root: &Path,
        old_worktrees: &Path,
        new_worktrees: &Path,
    ) -> bool {
        let rebase = |text: &str| {
            sikemux_process::files::rebase_project_path(
                Path::new(text),
                old_root,
                new_root,
                old_worktrees,
                new_worktrees,
            )
            .map(|rebased| rebased.to_string_lossy().into_owned())
        };
        let mut values = self.values.locked();
        let mut prefs = read(&values);
        let mut changed = false;

        let rekey_bool_map = |map: &mut std::collections::BTreeMap<String, bool>| -> bool {
            let mut moved = false;
            let entries: Vec<(String, bool)> = std::mem::take(map).into_iter().collect();
            for (key, val) in entries {
                if let Some(next) = rebase(&key) {
                    moved = true;
                    map.entry(next).or_insert(val);
                } else {
                    map.insert(key, val);
                }
            }
            moved
        };
        let rekey_str_map =
            |map: &mut std::collections::BTreeMap<String, String>, rebase_values: bool| -> bool {
                let mut moved = false;
                let entries: Vec<(String, String)> = std::mem::take(map).into_iter().collect();
                for (key, val) in entries {
                    let next_key = match rebase(&key) {
                        Some(next) => {
                            moved = true;
                            next
                        }
                        None => key,
                    };
                    let next_val = if rebase_values {
                        match rebase(&val) {
                            Some(next) => {
                                moved = true;
                                next
                            }
                            None => val,
                        }
                    } else {
                        val
                    };
                    map.entry(next_key).or_insert(next_val);
                }
                moved
            };

        changed |= rekey_bool_map(&mut prefs.agent_worktree_defaults);
        changed |= rekey_bool_map(&mut prefs.language_server_trust);
        changed |= rekey_str_map(&mut prefs.default_git_repos, true);
        changed |= rekey_str_map(&mut prefs.project_browser_profiles, false);
        changed |= rekey_str_map(&mut prefs.front_copies, false);
        changed |= rekey_str_map(&mut prefs.elsewhere_spaces, false);

        for root in &mut prefs.project_roots {
            if let Some(next) = rebase(&root.path) {
                root.path = next;
                changed = true;
            }
        }
        for entry in &mut prefs.project_order {
            if let Some(next) = rebase(entry) {
                *entry = next;
                changed = true;
            }
        }

        if !changed {
            return false;
        }
        if let Ok(Value::Object(fields)) = serde_json::to_value(within_limits(prefs)) {
            *values = fields;
        }
        self.kept.save_soon(&*values);
        drop(values);
        self.kept.flush();
        true
    }
}

impl super::part::Part for Prefs {
    fn flush(&self) {
        self.kept.flush();
    }
}

/// What a preference is until the person sets it. An Omarchy desktop starts out wearing its
/// theme and background.
fn defaults(omarchy: bool) -> Map<String, Value> {
    let mut preferences = Preferences::default();
    if omarchy {
        preferences.theme_id = OMARCHY_THEME.to_owned();
        preferences.pane_image_follows_omarchy = true;
        preferences.pane_backdrop = PaneBackdrop::Picture;
    }
    let preferences = within_limits(preferences);
    match serde_json::to_value(preferences) {
        Ok(Value::Object(fields)) => fields,
        _ => Map::new(),
    }
}

/// Moves preferences saved with the old texture switch to the Backdrop choice, keeping what
/// panes showed: nothing with the texture off, the picture when one was set, else the theme's.
fn backdrop_chosen(saved: &mut Map<String, Value>) {
    let Some(texture) = saved.remove("paneShader") else {
        return;
    };
    let picture = saved.get("paneImage").is_some_and(|image| !image.is_null())
        || saved.get("paneImageFollowsOmarchy") == Some(&Value::Bool(true));
    let choice = match (texture, picture) {
        (Value::Bool(false), _) => PaneBackdrop::None,
        (_, true) => PaneBackdrop::Picture,
        _ => PaneBackdrop::Theme,
    };
    if let Ok(choice) = serde_json::to_value(choice) {
        saved.entry("paneBackdrop").or_insert(choice);
    }
}

fn read(values: &Map<String, Value>) -> Preferences {
    serde_json::from_value(Value::Object(values.clone())).unwrap_or_default()
}

fn put(values: &mut Map<String, Value>, key: &str, value: Value) -> CoreResult<Preferences> {
    if !values.contains_key(key) {
        return Err(CoreError::from(format!(
            "there is no preference named {key}"
        )));
    }
    let mut next = values.clone();
    next.insert(key.to_owned(), value);
    let preferences: Preferences = serde_json::from_value(Value::Object(next))
        .map_err(|_| CoreError::from(format!("that is not a value {key} can have")))?;
    let preferences = within_limits(preferences);
    if let Ok(Value::Object(fields)) = serde_json::to_value(&preferences) {
        *values = fields;
    }
    Ok(preferences)
}

fn within_limits(mut preferences: Preferences) -> Preferences {
    let scale =
        |value: f64| ((value * 100.0).round() / 100.0).clamp(MIN_TEXT_SCALE, MAX_TEXT_SCALE);
    preferences.chat_text_scale = scale(preferences.chat_text_scale);
    preferences.editor_text_scale = scale(preferences.editor_text_scale);
    preferences.terminal_font_size = preferences
        .terminal_font_size
        .clamp(MIN_TERMINAL_FONT_SIZE, MAX_TERMINAL_FONT_SIZE);
    preferences.ui_text_scale = UI_TEXT_SCALES
        .into_iter()
        .min_by(|a, b| {
            (a - preferences.ui_text_scale)
                .abs()
                .total_cmp(&(b - preferences.ui_text_scale).abs())
        })
        .unwrap_or(UI_TEXT_SCALES[0]);
    for root in &mut preferences.project_roots {
        root.depth = root.depth.min(MAX_PROJECT_DEPTH);
    }
    preferences.custom_commands = commands_within_limits(preferences.custom_commands);
    preferences.pane_strength = ((preferences.pane_strength * 20.0).round() / 20.0).clamp(0.0, 2.0);
    let hundredths = |value: f64, low: f64| ((value * 100.0).round() / 100.0).clamp(low, 1.0);
    preferences.pane_dot_size =
        ((preferences.pane_dot_size * 100.0).round() / 100.0).clamp(1.0, 6.0);
    preferences.build_runs = preferences.build_runs.min(MOST_BUILD_RUNS);
    preferences.swarm_max_workers = preferences.swarm_max_workers.min(MOST_SWARM_WORKERS);
    let clean_usd = |value: Option<f64>| {
        value.and_then(|v| {
            (v.is_finite() && v > 0.0).then(|| ((v * 100.0).round() / 100.0).min(100_000.0))
        })
    };
    preferences.swarm_spend_warn_usd = clean_usd(preferences.swarm_spend_warn_usd);
    preferences.swarm_spend_limit_usd = clean_usd(preferences.swarm_spend_limit_usd);
    preferences.pane_contrast = hundredths(preferences.pane_contrast, -1.0);
    preferences.pane_brightness = hundredths(preferences.pane_brightness, -1.0);
    preferences.pane_glow = hundredths(preferences.pane_glow, 0.0);
    preferences.pane_glow_size = hundredths(preferences.pane_glow_size, 0.0);
    let inks = Preferences::default().pane_inks;
    preferences.pane_inks.truncate(inks.len());
    preferences
        .pane_inks
        .extend(inks.into_iter().skip(preferences.pane_inks.len()));
    preferences.window_opacity = preferences.window_opacity.clamp(0.0, 1.0);
    preferences.window_blur = preferences.window_blur.round();
    preferences.chat_box_opacity = hundredths(preferences.chat_box_opacity, 0.5);
    preferences.side_rail_width = preferences
        .side_rail_width
        .clamp(SIDE_RAIL_WIDTH.0, SIDE_RAIL_WIDTH.1)
        .round();
    preferences.tab_rail_width = preferences
        .tab_rail_width
        .clamp(TAB_RAIL_WIDTH.0, TAB_RAIL_WIDTH.1)
        .round();
    preferences
        .recent_command_keys
        .retain(|key| !key.is_empty() && key.len() <= 200);
    preferences
        .recent_command_keys
        .truncate(REMEMBERED_COMMANDS);
    preferences.keybinding_overrides = preferences
        .keybinding_overrides
        .into_iter()
        .filter(|(action, keys)| {
            action.len() <= 200 && keys.as_ref().is_none_or(|keys| keys.len() <= 100)
        })
        .take(MAX_KEYBINDING_OVERRIDES)
        .collect();
    preferences.last_agent_type = preferences
        .last_agent_type
        .filter(|agent| crate::agent_catalog::agent(agent).is_some());
    preferences.browser_profiles = browser_profiles_within_limits(preferences.browser_profiles);
    preferences.default_browser_profile = preferences
        .default_browser_profile
        .filter(|id| preferences.browser_profiles.iter().any(|p| p.id == *id));
    preferences.project_browser_profiles.retain(|project, id| {
        !project.is_empty() && preferences.browser_profiles.iter().any(|p| p.id == *id)
    });
    preferences
}

fn browser_profiles_within_limits(
    profiles: Vec<sikemux_view::browser_profiles::BrowserProfile>,
) -> Vec<sikemux_view::browser_profiles::BrowserProfile> {
    use sikemux_view::browser_profiles::{
        default_profile, unique_slug, BrowserProfile, MAX_BROWSER_PROFILES,
        MAX_PROFILE_DESCRIPTION_CHARS, MAX_PROFILE_NAME_CHARS,
    };
    let cut = |text: &str, chars: usize| text.chars().take(chars).collect::<String>();
    let mut seen = HashSet::new();
    let mut out: Vec<BrowserProfile> = Vec::new();
    for profile in profiles {
        if profile.id.trim().is_empty() || !seen.insert(profile.id.clone()) {
            continue;
        }
        if out.len() >= MAX_BROWSER_PROFILES {
            break;
        }
        let name = cut(profile.name.trim(), MAX_PROFILE_NAME_CHARS);
        let name = if name.is_empty() {
            "Profile".to_owned()
        } else {
            name
        };
        let desired_slug = if profile.slug.trim().is_empty() {
            name.as_str()
        } else {
            profile.slug.as_str()
        };
        let slug = unique_slug(desired_slug, &out, None);
        out.push(BrowserProfile {
            id: cut(profile.id.trim(), 100),
            slug,
            name,
            description: cut(profile.description.trim(), MAX_PROFILE_DESCRIPTION_CHARS),
            access: profile.access,
            is_default_store: profile.is_default_store,
            created_at: profile.created_at,
        });
    }
    if out.is_empty() {
        out.push(default_profile());
    } else if !out.iter().any(|profile| profile.is_default_store) {
        if let Some(first) = out.first_mut() {
            first.is_default_store = true;
        }
    }
    out
}

/// The narrowest and widest each rail can be, in points, as the Mac's rails are.
const SIDE_RAIL_WIDTH: (f64, f64) = (180.0, 480.0);
const TAB_RAIL_WIDTH: (f64, f64) = (240.0, 560.0);
/// How many commands the command deck remembers having run.
const REMEMBERED_COMMANDS: usize = 20;

const MAX_CUSTOM_COMMANDS: usize = 100;
const MAX_KEYBINDING_OVERRIDES: usize = 1_000;

/// Keeps commands with an id, a title and a command, once each by id, each
/// field cut to what the palette shows.
fn commands_within_limits(commands: Vec<CustomCommand>) -> Vec<CustomCommand> {
    let cut = |text: &str, chars: usize| text.chars().take(chars).collect::<String>();
    let mut seen = HashSet::new();
    commands
        .into_iter()
        .filter(|command| {
            !command.title.trim().is_empty()
                && !command.command.trim().is_empty()
                && !command.id.is_empty()
                && seen.insert(command.id.clone())
        })
        .take(MAX_CUSTOM_COMMANDS)
        .map(|command| CustomCommand {
            id: cut(&command.id, 100),
            title: cut(command.title.trim(), 120),
            detail: cut(command.detail.trim(), 240),
            command: cut(&command.command, 8_000),
            ..command
        })
        .collect()
}

/// The only way a running core changes a preference: sets it and does what follows from it.
pub fn set(core: &Core, change: PreferenceChange) -> CoreResult<Preferences> {
    core.preferences().change(change.clone());
    if let PreferenceChange::ProjectSort(_)
    | PreferenceChange::ProjectRoots(_)
    | PreferenceChange::BrowserProfiles(_)
    | PreferenceChange::DefaultBrowserProfile(_)
    | PreferenceChange::ProjectBrowserProfiles(_) = change
    {
        core.changed(What::ViewNow);
    }
    (core.workspace_above().preference_changed)(core, &change)?;
    core.changed(What::Read(Topic::Preferences));
    Ok((core.workspace_above().shown_preferences)(core))
}

pub fn set_worktree_default(core: &Core, params: WorktreeDefaultParams) -> CoreResult<()> {
    let mut defaults = core.preferences().get().agent_worktree_defaults;
    match params.on {
        true => defaults.insert(params.project, true),
        false => defaults.remove(&params.project),
    };
    set(core, PreferenceChange::AgentWorktreeDefaults(defaults))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefs_defaults_chief_rotation_true_and_honors_explicit_false_in_file() {
        let dir = tempfile::tempdir().unwrap();
        let fresh = Prefs::new(Some(dir.path()), false);
        assert!(fresh.get().chief_rotation);
        assert!(fresh.starting().chief_rotation);

        std::fs::write(dir.path().join(FILE), r#"{"chiefRotation":false}"#).unwrap();
        let opted_out = Prefs::new(Some(dir.path()), false);
        assert!(!opted_out.get().chief_rotation);
        assert!(opted_out.starting().chief_rotation);
    }
}
