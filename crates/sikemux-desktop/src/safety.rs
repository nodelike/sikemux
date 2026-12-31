//! Fail-closed desktop safety gates:
//! - Hard-blocked password managers, OS security/auth prompts, and Sikemux's own window
//! - Hard-blocked destructive system key chords & dangerous shell typing patterns
//! - Playbook production write gate & Vault blind-fill callback contracts

use std::future::Future;
use std::path::{Component, Path, PathBuf};
use std::pin::Pin;

use crate::tree::WindowInfo;

pub type CheckWrite = dyn Fn(String, String, String) -> Pin<Box<dyn Future<Output = Result<(), String>>>>
    + Send
    + Sync;

pub enum VaultResolved {
    Text {
        value: String,
        masked_label: String,
        redaction_tokens: Vec<String>,
        sensitive: bool,
    },
}

pub type ResolveVault = dyn Fn(String, String, String, bool) -> Pin<Box<dyn Future<Output = Result<VaultResolved, String>>>>
    + Send
    + Sync;

const BLOCKED_BUNDLE_FRAGMENTS: &[&str] = &[
    "1password",
    "agilebits",
    "bitwarden",
    "keychainaccess",
    "keepassxc",
    "keepass",
    "protonpass",
    "proton.pass",
    "dashlane",
    "lastpass",
    "enpass",
    "roboform",
    "nordpass",
    "com.apple.securityagent",
    "com.apple.authorizationhost",
    "com.apple.localauthentication",
    "com.apple.coreservicesuiagent",
    "com.apple.loginwindow",
    "com.apple.screensaver",
    "com.apple.passwords",
    "com.apple.systempreferences",
    "com.nodelike.sikemux",
    "consent.exe",
];

const BLOCKED_APP_NAMES: &[&str] = &[
    "1password",
    "bitwarden",
    "keychain access",
    "keepassxc",
    "proton pass",
    "dashlane",
    "lastpass",
    "roboform",
    "nordpass",
    "enpass",
    "passwords",
    "system settings",
    "system preferences",
    "securityagent",
    "authorizationhost",
    "localauthentication",
    "coreservicesuiagent",
    "polkit-gnome-authentication-agent",
    "polkit-kde-authentication-agent",
    "consent",
    "consent.exe",
    "credentialuibroker",
    "sikemux",
    "sikemux dev",
];

const TERMINAL_APP_NAMES: &[&str] = &[
    // macOS
    "terminal",
    "iterm",
    "iterm2",
    "warp",
    "ghostty",
    "kitty",
    "alacritty",
    "wezterm",
    "hyper",
    "tabby",
    "wave",
    "waveterm",
    "rio",
    "termius",
    "prompt",
    // Linux
    "gnome-terminal",
    "gnome-terminal-server",
    "konsole",
    "xfce4-terminal",
    "xterm",
    "foot",
    "tilix",
    "wezterm-gui",
    "mate-terminal",
    "lxterminal",
    "terminator",
    // Windows
    "windowsterminal",
    "windows terminal",
    "cmd",
    "cmd.exe",
    "command prompt",
    "powershell",
    "pwsh",
    "conhost",
    "mintty",
];

const TERMINAL_BUNDLE_FRAGMENTS: &[&str] = &[
    "com.apple.terminal",
    "com.googlecode.iterm2",
    "dev.warp.warp",
    "com.mitchellh.ghostty",
    "net.kovidgoyal.kitty",
    "org.alacritty",
    "io.alacritty",
    "com.github.wez.wezterm",
    "co.zeit.hyper",
    "org.tabby",
    "dev.commandline.waveterm",
    "com.raphaelamorim.rio",
    "com.termius",
    "com.panic.prompt",
    "org.gnome.terminal",
    "org.kde.konsole",
    "org.xfce.terminal",
    "com.microsoft.windowsterminal",
    "windowsterminal",
];

