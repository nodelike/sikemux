//! The call Sikemux puts to the person when an account's provider refuses its chats, for an
//! unpaid plan or a lapsed sign-in: one per account and project, naming the chats it stopped and
//! the accounts they could carry on with.

use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_view::calls::{CallAsker, CallOption, CallOutcome, CallResult, PersonCall};
use sikemux_view::chat::FailureKind as Why;

use super::agent_accounts::{stranded, NamedAccount, Stranded};
use super::chat_state::ChatParts;
use super::person_calls::{self, Raise, ACCOUNT_REFUSED};
use super::workspace_state::WorkspaceParts;
use super::Core;
use crate::agent_accounts::allocate::{self, Candidate};
use crate::agent_accounts::{by_hand, usage};

const MOVE: &str = "move:";
const RETRY: &str = "retry";
const LEAVE: &str = "leave";
/// How long refusals gather before the call is put, so chats stopped together share one.
const GATHER: Duration = Duration::from_secs(3);

/// Whether any of these calls is open: unknown until the first look, then no or yes.
static OPEN: AtomicU8 = AtomicU8::new(UNKNOWN);
const UNKNOWN: u8 = 2;

/// The chats the person left stopped, by account, until their stop is over.
static LEFT: Mutex<BTreeSet<(String, String)>> = Mutex::new(BTreeSet::new());

/// A chat's turn ended, refused for its account or not: the calls are looked at again when that
/// could change them.
pub(crate) fn turn_ended(core: &Arc<Core>, refused: bool) {
    if refused || OPEN.load(Ordering::Acquire) != 0 {
        soon(core);
    }
}

/// A chat moved to another account: a call that asked about it stops naming it at once.
pub(crate) fn moved(core: &Core) {
    if OPEN.load(Ordering::Acquire) != 0 {
        sync(core);
    }
}

/// Puts or updates the calls shortly, once the chats a refusal stopped have all reported it.
fn soon(core: &Arc<Core>) {
    static WAITING: AtomicBool = AtomicBool::new(false);
    if WAITING.swap(true, Ordering::AcqRel) {
        return;
    }
    let core = core.clone();
    sikemux_base::runtime::spawn_task(async move {
        tokio::time::sleep(GATHER).await;
        WAITING.store(false, Ordering::Release);
        sync(&core);
    });
}

/// One open call's account, project, chats and offered move targets.
struct Asked {
    id: String,
    project: String,
    account: String,
    chats: BTreeSet<String>,
    offered: BTreeSet<String>,
}

fn key(account: &str, chats: &BTreeSet<String>) -> String {
    let chats: Vec<&str> = chats.iter().map(String::as_str).collect();
    format!("{ACCOUNT_REFUSED}{account}:{}", chats.join(","))
}

fn parse(key: &str) -> Option<(String, BTreeSet<String>)> {
    let (account, chats) = key.strip_prefix(ACCOUNT_REFUSED)?.split_once(':')?;
    let chats = chats.split(',').filter(|id| !id.is_empty());
    Some((account.to_owned(), chats.map(str::to_owned).collect()))
}

