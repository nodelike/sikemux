//! Fail-closed desktop safety gates:
//! - Hard-blocked password managers, OS security/auth prompts, and Sikemux's own window
//! - Hard-blocked destructive system key chords & dangerous shell typing patterns
//! - Playbook production write gate & Vault blind-fill callback contracts

use std::future::Future;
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
    "securityagent",
    "polkit-gnome-authentication-agent",
    "polkit-kde-authentication-agent",
    "consent",
    "consent.exe",
    "credentialuibroker",
    "sikemux",
    "sikemux dev",
];

const TERMINAL_APP_NAMES: &[&str] = &[
    "terminal",
    "iterm",
    "iterm2",
    "warp",
    "ghostty",
    "kitty",
    "alacritty",
    "wezterm",
    "hyper",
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
    let lower = app_or_bundle.trim().to_lowercase();
    if lower.is_empty() {
        return Err("app name or bundleId is required".into());
    }
    for blocked in BLOCKED_BUNDLE_FRAGMENTS {
        if lower.contains(blocked) {
            return Err(format!(
                "[blocked_surface] Refusing to open protected app '{app_or_bundle}'; password managers, OS auth prompts, and Sikemux itself are hard-blocked."
            ));
        }
    }
    for blocked in BLOCKED_APP_NAMES {
        if lower == *blocked {
            return Err(format!(
                "[blocked_surface] Refusing to open protected app '{app_or_bundle}'; password managers, OS auth prompts, and Sikemux itself are hard-blocked."
            ));
        }
    }
    Ok(())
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
