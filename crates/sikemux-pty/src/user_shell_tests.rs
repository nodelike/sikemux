use super::*;

/// `PATH` and the profile environment come out of the same capture, and
/// only what the fenced payload holds counts — an rc banner that mentions
/// a PATH before the sentinel is chatter, not the shell's answer.
#[test]
fn a_shell_that_fails_after_printing_its_environment_still_counts() {
    use std::os::unix::process::ExitStatusExt;
    let stdout = format!(
        "{}HOME=/Users/x\0PATH=/Users/x/.nvm/bin:/usr/bin\0API_TOKEN=abc\0{}",
        super::LOGIN_ENV_SENTINEL,
        super::LOGIN_ENV_SENTINEL_END
    );
    let output = std::process::Output {
        status: std::process::ExitStatus::from_raw(256),
        stdout: stdout.into_bytes(),
        stderr: Vec::new(),
    };
    let capture = super::captured(&output).expect("a fenced payload is whole");
    assert_eq!(capture.path.as_deref(), Some("/Users/x/.nvm/bin:/usr/bin"));
    assert_eq!(
        capture.environment.get("API_TOKEN").map(String::as_str),
        Some("abc")
    );

    let unfenced = std::process::Output {
        status: std::process::ExitStatus::from_raw(0),
        stdout: b"PATH=/decoy".to_vec(),
        stderr: Vec::new(),
    };
    assert!(super::captured(&unfenced).is_none());
}

#[test]
fn login_shell_path_comes_from_the_fenced_payload() {
    let stdout = format!(
        "welcome\n\u{1b}]7;file://host/tmp\u{7}PATH=/decoy\n{}HOME=/Users/x\0PATH=/Users/test/.mise/shims:/usr/bin\0{}prompt noise",
        super::LOGIN_ENV_SENTINEL,
        super::LOGIN_ENV_SENTINEL_END
    );

    assert_eq!(
        parse_login_shell_path(stdout.as_bytes()).as_deref(),
        Some("/Users/test/.mise/shims:/usr/bin")
    );
    // The same payload still keeps PATH out of the imported environment.
    assert!(!parse_login_shell_environment(stdout.as_bytes()).contains_key("PATH"));
}

/// Interactive rc files print banners, run `clear`, and emit prompt-init
/// escapes before the payload ever appears. Only what follows the sentinel
/// is environment.
#[test]
fn login_env_parse_discards_interactive_rc_chatter_before_the_sentinel() {
    let stdout = format!(
        "\u{1b}[2J\u{1b}[Hbanner line\nANTHROPIC_API_KEY=decoy\n{}HOME=/Users/x\0ANTHROPIC_API_KEY=sk-real\0{}",
        super::LOGIN_ENV_SENTINEL,
        super::LOGIN_ENV_SENTINEL_END
    );

    let parsed = super::parse_login_shell_environment(stdout.as_bytes());

    assert_eq!(
        parsed.get("ANTHROPIC_API_KEY").map(String::as_str),
        Some("sk-real")
    );
    assert_eq!(parsed.get("HOME").map(String::as_str), Some("/Users/x"));
    assert_eq!(parsed.len(), 2);
}

/// An rc file that echoes the capture command back would otherwise let a
/// second sentinel smuggle entries in; the last one always wins.
#[test]
fn login_env_parse_honours_only_the_final_sentinel() {
    let sentinel = super::LOGIN_ENV_SENTINEL;
    let end = super::LOGIN_ENV_SENTINEL_END;
    let stdout = format!("{sentinel}INJECTED=yes\0{sentinel}REAL=yes\0{end}");

    let parsed = super::parse_login_shell_environment(stdout.as_bytes());

    assert_eq!(parsed.get("REAL").map(String::as_str), Some("yes"));
    assert!(!parsed.contains_key("INJECTED"));
}

/// `env -0` ends its last record with a NUL, so anything a `zshexit` or
/// `precmd` hook prints after the payload arrives as a trailing record —
/// and parses as an entry if it contains an `=`. The closing fence is what
/// keeps a hook from injecting one.
#[test]
fn login_env_parse_ignores_anything_printed_after_the_payload() {
    let stdout = format!(
        "{}REAL=yes\0{}\nrestored session: TRAILING=injected\n",
        super::LOGIN_ENV_SENTINEL,
        super::LOGIN_ENV_SENTINEL_END
    );

    let parsed = super::parse_login_shell_environment(stdout.as_bytes());

    assert_eq!(parsed.get("REAL").map(String::as_str), Some("yes"));
    assert!(!parsed.contains_key("TRAILING"));
    assert_eq!(parsed.len(), 1);
}

