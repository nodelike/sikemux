#![cfg_attr(windows, windows_subsystem = "windows")]

use sikemux_gpui::{console, core, icons, memory, store, theme, window_bounds, windows};
use sikemux_hostkit::crash_reports::{self, Process};

fn main() {
    #[cfg(target_os = "linux")]
    hand_cli_to_core();
    #[cfg(target_os = "linux")]
    forget_stale_appimage_runtime();
    #[cfg(unix)]
    {
        sikemux_process::files::forget_stale_tmpdir();
        sikemux_process::files::raise_open_file_limit();
    }
    #[cfg(windows)]
    start_core_at_sign_in();
    let began = std::time::SystemTime::now();
    sikemux_hostkit::panic_reports::record_panics("app", sikemux_buildinfo::COMMIT);
    crash_reports::start(Process::App, None, None);
    #[cfg(target_os = "linux")]
    {
        sikemux_browser::choose_page_rendering();
        sikemux_gpui::xwayland_scale::choose();
    }
    console::install();
    let (handed, opened) = tokio::sync::mpsc::unbounded_channel();
    #[cfg(target_os = "linux")]
    if !sikemux_gpui::second_start::take_over(handed.clone()) {
        return;
    }
    #[cfg(target_os = "linux")]
    let display_session = match linux_display_session() {
        Ok(session) => session,
        Err(error) => {
            eprintln!("sikemux: could not connect to a Linux display server ({error})");
            crash_reports::stop();
            std::process::exit(1);
        }
    };
    let linking = std::time::SystemTime::now();
    let link = core::start(core::Home::of(sikemux_buildinfo::identity()));
    let linked = std::time::SystemTime::now();
    let app = gpui_kit::application();
    #[cfg(target_os = "linux")]
    let app = app.with_windowing(gpui_kit::WindowingRequest::Windowed(display_session));
    let app = app.with_assets(icons::Icons);
    app.on_open_urls(move |urls| {
        let _ = handed.send(urls);
    });
    app.run(move |cx| {
        gpui_kit::init(cx);
        theme::install(cx);
        sikemux_gpui::i18n::speak(None);
        memory::log(cx);
        cx.set_app_identity(core::IDENTIFIER, core::NAME);
        let behind = std::env::var_os(sikemux_process::vars::LAUNCH_BEHIND).is_some();
        #[cfg(feature = "drive")]
        let behind = behind || sikemux_gpui::drive::stays_behind();
        let store = store::AppStore::init(link, cx);
        let mut initial = window_bounds::initial_windows(cx).into_iter();
        #[expect(clippy::expect_used, reason = "the app cannot run without its window")]
        let mut first = initial.next().expect("at least one initial window");
        first.is_primary = true;
        #[expect(clippy::expect_used, reason = "the app cannot run without its window")]
        #[cfg_attr(not(feature = "drive"), allow(unused_variables))]
        let (window, bench) =
            windows::open_window(&store, first, !behind, cx).expect("window opens");
        for mut extra in initial {
            extra.is_primary = false;
            let _ = windows::open_window(&store, extra, false, cx);
        }
        crash_reports::started(
            began,
            vec![
                ("start the core", linking, linked),
                ("open the window", linked, std::time::SystemTime::now()),
            ],
        );
        cx.on_app_quit(|_| async {
            sikemux_gpui::clear_saved_clip();
            crash_reports::stop()
        })
        .detach();
        sikemux_gpui::follow_opened(store, opened, cx);
        #[cfg(feature = "drive")]
        sikemux_gpui::drive::listen(window, bench, cx);
        if !behind {
            cx.activate(true);
        }
    });
}

/// Browser pages are X11 windows inside the app's, so in a Wayland session the app takes
/// XWayland's display when that server actually accepts a connection. When X11 is unreachable,
/// it falls back to Wayland if reachable, or returns an error so startup exits cleanly.
#[cfg(target_os = "linux")]
fn linux_display_session() -> Result<gpui_kit::GraphicalEnvironment, String> {
    resolve_linux_session(
        gpui_kit::GraphicalEnvironment::detect(),
        sikemux_gpui::xwayland_scale::probe_x11,
        probe_wayland,
    )
}

