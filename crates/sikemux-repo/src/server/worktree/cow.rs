//! Cross-platform copy-on-write (CoW) file cloning with clean fallback to regular copy.
//! Uses `clonefile` on macOS APFS, `FICLONE` ioctl on Linux Btrfs/XFS/bcachefs,
//! and standard copy on Windows or non-CoW/cross-device filesystems.

use std::fs;
use std::io;
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloneOutcome {
    CoW,
    Copied,
}

/// Clones `src` to `dst` using OS-native copy-on-write when supported on the
/// underlying filesystem, falling back transparently to a regular byte copy.
pub fn clone_file_or_copy(src: &Path, dst: &Path) -> io::Result<CloneOutcome> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    if try_cow_file(src, dst)? {
        return Ok(CloneOutcome::CoW);
    }
    if dst.symlink_metadata().is_ok() {
        let _ = fs::remove_file(dst);
    }
    fs::copy(src, dst)?;
    Ok(CloneOutcome::Copied)
}

/// Probes whether CoW cloning works between `src_dir` and `dst_dir` without
/// modifying `src_dir`. Creates and immediately deletes two tiny probe files
/// inside `dst_dir` after checking they share a filesystem device.
pub fn probe_cow(src_dir: &Path, dst_dir: &Path) -> bool {
    platform::probe_cow(src_dir, dst_dir)
}

/// Attempts an OS-native CoW clone from `src` to `dst`. Returns `Ok(true)` if
/// CoW succeeded, `Ok(false)` if unsupported or cross-device, or `Err` on real IO errors.
pub fn try_cow_file(src: &Path, dst: &Path) -> io::Result<bool> {
    platform::try_cow_file(src, dst)
}

#[cfg(target_os = "macos")]
mod platform {
    use std::ffi::CString;
    use std::fs;
    use std::io;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;
    use std::path::Path;

    const CLONE_NOFOLLOW: u32 = 0x0001;

    pub fn probe_cow(src_dir: &Path, dst_dir: &Path) -> bool {
        if fs::create_dir_all(dst_dir).is_err() {
            return false;
        }
        let (Ok(src_meta), Ok(dst_meta)) = (fs::metadata(src_dir), fs::metadata(dst_dir)) else {
            return false;
        };
        if src_meta.dev() != dst_meta.dev() {
            return false;
        }
        let token = uuid::Uuid::new_v4().simple().to_string();
        let probe_src = dst_dir.join(format!(".sikemux-cow-probe-src-{token}"));
        let probe_dst = dst_dir.join(format!(".sikemux-cow-probe-dst-{token}"));
        let ok = fs::write(&probe_src, b"cow").is_ok()
            && try_cow_file(&probe_src, &probe_dst).unwrap_or(false);
        let _ = fs::remove_file(&probe_src);
        let _ = fs::remove_file(&probe_dst);
        ok
    }

    pub fn try_cow_file(src: &Path, dst: &Path) -> io::Result<bool> {
        let Some(parent) = dst.parent() else {
            return Ok(false);
        };
        let (Ok(src_meta), Ok(parent_meta)) = (fs::symlink_metadata(src), fs::metadata(parent))
        else {
            return Ok(false);
        };
        if !src_meta.is_file() || src_meta.dev() != parent_meta.dev() {
            return Ok(false);
        }
        if dst.symlink_metadata().is_ok() {
            let _ = fs::remove_file(dst);
        }
        let (from, to) = (c_path(src)?, c_path(dst)?);
        // SAFETY: both are NUL-terminated paths that live through the call.
        if unsafe { libc::clonefile(from.as_ptr(), to.as_ptr(), CLONE_NOFOLLOW) } == 0 {
            return Ok(true);
        }
        let error = io::Error::last_os_error();
        if matches!(
            error.raw_os_error(),
            Some(
                libc::ENOTSUP
                    | libc::EOPNOTSUPP
                    | libc::EXDEV
                    | libc::EINVAL
                    | libc::EACCES
                    | libc::EPERM
                    | libc::ENOSYS
            )
        ) {
            return Ok(false);
        }
        Err(error)
    }

    fn c_path(path: &Path) -> io::Result<CString> {
        CString::new(path.as_os_str().as_bytes()).map_err(io::Error::other)
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use std::fs::{self, File};
    use std::io;
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::MetadataExt;
    use std::path::Path;

    // Linux FICLONE ioctl (`_IOW(0x94, 9, int)`). `libc::Ioctl` adapts to glibc/musl width.
    const FICLONE: libc::Ioctl = 0x4004_9409 as libc::Ioctl;

    pub fn probe_cow(src_dir: &Path, dst_dir: &Path) -> bool {
        if fs::create_dir_all(dst_dir).is_err() {
            return false;
        }
        let (Ok(src_meta), Ok(dst_meta)) = (fs::metadata(src_dir), fs::metadata(dst_dir)) else {
            return false;
        };
        if src_meta.dev() != dst_meta.dev() {
            return false;
        }
        let token = uuid::Uuid::new_v4().simple().to_string();
        let probe_src = dst_dir.join(format!(".sikemux-cow-probe-src-{token}"));
        let probe_dst = dst_dir.join(format!(".sikemux-cow-probe-dst-{token}"));
        let ok = fs::write(&probe_src, b"cow").is_ok()
            && try_cow_file(&probe_src, &probe_dst).unwrap_or(false);
        let _ = fs::remove_file(&probe_src);
        let _ = fs::remove_file(&probe_dst);
        ok
    }

    pub fn try_cow_file(src: &Path, dst: &Path) -> io::Result<bool> {
        let Some(parent) = dst.parent() else {
            return Ok(false);
        };
        let (Ok(src_meta), Ok(parent_meta)) = (fs::symlink_metadata(src), fs::metadata(parent))
        else {
            return Ok(false);
        };
        if !src_meta.is_file() || src_meta.dev() != parent_meta.dev() {
            return Ok(false);
        }
        let src_file = File::open(src)?;
        if dst.symlink_metadata().is_ok() {
            let _ = fs::remove_file(dst);
        }
        let dst_file = File::create(dst)?;
        // SAFETY: FICLONE takes the source file descriptor by value on Linux filesystems.
        let status = unsafe { libc::ioctl(dst_file.as_raw_fd(), FICLONE, src_file.as_raw_fd()) };
        if status == 0 {
            let _ = dst_file.set_permissions(src_meta.permissions());
            if let Ok(modified) = src_meta.modified() {
                let _ = dst_file.set_modified(modified);
            }
            return Ok(true);
        }
        let error = io::Error::last_os_error();
        let _ = fs::remove_file(dst);
        if matches!(
            error.raw_os_error(),
            Some(
                libc::EOPNOTSUPP
                    | libc::EXDEV
                    | libc::EINVAL
                    | libc::ENOSYS
                    | libc::EPERM
                    | libc::EACCES
                    | libc::ENOTTY
            )
        ) {
            return Ok(false);
        }
        Err(error)
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
mod platform {
    use std::io;
    use std::path::Path;

    pub fn probe_cow(_src_dir: &Path, _dst_dir: &Path) -> bool {
        false
    }

    pub fn try_cow_file(_src: &Path, _dst: &Path) -> io::Result<bool> {
        Ok(false)
    }
}
