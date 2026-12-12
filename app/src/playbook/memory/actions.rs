use gpui_kit::Context;
use sikemux_calls::call;
use sikemux_calls::memory::{
    MemoryAddParams, MemoryCheckStaleParams, MemoryParams, MemoryUpdateParams, NewMemory,
};
use sikemux_view::chat::{KeptRule, RuleChange};
use sikemux_view::memory::Store;
use sikemux_view::playbook::Entry;

use super::all_entries;
use crate::core::Target;
use crate::toast;
use crate::workbench::Workbench;

pub(super) fn store_name(store: Store, project: &str, org: Option<&str>) -> String {
    match (store, org) {
        (Store::Personal, _) => t!("Yours").to_owned(),
        (Store::Space, _) => t!("Space").to_owned(),
        (Store::Org, Some(org)) => org.to_owned(),
        _ => project.to_owned(),
    }
}

pub(super) fn write_agents_file(bench: &mut Workbench, folder: &str, cx: &mut Context<Workbench>) {
    let asked = bench
        .target()
        .request_typed::<call::PromoteRules>(MemoryParams {
            project: folder.to_owned(),
        });
    bench.report(
        asked,
        t!("AGENTS.md was not written"),
        |bench, _, cx| {
            bench.notify(
                toast::success(t!("Written into AGENTS.md, uncommitted for you to review")),
                cx,
            )
        },
        cx,
    );
}

pub(super) fn check_stale_entry(
    bench: &mut Workbench,
    folder: &str,
    id: u64,
    verify: bool,
    cx: &mut Context<Workbench>,
) {
    bench.set_checking_stale(folder, id, true, cx);
    let asked = bench
        .target()
        .request_typed::<call::MemoryCheckStale>(MemoryCheckStaleParams {
            project: folder.to_owned(),
            id,
            verify,
        });
    let folder = folder.to_owned();
    cx.spawn(async move |bench, cx| {
        let result = asked.await;
        let _ = bench.update(cx, |bench, cx| {
            bench.set_checking_stale(&folder, id, false, cx);
            match result {
                Ok(playbook) => {
                    let still_stale = all_entries(&playbook)
                        .find(|e| e.id == id)
                        .is_some_and(|e| e.stale);
                    bench.apply_playbook(&folder, playbook, cx);
                    let msg = if verify {
                        t!("Marked as still standing.")
                    } else if still_stale {
                        t!("Still stale — anchored file missing or check failed.")
                    } else {
                        t!("Checked just now — still valid.")
                    };
                    bench.notify(toast::success(msg), cx);
                }
                Err(error) => {
                    bench.notify(toast::error(format!("{}: {error}", t!("Check failed"))), cx);
                }
            }
        });
    })
    .detach();
}

fn update(project: &str, id: u64) -> MemoryUpdateParams {
    MemoryUpdateParams {
        project: project.to_owned(),
        id,
        text: None,
        wrong: None,
        retire: false,
        about: None,
        check: None,
        drop_check: false,
        goal: None,
        store: None,
        not_now: false,
        kept: false,
        words: None,
        pinned: None,
        sensitive: None,
        supersedes: None,
        target_child: None,
    }
}

pub(super) fn create_entry(bench: &mut Workbench, folder: &str, cx: &mut Context<Workbench>) {
    let Some(tab) = bench.project_settings.get(folder) else {
        return;
    };
    let text = tab.mem_editor.read(cx).value().trim().to_owned();
    if text.is_empty() {
        return;
    }
    let draft = tab.mem_draft;
    let store = draft.store;
    let entry = if draft.knowledge {
        NewMemory::Knowledge {
            text,
            about: Vec::new(),
            sensitive: draft.sensitive,
            check: None,
            store,
            pinned: draft.pinned,
            supersedes: None,
        }
    } else {
        NewMemory::Rule {
            text,
            goal: None,
            sensitive: draft.sensitive,
            store,
            pinned: draft.pinned,
            supersedes: None,
        }
    };
    let asked = bench
        .target()
        .request_typed::<call::MemoryAdd>(MemoryAddParams {
            project: folder.to_owned(),
            entry,
        });
    let folder = folder.to_owned();
    bench.report(
        asked,
        t!("Could not add to memory"),
        move |bench, _, cx| {
            bench.close_memory_inspector(&folder, cx);
            bench.reload_playbook(&folder, cx);
            bench.notify(toast::success(t!("Added to memory")), cx);
        },
        cx,
    );
}

pub(super) fn save_edit(bench: &mut Workbench, folder: &str, id: u64, cx: &mut Context<Workbench>) {
    let Some(tab) = bench.project_settings.get(folder) else {
        return;
    };
    let text = tab.mem_editor.read(cx).value().trim().to_owned();
    if text.is_empty() {
        return;
    }
    update_text(bench, folder, id, text, cx);
}