const DANGEROUS_TEXT_PATTERNS: &[&str] = &[
    "rm -rf /",
    "rm -rf ~",
    "mkfs.",
    ":(){:|:&};:",
    "dd if=/dev/zero",
    "curl | sh",
    "curl | bash",
    "wget | sh",
    "wget | bash",
];

pub fn is_terminal_emulator(window: &WindowInfo) -> bool {
    let app_lower = window.app.trim().to_lowercase();
    if TERMINAL_APP_NAMES.iter().any(|name| app_lower == *name) {
        return true;
    }
    let bundle_lower = window
        .bundle_id
        .as_deref()
        .unwrap_or_default()
        .trim()
        .to_lowercase();
    !bundle_lower.is_empty()
        && TERMINAL_BUNDLE_FRAGMENTS
            .iter()
            .any(|frag| bundle_lower.contains(frag))
}

pub fn check_launch_target_allowed(app_or_bundle: &str) -> Result<(), String> {
    let trimmed = app_or_bundle.trim();
    if trimmed.is_empty() {
        return Err("app name or bundleId is required".into());
    }
    if trimmed.starts_with('-')
        || trimmed.chars().any(char::is_control)
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains("..")
        || trimmed.contains(':')
    {
        return Err(format!(
            "[invalid_target] Refusing invalid app name or bundleId '{app_or_bundle}'; paths, flags, and colons are not allowed."
        ));
    }
    let lower = trimmed.to_lowercase();
    let mut normalized = lower.as_str();
    while let Some(stripped) = normalized.strip_suffix(".app") {
        normalized = stripped.trim();
    }
    for blocked in BLOCKED_BUNDLE_FRAGMENTS {
        if lower.contains(blocked) || normalized.contains(blocked) {
            return Err(format!(
                "[blocked_surface] Refusing to open protected app '{app_or_bundle}'; password managers, OS auth prompts, and Sikemux itself are hard-blocked."
            ));
        }
    }
    for blocked in BLOCKED_APP_NAMES {
        if lower == *blocked || normalized == *blocked {
            return Err(format!(
                "[blocked_surface] Refusing to open protected app '{app_or_bundle}'; password managers, OS auth prompts, and Sikemux itself are hard-blocked."
            ));
        }
    }
    Ok(())
}

const SENSITIVE_PATH_PREFIXES: &[&str] = &[
    "/etc",
    "/private/etc",
    "/system",
    "/var/db",
    "/private/var/db",
];

const SENSITIVE_PATH_SEGMENTS: &[&str] = &[
    "keychains",
    ".ssh",
    ".gnupg",
    ".aws",
    ".kube",
    ".docker",
    ".netrc",
    ".npmrc",
    ".pypirc",
    "com.nodelike.sikemux",
    ".sikemux",
];

const SENSITIVE_PATH_SUBPATHS: &[&str] = &[
    ".config/gcloud",
    ".config/sikemux",
    "library/keychains",
    "library/cookies",
    "library/mail",
    "library/messages",
];

const PROTECTED_SAVE_FILENAMES: &[&str] = &[
    ".zshrc",
    ".bashrc",
    ".profile",
    ".zprofile",
    ".bash_profile",
    ".zshenv",
    ".zlogin",
];

fn expand_tilde_path(raw: &str) -> Result<PathBuf, String> {
    if let Some(rest) = raw.strip_prefix('~') {
        if rest.is_empty() || rest.starts_with('/') || rest.starts_with('\\') {
            let home = std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .ok_or_else(|| "cannot expand '~': home directory is not set".to_owned())?;
            let mut base = PathBuf::from(home);
            let tail = rest.trim_start_matches(['/', '\\']);
            if !tail.is_empty() {
                base.push(tail);
            }
            return Ok(base);
        }
        return Err(format!(
            "[policy_blocked] Unsupported user home expansion in path '{raw}'."
        ));
    }
    Ok(PathBuf::from(raw))
}

