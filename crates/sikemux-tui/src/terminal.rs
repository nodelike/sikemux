//! Terminal capability probing, synchronized alt-screen rendering (DEC 2026),
//! RAII + panic + SIGTSTP/SIGCONT teardown, guarded Kitty keyboard flags, and OSC 52 copy.

use std::io::{self, BufWriter, Stdout, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use base64::Engine;
use crossterm::cursor::SetCursorStyle;
use crossterm::event::{
    DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
    KeyboardEnhancementFlags, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, BeginSynchronizedUpdate, EndSynchronizedUpdate,
    EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::{Frame, Terminal};

use crate::backend::WidthSafeBackend;

static ALT_SCREEN_ACTIVE: AtomicBool = AtomicBool::new(false);
static KITTY_ENABLED: AtomicBool = AtomicBool::new(false);
static MOUSE_ENABLED: AtomicBool = AtomicBool::new(false);
static PASTE_ENABLED: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemeMode {
    Auto,
    Dark,
    Light,
}

impl ThemeMode {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "dark" => Some(Self::Dark),
            "light" => Some(Self::Light),
            _ => None,
        }
    }
}

/// Detected terminal capabilities resolved once at startup before entering the event loop.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalCaps {
    pub dumb: bool,
    pub no_color: bool,
    pub kitty_keyboard: bool,
    pub in_tmux: bool,
    pub dark_background: bool,
}

impl TerminalCaps {
    pub fn detect(mode_override: ThemeMode, force_no_color: bool) -> Self {
        let term = std::env::var("TERM").unwrap_or_default();
        let dumb = term.eq_ignore_ascii_case("dumb") || term.is_empty();
        let no_color = force_no_color || dumb || std::env::var_os("NO_COLOR").is_some();
        let in_tmux = std::env::var_os("TMUX").is_some();
        let kitty_keyboard = !dumb && safe_for_kitty_keyboard(&term, in_tmux);

        let env_mode = std::env::var("SIKEMUX_TUI_MODE")
            .ok()
            .and_then(|v| ThemeMode::parse(&v));
        let effective_mode = match mode_override {
            ThemeMode::Auto => env_mode.unwrap_or(ThemeMode::Auto),
            explicit => explicit,
        };
        let dark_background = match effective_mode {
            ThemeMode::Dark => true,
            ThemeMode::Light => false,
            ThemeMode::Auto => {
                if dumb {
                    true
                } else {
                    probe_dark_background(Duration::from_millis(120)).unwrap_or(true)
                }
            }
        };

        Self {
            dumb,
            no_color,
            kitty_keyboard,
            in_tmux,
            dark_background,
        }
    }
}

/// Guards Kitty `DISAMBIGUATE_ESCAPE_CODES` against known dead-key traps (WSL, VS Code,
/// Apple Terminal, dumb terminals, and tmux without explicit passthrough).
fn safe_for_kitty_keyboard(term: &str, in_tmux: bool) -> bool {
    if in_tmux {
        return false;
    }
    if std::env::var_os("WSL_DISTRO_NAME").is_some() || std::env::var_os("WSL_INTEROP").is_some() {
        return false;
    }
    let term_program = std::env::var("TERM_PROGRAM")
        .unwrap_or_default()
        .to_ascii_lowercase();
    if term_program.contains("vscode") || term_program == "apple_terminal" {
        return false;
    }
    let lower_term = term.to_ascii_lowercase();
    lower_term.contains("kitty")
        || lower_term.contains("ghostty")
        || lower_term.contains("wezterm")
        || lower_term.contains("alacritty")
        || term_program.contains("ghostty")
        || term_program.contains("wezterm")
        || term_program.contains("iterm")
        || term_program.contains("kitty")
}

