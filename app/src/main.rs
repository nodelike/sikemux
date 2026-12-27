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
    let linking = std::time::SystemTime::now();
    let link = core::start(core::Home::of(sikemux_buildinfo::identity()));
    let linked = std::time::SystemTime::now();
    let app = gpui_kit::application();
    #[cfg(target_os = "linux")]
    let app = app.with_windowing(gpui_kit::WindowingRequest::Windowed(x11_session()));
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
/// XWayland's display when there is one.
#[cfg(target_os = "linux")]
fn x11_session() -> gpui_kit::GraphicalEnvironment {
    let mut session = gpui_kit::GraphicalEnvironment::detect();
    if session.x11_display.is_some() {
        session.wayland_display = None;
    }
    session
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