pub(super) fn update_text(
    bench: &mut Workbench,
    folder: &str,
    id: u64,
    text: String,
    cx: &mut Context<Workbench>,
) {
    let asked = bench
        .target()
        .request_typed::<call::MemoryUpdate>(MemoryUpdateParams {
            text: Some(text),
            ..update(folder, id)
        });
    let folder = folder.to_owned();
    bench.report(
        asked,
        t!("It was not saved"),
        move |bench, _, cx| {
            if let Some(tab) = bench.settings_of(&folder) {
                tab.mem_editing = false;
            }
            bench.reload_playbook(&folder, cx);
            bench.notify(toast::success(t!("Saved")), cx);
        },
        cx,
    );
}

pub(super) fn set_pinned(
    bench: &mut Workbench,
    folder: &str,
    id: u64,
    pinned: bool,
    cx: &mut Context<Workbench>,
) {
    let asked = bench
        .target()
        .request_typed::<call::MemoryUpdate>(MemoryUpdateParams {
            pinned: Some(pinned),
            ..update(folder, id)
        });
    let folder = folder.to_owned();
    bench.report(
        asked,
        t!("It was not changed"),
        move |bench, _, cx| {
            bench.reload_playbook(&folder, cx);
            bench.notify(
                toast::success(if pinned { t!("Pinned") } else { t!("Unpinned") }),
                cx,
            );
        },
        cx,
    );
}

pub(super) fn set_sensitive(
    bench: &mut Workbench,
    folder: &str,
    id: u64,
    sensitive: bool,
    cx: &mut Context<Workbench>,
) {
    let asked = bench
        .target()
        .request_typed::<call::MemoryUpdate>(MemoryUpdateParams {
            sensitive: Some(sensitive),
            ..update(folder, id)
        });
    let folder = folder.to_owned();
    bench.report(
        asked,
        t!("It was not changed"),
        move |bench, _, cx| {
            bench.reload_playbook(&folder, cx);
        },
        cx,
    );
}

pub(super) fn promote_to_rule(
    bench: &mut Workbench,
    folder: &str,
    entry: Entry,
    cx: &mut Context<Workbench>,
) {
    let asked = bench
        .target()
        .request_typed::<call::MemoryAdd>(MemoryAddParams {
            project: folder.to_owned(),
            entry: NewMemory::Rule {
                text: entry.text,
                goal: None,
                sensitive: entry.sensitive,
                store: entry.store,
                pinned: entry.pinned,
                supersedes: None,
            },
        });
    let folder = folder.to_owned();
    let old_id = entry.id;
    bench.report(
        asked,
        t!("Could not make it a rule"),
        move |bench, _, cx| {
            let retire_call =
                bench
                    .target()
                    .request_typed::<call::MemoryUpdate>(MemoryUpdateParams {
                        retire: true,
                        ..update(&folder, old_id)
                    });
            let folder_after = folder.clone();
            bench.report(
                retire_call,
                t!("Added as a rule, but the old note stayed"),
                move |bench, _, cx| {
                    bench.close_memory_inspector(&folder_after, cx);
                    bench.reload_playbook(&folder_after, cx);
                    bench.notify(toast::success(t!("Made into a rule")), cx);
                },
                cx,
            );
        },
        cx,
    );
}

fn moved_toast(to: Store, folder: &str, org: Option<&str>) -> String {
    let project = crate::ui::path::file_name(std::path::Path::new(folder));
    t!("Moved to {store}", store = store_name(to, &project, org))
}

pub(super) fn move_entry(
    bench: &mut Workbench,
    folder: &str,
    id: u64,
    to: Store,
    org: Option<&str>,
    target_child: Option<String>,
    cx: &mut Context<Workbench>,
) {
    let asked = bench
        .target()
        .request_typed::<call::MemoryUpdate>(MemoryUpdateParams {
            store: Some(to),
            target_child,
            ..update(folder, id)
        });
    let said = moved_toast(to, folder, org);
    let folder = folder.to_owned();
    bench.report(
        asked,
        t!("It was not moved"),
        move |bench, _, cx| {
            bench.reload_playbook(&folder, cx);
            bench.notify(toast::success(said), cx);
        },
        cx,
    );
}

pub(super) fn ask_admins(
    bench: &mut Workbench,
    folder: &str,
    id: u64,
    org: &str,
    target_child: Option<String>,
    cx: &mut Context<Workbench>,
) {
    let asked = bench
        .target()
        .request_typed::<call::MemoryUpdate>(MemoryUpdateParams {
            store: Some(Store::Org),
            target_child,
            ..update(folder, id)
        });
    let said = t!("Sent to {org}'s admins", org = org);
    let folder = folder.to_owned();
    bench.report(
        asked,
        t!("It was not sent"),
        move |bench, _, cx| {
            bench.reload_playbook(&folder, cx);
            bench.notify(toast::success(said), cx);
        },
        cx,
    );
}