/// One-shot bounded OSC 11 background color probe run BEFORE the event loop starts,
/// so query replies never leak into the composer. Returns `Some(true)` for dark,
/// `Some(false)` for light, or `None` on timeout/unsupported terminal.
fn probe_dark_background(timeout: Duration) -> Option<bool> {
    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;

        let tty = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/tty")
            .ok()?;
        let fd = tty.as_raw_fd();
        if enable_raw_mode().is_err() {
            return None;
        }
        let result = (|| -> Option<bool> {
            let mut writer = &tty;
            writer.write_all(b"\x1b]11;?\x07").ok()?;
            writer.flush().ok()?;

            let deadline = std::time::Instant::now() + timeout;
            let mut response = Vec::with_capacity(64);
            let mut buf = [0u8; 64];
            while std::time::Instant::now() < deadline {
                let remaining = deadline
                    .saturating_duration_since(std::time::Instant::now())
                    .as_millis()
                    .min(i32::MAX as u128) as i32;
                let mut pollfd = libc::pollfd {
                    fd,
                    events: libc::POLLIN,
                    revents: 0,
                };
                // SAFETY: `pollfd` points to a single valid stack struct.
                let ready = unsafe { libc::poll(&mut pollfd, 1, remaining.max(1)) };
                if ready <= 0 {
                    break;
                }
                // SAFETY: `buf` is valid writable storage of `buf.len()` bytes.
                let n = unsafe { libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) };
                if n <= 0 {
                    break;
                }
                if let Some(slice) = buf.get(..n as usize) {
                    response.extend_from_slice(slice);
                }
                if response.contains(&0x07) || response.windows(2).any(|w| w == b"\x1b\\") {
                    break;
                }
            }
            parse_osc11_dark(&String::from_utf8_lossy(&response))
        })();
        let _ = disable_raw_mode();
        result
    }
    #[cfg(not(unix))]
    {
        let _ = timeout;
        None
    }
}

/// Parses an OSC 11 reply (`rgb:RRRR/GGGG/BBBB`) into `Some(is_dark)`.
pub fn parse_osc11_dark(reply: &str) -> Option<bool> {
    let rgb = reply.split("rgb:").nth(1)?;
    let cleaned = rgb.split(['\x07', '\x1b']).next().unwrap_or(rgb).trim();
    let mut parts = cleaned.split('/');
    let r = parse_osc_channel(parts.next()?)?;
    let g = parse_osc_channel(parts.next()?)?;
    let b = parse_osc_channel(parts.next()?)?;
    let luminance = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    Some(luminance < 0.5)
}

fn parse_osc_channel(hex_str: &str) -> Option<f64> {
    let digits = hex_str.trim();
    if digits.is_empty() || digits.len() > 4 {
        return None;
    }
    let val = u32::from_str_radix(digits, 16).ok()?;
    let max = (1u32 << (digits.len() * 4)).saturating_sub(1);
    (max > 0).then(|| f64::from(val) / f64::from(max))
}

/// Encodes an `OSC 52` clipboard write sequence, wrapping in tmux DCS passthrough when inside tmux.
pub fn osc52_sequence(text: &str, in_tmux: bool) -> String {
    let encoded = base64::engine::general_purpose::STANDARD.encode(text.as_bytes());
    let raw = format!("\x1b]52;c;{encoded}\x07");
    if in_tmux {
        let escaped = raw.replace('\x1b', "\x1b\x1b");
        format!("\x1bPtmux;{escaped}\x1b\\")
    } else {
        raw
    }
}

/// Writes an `OSC 52` clipboard copy sequence directly to stdout.
pub fn copy_to_clipboard(text: &str, in_tmux: bool) -> io::Result<()> {
    let seq = osc52_sequence(text, in_tmux);
    let mut out = io::stdout();
    out.write_all(seq.as_bytes())?;
    out.flush()
}

/// Restores terminal state unconditionally. Safe to call from Drop, panic hooks, and SIGTSTP.
pub fn restore_terminal_state() {
    let mut out = io::stdout();
    if KITTY_ENABLED.swap(false, Ordering::AcqRel) {
        let _ = execute!(out, PopKeyboardEnhancementFlags);
    }
    if MOUSE_ENABLED.swap(false, Ordering::AcqRel) {
        let _ = execute!(out, DisableMouseCapture);
    }
    if PASTE_ENABLED.swap(false, Ordering::AcqRel) {
        let _ = execute!(out, DisableBracketedPaste);
    }
    let _ = execute!(out, SetCursorStyle::DefaultUserShape);
    if ALT_SCREEN_ACTIVE.swap(false, Ordering::AcqRel) {
        let _ = execute!(out, LeaveAlternateScreen);
    }
    let _ = disable_raw_mode();
    let _ = out.flush();
}

/// Installs a panic hook that always restores the terminal before printing the panic payload.
pub fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore_terminal_state();
        previous(info);
    }));
}