/// A value that is not valid UTF-8 must drop itself rather than be imported
/// with replacement characters substituted in — a corrupted token is worse
/// than an absent one. Its neighbours still arrive intact.
#[test]
fn login_env_parse_drops_non_utf8_records_without_corrupting_them() {
    let mut stdout = Vec::new();
    stdout.extend_from_slice(super::LOGIN_ENV_SENTINEL.as_bytes());
    stdout.extend_from_slice(b"GOOD=yes\0BAD=");
    stdout.extend_from_slice(&[0xff, 0xfe]);
    stdout.extend_from_slice(b"\0ALSO_GOOD=yes\0");
    stdout.extend_from_slice(super::LOGIN_ENV_SENTINEL_END.as_bytes());

    let parsed = super::parse_login_shell_environment(&stdout);

    assert_eq!(parsed.get("GOOD").map(String::as_str), Some("yes"));
    assert_eq!(parsed.get("ALSO_GOOD").map(String::as_str), Some("yes"));
    assert!(!parsed.contains_key("BAD"));
}

/// The user's own editor choice reaches a pane the same way whether the app
/// was launched from a terminal or from the Dock. The PTY layer still
/// installs its own editor when the profile sets neither.
#[test]
fn login_env_parse_imports_the_editor_the_profile_chose() {
    let stdout = format!(
        "{}EDITOR=hx\0VISUAL=hx\0{}",
        super::LOGIN_ENV_SENTINEL,
        super::LOGIN_ENV_SENTINEL_END
    );

    let parsed = super::parse_login_shell_environment(stdout.as_bytes());

    assert_eq!(parsed.get("EDITOR").map(String::as_str), Some("hx"));
    assert_eq!(parsed.get("VISUAL").map(String::as_str), Some("hx"));
}

/// NUL delimiting is what makes a multi-line export survive the round trip.
#[test]
fn login_env_parse_keeps_values_containing_newlines_and_equals_signs() {
    let stdout = format!(
        "{}NODE_EXTRA_CA_CERTS=-----BEGIN-----\nline2\n-----END-----\0CONN=a=b=c\0{}",
        super::LOGIN_ENV_SENTINEL,
        super::LOGIN_ENV_SENTINEL_END
    );

    let parsed = super::parse_login_shell_environment(stdout.as_bytes());

    assert_eq!(
        parsed.get("NODE_EXTRA_CA_CERTS").map(String::as_str),
        Some("-----BEGIN-----\nline2\n-----END-----")
    );
    assert_eq!(parsed.get("CONN").map(String::as_str), Some("a=b=c"));
}

/// Keys the PTY layer owns are dropped at the source, so a profile can
/// never rename the terminal or hand a pane the capture shell's own working
/// directory. `PATH` is excluded because it is already unioned separately.
/// Pane identity is not defended here — `configure_pty_environment` scrubs
/// `OPTIONAL_PTY_ENV` after the fill and owns that invariant.
#[test]
fn login_env_parse_drops_keys_the_pty_layer_owns() {
    let stdout = format!(
        "{}PWD=/tmp/capture\0ZDOTDIR=/tmp/z\0TERM=xterm-kitty\0PATH=/only/profile\0KEEP=yes\0{}",
        super::LOGIN_ENV_SENTINEL,
        super::LOGIN_ENV_SENTINEL_END
    );

    let parsed = super::parse_login_shell_environment(stdout.as_bytes());

    for owned in ["PWD", "ZDOTDIR", "TERM", "PATH"] {
        assert!(
            !parsed.contains_key(owned),
            "{owned} should not be imported"
        );
    }
    assert_eq!(parsed.get("KEEP").map(String::as_str), Some("yes"));
}

#[test]
fn a_shell_without_a_locale_gets_a_utf8_one() {
    let mut environment = HashMap::from([("LANG".to_string(), String::new())]);
    ensure_utf8_locale(&mut environment);
    assert!(environment["LANG"].ends_with(".UTF-8"));
}

#[test]
fn the_shell_locale_is_kept() {
    let mut environment = HashMap::from([("LC_CTYPE".to_string(), "fr_FR.UTF-8".to_string())]);
    ensure_utf8_locale(&mut environment);
    assert!(!environment.contains_key("LANG"));
    assert_eq!(
        environment.get("LC_CTYPE").map(String::as_str),
        Some("fr_FR.UTF-8")
    );
}

/// A shell that fails, or output with no sentinel at all, must degrade to
/// "no profile environment" rather than to garbage entries.
#[test]
fn login_env_parse_yields_nothing_without_a_sentinel() {
    assert!(super::parse_login_shell_environment(b"HOME=/Users/x\0").is_empty());
    assert!(super::parse_login_shell_environment(b"").is_empty());
    // Opening fence but no closing one: the shell died mid-capture, so the
    // payload is unterminated and cannot be told apart from later output.
    let truncated = format!("{}HOME=/Users/x\0", super::LOGIN_ENV_SENTINEL);
    assert!(super::parse_login_shell_environment(truncated.as_bytes()).is_empty());
}

#[test]
fn default_unix_shell_falls_back_to_an_existing_shell() {
    assert_eq!(
        default_unix_shell(|path| path == "/bin/bash" || path == "/bin/sh"),
        "/bin/bash"
    );
    assert_eq!(default_unix_shell(|_| false), "/bin/sh");
}
