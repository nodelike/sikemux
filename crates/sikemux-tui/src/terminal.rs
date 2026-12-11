//! Terminal capability probing, synchronized alt-screen rendering (DEC 2026),
//! RAII + panic + SIGTSTP/SIGCONT teardown, guarded Kitty keyboard/graphics flags,
//! and OSC 52 copy.

use std::io::{self, BufWriter, IsTerminal, Stdout, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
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
use crate::graphics::{encode_delete_all, CellMetrics, GraphicsMode};

static ALT_SCREEN_ACTIVE: AtomicBool = AtomicBool::new(false);
static KITTY_ENABLED: AtomicBool = AtomicBool::new(false);
static KITTY_GRAPHICS_ACTIVE: AtomicBool = AtomicBool::new(false);
static MOUSE_ENABLED: AtomicBool = AtomicBool::new(false);
static PASTE_ENABLED: AtomicBool = AtomicBool::new(false);

const KITTY_QUERY: &[u8] = b"\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\";
const DA1_QUERY: &[u8] = b"\x1b[c";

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
    pub kitty_graphics: bool,
    pub graphics_mode: GraphicsMode,
    pub graphics_reason: String,
    pub cell_metrics: CellMetrics,
    pub in_tmux: bool,
    pub dark_background: bool,
}

impl TerminalCaps {
    pub fn for_tests() -> Self {
        Self {
            dumb: false,
            no_color: false,
            kitty_keyboard: true,
            kitty_graphics: false,
            graphics_mode: GraphicsMode::Off,
            graphics_reason: "test fixture".to_owned(),
            cell_metrics: CellMetrics::default(),
            in_tmux: false,
            dark_background: true,
        }
    }

    pub fn detect(
        mode_override: ThemeMode,
        force_no_color: bool,
        graphics_override: GraphicsMode,
    ) -> Self {
        let term = std::env::var("TERM").unwrap_or_default();
        let term_program = std::env::var("TERM_PROGRAM").unwrap_or_default();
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

        let env_graphics = std::env::var("SIKEMUX_TUI_GRAPHICS")
            .ok()
            .and_then(|v| GraphicsMode::parse(&v));
        let effective_graphics = match graphics_override {
            GraphicsMode::Auto => env_graphics.unwrap_or(GraphicsMode::Auto),
            explicit => explicit,
        };

        let policy =
            evaluate_graphics_policy(effective_graphics, dumb, no_color, in_tmux, &term_program);
        let need_osc11 = matches!(effective_mode, ThemeMode::Auto) && !dumb;
        let need_kitty_probe = matches!(policy, GraphicsPolicy::Probe);

        let tty_probe = if need_osc11 || need_kitty_probe {
            probe_terminal_tty(need_osc11, need_kitty_probe, Duration::from_millis(120))
        } else {
            TtyProbeResult {
                dark_background: None,
                kitty_graphics_ok: false,
                cell_px: probe_cell_pixels(),
            }
        };

        let dark_background = match effective_mode {
            ThemeMode::Dark => true,
            ThemeMode::Light => false,
            ThemeMode::Auto => tty_probe.dark_background.unwrap_or(true),
        };

        let (kitty_graphics, graphics_reason) = match policy {
            GraphicsPolicy::Disabled(reason) => (false, reason.to_owned()),
            GraphicsPolicy::ForceOn(reason) => (true, reason.to_owned()),
            GraphicsPolicy::Probe => {
                if tty_probe.kitty_graphics_ok {
                    (true, "Kitty graphics protocol detected".to_owned())
                } else {
                    (
                        false,
                        "terminal did not acknowledge Kitty graphics".to_owned(),
                    )
                }
            }
        };

        Self {
            dumb,
            no_color,
            kitty_keyboard,
            kitty_graphics,
            graphics_mode: effective_graphics,
            graphics_reason,
            cell_metrics: CellMetrics::from_cell_px(tty_probe.cell_px),
            in_tmux,
            dark_background,
        }
    }

