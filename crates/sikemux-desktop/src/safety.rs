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
    "sikemux notch",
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
    "com.nodelike.sikemux.dev",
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

const SIKEMUX_APP_DATA_SUBPATHS: &[&str] = &["appdata/local/sikemux", "appdata/local/sikemux.dev"];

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

fn allowed_pasted_cache_dirs_for_env(
    home: Option<&Path>,
    xdg_cache: Option<&Path>,
    local_app_data: Option<&Path>,
) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    #[cfg(target_os = "macos")]
    {
        let _ = (xdg_cache, local_app_data);
        if let Some(h) = home {
            let caches = h.join("Library").join("Caches");
            dirs.push(caches.join("com.nodelike.sikemux").join("pasted"));
            dirs.push(caches.join("com.nodelike.sikemux.dev").join("pasted"));
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = local_app_data;
        let cache_root = xdg_cache
            .filter(|p| p.is_absolute())
            .map(Path::to_path_buf)
            .or_else(|| home.map(|h| h.join(".cache")));
        if let Some(root) = cache_root {
            dirs.push(root.join("com.nodelike.sikemux").join("pasted"));
            dirs.push(root.join("com.nodelike.sikemux.dev").join("pasted"));
        }
    }
    #[cfg(windows)]
    {
        let _ = xdg_cache;
        let local_root = local_app_data
            .map(Path::to_path_buf)
            .or_else(|| home.map(|h| h.join("AppData").join("Local")));
        if let Some(root) = local_root {
            dirs.push(root.join("sikemux").join("cache").join("pasted"));
            dirs.push(root.join("sikemux.dev").join("cache").join("pasted"));
        }
    }
    dirs
}

fn allowed_pasted_cache_dirs() -> Vec<PathBuf> {
    let home = std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()))
        .map(PathBuf::from);
    let xdg_cache = std::env::var_os("XDG_CACHE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let local_app_data = std::env::var_os("LOCALAPPDATA")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let mut dirs = allowed_pasted_cache_dirs_for_env(
        home.as_deref(),
        xdg_cache.as_deref(),
        local_app_data.as_deref(),
    );
    if let Some(cache_dir) = sikemux_process::paths::cache_dir() {
        let pasted = cache_dir.join("pasted");
        if !dirs.contains(&pasted) {
            dirs.push(pasted);
        }
    }
    dirs
}

/// Canonicalizes candidate `pasted/` cache directories while rejecting any symlink at `pasted/`,
/// its app directory (`com.nodelike.sikemux[.dev]` / `sikemux[.dev]/cache`), or its cache root.
fn canonicalize_pasted_dirs(dirs: &[PathBuf]) -> Vec<PathBuf> {
    #[cfg(windows)]
    const TAIL_DEPTH: usize = 4; // Local / sikemux[.dev] / cache / pasted
    #[cfg(not(windows))]
    const TAIL_DEPTH: usize = 3; // Caches (or .cache) / com.nodelike.sikemux[.dev] / pasted

    let mut out = Vec::new();
    for dir in dirs {
        // Every directory in the cache tail (pasted, app dir, cache root) must be a real directory,
        // never a symlink, so symlinked pasted/ or Caches/com.nodelike.sikemux cannot redirect to
        // Application Support or vault storage.
        let mut tail_ok = true;
        for depth in 0..TAIL_DEPTH {
            let Some(anc) = dir.ancestors().nth(depth) else {
                tail_ok = false;
                break;
            };
            let Ok(meta) = std::fs::symlink_metadata(anc) else {
                tail_ok = false;
                break;
            };
            if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
                tail_ok = false;
                break;
            }
        }
        if !tail_ok {
            continue;
        }
        let Some(base) = dir.ancestors().nth(TAIL_DEPTH) else {
            continue;
        };
        let Ok(tail) = dir.strip_prefix(base) else {
            continue;
        };
        let (Ok(canon_base), Ok(canon_dir)) = (
            sikemux_process::files::real_path(base),
            sikemux_process::files::real_path(dir),
        ) else {
            continue;
        };
        if canon_dir == canon_base.join(tail) && canon_dir.is_dir() && !out.contains(&canon_dir) {
            out.push(canon_dir);
        }
    }
    out
}