/// Raises a call for each account and project with chats newly stopped, and withdraws or redraws
/// the open ones whose chats moved on. A chat not running counts as still stopped, so a call
/// outlives a restart.
fn sync(core: &Core) {
    let mut wanted: HashMap<(String, String), (Why, NamedAccount, Vec<NamedAccount>)> =
        HashMap::new();
    let mut stopped: HashMap<(String, String), BTreeSet<String>> = HashMap::new();
    let all = stranded(core);
    let mut left = LEFT.locked();
    left.retain(|(account, chat)| {
        (all.iter()).any(|held| held.account.id == *account && held.chats.contains(chat))
    });
    let active = active_stopped(&all, &left);
    for held in &all {
        let to = usable(&held.to, &active);
        if held.why == Why::Limit && to.is_empty() {
            continue;
        }
        for chat in &held.chats {
            if left.contains(&(held.account.id.clone(), chat.clone())) {
                continue;
            }
            let project = core.names().get(chat).map(|named| named.project);
            let Some(project) = project.filter(|project| !project.is_empty()) else {
                continue;
            };
            let at = (project, held.account.id.clone());
            stopped.entry(at.clone()).or_default().insert(chat.clone());
            wanted
                .entry(at)
                .or_insert_with(|| (held.why, held.account.clone(), to.clone()));
        }
    }
    drop(left);
    let asked: Vec<Asked> = (person_calls::raised_open(core).into_iter())
        .filter_map(|call| {
            let (account, chats) = parse(&person_calls::key_of(core, &call.id)?)?;
            let offered = (call.options.iter())
                .filter_map(|option| option.id.strip_prefix(MOVE).map(str::to_owned))
                .collect();
            Some(Asked {
                id: call.id,
                project: call.project,
                account,
                chats,
                offered,
            })
        })
        .collect();
    let mut kept = false;
    for call in asked {
        let at = (call.project.clone(), call.account.clone());
        let offer_matches = same_offer(
            &call.offered,
            wanted.get(&at).map(|(_, _, to)| to.as_slice()),
            &active,
        );
        let now = stopped.entry(at).or_default();
        let still = (call.chats.iter()).filter(|chat| {
            core.chats().running(chat).is_err()
                && core.names().get(chat).is_some()
                && runs_on(core, chat, &call.account)
        });
        now.extend(still.cloned());
        if *now != call.chats || !offer_matches {
            person_calls::set_outcome(core, &call.id, ended(CallResult::Withdrawn));
        } else {
            now.clear();
            kept = true;
        }
    }
    let mut open = false;
    for (at, chats) in stopped {
        let Some((why, account, to)) = wanted.remove(&at) else {
            continue;
        };
        if chats.is_empty() {
            continue;
        }
        open = true;
        let raise = call_for(core, at.0, why, &account, &to, &chats);
        if let Err(problem) = person_calls::raise(core, raise) {
            eprintln!(
                "sikemux core: chats an account stopped were not put to the person: {problem}"
            );
        }
    }
    OPEN.store(u8::from(open || kept), Ordering::Release);
}

fn runs_on(core: &Core, chat: &str, account: &str) -> bool {
    (super::chat::accounts(core, chat).ok())
        .and_then(|takers| takers.current)
        .is_some_and(|current| current.id == account)
}

/// Accounts that still have at least one stopped chat the person has not left stopped.
fn active_stopped(stopped: &[Stranded], left: &BTreeSet<(String, String)>) -> BTreeSet<String> {
    (stopped.iter())
        .filter(|held| {
            (held.chats.iter()).any(|chat| !left.contains(&(held.account.id.clone(), chat.clone())))
        })
        .map(|held| held.account.id.clone())
        .collect()
}

/// The accounts the chats could move to, leaving out those actively stopped themselves, as
/// moving there would only stop them again.
fn usable(to: &[NamedAccount], active: &BTreeSet<String>) -> Vec<NamedAccount> {
    (to.iter())
        .filter(|other| !active.contains(&other.id))
        .cloned()
        .collect()
}

/// Whether an open call's offered move targets still match the accounts currently usable.
fn same_offer(
    offered: &BTreeSet<String>,
    wanted: Option<&[NamedAccount]>,
    active: &BTreeSet<String>,
) -> bool {
    match wanted {
        Some(to) => {
            let offer: BTreeSet<&str> = to.iter().map(|other| other.id.as_str()).collect();
            offer.len() == offered.len() && offered.iter().all(|id| offer.contains(id.as_str()))
        }
        None => offered.iter().all(|id| !active.contains(id)),
    }
}

fn payment_call_copy(
    label: &str,
    count: &str,
    them: &str,
    provider: Option<&str>,
    reason: Option<&str>,
) -> (String, String, Option<(&'static str, &'static str)>) {
    match reason {
        Some(sikemux_view::agent_accounts::ACCOUNT_NEEDS_VERIFICATION) => (
            format!("{label} needs verification, so {count} stopped"),
            format!("{them} stopped because Google asked to verify {label}."),
            Some((
                "Verify account, then retry them",
                "Confirm the account in your browser",
            )),
        ),
        Some(sikemux_view::agent_accounts::LICENSE_REQUIRED) => (
            format!("{label} has no valid license, so {count} stopped"),
            format!("{them} stopped because {label} does not have a valid license."),
            Some(("Sign in again, then retry them", "From Settings, Accounts")),
        ),
        _ => {
            let retry_detail = match provider {
                Some("claude") | None => "At claude.ai/settings/billing",
                Some(_) => "Check the account's billing status",
            };
            (
                format!("{label} is past due, so {count} stopped"),
                format!("{them} stopped when the provider refused {label}'s unpaid plan."),
                Some(("Pay, then retry them", retry_detail)),
            )
        }
    }
}