#[cfg(target_os = "linux")]
fn resolve_linux_session(
    mut session: gpui_kit::GraphicalEnvironment,
    probe_x11: impl FnOnce(&std::ffi::OsStr) -> Result<(), String>,
    probe_wayland: impl FnOnce(&gpui_kit::GraphicalEnvironment) -> Result<(), String>,
) -> Result<gpui_kit::GraphicalEnvironment, String> {
    let x11_display = session
        .x11_display
        .as_ref()
        .filter(|value| !value.is_empty())
        .cloned();
    let wayland_display = session
        .wayland_display
        .as_ref()
        .filter(|value| !value.is_empty())
        .cloned();

    let mut x11_error = None;
    if let Some(display) = x11_display.as_deref() {
        match probe_x11(display) {
            Ok(()) => {
                session.wayland_display = None;
                return Ok(session);
            }
            Err(error) => {
                x11_error = Some(format!("X11 {:?}: {error}", display.to_string_lossy()));
            }
        }
    }

    let mut wayland_error = None;
    if let Some(display) = wayland_display.as_deref() {
        match probe_wayland(&session) {
            Ok(()) => {
                session.x11_display = None;
                return Ok(session);
            }
            Err(error) => {
                wayland_error = Some(format!("Wayland {:?}: {error}", display.to_string_lossy()));
            }
        }
    }

    match (x11_error, wayland_error) {
        (Some(x11), Some(wayland)) => Err(format!("{x11}; {wayland}")),
        (Some(x11), None) => Err(x11),
        (None, Some(wayland)) => Err(wayland),
        (None, None) => Err("neither DISPLAY nor WAYLAND_DISPLAY is set".to_owned()),
    }
}

#[cfg(target_os = "linux")]
fn wayland_socket_path(
    session: &gpui_kit::GraphicalEnvironment,
) -> Result<std::path::PathBuf, String> {
    let Some(display) = session
        .wayland_display
        .as_ref()
        .filter(|value| !value.is_empty())
    else {
        return Err("WAYLAND_DISPLAY is not set".to_owned());
    };
    let path = std::path::PathBuf::from(display);
    if path.is_absolute() {
        return Ok(path);
    }
    let Some(runtime_dir) = session
        .xdg_runtime_dir
        .as_ref()
        .filter(|value| !value.is_empty())
    else {
        return Err("XDG_RUNTIME_DIR is not set".to_owned());
    };
    Ok(std::path::PathBuf::from(runtime_dir).join(path))
}

#[cfg(target_os = "linux")]
fn probe_wayland(session: &gpui_kit::GraphicalEnvironment) -> Result<(), String> {
    if std::env::var_os("WAYLAND_SOCKET")
        .and_then(|value| value.to_str().and_then(|text| text.parse::<i32>().ok()))
        .is_some_and(|fd| fd >= 0)
    {
        return Ok(());
    }
    let socket_path = wayland_socket_path(session)?;
    std::os::unix::net::UnixStream::connect(&socket_path)
        .map(|_| ())
        .map_err(|error| format!("{} ({error})", socket_path.display()))
}

/// Windows' Run entry starts the app, not the core, so a console window does not open at
/// sign-in; started that way, the app starts what keeps the core up and exits without a window.
#[cfg(windows)]
fn start_core_at_sign_in() {
    use sikemux_hostkit::login_item::{start_at_sign_in, START_CORE_ARG};
    if let [arg, file] = &std::env::args_os().skip(1).collect::<Vec<_>>()[..] {
        if arg == START_CORE_ARG {
            std::process::exit(start_at_sign_in(file.as_ref()));
        }
    }
}

/// A Linux package puts the window on PATH as `sikemux`, so `sikemux login` and the other
/// commands reach it; they belong to the core's CLI. The window itself is given only links.
#[cfg(target_os = "linux")]
fn hand_cli_to_core() {
    use std::os::unix::process::CommandExt;
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    let Some(first) = args.first() else {
        return;
    };
    if first.to_string_lossy().contains("://") {
        return;
    }
    let Some(core) = sikemux_hostkit::cli_paths::cli_executable_path() else {
        eprintln!("sikemux: the core is not installed beside the app");
        std::process::exit(1);
    };
    // The CLI takes this process's place, in the person's own shell, which already has their PATH.
    #[allow(clippy::disallowed_methods)]
    let error = std::process::Command::new(core).args(args).exec();
    eprintln!("sikemux: could not run the core: {error}");
    std::process::exit(1);
}

