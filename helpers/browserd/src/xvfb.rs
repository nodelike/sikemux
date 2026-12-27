//! Private Xvfb display lifecycle for `sikemux-browserd`.

use std::io::Read;
use std::os::fd::{FromRawFd, RawFd};
use std::time::{Duration, Instant};

use sikemux_process::command::{Child, Stdio};
use sikemux_process::user_environment;

const DISPLAY_READY_TIMEOUT: Duration = Duration::from_secs(5);
const SHUTDOWN_GRACE: Duration = Duration::from_millis(400);

pub(crate) struct Xvfb {
    child: Child,
    display: String,
}

impl Xvfb {
    /// Launches a private `Xvfb` server with `-displayfd` and waits until it advertises a display.
    pub(crate) fn start(width: u32, height: u32) -> Result<Self, String> {
        let (read_fd, write_fd) = create_pipe()?;

        let mut cmd = user_environment::command("Xvfb");
        cmd.arg("-displayfd")
            .arg(write_fd.to_string())
            .arg("-screen")
            .arg("0")
            .arg(format!("{width}x{height}x24"))
            .arg("-nolisten")
            .arg("tcp")
            .arg("-noreset")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());

        // SAFETY: `prctl(PR_SET_PDEATHSIG, SIGTERM)` is async-signal-safe and ensures the
        // private Xvfb exits if `sikemux-browserd` dies unexpectedly.
        unsafe {
            cmd.pre_exec(|| {
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
                Ok(())
            });
        }

        let spawned = cmd.spawn();
        // Close the write end in the parent regardless of spawn outcome so reads see EOF on exit.
        // SAFETY: `write_fd` is a valid owned pipe fd created above and not closed elsewhere.
        unsafe {
            libc::close(write_fd);
        }

        let mut child = match spawned {
            Ok(child) => child,
            Err(error) => {
                // SAFETY: `read_fd` is owned here and no File wrapper has taken ownership yet.
                unsafe {
                    libc::close(read_fd);
                }
                return Err(format!("failed to start Xvfb: {error}"));
            }
        };

        let raw = read_display_line(read_fd, DISPLAY_READY_TIMEOUT);
        match raw.and_then(|line| parse_display_number(&line)) {
            Ok(display) => Ok(Self { child, display }),
            Err(error) => {
                let mut stderr_buf = String::new();
                if let Some(mut stderr) = child.stderr.take() {
                    let _ = stderr.read_to_string(&mut stderr_buf);
                }
                let _ = child.kill();
                let _ = child.wait();
                let detail = stderr_buf.trim();
                if detail.is_empty() {
                    Err(format!("Xvfb failed to start: {error}"))
                } else {
                    Err(format!("Xvfb failed to start: {error} ({detail})"))
                }
            }
        }
    }

    pub(crate) fn display(&self) -> &str {
        &self.display
    }
}

impl Drop for Xvfb {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(Some(_))) {
            return;
        }
        let pid = self.child.id() as libc::pid_t;
        // SAFETY: `pid` is our own live Xvfb child process that has not yet been reaped.
        unsafe {
            libc::kill(pid, libc::SIGTERM);
        }
        let deadline = Instant::now() + SHUTDOWN_GRACE;
        while Instant::now() < deadline {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn create_pipe() -> Result<(RawFd, RawFd), String> {
    let mut fds = [0 as libc::c_int; 2];
    // SAFETY: `fds` points to a valid 2-element array for `pipe(2)`.
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return Err(format!(
            "failed to create Xvfb displayfd pipe: {}",
            std::io::Error::last_os_error()
        ));
    }
    let [read_fd, write_fd] = fds;
    // Mark only the read end CLOEXEC; the write end must survive `exec` for `Xvfb -displayfd`.
    // SAFETY: `read_fd` is a valid fd just returned by `pipe(2)`.
    unsafe {
        libc::fcntl(read_fd, libc::F_SETFD, libc::FD_CLOEXEC);
    }
    Ok((read_fd, write_fd))
}

fn read_display_line(read_fd: RawFd, timeout: Duration) -> Result<String, String> {
    // SAFETY: `read_fd` is an owned, valid pipe read fd and this `File` takes exclusive ownership.
    let mut file = unsafe { std::fs::File::from_raw_fd(read_fd) };
    let deadline = Instant::now() + timeout;
    let mut bytes = Vec::with_capacity(16);
    let mut byte = [0u8; 1];

    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(format!(
                "timed out after {}s waiting for Xvfb display number",
                timeout.as_secs()
            ));
        }
        let timeout_ms = remaining.as_millis().min(i32::MAX as u128) as libc::c_int;
        let mut pfd = libc::pollfd {
            fd: read_fd,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: `pfd` is a valid single-element `pollfd` pointing to our open `read_fd`.
        let ready = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
        if ready < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(format!("poll failed on Xvfb displayfd: {err}"));
        }
        if ready == 0 {
            return Err(format!(
                "timed out after {}s waiting for Xvfb display number",
                timeout.as_secs()
            ));
        }
        match file.read(&mut byte) {
            Ok(0) => break,
            Ok(_) => {
                let [ch] = byte;
                if ch == b'\n' {
                    break;
                }
                bytes.push(ch);
                if bytes.len() >= 32 {
                    break;
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(format!("read failed on Xvfb displayfd: {err}")),
        }
    }

    String::from_utf8(bytes).map_err(|_| "Xvfb returned non-UTF-8 display number".to_owned())
}

pub(crate) fn parse_display_number(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Xvfb closed displayfd without reporting a display number".to_owned());
    }
    let num: u32 = trimmed
        .parse()
        .map_err(|_| format!("Xvfb returned invalid display number: {trimmed:?}"))?;
    Ok(format!(":{num}"))
}

#[cfg(test)]
mod tests {
    use super::parse_display_number;

    #[test]
    fn parses_xvfb_displayfd_output() {
        assert_eq!(parse_display_number("99\n").as_deref(), Ok(":99"));
        assert_eq!(parse_display_number("0\r\n").as_deref(), Ok(":0"));
        assert!(parse_display_number("").is_err());
        assert!(parse_display_number("not-a-display").is_err());
    }
}