fn call_for(
    core: &Core,
    project: String,
    why: Why,
    account: &NamedAccount,
    to: &[NamedAccount],
    chats: &BTreeSet<String>,
) -> Raise {
    let names: Vec<String> = (chats.iter())
        .map(|chat| format!("@{}", core.names().name_or_id(chat)))
        .collect();
    let them = match names.as_slice() {
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
        [] => String::new(),
    };
    let count = match chats.len() {
        1 => "1 chat".to_owned(),
        many => format!("{many} chats"),
    };
    let label = &account.label;
    let book = core
        .workspaces()
        .accounts()
        .unwrap_or_default()
        .with_built_ins();
    let profile = book.profile(&account.id);
    let provider = profile.map(|profile| profile.provider.clone());
    let refusal_reason = provider.as_deref().and_then(|provider| {
        let config_path = profile.and_then(|profile| profile.config_path.as_deref());
        crate::agent_accounts::unpaid::reason(provider, config_path)
    });
    let resumes = (chats.iter()).all(|chat| core.chats().resets.resumes_at(chat).is_some());
    let (question, context, retry) = match why {
        Why::SignIn => (
            format!("{label} is signed out, so {count} stopped"),
            format!("{them} stopped when the provider refused {label}'s sign-in."),
            Some(("Sign in again, then retry them", "From Settings, Accounts")),
        ),
        Why::Limit => (
            format!("{label} is out of usage, so {count} stopped"),
            format!("{them} stopped at {label}'s usage limit."),
            None,
        ),
        _ => payment_call_copy(
            label,
            &count,
            &them,
            provider.as_deref(),
            refusal_reason.as_deref(),
        ),
    };
    let models: BTreeSet<String> = chats
        .iter()
        .filter_map(|chat| {
            let agent = core.workspaces().agent(chat)?;
            super::launching::model_of(core, &book, &agent.provider, agent.model)
        })
        .collect();
    let model = (models.len() == 1)
        .then(|| models.into_iter().next())
        .flatten();
    let now = epoch_ms();
    let readings: Vec<(&NamedAccount, Option<usage::Reading>)> = (to.iter())
        .map(|other| {
            let profile = book.profile(&other.id);
            let config_path = profile.and_then(|profile| profile.config_path.as_deref());
            let reading = (provider.as_deref())
                .and_then(|provider| usage::last_reading(provider, config_path));
            (other, reading)
        })
        .collect();
    let candidates: Vec<Candidate> = (readings.iter())
        .map(|(other, reading)| Candidate {
            id: &other.id,
            usage: reading.as_ref().map(|reading| &reading.usage),
            burn: (provider.as_deref()).map_or(0.0, |provider| {
                let profile = book.profile(&other.id);
                usage::burn(
                    provider,
                    profile.and_then(|profile| profile.config_path.as_deref()),
                )
            }),
        })
        .collect();
    let by_hand = provider.as_deref().is_some_and(by_hand);
    let pick = pick_move_target(by_hand, &readings, &candidates, model.as_deref(), now);
    let mut moves: Vec<CallOption> = (readings.iter())
        .map(|(other, reading)| CallOption {
            id: format!("{MOVE}{}", other.id),
            label: match pick.as_deref() == Some(other.id.as_str()) {
                _ if why == Why::Limit && chats.len() == 1 => {
                    format!("Carry on with {}", other.label)
                }
                _ if why == Why::Limit => format!("Carry them on with {}", other.label),
                true => format!("Move all {} to {}", chats.len(), other.label),
                false => format!("Move them to {}", other.label),
            },
            detail: Some(match why {
                Why::Limit => room(reading.as_ref(), model.as_deref(), now),
                _ => used(reading.as_ref(), model.as_deref()),
            }),
            picture: None,
        })
        .collect();
    sikemux_base::sort::by_key(&mut moves, |option| {
        option.id.strip_prefix(MOVE) != pick.as_deref()
    });
    let option = |id: &str, (label, detail): (&str, &str)| CallOption {
        id: id.to_owned(),
        label: label.to_owned(),
        detail: (!detail.is_empty()).then(|| detail.to_owned()),
        picture: None,
    };
    moves.extend(retry.map(|retry| option(RETRY, retry)));
    let leave = match (why, resumes) {
        (Why::Limit, true) => ("Wait for the limit to reset", "They carry on by themselves"),
        _ => ("Leave them stopped", ""),
    };
    moves.push(option(LEAVE, leave));
    Raise {
        project,
        asker: CallAsker {
            agent_id: String::new(),
            name: "Sikemux".to_owned(),
            cli: "sikemux".to_owned(),
            chief: false,
        },
        question,
        context: Some(context),
        options: moves,
        pick: pick.map(|id| format!("{MOVE}{id}")),
        against: None,
        evidence: Vec::new(),
        action: None,
        brief: None,
        place: None,
        key: Some(key(&account.id, chats)),
        yes: None,
    }
}

