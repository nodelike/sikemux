#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "a failing test helper is meant to panic"
)]

//! Unified `harness = false` integration test binary for `sikemux-browser`.
//! WebKit and AppKit require the main thread, so each test runs on the main
//! thread in its own process: `cargo nextest` passes `--exact <name>` directly,
//! and multi-test invocations re-exec this binary per test for clean AppKit state.

use std::process::ExitCode;

#[cfg(target_os = "macos")]
mod artifact_quote;
#[cfg(target_os = "macos")]
mod background_dialog;
#[cfg(target_os = "macos")]
mod browser_friction;
#[cfg(target_os = "macos")]
mod cross_origin_iframe_upload;
#[cfg(target_os = "macos")]
mod document_ready;
#[cfg(target_os = "macos")]
mod eval_navigation;
#[cfg(target_os = "macos")]
mod full_page_mask_image;
#[cfg(target_os = "macos")]
mod hidden_tab_screenshot;
#[cfg(target_os = "macos")]
mod http_basic_auth;
#[cfg(target_os = "macos")]
mod hung_webcontent_teardown;
#[cfg(target_os = "macos")]
mod page_find;
#[cfg(target_os = "macos")]
mod page_pinch;
#[cfg(target_os = "macos")]
mod parked_page_size;
#[cfg(target_os = "macos")]
mod parked_tab_resigns_first_responder;
#[cfg(target_os = "macos")]
mod pdf_export;
#[cfg(target_os = "macos")]
mod scaled_viewport_resize;
#[cfg(target_os = "macos")]
mod vault_async_upload;
#[cfg(target_os = "macos")]
mod window_print;

struct Case {
    name: &'static str,
    run: fn(),
}

#[cfg(target_os = "macos")]
const CASES: &[Case] = &[
    Case {
        name: artifact_quote::TEST,
        run: artifact_quote::run,
    },
    Case {
        name: background_dialog::TEST,
        run: background_dialog::run,
    },
    Case {
        name: browser_friction::TEST,
        run: browser_friction::run,
    },
    Case {
        name: cross_origin_iframe_upload::TEST,
        run: cross_origin_iframe_upload::run,
    },
    Case {
        name: document_ready::TEST,
        run: document_ready::run,
    },
    Case {
        name: eval_navigation::TEST,
        run: eval_navigation::run,
    },
    Case {
        name: full_page_mask_image::TEST,
        run: full_page_mask_image::run,
    },
    Case {
        name: hidden_tab_screenshot::TEST,
        run: hidden_tab_screenshot::run,
    },
    Case {
        name: http_basic_auth::TEST,
        run: http_basic_auth::run,
    },
    Case {
        name: hung_webcontent_teardown::TEST,
        run: hung_webcontent_teardown::run,
    },
    Case {
        name: page_find::TEST,
        run: page_find::run,
    },
    Case {
        name: page_pinch::TEST,
        run: page_pinch::run,
    },
    Case {
        name: parked_page_size::TEST,
        run: parked_page_size::run,
    },
    Case {
        name: parked_tab_resigns_first_responder::TEST,
        run: parked_tab_resigns_first_responder::run,
    },
    Case {
        name: pdf_export::TEST,
        run: pdf_export::run,
    },
    Case {
        name: scaled_viewport_resize::TEST,
        run: scaled_viewport_resize::run,
    },
    Case {
        name: vault_async_upload::TEST,
        run: vault_async_upload::run,
    },
    Case {
        name: window_print::TEST,
        run: window_print::run,
    },
];

#[cfg(not(target_os = "macos"))]
const CASES: &[Case] = &[];

fn matches(name: &str, pattern: &str, exact: bool) -> bool {
    if exact {
        name == pattern
    } else {
        name.contains(pattern)
    }
}

fn main() -> ExitCode {
    let mut list = false;
    let mut ignored = false;
    let mut exact = false;
    let mut filters = Vec::new();
    let mut skips = Vec::new();

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--list" => list = true,
            "--ignored" => ignored = true,
            "--exact" => exact = true,
            "--skip" => {
                if let Some(pat) = args.next() {
                    skips.push(pat);
                }
            }
            "--format" | "--color" | "--test-threads" | "--logfile" => {
                let _ = args.next();
            }
            "--nocapture"
            | "--no-capture"
            | "--show-output"
            | "--quiet"
            | "-q"
            | "--include-ignored"
            | "--ensure-time"
            | "--report-time"
            | "--exclude-should-panic"
            | "--force-run-in-process"
            | "--shuffle"
            | "--no-fail-fast"
            | "--" => {}
            _ if arg.starts_with("--skip=") => {
                if let Some(pat) = arg.strip_prefix("--skip=") {
                    skips.push(pat.to_owned());
                }
            }
            _ if arg.starts_with('-') => {}
            _ => filters.push(arg),
        }
    }

    let selected: Vec<&Case> = CASES
        .iter()
        .filter(|case| {
            (filters.is_empty() || filters.iter().any(|f| matches(case.name, f, exact)))
                && !skips.iter().any(|s| matches(case.name, s, exact))
        })
        .collect();

    if list {
        if !ignored {
            for case in selected {
                println!("{}: test", case.name);
            }
        }
        return ExitCode::SUCCESS;
    }

    if ignored {
        return ExitCode::SUCCESS;
    }

    match selected.as_slice() {
        [] => ExitCode::SUCCESS,
        [only] => {
            (only.run)();
            ExitCode::SUCCESS
        }
        many => {
            let exe = std::env::current_exe().expect("current test binary");
            let mut failed = Vec::new();
            for case in many {
                let status = sikemux_process::user_environment::command(&exe)
                    .args(["--exact", case.name])
                    .status()
                    .expect("spawn isolated browser test");
                if !status.success() {
                    failed.push(case.name);
                }
            }
            if failed.is_empty() {
                ExitCode::SUCCESS
            } else {
                eprintln!("browser integration tests failed: {}", failed.join(", "));
                ExitCode::FAILURE
            }
        }
    }
}