#[cfg(target_os = "linux")]
fn forget_stale_appimage_runtime() {
    let Ok(appdir) = std::env::var("APPDIR") else {
        return;
    };
    if appdir.is_empty() {
        return;
    }
    let appdir_path = std::path::Path::new(&appdir);
    let inside_appdir = std::env::current_exe().ok().is_some_and(|exe| {
        let exe_str = exe.to_string_lossy();
        let clean = std::path::Path::new(exe_str.strip_suffix(" (deleted)").unwrap_or(&exe_str));
        clean.starts_with(appdir_path)
            || sikemux_process::files::real_path(appdir_path)
                .ok()
                .is_some_and(|canon| clean.starts_with(canon))
    });
    if inside_appdir {
        return;
    }
    let added = format!("{appdir}/usr/share:/usr/share:");
    if let Some(theirs) = std::env::var("XDG_DATA_DIRS")
        .ok()
        .and_then(|dirs| dirs.strip_prefix(&added).map(str::to_owned))
    {
        if theirs.is_empty() {
            std::env::remove_var("XDG_DATA_DIRS");
        } else {
            std::env::set_var("XDG_DATA_DIRS", theirs);
        }
    }
    for name in sikemux_process::vars::APPIMAGE_RUNTIME {
        std::env::remove_var(name);
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use std::ffi::OsString;
    use std::path::PathBuf;

    use super::{resolve_linux_session, wayland_socket_path};

    fn env(
        x11: Option<&str>,
        wayland: Option<&str>,
        xdg_runtime_dir: Option<&str>,
    ) -> gpui_kit::GraphicalEnvironment {
        gpui_kit::GraphicalEnvironment {
            wayland_display: wayland.map(OsString::from),
            x11_display: x11.map(OsString::from),
            xdg_runtime_dir: xdg_runtime_dir.map(OsString::from),
            activation_token: None,
        }
    }

    #[test]
    fn picks_x11_when_x11_is_reachable_even_with_wayland_set() {
        let mut probed_x11 = Vec::new();
        let mut probed_wayland = false;
        let result = resolve_linux_session(
            env(Some(":0"), Some("wayland-0"), Some("/run/user/1000")),
            |display| {
                probed_x11.push(display.to_os_string());
                Ok(())
            },
            |_| {
                probed_wayland = true;
                Ok(())
            },
        );
        assert_eq!(probed_x11, vec![OsString::from(":0")]);
        assert!(!probed_wayland);
        let Ok(selected) = result else {
            assert!(result.is_ok(), "expected X11 session: {result:?}");
            return;
        };
        assert_eq!(selected.x11_display, Some(OsString::from(":0")));
        assert_eq!(selected.wayland_display, None);
    }

    #[test]
    fn falls_back_to_wayland_when_x11_is_unreachable() {
        let mut probed_wayland = false;
        let result = resolve_linux_session(
            env(Some(":0"), Some("wayland-0"), Some("/run/user/1000")),
            |_| Err("Unknown connection error".to_owned()),
            |session| {
                probed_wayland = true;
                assert_eq!(session.wayland_display, Some(OsString::from("wayland-0")));
                Ok(())
            },
        );
        assert!(probed_wayland);
        let Ok(selected) = result else {
            assert!(result.is_ok(), "expected Wayland fallback: {result:?}");
            return;
        };
        assert_eq!(selected.x11_display, None);
        assert_eq!(selected.wayland_display, Some(OsString::from("wayland-0")));
        assert_eq!(selected.guess_compositor(), "Wayland");
    }

    #[test]
    fn returns_error_when_x11_is_unreachable_and_no_wayland_is_set() {
        let result = resolve_linux_session(
            env(Some(":0"), None, None),
            |_| Err("Unknown connection error".to_owned()),
            |_| Ok(()),
        );
        let Err(error) = result else {
            assert!(result.is_err(), "expected error: {result:?}");
            return;
        };
        assert!(error.contains(":0"), "unexpected error: {error}");
        assert!(
            error.contains("Unknown connection error"),
            "unexpected error: {error}"
        );
    }

    #[test]
    fn returns_error_when_both_x11_and_wayland_are_unreachable() {
        let result = resolve_linux_session(
            env(Some(":0"), Some("wayland-0"), Some("/run/user/1000")),
            |_| Err("Connection refused".to_owned()),
            |_| Err("/run/user/1000/wayland-0 (No such file or directory)".to_owned()),
        );
        let Err(error) = result else {
            assert!(result.is_err(), "expected error: {result:?}");
            return;
        };
        assert!(error.contains("X11"), "unexpected error: {error}");
        assert!(error.contains("Wayland"), "unexpected error: {error}");
    }

    #[test]
    fn keeps_wayland_when_display_is_unset_or_empty() {
        for x11 in [None, Some("")] {
            let mut probed_x11 = false;
            let result = resolve_linux_session(
                env(x11, Some("wayland-0"), Some("/run/user/1000")),
                |_| {
                    probed_x11 = true;
                    Ok(())
                },
                |_| Ok(()),
            );
            assert!(!probed_x11);
            let Ok(selected) = result else {
                assert!(result.is_ok(), "expected Wayland session: {result:?}");
                return;
            };
            assert_eq!(selected.x11_display, None);
            assert_eq!(selected.wayland_display, Some(OsString::from("wayland-0")));
        }
    }

    #[test]
    fn returns_error_when_no_display_variables_are_set() {
        let result = resolve_linux_session(env(None, None, None), |_| Ok(()), |_| Ok(()));
        let Err(error) = result else {
            assert!(result.is_err(), "expected error: {result:?}");
            return;
        };
        assert!(
            error.contains("neither DISPLAY nor WAYLAND_DISPLAY is set"),
            "unexpected error: {error}"
        );
    }

    #[test]
    fn resolves_wayland_socket_paths() {
        assert_eq!(
            wayland_socket_path(&env(None, Some("wayland-0"), Some("/run/user/1000"))),
            Ok(PathBuf::from("/run/user/1000/wayland-0"))
        );
        assert_eq!(
            wayland_socket_path(&env(None, Some("/tmp/custom-wayland"), None)),
            Ok(PathBuf::from("/tmp/custom-wayland"))
        );
        assert!(wayland_socket_path(&env(None, Some("wayland-0"), None)).is_err());
    }
}