/// Owned alt-screen Ratatui terminal with synchronized output and guaranteed teardown.
pub struct TerminalSession {
    terminal: Terminal<WidthSafeBackend<CrosstermBackend<BufWriter<Stdout>>>>,
    caps: TerminalCaps,
}

impl TerminalSession {
    pub fn enter(caps: TerminalCaps) -> io::Result<Self> {
        install_panic_hook();
        enable_raw_mode()?;

        let mut stdout = BufWriter::with_capacity(64 * 1024, io::stdout());
        execute!(stdout, EnterAlternateScreen)?;
        ALT_SCREEN_ACTIVE.store(true, Ordering::Release);

        execute!(stdout, EnableBracketedPaste)?;
        PASTE_ENABLED.store(true, Ordering::Release);

        execute!(stdout, EnableMouseCapture)?;
        MOUSE_ENABLED.store(true, Ordering::Release);

        if caps.kitty_keyboard {
            let flags = KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES;
            if execute!(stdout, PushKeyboardEnhancementFlags(flags)).is_ok() {
                KITTY_ENABLED.store(true, Ordering::Release);
            }
        }
        stdout.flush()?;

        let backend = WidthSafeBackend::new(CrosstermBackend::new(stdout));
        let terminal = Terminal::new(backend)?;
        Ok(Self { terminal, caps })
    }

    pub fn caps(&self) -> &TerminalCaps {
        &self.caps
    }

    /// Renders one frame wrapped in `DEC 2026` synchronized update markers with a single flush.
    pub fn draw(&mut self, render: impl FnOnce(&mut Frame<'_>)) -> io::Result<()> {
        execute!(self.terminal.backend_mut(), BeginSynchronizedUpdate)?;
        let draw_result = self.terminal.draw(render).map(|_| ());
        let end_result = execute!(self.terminal.backend_mut(), EndSynchronizedUpdate);
        let flush_result = self.terminal.backend_mut().flush();
        draw_result?;
        end_result?;
        flush_result?;
        Ok(())
    }

    /// Temporarily suspends raw mode and alt-screen (for `Ctrl+Z` / `SIGTSTP`).
    pub fn suspend(&mut self) -> io::Result<()> {
        restore_terminal_state();
        #[cfg(unix)]
        {
            // SAFETY: raising SIGTSTP on our own process is standard job-control suspend.
            unsafe {
                libc::raise(libc::SIGTSTP);
            }
        }
        self.resume()
    }

    /// Restores alt-screen, raw mode, and terminal flags after `SIGCONT`.
    pub fn resume(&mut self) -> io::Result<()> {
        enable_raw_mode()?;
        let backend = self.terminal.backend_mut();
        execute!(backend, EnterAlternateScreen)?;
        ALT_SCREEN_ACTIVE.store(true, Ordering::Release);
        execute!(backend, EnableBracketedPaste)?;
        PASTE_ENABLED.store(true, Ordering::Release);
        execute!(backend, EnableMouseCapture)?;
        MOUSE_ENABLED.store(true, Ordering::Release);
        if self.caps.kitty_keyboard {
            let flags = KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES;
            if execute!(backend, PushKeyboardEnhancementFlags(flags)).is_ok() {
                KITTY_ENABLED.store(true, Ordering::Release);
            }
        }
        backend.flush()?;
        self.terminal.clear()?;
        Ok(())
    }
}

impl Drop for TerminalSession {
    fn drop(&mut self) {
        restore_terminal_state();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn osc11_parses_dark_and_light_backgrounds() {
        assert_eq!(
            parse_osc11_dark("\x1b]11;rgb:0b0b/0b0b/0d0d\x07"),
            Some(true)
        );
        assert_eq!(
            parse_osc11_dark("\x1b]11;rgb:ffff/ffff/ffff\x1b\\"),
            Some(false)
        );
        assert_eq!(parse_osc11_dark("garbage"), None);
    }

    #[test]
    fn osc52_wraps_tmux_dcs_passthrough() {
        let plain = osc52_sequence("hi", false);
        assert_eq!(plain, "\x1b]52;c;aGk=\x07");
        let tmux = osc52_sequence("hi", true);
        assert_eq!(tmux, "\x1bPtmux;\x1b\x1b]52;c;aGk=\x07\x1b\\");
    }
}