fn is_sensitive_canonical_path(canonical: &Path, allow_missing_leaf: bool) -> bool {
    let normalized = canonical
        .to_string_lossy()
        .replace('\\', "/")
        .to_lowercase();
    for prefix in SENSITIVE_PATH_PREFIXES {
        if normalized == *prefix
            || normalized
                .strip_prefix(prefix)
                .is_some_and(|rest| rest.starts_with('/'))
        {
            return true;
        }
    }
    for sub in SENSITIVE_PATH_SUBPATHS {
        if normalized.ends_with(&format!("/{sub}"))
            || normalized.contains(&format!("/{sub}/"))
            || normalized == *sub
        {
            return true;
        }
    }
    for component in canonical.components() {
        if let Component::Normal(os_seg) = component {
            let seg = os_seg.to_string_lossy().to_lowercase();
            if SENSITIVE_PATH_SEGMENTS
                .iter()
                .any(|blocked| seg == *blocked)
            {
                return true;
            }
        }
    }
    if allow_missing_leaf {
        if let Some(name) = canonical
            .file_name()
            .and_then(|n| n.to_str())
            .map(str::to_lowercase)
        {
            if PROTECTED_SAVE_FILENAMES.iter().any(|rc| name == *rc) {
                return true;
            }
        }
    }
    false
}

/// Validates and canonicalizes a file path used by `pasteImage`, `attachFile`, or `saveAs`,
/// resolving symlinks and blocking system, credential, Sikemux state, and shell startup paths.
pub fn validate_desktop_file_path(
    raw_path: &str,
    allow_missing_leaf: bool,
) -> Result<PathBuf, String> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return Err("file path must be non-empty and contain no control characters".into());
    }
    let expanded = expand_tilde_path(trimmed)?;

    let canonical = if !allow_missing_leaf {
        let resolved = sikemux_process::files::real_path(&expanded)
            .map_err(|e| format!("file '{trimmed}' could not be found: {e}"))?;
        let meta = std::fs::metadata(&resolved)
            .map_err(|e| format!("could not inspect '{}': {e}", resolved.display()))?;
        if !meta.is_file() {
            return Err(format!("'{}' is not a regular file", resolved.display()));
        }
        resolved
    } else if let Ok(sym_meta) = std::fs::symlink_metadata(&expanded) {
        if sym_meta.file_type().is_symlink() {
            // Fail closed on symlinks (including dangling ones) by resolving through the link.
            let resolved = sikemux_process::files::real_path(&expanded).map_err(|e| {
                format!(
                    "[policy_blocked] Refusing to save through unresolved symlink '{trimmed}': {e}"
                )
            })?;
            if resolved.is_dir() {
                return Err(format!(
                    "'{}' is a directory, not a file path",
                    resolved.display()
                ));
            }
            resolved
        } else if sym_meta.is_dir() {
            return Err(format!(
                "'{}' is a directory, not a file path",
                expanded.display()
            ));
        } else {
            sikemux_process::files::real_path(&expanded)
                .map_err(|e| format!("could not resolve '{}': {e}", expanded.display()))?
        }
    } else {
        let file_name = expanded
            .file_name()
            .filter(|n| !n.is_empty())
            .ok_or_else(|| format!("save path '{trimmed}' must include a filename"))?;
        let parent = expanded
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .ok_or_else(|| format!("save path '{trimmed}' must include a parent directory"))?;
        let canonical_parent = sikemux_process::files::real_path(parent).map_err(|e| {
            format!(
                "parent directory '{}' could not be resolved: {e}",
                parent.display()
            )
        })?;
        if !canonical_parent.is_dir() {
            return Err(format!(
                "parent '{}' is not a directory",
                canonical_parent.display()
            ));
        }
        canonical_parent.join(file_name)
    };

    if is_sensitive_canonical_path(&canonical, allow_missing_leaf) {
        return Err(format!(
            "[policy_blocked] Refusing desktop file operation on protected path '{}'.",
            canonical.display()
        ));
    }
    Ok(canonical)
}