fn pick_move_target(
    by_hand: bool,
    readings: &[(&NamedAccount, Option<usage::Reading>)],
    candidates: &[Candidate],
    model: Option<&str>,
    now: u64,
) -> Option<String> {
    match by_hand {
        true => (readings.iter())
            .min_by(|(_, one), (_, other)| {
                let used = |reading| nearest(reading, model, now).unwrap_or(f64::INFINITY);
                used(one.as_ref()).total_cmp(&used(other.as_ref()))
            })
            .map(|(other, _)| other.id.clone()),
        false => allocate::place(
            candidates,
            allocate::Chat {
                model,
                person: true,
            },
            now,
        )
        .map(|placed| placed.id)
        .or_else(|| readings.first().map(|(other, _)| other.id.clone())),
    }
}

/// How full the account's shortest governing window is, such as "22% of its session used".
fn used(reading: Option<&usage::Reading>, model: Option<&str>) -> String {
    let window = reading.and_then(|reading| {
        reading
            .usage
            .governing(model)
            .into_iter()
            .min_by_key(|window| window.window_minutes.unwrap_or(u64::MAX))
    });
    match window {
        Some(window)
            if window.scope.is_none()
                && window.window_minutes.is_some_and(|minutes| minutes <= 300) =>
        {
            format!("{:.0}% of its session used", window.used_percent)
        }
        Some(window) => format!("{:.0}% of its {} used", window.used_percent, window.label),
        None => "Its use is not read yet".to_owned(),
    }
}

/// How much the account has left before its nearest limit, such as "62% left".
fn room(reading: Option<&usage::Reading>, model: Option<&str>, now: u64) -> String {
    match nearest(reading, model, now) {
        Some(used) => format!("{:.0}% left", (100.0 - used).max(0.0)),
        None => "Its use is not read yet".to_owned(),
    }
}

/// How much of the limit it is nearest to the account has used.
fn nearest(reading: Option<&usage::Reading>, model: Option<&str>, now: u64) -> Option<f64> {
    reading?.usage.nearest_used(model, now)
}

fn ended(result: CallResult) -> CallOutcome {
    CallOutcome {
        result,
        healthy: None,
        roll_back: false,
        why: None,
        at: epoch_ms(),
    }
}

/// The person answered: the chats still on the refused account move or retry as they picked.
pub(crate) async fn answered(core: &Arc<Core>, call: &PersonCall, key: &str) {
    let Some((account, chats)) = parse(key) else {
        return;
    };
    let picked = call
        .answer
        .as_ref()
        .and_then(|answer| answer.option.clone());
    let chats: Vec<&String> = (chats.iter())
        .filter(|chat| runs_on(core, chat, &account))
        .collect();
    let moving_to = picked
        .as_deref()
        .and_then(|option| option.strip_prefix(MOVE));
    let mut redraw = false;
    match (picked.as_deref(), moving_to) {
        (_, Some(to)) => {
            let blocked = !chats.is_empty() && {
                let all = stranded(core);
                let left = LEFT.locked();
                active_stopped(&all, &left).contains(to)
            };
            if blocked {
                redraw = true;
            } else {
                for chat in chats {
                    if let Err(problem) = super::chat::move_to_account(core, chat, to).await {
                        eprintln!("sikemux core: a stopped chat did not move accounts: {problem}");
                        redraw = true;
                    }
                }
            }
        }
        (Some(RETRY), None) => {
            let unretried = chats.into_iter().filter(|chat| {
                (core.chats().running(chat)).map_or(true, |running| {
                    !running.retry_waits.load(Ordering::Acquire) || running.retry_failed().is_err()
                })
            });
            leave(&account, unretried);
        }
        _ => leave(&account, chats.into_iter()),
    }
    person_calls::set_outcome(core, &call.id, ended(CallResult::Heard));
    if redraw {
        soon(core);
    }
}