    pub fn graphics_summary(&self) -> String {
        let px = match self.cell_metrics.cell_px {
            Some((w, h)) => format!(", {w}x{h}px cells"),
            None => String::new(),
        };
        if self.kitty_graphics {
            format!(
                "kitty ({}x1{px}, {})",
                self.cell_metrics.icon_cols, self.graphics_reason
            )
        } else {
            format!("off ({}{px})", self.graphics_reason)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GraphicsPolicy {
    Disabled(&'static str),
    ForceOn(&'static str),
    Probe,
}

fn evaluate_graphics_policy(
    mode: GraphicsMode,
    dumb: bool,
    no_color: bool,
    in_tmux: bool,
    term_program: &str,
) -> GraphicsPolicy {
    if mode == GraphicsMode::Off {
        return GraphicsPolicy::Disabled("disabled via --graphics=off");
    }
    if dumb {
        return GraphicsPolicy::Disabled("dumb terminal");
    }
    if no_color {
        return GraphicsPolicy::Disabled("NO_COLOR active");
    }
    if mode == GraphicsMode::Kitty {
        return GraphicsPolicy::ForceOn("forced via --graphics=kitty");
    }
    let tp = term_program.trim().to_ascii_lowercase();
    if tp == "wezterm" {
        // WezTerm answers `a=q` with OK but does not implement U+10EEEE Unicode placeholders.
        return GraphicsPolicy::Disabled("WezTerm lacks U+10EEEE placeholders");
    }
    if in_tmux {
        return GraphicsPolicy::Disabled("tmux fallback");
    }
    if tp == "apple_terminal" || tp.contains("vscode") {
        return GraphicsPolicy::Disabled("terminal lacks Kitty graphics");
    }
    GraphicsPolicy::Probe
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

struct TtyProbeResult {
    dark_background: Option<bool>,
    kitty_graphics_ok: bool,
    cell_px: Option<(u16, u16)>,
}

/// Single bounded pre-loop `/dev/tty` probe combining OSC 11 background luminance,
/// Kitty Graphics `a=q`, DA1 sentinel (`\x1b[c`), and `TIOCGWINSZ` pixel cell metrics.
fn probe_terminal_tty(
    need_osc11: bool,
    need_kitty_probe: bool,
    timeout: Duration,
) -> TtyProbeResult {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return TtyProbeResult {
            dark_background: None,
            kitty_graphics_ok: false,
            cell_px: None,
        };
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        use std::os::unix::io::AsRawFd;

        let Ok(tty) = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open("/dev/tty")
        else {
            return TtyProbeResult {
                dark_background: None,
                kitty_graphics_ok: false,
                cell_px: None,
            };
        };
        let fd = tty.as_raw_fd();
        let cell_px = read_cell_pixels_fd(fd);

        // Skip raw-mode escape queries when running in a background process group so
        // tcsetattr / tty writes can never raise SIGTTOU and stop the process.
        // SAFETY: `tcgetpgrp` and `getpgrp` are standard POSIX queries with no pointer args.
        let is_foreground = unsafe { libc::tcgetpgrp(fd) == libc::getpgrp() };
        if !is_foreground || fd < 0 || fd >= libc::FD_SETSIZE as i32 {
            return TtyProbeResult {
                dark_background: None,
                kitty_graphics_ok: false,
                cell_px,
            };
        }

        if enable_raw_mode().is_err() {
            return TtyProbeResult {
                dark_background: None,
                kitty_graphics_ok: false,
                cell_px,
            };
        }

        let response = (|| -> Vec<u8> {
            let mut writer = &tty;
            if need_osc11 && writer.write_all(b"\x1b]11;?\x07").is_err() {
                return Vec::new();
            }
            if need_kitty_probe && writer.write_all(KITTY_QUERY).is_err() {
                return Vec::new();
            }
            if writer.write_all(DA1_QUERY).is_err() || writer.flush().is_err() {
                return Vec::new();
            }

            let deadline = std::time::Instant::now() + timeout;
            let mut out = Vec::with_capacity(128);
            let mut buf = [0u8; 128];
            while std::time::Instant::now() < deadline {
                let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                if remaining.is_zero() {
                    break;
                }
                let mut tv = libc::timeval {
                    tv_sec: remaining.as_secs() as libc::time_t,
                    tv_usec: remaining.subsec_micros() as libc::suseconds_t,
                };
                // SAFETY: `fd_set` is POD zero-initialized and `0 <= fd < FD_SETSIZE` was checked.
                let ready = unsafe {
                    let mut rfds: libc::fd_set = std::mem::zeroed();
                    libc::FD_ZERO(&mut rfds);
                    libc::FD_SET(fd, &mut rfds);
                    let rc = libc::select(
                        fd + 1,
                        &mut rfds,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        &mut tv,
                    );
                    rc > 0 && libc::FD_ISSET(fd, &rfds)
                };
                if !ready {
                    break;
                }
                // SAFETY: `fd` is opened `O_NONBLOCK` and `buf` is valid writable storage.
                let n = unsafe { libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) };
                if n > 0 {
                    if let Some(slice) = buf.get(..n as usize) {
                        out.extend_from_slice(slice);
                    }
                    if has_da1_reply(&out) {
                        break;
                    }
                } else if n == 0 {
                    break;
                } else {
                    let err = io::Error::last_os_error();
                    if err.kind() == io::ErrorKind::WouldBlock
                        || err.kind() == io::ErrorKind::Interrupted
                    {
                        continue;
                    }
                    break;
                }
            }
            out
        })();
        let _ = disable_raw_mode();

        let text = String::from_utf8_lossy(&response);
        TtyProbeResult {
            dark_background: if need_osc11 {
                parse_osc11_dark(&text)
            } else {
                None
            },
            kitty_graphics_ok: need_kitty_probe && parse_kitty_graphics_ok(&text),
            cell_px,
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (need_osc11, need_kitty_probe, timeout);
        TtyProbeResult {
            dark_background: None,
            kitty_graphics_ok: false,
            cell_px: None,
        }
    }
}

fn probe_cell_pixels() -> Option<(u16, u16)> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        use std::os::unix::io::AsRawFd;
        let tty = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open("/dev/tty")
            .ok()?;
        read_cell_pixels_fd(tty.as_raw_fd())
    }
    #[cfg(not(unix))]
    {
        None
    }
}

#[cfg(unix)]
fn read_cell_pixels_fd(fd: std::os::unix::io::RawFd) -> Option<(u16, u16)> {
    let mut ws = libc::winsize {
        ws_row: 0,
        ws_col: 0,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: `ws` is a valid mutable `libc::winsize` for `TIOCGWINSZ`.
    let rc = unsafe { libc::ioctl(fd, libc::TIOCGWINSZ, &mut ws) };
    if rc != 0 || ws.ws_col == 0 || ws.ws_row == 0 || ws.ws_xpixel == 0 || ws.ws_ypixel == 0 {
        return None;
    }
    let cell_w = ws.ws_xpixel / ws.ws_col;
    let cell_h = ws.ws_ypixel / ws.ws_row;
    (cell_w > 0 && cell_h > 0).then_some((cell_w, cell_h))
}

/// Checks whether a VT100 Primary Device Attributes (`CSI ? ... c`) sentinel reply has arrived.
pub fn has_da1_reply(bytes: &[u8]) -> bool {
    let mut i = 0usize;
    while let Some(window) = bytes.get(i..i.saturating_add(3)) {
        if window == b"\x1b[?" {
            let mut j = i + 3;
            while let Some(&b) = bytes.get(j) {
                if b == b'c' {
                    return true;
                }
                if !(b.is_ascii_digit() || b == b';') {
                    break;
                }
                j += 1;
            }
        }
        i += 1;
    }
    false
}

/// Parses a Kitty Graphics `a=q` probe response (`ESC _ G i=31;OK ESC \`).
pub fn parse_kitty_graphics_ok(reply: &str) -> bool {
    reply.contains("\x1b_Gi=31;OK")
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
    if KITTY_GRAPHICS_ACTIVE.swap(false, Ordering::AcqRel) {
        let _ = out.write_all(encode_delete_all());
    }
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
    graphics_sink: Arc<Mutex<Vec<u8>>>,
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
        KITTY_GRAPHICS_ACTIVE.store(caps.kitty_graphics, Ordering::Release);
        stdout.flush()?;

        let graphics_sink = Arc::new(Mutex::new(Vec::new()));
        let backend =
            WidthSafeBackend::with_preamble(CrosstermBackend::new(stdout), graphics_sink.clone());
        let terminal = Terminal::new(backend)?;
        Ok(Self {
            terminal,
            caps,
            graphics_sink,
        })
    }

    pub fn caps(&self) -> &TerminalCaps {
        &self.caps
    }

    pub fn graphics_sink(&self) -> Arc<Mutex<Vec<u8>>> {
        self.graphics_sink.clone()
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
        KITTY_GRAPHICS_ACTIVE.store(self.caps.kitty_graphics, Ordering::Release);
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

    #[test]
    fn kitty_probe_and_da1_parsers_work() {
        let ghostty = "\x1b]11;rgb:0b0b/0b0b/0d0d\x07\x1b_Gi=31;OK\x1b\\\x1b[?62;22c";
        assert!(has_da1_reply(ghostty.as_bytes()));
        assert!(parse_kitty_graphics_ok(ghostty));
        assert_eq!(parse_osc11_dark(ghostty), Some(true));

        let alacritty = "\x1b]11;rgb:1010/1010/1414\x1b\\\x1b[?6c";
        assert!(has_da1_reply(alacritty.as_bytes()));
        assert!(!parse_kitty_graphics_ok(alacritty));
    }

    #[test]
    fn graphics_policy_guards_wezterm_tmux_and_no_color() {
        assert!(matches!(
            evaluate_graphics_policy(GraphicsMode::Auto, false, false, false, "WezTerm"),
            GraphicsPolicy::Disabled(_)
        ));
        assert!(matches!(
            evaluate_graphics_policy(GraphicsMode::Auto, false, false, true, "ghostty"),
            GraphicsPolicy::Disabled(_)
        ));
        assert!(matches!(
            evaluate_graphics_policy(GraphicsMode::Auto, false, true, false, "ghostty"),
            GraphicsPolicy::Disabled(_)
        ));
        assert!(matches!(
            evaluate_graphics_policy(GraphicsMode::Auto, false, false, false, "ghostty"),
            GraphicsPolicy::Probe
        ));
        assert!(matches!(
            evaluate_graphics_policy(GraphicsMode::Kitty, false, false, false, "WezTerm"),
            GraphicsPolicy::ForceOn(_)
        ));
        assert!(matches!(
            evaluate_graphics_policy(GraphicsMode::Off, false, false, false, "ghostty"),
            GraphicsPolicy::Disabled(_)
        ));
    }
}