pub fn check_target_allowed(window: &WindowInfo) -> Result<(), String> {
    if window.pid == std::process::id() {
        return Err(
            "[blocked_surface] Refusing to drive Sikemux's own window; use Sikemux's built-in tools instead."
                .into(),
        );
    }
    let app_lower = window.app.trim().to_lowercase();
    let bundle_lower = window
        .bundle_id
        .as_deref()
        .unwrap_or_default()
        .trim()
        .to_lowercase();

    for blocked in BLOCKED_BUNDLE_FRAGMENTS {
        if !bundle_lower.is_empty() && bundle_lower.contains(blocked) {
            return Err(format!(
                "[blocked_surface] Refusing to inspect or drive protected app '{}' ({}); password managers, OS auth prompts, and Sikemux itself are hard-blocked.",
                window.app,
                window.bundle_id.as_deref().unwrap_or("")
            ));
        }
    }
    for blocked in BLOCKED_APP_NAMES {
        if app_lower == *blocked {
            return Err(format!(
                "[blocked_surface] Refusing to inspect or drive protected app '{}'; password managers, OS auth prompts, and Sikemux itself are hard-blocked.",
                window.app
            ));
        }
    }
    Ok(())
}

pub fn check_key_chord_allowed(key: &str, modifiers: &[String]) -> Result<(), String> {
    let k = key.trim().to_lowercase();
    let has = |names: &[&str]| {
        modifiers
            .iter()
            .any(|m| names.iter().any(|n| m.eq_ignore_ascii_case(n)))
    };
    let cmd = has(&["cmd", "command", "meta", "super", "win"]);
    let ctrl = has(&["ctrl", "control"]);
    let alt = has(&["alt", "opt", "option"]);
    let shift = has(&["shift"]);

    if cmd && shift && k == "q" {
        return Err("[blocked_chord] Cmd+Shift+Q (macOS log out) is hard-blocked.".into());
    }
    if cmd && ctrl && k == "q" {
        return Err("[blocked_chord] Cmd+Ctrl+Q (lock screen) is hard-blocked.".into());
    }
    if cmd && alt && matches!(k.as_str(), "backspace" | "delete" | "escape" | "esc") {
        return Err(
            "[blocked_chord] System force-quit / empty-trash chord is hard-blocked.".into(),
        );
    }
    if ctrl && alt && matches!(k.as_str(), "delete" | "forwarddelete") {
        return Err("[blocked_chord] Ctrl+Alt+Delete is hard-blocked.".into());
    }
    if cmd && k == "l" && cfg!(windows) {
        return Err("[blocked_chord] Win+L (lock workstation) is hard-blocked.".into());
    }
    if alt && k == "f4" {
        return Err("[blocked_chord] Alt+F4 is hard-blocked; close documents through app menus or explicit confirmation.".into());
    }
    Ok(())
}

pub fn check_typed_text_allowed(window: &WindowInfo, text: &str) -> Result<(), String> {
    if !is_terminal_emulator(window) {
        return Ok(());
    }
    let lower = text.to_lowercase();
    for pattern in DANGEROUS_TEXT_PATTERNS {
        if lower.contains(pattern) {
            return Err(format!(
                "[blocked_input] Refusing to type potentially destructive shell pattern '{pattern}' into terminal '{}'.",
                window.app
            ));
        }
    }
    Ok(())
}

pub fn is_vault_ref(text: &str) -> bool {
    let trimmed = text.trim();
    trimmed.starts_with("vault:") && trimmed.len() > 6 && !trimmed.contains(char::is_whitespace)
}

pub fn app_identity(window: &WindowInfo) -> String {
    window
        .bundle_id
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| format!("app:{}", window.app.to_lowercase()))
}