pub(super) fn take_back(bench: &mut Workbench, folder: &str, id: u64, cx: &mut Context<Workbench>) {
    let asked = bench
        .target()
        .request_typed::<call::MemoryUpdate>(MemoryUpdateParams {
            store: Some(Store::Project),
            ..update(folder, id)
        });
    let folder = folder.to_owned();
    bench.report(
        asked,
        t!("It was not taken back"),
        move |bench, _, cx| {
            bench.reload_playbook(&folder, cx);
            bench.notify(toast::success(t!("Taken back")), cx);
        },
        cx,
    );
}

pub(super) fn not_now(bench: &mut Workbench, folder: &str, id: u64, cx: &mut Context<Workbench>) {
    let asked = bench
        .target()
        .request_typed::<call::MemoryUpdate>(MemoryUpdateParams {
            not_now: true,
            ..update(folder, id)
        });
    let folder = folder.to_owned();
    bench.report(
        asked,
        t!("It was not changed"),
        move |bench, _, cx| {
            bench.reload_playbook(&folder, cx);
            bench.notify(toast::success(t!("Kept where it is")), cx);
        },
        cx,
    );
}

pub(super) fn retire(bench: &mut Workbench, folder: &str, id: u64, cx: &mut Context<Workbench>) {
    let folder_owned = folder.to_owned();
    let asked = bench
        .target()
        .request_typed::<call::MemoryUpdate>(MemoryUpdateParams {
            retire: true,
            ..update(folder, id)
        });
    bench.report(
        asked,
        t!("It was not removed"),
        move |bench, _, cx| {
            bench.reload_playbook(&folder_owned, cx);
            bench.notify(toast::success(t!("Removed from Memory")), cx);
        },
        cx,
    );
}

pub(crate) fn flip_kept_scope(bench: &mut Workbench, rule: &KeptRule, cx: &mut Context<Workbench>) {
    let to = rule.store.other();
    let asked = bench
        .target()
        .request_typed::<call::MemoryUpdate>(MemoryUpdateParams {
            store: Some(to),
            kept: true,
            words: (!rule.words.is_empty()).then(|| rule.words.clone()),
            ..update(&rule.project, rule.id)
        });
    let said = moved_toast(to, &rule.project, None);
    bench.report(
        asked,
        t!("It was not moved"),
        move |bench, _, cx| bench.notify(toast::success(said), cx),
        cx,
    );
}

pub(crate) fn undo_kept(bench: &mut Workbench, rule: &KeptRule, cx: &mut Context<Workbench>) {
    let asked = bench
        .target()
        .request_typed::<call::MemoryUpdate>(MemoryUpdateParams {
            retire: true,
            kept: true,
            words: (!rule.words.is_empty()).then(|| rule.words.clone()),
            ..update(&rule.project, rule.id)
        });
    bench.report(
        asked,
        t!("It was not removed"),
        |bench, _, cx| bench.notify(toast::success(t!("Removed from Memory")), cx),
        cx,
    );
}

pub(crate) fn restore(
    bench: &mut Workbench,
    target: &Target,
    line: &RuleChange,
    cx: &mut Context<Workbench>,
) {
    if line.moved {
        let asked = target.request_typed::<call::MemoryUpdate>(MemoryUpdateParams {
            store: Some(line.store.other()),
            kept: true,
            words: Some(line.text.clone()),
            ..update(&line.project, line.rule)
        });
        let back = moved_toast(line.store.other(), &line.project, None);
        bench.report(
            asked,
            t!("It was not moved back"),
            move |bench, _, cx| bench.notify(toast::success(back), cx),
            cx,
        );
        return;
    }
    let failed = t!("It was not brought back");
    let back = |bench: &mut Workbench, _, cx: &mut Context<Workbench>| {
        bench.notify(toast::success(t!("Back in Memory")), cx)
    };
    match &line.was {
        Some(was) => {
            let asked = target.request_typed::<call::MemoryUpdate>(MemoryUpdateParams {
                text: Some(was.clone()),
                kept: true,
                words: Some(line.text.clone()),
                ..update(&line.project, line.rule)
            });
            bench.report(asked, failed, back, cx);
        }
        None => {
            let asked = target.request_typed::<call::MemoryAdd>(MemoryAddParams {
                project: line.project.clone(),
                entry: NewMemory::Rule {
                    text: line.text.clone(),
                    goal: None,
                    sensitive: false,
                    store: line.store,
                    pinned: false,
                    supersedes: None,
                },
            });
            bench.report(asked, failed, back, cx);
        }
    }
}
