//! Starting a program on the Mac that outlives its caller, without `fork`. std falls back to
//! `fork` for options `posix_spawn` lacks, and on the Mac a child forked from a process with
//! many threads can be killed before it reaches `exec`.

use std::collections::BTreeMap;
use std::ffi::{CString, OsStr, OsString};
use std::io;
use std::os::fd::{AsRawFd, BorrowedFd};
use std::os::unix::ffi::OsStrExt;

use crate::command::Command;

const POSIX_SPAWN_SETSID: libc::c_int = 0x0400;

extern "C" {
    fn responsibility_spawnattrs_setdisclaim(
        attrs: *mut libc::posix_spawnattr_t,
        disclaim: libc::c_int,
    ) -> libc::c_int;
    fn posix_spawn_file_actions_addinherit_np(
        actions: *mut libc::posix_spawn_file_actions_t,
        fd: libc::c_int,
    ) -> libc::c_int;
    fn posix_spawn_file_actions_addchdir_np(
        actions: *mut libc::posix_spawn_file_actions_t,
        path: *const libc::c_char,
    ) -> libc::c_int;
}

/// How [`spawn`] starts the program. Its standard input is always `/dev/null`, and it gets no
/// other open file of the caller's.
pub struct Detached<'a> {
    /// Where its standard output and error go; `None` keeps the caller's.
    pub stdout: Option<BorrowedFd<'a>>,
    pub stderr: Option<BorrowedFd<'a>>,
    /// A session of its own, else a process group of its own.
    pub own_session: bool,
    /// Whether it answers for its own permissions, such as Screen Recording, rather than the
    /// caller's app answering for it.
    pub responsible_for_itself: bool,
}

/// Starts `command`'s program, its arguments, environment and folder, and returns its pid. A
/// thread collects its exit, so it never lingers as a zombie while the caller runs.
pub fn spawn(command: &Command, detached: Detached) -> io::Result<u32> {
    let c_string = |value: &OsStr| CString::new(value.as_bytes()).map_err(io::Error::other);
    let program = c_string(command.get_program())?;
    let args = std::iter::once(command.get_program())
        .chain(command.get_args())
        .map(c_string)
        .collect::<io::Result<Vec<_>>>()?;
    let mut variables: BTreeMap<OsString, OsString> = std::env::vars_os().collect();
    for (key, value) in command.get_envs() {
        match value {
            Some(value) => variables.insert(key.to_owned(), value.to_owned()),
            None => variables.remove(key),
        };
    }
    let environment = variables
        .into_iter()
        .map(|(mut entry, value)| {
            entry.push("=");
            entry.push(value);
            c_string(&entry)
        })
        .collect::<io::Result<Vec<_>>>()?;
    let folder = command
        .get_current_dir()
        .map(|folder| c_string(folder.as_os_str()))
        .transpose()?;
    let pointers = |strings: &[CString]| {
        strings
            .iter()
            .map(|string| string.as_ptr().cast_mut())
            .chain(std::iter::once(std::ptr::null_mut()))
            .collect::<Vec<_>>()
    };
    let (argv, envp) = (pointers(&args), pointers(&environment));
    let check = |code: libc::c_int| match code {
        0 => Ok(()),
        code => Err(io::Error::from_raw_os_error(code)),
    };
    let flags = libc::POSIX_SPAWN_CLOEXEC_DEFAULT
        | if detached.own_session {
            POSIX_SPAWN_SETSID
        } else {
            libc::POSIX_SPAWN_SETPGROUP
        };

    let mut pid: libc::pid_t = 0;
    // SAFETY: the attributes and file actions are initialised before use and destroyed once;
    // every pointer handed to posix_spawn points into the values above, which outlive the
    // call, and both lists end in null.
    let spawned = unsafe {
        let mut attrs: libc::posix_spawnattr_t = std::ptr::null_mut();
        let mut actions: libc::posix_spawn_file_actions_t = std::ptr::null_mut();
        check(libc::posix_spawnattr_init(&mut attrs))?;
        check(libc::posix_spawn_file_actions_init(&mut actions))?;
        let spawned = (|| {
            check(libc::posix_spawnattr_setflags(
                &mut attrs,
                flags as libc::c_short,
            ))?;
            if detached.responsible_for_itself {
                check(responsibility_spawnattrs_setdisclaim(&mut attrs, 1))?;
            }
            check(libc::posix_spawn_file_actions_addopen(
                &mut actions,
                0,
                c"/dev/null".as_ptr(),
                libc::O_RDONLY,
                0,
            ))?;
            for (fd, to) in [(1, detached.stdout), (2, detached.stderr)] {
                check(match to {
                    Some(to) => {
                        libc::posix_spawn_file_actions_adddup2(&mut actions, to.as_raw_fd(), fd)
                    }
                    None => posix_spawn_file_actions_addinherit_np(&mut actions, fd),
                })?;
            }
            if let Some(folder) = &folder {
                check(posix_spawn_file_actions_addchdir_np(
                    &mut actions,
                    folder.as_ptr(),
                ))?;
            }
            check(libc::posix_spawn(
                &mut pid,
                program.as_ptr(),
                &actions,
                &attrs,
                argv.as_ptr(),
                envp.as_ptr(),
            ))
        })();
        libc::posix_spawn_file_actions_destroy(&mut actions);
        libc::posix_spawnattr_destroy(&mut attrs);
        spawned
    };
    spawned?;
    std::thread::spawn(move || {
        let mut status = 0;
        // SAFETY: waitpid writes one int status into `status`.
        while unsafe { libc::waitpid(pid, &mut status, 0) } < 0
            && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted
        {}
    });
    Ok(pid as u32)
}