fn is_sikemux_cache_segment(seg: &str) -> bool {
    matches!(seg, "com.nodelike.sikemux" | "com.nodelike.sikemux.dev")
}

fn is_allowed_pasted_cache_file(canonical: &Path, canon_pasted_dirs: &[PathBuf]) -> bool {
    for pasted in canon_pasted_dirs {
        let Ok(rel) = canonical.strip_prefix(pasted) else {
            continue;
        };
        if rel.as_os_str().is_empty() {
            continue;
        }
        // Reject any sensitive segment nested inside the pasted cache directory itself.
        let rel_has_sensitive = rel.components().any(|component| {
            if let Component::Normal(os_seg) = component {
                let seg = os_seg.to_string_lossy().to_lowercase();
                SENSITIVE_PATH_SEGMENTS
                    .iter()
                    .any(|blocked| seg == *blocked)
            } else {
                false
            }
        });
        if !rel_has_sensitive {
            return true;
        }
    }
    false
}

/// Returns true if any ancestor of `expanded` canonicalizes into a Sikemux `pasted/` cache
/// directory while `canonical` resolves outside that `pasted/` directory (symlink escape).
fn escapes_pasted_cache_dir(
    expanded: &Path,
    canonical: &Path,
    canon_pasted_dirs: &[PathBuf],
) -> bool {
    if canon_pasted_dirs.is_empty() {
        return false;
    }
    for ancestor in expanded.ancestors().skip(1) {
        let Ok(canon_anc) = sikemux_process::files::real_path(ancestor) else {
            continue;
        };
        for pasted in canon_pasted_dirs {
            if canon_anc.starts_with(pasted) && !canonical.starts_with(pasted) {
                return true;
            }
        }
    }
    false
}

fn is_sensitive_canonical_path_with_pasted_dirs(
    canonical: &Path,
    allow_missing_leaf: bool,
    canon_pasted_dirs: &[PathBuf],
) -> bool {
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
    // Strictly read-only (`!allow_missing_leaf`) access to user-pasted chat attachments
    // canonicalized inside Sikemux's pasted cache directory is allowed; writes/saveAs are never.
    let in_pasted_cache = is_allowed_pasted_cache_file(canonical, canon_pasted_dirs);
    if allow_missing_leaf && in_pasted_cache {
        return true;
    }
    let pasted_read_exempt = !allow_missing_leaf && in_pasted_cache;
    for sub in SIKEMUX_APP_DATA_SUBPATHS {
        if !pasted_read_exempt
            && (normalized.ends_with(&format!("/{sub}"))
                || normalized.contains(&format!("/{sub}/"))
                || normalized == *sub)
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
                if pasted_read_exempt && is_sikemux_cache_segment(&seg) {
                    continue;
                }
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
    let pasted_dirs = allowed_pasted_cache_dirs();
    validate_desktop_file_path_with_pasted_dirs(raw_path, allow_missing_leaf, &pasted_dirs)
}

pub(crate) fn validate_desktop_file_path_with_pasted_dirs(
    raw_path: &str,
    allow_missing_leaf: bool,
    pasted_dirs: &[PathBuf],
) -> Result<PathBuf, String> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return Err("file path must be non-empty and contain no control characters".into());
    }
    let expanded = expand_tilde_path(trimmed)?;
    let canon_pasted_dirs = canonicalize_pasted_dirs(pasted_dirs);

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

    if escapes_pasted_cache_dir(&expanded, &canonical, &canon_pasted_dirs) {
        return Err(format!(
            "[policy_blocked] Refusing desktop file operation on symlink escaping protected path '{}'.",
            expanded.display()
        ));
    }

    if is_sensitive_canonical_path_with_pasted_dirs(
        &canonical,
        allow_missing_leaf,
        &canon_pasted_dirs,
    ) {
        return Err(format!(
            "[policy_blocked] Refusing desktop file operation on protected path '{}'.",
            canonical.display()
        ));
    }
    Ok(canonical)
}

#[cfg(test)]
pub(crate) fn allowed_pasted_cache_dirs_for_test_home(home: &Path) -> Vec<PathBuf> {
    allowed_pasted_cache_dirs_for_env(Some(home), None, None)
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