/// The chats stay stopped without being asked about again, until their stop is over.
fn leave<'a>(account: &str, chats: impl Iterator<Item = &'a String>) {
    let mut left = LEFT.locked();
    left.extend(chats.map(|chat| (account.to_owned(), chat.clone())));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account(id: &str) -> NamedAccount {
        NamedAccount {
            id: id.to_owned(),
            label: id.to_owned(),
        }
    }

    #[test]
    fn a_chat_is_not_offered_an_account_that_is_stopped_too() {
        let stopped = vec![
            Stranded {
                account: account("vikas"),
                why: Why::Payment,
                chats: vec!["chief".to_owned()],
                to: vec![account("ankit"), account("spare")],
            },
            Stranded {
                account: account("ankit"),
                why: Why::Payment,
                chats: vec!["other".to_owned()],
                to: vec![account("vikas"), account("spare")],
            },
        ];
        let active = active_stopped(&stopped, &BTreeSet::new());
        let to = usable(&stopped[0].to, &active);
        assert_eq!(
            to.iter().map(|to| to.id.as_str()).collect::<Vec<_>>(),
            ["spare"]
        );
    }

    #[test]
    fn an_account_with_only_left_chats_is_offered_again() {
        let stopped = vec![
            Stranded {
                account: account("vikas"),
                why: Why::Payment,
                chats: vec!["chief".to_owned()],
                to: vec![account("ankit"), account("spare")],
            },
            Stranded {
                account: account("ankit"),
                why: Why::Payment,
                chats: vec!["old".to_owned()],
                to: vec![account("vikas"), account("spare")],
            },
        ];
        let left = BTreeSet::from([("ankit".to_owned(), "old".to_owned())]);
        let active = active_stopped(&stopped, &left);
        let to = usable(&stopped[0].to, &active);
        assert_eq!(
            to.iter().map(|to| to.id.as_str()).collect::<Vec<_>>(),
            ["ankit", "spare"]
        );
    }

    #[test]
    fn open_call_redraws_when_an_offered_account_stops() {
        let offered = BTreeSet::from(["ankit".to_owned(), "spare".to_owned()]);
        let active = BTreeSet::from(["ankit".to_owned()]);
        assert!(!same_offer(&offered, Some(&[account("spare")]), &active));
        assert!(same_offer(
            &offered,
            Some(&[account("spare"), account("ankit")]),
            &BTreeSet::new(),
        ));
        assert!(!same_offer(&offered, None, &active));
        assert!(same_offer(&offered, None, &BTreeSet::new()));
    }

    #[tokio::test]
    async fn a_call_about_a_stopped_chat_closes_once_the_chat_moves() {
        use crate::agent_accounts::Book;
        use crate::server::workspace::AddProjectParamsExt as _;
        use crate::server::ServerCore as _;
        use serde_json::json;

        let core = Core::new(Default::default(), None).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let folder = crate::server::workspace::AddProjectParams::at(dir.path().to_owned());
        let added = (crate::server::workspace::add_project(&core, folder).await).unwrap();
        let project = added.path.to_string_lossy().into_owned();
        let profiles = ["first", "second"].map(|id| {
            serde_json::from_value(json!({
                "id": id, "name": "", "provider": "antigravity", "accent": "#d97757",
                "configPath": format!("/accounts/{id}"),
            }))
            .expect("a profile")
        });
        (core.workspaces())
            .set_accounts(Book {
                profiles: profiles.into(),
                ..Book::default()
            })
            .unwrap();
        let draft = json!({
            "id": "stopped", "provider": "antigravity", "project": added.id, "cwd": added.path,
            "title": "Stopped", "profileId": "first", "permissionMode": "auto",
        });
        (core.workspaces())
            .put_agent_draft(draft.as_object().cloned().unwrap())
            .unwrap();
        core.names().adopt(
            crate::server::names::Adopted {
                agent_id: "stopped",
                name: "Stopped",
                project: project.clone(),
                parent: None,
                provider: "antigravity",
                reports: true,
                task: None,
            },
            std::collections::HashSet::from(["stopped".to_owned()]),
        );
        let raise = call_for(
            &core,
            project,
            Why::Limit,
            &account("first"),
            &[account("second")],
            &BTreeSet::from(["stopped".to_owned()]),
        );
        person_calls::raise(&core, raise).expect("raised");

        sync(&core);
        assert_eq!(person_calls::raised_open(&core).len(), 1);

        (core.workspaces())
            .edit_agent("stopped", |agent| agent.profile_id = Some("second".into()))
            .unwrap();
        OPEN.store(1, Ordering::Release);
        moved(&core);
        assert!(person_calls::raised_open(&core).is_empty());
    }

    #[test]
    fn antigravity_failover_pick_and_room_use_claude_and_gpt_bucket() {
        use crate::agent_accounts::usage::{Reading, Usage, UsageResetAt, UsageWindow};

        const NOW: u64 = 1_800_000_000_000;
        let reset = Some(UsageResetAt::Unix((NOW + 3_600_000) / 1000));
        let reading = |gemini_5h: f64, third_party_5h: f64| Reading {
            usage: Usage {
                provider: "antigravity".into(),
                plan: None,
                tier: None,
                windows: vec![
                    UsageWindow::new(None, "5h", gemini_5h, reset.clone(), Some(300)),
                    UsageWindow::new(
                        Some("Claude and GPT"),
                        "5h",
                        third_party_5h,
                        reset.clone(),
                        Some(300),
                    ),
                ],
                unavailable_reason: None,
                resets: None,
                light: false,
            },
            read_at: NOW,
        };

        let acct_2 = account("acct-2");
        let acct_1 = account("acct-1");
        let readings = vec![
            (&acct_2, Some(reading(10.0, 100.0))),
            (&acct_1, Some(reading(25.0, 0.0))),
        ];
        let candidates: Vec<Candidate> = readings
            .iter()
            .map(|(acct, reading)| Candidate {
                id: &acct.id,
                usage: reading.as_ref().map(|r| &r.usage),
                burn: 0.0,
            })
            .collect();

        assert_eq!(
            pick_move_target(true, &readings, &candidates, Some("claude-opus-5-5"), NOW).as_deref(),
            Some("acct-1")
        );
        assert_eq!(
            room(readings[0].1.as_ref(), Some("claude-opus-5-5"), NOW),
            "0% left"
        );
        assert_eq!(
            room(readings[1].1.as_ref(), Some("claude-opus-5-5"), NOW),
            "100% left"
        );
        // Gemini chats still prefer acct-2 because Gemini has 90% left vs 75%.
        assert_eq!(
            pick_move_target(true, &readings, &candidates, Some("gemini-4-neon"), NOW).as_deref(),
            Some("acct-2")
        );
        // Unknown/mixed models prefer acct-1 (75% min across buckets vs 0%).
        assert_eq!(
            pick_move_target(true, &readings, &candidates, None, NOW).as_deref(),
            Some("acct-1")
        );
    }

    #[test]
    fn payment_call_copy_matches_verification_license_and_unpaid_reasons() {
        let (q, ctx, retry) = payment_call_copy(
            "Kishore Ruby",
            "2 chats",
            "@Chief and @Denken",
            Some("antigravity"),
            Some(sikemux_view::agent_accounts::ACCOUNT_NEEDS_VERIFICATION),
        );
        assert_eq!(q, "Kishore Ruby needs verification, so 2 chats stopped");
        assert!(ctx.contains("Google asked to verify Kishore Ruby"));
        assert_eq!(
            retry,
            Some((
                "Verify account, then retry them",
                "Confirm the account in your browser"
            ))
        );

        let (q, ctx, retry) = payment_call_copy(
            "Kishore Ruby",
            "1 chat",
            "@Denken",
            Some("antigravity"),
            Some(sikemux_view::agent_accounts::LICENSE_REQUIRED),
        );
        assert_eq!(q, "Kishore Ruby has no valid license, so 1 chat stopped");
        assert!(ctx.contains("does not have a valid license"));
        assert_eq!(
            retry,
            Some(("Sign in again, then retry them", "From Settings, Accounts"))
        );

        let (q, _, retry) = payment_call_copy(
            "Vikas",
            "1 chat",
            "@Chief",
            Some("claude"),
            Some(sikemux_view::agent_accounts::SUBSCRIPTION_PAST_DUE),
        );
        assert_eq!(q, "Vikas is past due, so 1 chat stopped");
        assert_eq!(
            retry,
            Some(("Pay, then retry them", "At claude.ai/settings/billing"))
        );

        let (_, _, non_claude_retry) = payment_call_copy(
            "Other",
            "1 chat",
            "@Chief",
            Some("antigravity"),
            Some(sikemux_view::agent_accounts::SUBSCRIPTION_PAST_DUE),
        );
        assert_eq!(
            non_claude_retry,
            Some(("Pay, then retry them", "Check the account's billing status"))
        );
    }
}
