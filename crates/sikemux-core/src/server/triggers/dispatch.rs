use std::sync::Arc;

use serde_json::Value;
use sikemux_fold::trigger as fired;
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_view::chat::{FiredRequest, TriggerFired, TriggerWhen};

use crate::server::board_state::BoardParts;
use crate::server::changed::{ChangedCore, What};
use crate::server::chat_state::ChatParts;
use crate::server::parts::Parts;
use crate::server::remote_state::RemoteParts;
use crate::server::workspace_state::WorkspaceParts;

use super::super::board::Subject;
use super::super::chat::reset::{calendar, when, WallClock, Zone};
use super::super::messages;
use super::super::workspace::HeldChat;
use super::super::Core;
use super::api::unhook;
use super::{
    check, ci, on_mod, push_reminders, rundeck, Due, Firing, Late, ReplicatedTrigger, Trigger,
    MAX_HELD_REQUESTS,
};

/// Computes the next fire timestamp after `now` for a trigger due at `due`.
pub(crate) fn next_after(when: &TriggerWhen, due: u64, now: u64) -> Option<u64> {
    match when {
        TriggerWhen::Once { .. }
        | TriggerWhen::Webhook { .. }
        | TriggerWhen::Ci { .. }
        | TriggerWhen::Mod { .. }
        | TriggerWhen::Mail { .. } => None,
        TriggerWhen::Every { seconds } => {
            let step = seconds * 1000;
            let behind = now.saturating_sub(due) / step + 1;
            Some(due + behind * step)
        }
        TriggerWhen::Daily { minute, weekdays } => next_daily(*minute, weekdays, now),
    }
}

pub(super) fn next_daily(minute: u32, weekdays: &[u8], now: u64) -> Option<u64> {
    let clock = WallClock {
        zone: Zone::Host,
        date: None,
        hour: (minute / 60) as i32,
        minute: (minute % 60) as i32,
    };
    (0..=7)
        .filter_map(|days_later| clock.on_day(now, days_later))
        .filter(|at| *at > now)
        .find(|at| {
            weekdays.is_empty()
                || calendar(*at, Zone::Host)
                    .is_some_and(|tm| weekdays.contains(&(tm.tm_wday as u8)))
        })
}

pub(crate) fn pause(core: &Core, agent_id: &str, chat: Option<HeldChat>) {
    if core.triggers().count(agent_id) == 0 {
        return;
    }
    let gone = core.triggers().close(agent_id, chat);
    gone.iter().for_each(|trigger| unhook(core, trigger));
    core.changed(What::View);
}

/// Reattaches paused triggers to resumed chats, firing missed one-shots and held webhooks.
pub(crate) fn resume(core: &Arc<Core>) {
    if !core.triggers().any_paused() {
        return;
    }
    let holders = core.workspaces().holders();
    let now = epoch_ms();
    let (resumed, missed, held) = core.triggers().change(|state| {
        let (mut resumed, mut missed, mut held) = (Vec::new(), Vec::new(), Vec::new());
        state.triggers.retain_mut(|trigger| {
            let chat = trigger.paused.as_ref().map(HeldChat::id);
            let Some(holder) = chat.and_then(|chat| holders.get(&chat)) else {
                return true;
            };
            trigger.agent_id = holder.clone();
            trigger.paused = None;
            let dropped = std::mem::take(&mut trigger.dropped);
            let requests = std::mem::take(&mut trigger.held);
            let sanitized_prompts = std::mem::take(&mut trigger.held_prompts);
            let mut held_dropped = dropped;
            held.extend(requests.into_iter().map(|request| {
                let late_dropped = std::mem::take(&mut held_dropped);
                Firing {
                    trigger: trigger.clone(),
                    late: Some(Late::Held(late_dropped)),
                    last: false,
                    request: Some(request),
                    in_flight: None,
                }
            }));
            held.extend(sanitized_prompts.into_iter().map(|sanitized_prompt| {
                let late_dropped = std::mem::take(&mut held_dropped);
                let mut firing_trigger = trigger.clone();
                firing_trigger.prompt = sanitized_prompt;
                Firing {
                    trigger: firing_trigger,
                    late: Some(Late::Held(late_dropped)),
                    last: false,
                    request: None,
                    in_flight: None,
                }
            }));
            resumed.push(trigger.clone());
            if trigger.watch.is_some() {
                return true;
            }
            if trigger.ci.is_some() || trigger.rundeck.is_some() {
                trigger.next_at = Some(now);
                return true;
            }
            if trigger.park.is_some() {
                return true;
            }
            let Some(due) = trigger.next_at.filter(|due| *due <= now) else {
                return true;
            };
            trigger.next_at = next_after(&trigger.when, due, now);
            if trigger.next_at.is_some() {
                return true;
            }
            missed.push(Firing {
                trigger: trigger.clone(),
                late: Some(Late::ChatClosed(due)),
                last: true,
                request: None,
                in_flight: None,
            });
            false
        });
        for item in missed.iter_mut().chain(&mut held) {
            item.in_flight = state.start_firing(core, &item.trigger);
        }
        (resumed, missed, held)
    });
    for trigger in &resumed {
        show(core, trigger);
    }
    if resumed.iter().any(|trigger| trigger.park.is_some()) {
        core.harness().changed();
    }
    for trigger in &resumed {
        if trigger.watch.as_ref().is_some_and(on_mod::Watch::waiting) {
            on_mod::gather(core, trigger.id);
        }
    }
    for firing in missed {
        if let Some(Late::ChatClosed(due)) = firing.late {
            push_reminders::sync_ack_async(core, &firing.trigger, due, None);
        }
        sikemux_base::runtime::spawn_task(fire(core.clone(), firing));
    }
    if !held.is_empty() {
        let core = core.clone();
        sikemux_base::runtime::spawn_task(async move {
            for firing in held {
                fire(core.clone(), firing).await;
            }
        });
    }
}

pub(crate) fn settle(core: &Arc<Core>) {
    let gone: Vec<String> = core
        .triggers()
        .agents()
        .into_iter()
        .filter(|agent_id| core.workspaces().closed(agent_id))
        .collect();
    let ended = core.triggers().end(&gone);
    for trigger in &ended {
        unhook(core, trigger);
        show(core, trigger);
    }
    if super::super::swarm_safety::is_frozen(core) || core.host_mode().is_draining_or_standby() {
        return;
    }
    let Due {
        firing,
        looking,
        moved,
        next,
        acked_reminders,
    } = core.triggers().take_due(Some(core), epoch_ms());
    if let Some(next) = next {
        core.triggers().wake.at(next);
    }
    for (trigger, due, next_fire) in acked_reminders {
        push_reminders::sync_ack_async(core, &trigger, due, next_fire);
    }
    for id in looking {
        sikemux_base::runtime::spawn_task(look(core.clone(), id));
    }
    for trigger in firing.iter().map(|firing| &firing.trigger).chain(&moved) {
        show(core, trigger);
    }
    for firing in firing {
        sikemux_base::runtime::spawn_task(fire(core.clone(), firing));
    }
}

pub(super) fn project_lease_epoch_for_firing(
    core: &Core,
    project_folder: &str,
    now: u64,
) -> Option<u64> {
    if core.host_mode().is_draining_or_standby() {
        return None;
    }
    let identity = core
        .workspaces()
        .projects()
        .into_iter()
        .find(|project| project.path.as_os_str() == project_folder)
        .and_then(|project| project.identity);
    let Some(identity) = identity else {
        return Some(0);
    };
    let host_id = core.servers().any_core_id().unwrap_or_default();
    match core
        .leases()
        .can_fire_or_unmanaged(&identity, &host_id, now)
    {
        Ok(epoch) => Some(epoch),
        Err(denial) => {
            eprintln!(
                "sikemux core: skipped trigger firing for {identity} due to execution lease ({denial:?})"
            );
            None
        }
    }
}

pub(super) async fn on_board(
    core: Arc<Core>,
    trigger: &Trigger,
    project: &str,
    request: Option<&FiredRequest>,
    subject: Option<Subject>,
) {
    if project_lease_epoch_for_firing(&core, project, epoch_ms()).is_none() {
        return;
    }
    let details = match request {
        Some(request) if trigger.mail.is_some() => {
            format!("{}\n\n{}", trigger.prompt, request.body)
        }
        Some(request) => {
            let wrapped =
                super::super::mail::sanitize::wrap_untrusted_webhook(&fired::request_text(request));
            format!("{}\n\n{wrapped}", trigger.prompt)
        }
        None => trigger.prompt.clone(),
    };
    let here = core.servers().any_core_id().unwrap_or_default();
    let fired = (trigger.id, here.as_str());
    let title = derive_board_trigger_title(trigger, request, subject.as_ref());
    match super::super::board::add_for_trigger(&core, project, fired, &title, &details, subject) {
        Ok(went) => {
            super::super::board::hand_off::carry(core.clone(), project.to_owned(), went).await
        }
        Err(error) => eprintln!(
            "sikemux core: trigger {} added no card to {project}'s board: {error}",
            trigger.id
        ),
    }
}

pub(super) fn derive_board_trigger_title(
    trigger: &Trigger,
    request: Option<&FiredRequest>,
    subject: Option<&Subject>,
) -> String {
    let candidate = subject
        .and_then(|sub| sub.title.as_deref())
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .or_else(|| {
            request
                .and_then(|req| req.summary.as_deref())
                .map(str::trim)
                .filter(|text| !text.is_empty())
        })
        .unwrap_or(&trigger.title);
    crate::text::clipped_line(candidate, 160)
}

fn taint_agent_for_trigger(core: &Core, trigger: &Trigger, agent_id: &str, has_request: bool) {
    if let Some(watch) = &trigger.external_request {
        core.space()
            .taint()
            .mark_untrusted(agent_id, &format!("external_request:{}", watch.request_id));
        return;
    }
    let is_mail = trigger.mail.is_some() || matches!(trigger.when, TriggerWhen::Mail { .. });
    let is_webhook = trigger.hook_id.is_some()
        || matches!(trigger.when, TriggerWhen::Webhook { .. })
        || (!is_mail && has_request);
    if is_mail {
        let alias = trigger
            .mail
            .as_ref()
            .map(|m| m.account_alias.as_str())
            .unwrap_or("mail");
        core.space()
            .taint()
            .mark_untrusted(agent_id, &format!("mail_trigger:{alias}"));
        if let Some(watch) = &trigger.mail {
            if let Some(account) = core
                .mail()
                .list_accounts_internal(core)
                .into_iter()
                .find(|a| a.id == watch.account_id())
            {
                if let super::super::mail::MailSpaceScope::Org { org_id } = account.space_scope {
                    core.space().taint().mark_org(agent_id, &org_id);
                }
            }
        }
    } else if is_webhook {
        core.space()
            .taint()
            .mark_untrusted(agent_id, "webhook_trigger");
    }
}

pub(super) async fn on_work(
    core: Arc<Core>,
    trigger: &Trigger,
    project: &str,
    work_id: u64,
    request: Option<&FiredRequest>,
) {
    let now = epoch_ms();
    let Some(lease_epoch) = project_lease_epoch_for_firing(&core, project, now) else {
        return;
    };
    let target = match super::super::board::standing_trigger_target(&core, project, work_id) {
        Ok(target) => target,
        Err(error) => {
            eprintln!(
                "sikemux core: trigger {} could not find standing work #{work_id} in {project}: {error}",
                trigger.id
            );
            return;
        }
    };
    if target.paused {
        return;
    }
    let prompt = match request {
        Some(request) if trigger.mail.is_some() => {
            format!("{}\n\n{}", trigger.prompt, request.body)
        }
        Some(request) => {
            let wrapped =
                super::super::mail::sanitize::wrap_untrusted_webhook(&fired::request_text(request));
            format!("{}\n\n{wrapped}", trigger.prompt)
        }
        None => trigger.prompt.clone(),
    };
    let has_request = request.is_some();
    let run = core.boards().runs.start_run_with_epoch(
        &target.key,
        &target.project,
        work_id,
        Some(trigger.id),
        Some(trigger.title.clone()),
        None,
        (lease_epoch > 0).then_some(lease_epoch),
        now,
    );
    if let Err(error) = super::super::board::hand_off::take_up_standing(
        core.clone(),
        target.project.clone(),
        target.key.clone(),
        work_id,
        run.run_id.clone(),
        prompt,
        target.standing_seat,
        |core, agent_id| taint_agent_for_trigger(core, trigger, agent_id, has_request),
    )
    .await
    {
        let _ = core.boards().runs.finish_run(
            &target.key,
            work_id,
            &run.run_id,
            sikemux_view::work::RunOutcome::Failed,
            format!("Failed to start run: {error}"),
            None,
            None,
            epoch_ms(),
        );
        super::super::board::triggers_changed(&core, &target.project);
        eprintln!(
            "sikemux core: trigger {} could not wake standing work #{work_id}: {error}",
            trigger.id
        );
    }
}

pub(super) async fn fire(core: Arc<Core>, mut firing: Firing) {
    let _in_flight = firing.in_flight.take();
    if firing.trigger.paused.is_some() {
        let closed = firing.trigger.agent_id.clone();
        match super::super::launching::reopen_agent(&core, closed.clone()).await {
            Ok(taken) => firing.trigger.agent_id = taken.agent_id,
            Err(error) => {
                eprintln!(
                    "sikemux core: trigger {} could not take up its closed chat {closed}: {error}",
                    firing.trigger.id
                );
                return;
            }
        }
    }
    let trigger = &firing.trigger;
    if !trigger.wait_chaser {
        let trigger_project = trigger.project_folder().map(str::to_owned).or_else(|| {
            core.workspaces()
                .agents()
                .into_iter()
                .find(|agent| agent.id == trigger.agent_id)
                .and_then(|agent| {
                    core.workspaces()
                        .projects()
                        .into_iter()
                        .find(|project| project.id == agent.project)
                        .map(|project| project.path.to_string_lossy().into_owned())
                })
        });
        if let Some(project) = trigger_project.as_deref() {
            let note = firing
                .request
                .as_ref()
                .and_then(|req| req.summary.as_deref())
                .unwrap_or(&trigger.title);
            let settlements = super::super::board::barriers::settle_trigger_in_barriers(
                &core,
                project,
                trigger.id,
                Some(note),
            );
            for settlement in settlements {
                super::api::cancel_ids(&core, &settlement.cancelled_trigger_ids);
            }
        }
    }
    if !trigger.wait_chaser {
        if let (Some(project), Some(work_id)) = (&trigger.work_project, trigger.work_id) {
            on_work(
                core.clone(),
                trigger,
                project,
                work_id,
                firing.request.as_ref(),
            )
            .await;
            return;
        }
    }
    if let Some(project) = &trigger.board {
        on_board(
            core.clone(),
            trigger,
            project,
            firing.request.as_ref(),
            None,
        )
        .await;
        return;
    }
    let mut prompt = trigger.prompt.clone();
    match firing.late {
        Some(Late::HostOff(due)) => prompt.push_str(&format!(
            "\n\n(This was due {}, while this host was off.)",
            when(due)
        )),
        Some(Late::ChatClosed(due)) => prompt.push_str(&format!(
            "\n\n(This was due {}, while this chat was closed.)",
            when(due)
        )),
        Some(Late::Held(0)) => {
            prompt.push_str("\n\n(This request came while this chat was closed.)")
        }
        Some(Late::Held(dropped)) => prompt.push_str(&format!(
            "\n\n(This request came while this chat was closed. {dropped} earlier {} came too and {} dropped, as a closed chat keeps only the last {MAX_HELD_REQUESTS}.)",
            if dropped == 1 { "one" } else { "ones" },
            if dropped == 1 { "was" } else { "were" },
        )),
        None => {}
    }
    let is_mail = trigger.mail.is_some() || matches!(trigger.when, TriggerWhen::Mail { .. });
    taint_agent_for_trigger(&core, trigger, &trigger.agent_id, firing.request.is_some());
    let text = fired::text(&TriggerFired {
        title: trigger.title.clone(),
        prompt,
        request: firing.request.clone(),
    });
    let after = match (firing.last, &firing.request) {
        (true, _) => "It will not fire again.".to_owned(),
        (false, Some(_)) if is_mail => format!(
            "It fires on each matching email; trigger_remove {} stops it.",
            trigger.id
        ),
        (false, Some(_)) => format!(
            "It fires on each request to its address; trigger_remove {} stops it.",
            trigger.id
        ),
        (false, None) if trigger.watch.is_some() => format!(
            "It fires again on the next changes; trigger_remove {} stops it.",
            trigger.id
        ),
        (false, None) => core
            .triggers()
            .shown(&trigger.agent_id)
            .iter()
            .find(|shown| shown.id == trigger.id)
            .and_then(|shown| shown.next_at)
            .map_or_else(String::new, |next| {
                format!(
                    "It fires again {}; trigger_remove {} stops it.",
                    when(next),
                    trigger.id
                )
            }),
    };
    let note = match trigger.by_person() {
        true => format!(
            "Sent by trigger {} that the person set up for this chat, not typed by them now. {after}",
            trigger.id
        ),
        false => format!(
            "Sent by trigger {} that this chat set with trigger_add, not by the person or another agent. {after}",
            trigger.id
        ),
    };
    let coalesce = (matches!(trigger.when, TriggerWhen::Every { .. })
        && firing.request.is_none()
        && trigger.check.is_none()
        && trigger.watch.is_none()
        && trigger.mail.is_none()
        && trigger.ci.is_none()
        && trigger.park.is_none()
        && trigger.rundeck.is_none())
    .then(|| format!("trigger:{}", trigger.id));
    let prompt_wake = firing.last
        || trigger.ci.is_some()
        || trigger.park.is_some()
        || trigger.rundeck.is_some()
        || trigger.external_request.is_some()
        || trigger.by_person();
    if let Err(error) = messages::from_trigger_delivery(
        &core,
        trigger.agent_id.clone(),
        text,
        note.trim().to_owned(),
        coalesce,
        prompt_wake,
    )
    .await
    {
        eprintln!(
            "sikemux core: trigger {} did not reach chat {}: {error}",
            trigger.id, trigger.agent_id
        );
    }
}

async fn look(core: Arc<Core>, id: u64) {
    let (checks, rundeck) = {
        let state = core.triggers().state.locked();
        let trigger = state.triggers.iter().find(|trigger| trigger.id == id);
        trigger.map_or((false, false), |trigger| {
            (trigger.check.is_some(), trigger.rundeck.is_some())
        })
    };
    match (checks, rundeck) {
        (true, _) => check::look(core, id).await,
        (_, true) => rundeck::look(core, id).await,
        _ => ci::look(core, id, true).await,
    }
}

/// Immediately runs an external status check for `id` if it is an active CI, Rundeck, check,
/// or mail trigger.
pub(crate) async fn check_now(core: &Arc<Core>, id: u64) -> bool {
    let (can_look, is_mail) = {
        let state = core.triggers().state.locked();
        state
            .triggers
            .iter()
            .find(|trigger| trigger.id == id && !trigger.rests())
            .map_or((false, false), |trigger| {
                let lookable =
                    trigger.ci.is_some() || trigger.rundeck.is_some() || trigger.check.is_some();
                let mail =
                    trigger.mail.is_some() || matches!(trigger.when, TriggerWhen::Mail { .. });
                (lookable, mail)
            })
    };
    if can_look {
        look(core.clone(), id).await;
        return true;
    }
    if is_mail {
        core.triggers().mail_wake.notify_waiters();
        return true;
    }
    false
}

fn is_secret_key_segment(segment: &str) -> bool {
    matches!(
        segment,
        "token"
            | "secret"
            | "api_key"
            | "apikey"
            | "api-key"
            | "x-api-key"
            | "password"
            | "passwd"
            | "passcode"
            | "authorization"
            | "auth"
            | "bearer"
            | "key"
            | "sig"
            | "signature"
            | "cookie"
            | "set-cookie"
            | "jwt"
            | "credential"
            | "credentials"
            | "access_token"
            | "refresh_token"
            | "webhook_secret"
            | "signing_secret"
            | "client_secret"
            | "private_key"
            | "x-hub-signature"
            | "x-hub-signature-256"
            | "x-signature"
    ) || segment.ends_with("_token")
        || segment.ends_with("_secret")
        || segment.ends_with("_key")
        || segment.ends_with("_password")
        || segment.ends_with("_auth")
        || segment.ends_with("_cookie")
        || segment.ends_with("-token")
        || segment.ends_with("-secret")
        || segment.ends_with("-signature")
        || segment.ends_with("-key")
        || segment.ends_with("-password")
        || segment.ends_with("-auth")
        || segment.ends_with("-cookie")
}

fn is_secret_filter_key(key: &str) -> bool {
    let lower = key.trim().to_ascii_lowercase();
    lower.split('.').any(is_secret_key_segment)
}

fn is_base64url_segment(seg: &str) -> bool {
    seg.bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'='))
}

fn looks_like_jwt(raw: &str) -> bool {
    let parts: Vec<&str> = raw.split('.').collect();
    let Some(h) = parts.first().copied() else {
        return false;
    };
    if !h.to_ascii_lowercase().starts_with("eyj") || h.len() < 8 || !is_base64url_segment(h) {
        return false;
    }
    match parts.as_slice() {
        // 3-part JWS (signed, `s.len() >= 6`) or unsigned JWT (`alg: none`, `s.is_empty()`).
        [_, p, s] => {
            p.len() >= 8
                && is_base64url_segment(p)
                && (s.is_empty() || (s.len() >= 6 && is_base64url_segment(s)))
        }
        // 5-part JWE (`header.encrypted_key.iv.ciphertext.tag`).
        [_, ek, iv, ct, tag] => {
            [ek, iv, ct, tag]
                .into_iter()
                .all(|seg| is_base64url_segment(seg))
                && !ct.is_empty()
                && (!ek.is_empty() || !iv.is_empty() || !tag.is_empty())
        }
        _ => false,
    }
}

fn clean_domain_from_raw(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_matches(|c: char| {
        matches!(
            c,
            '"' | '\'' | '(' | ')' | '[' | ']' | '<' | '>' | ',' | ';'
        )
    });
    if trimmed.is_empty() || looks_like_jwt(trimmed) || looks_like_secret_token(trimmed) {
        return None;
    }
    // Check `://` BEFORE `@` so URLs with userinfo (`https://user:pass@host/path?token=x`)
    // never split at `@` and leak path/query secrets into the domain.
    let candidate = if let Some((_, rest)) = trimmed.split_once("://") {
        let authority = rest.split(['/', '?', '#']).next()?;
        let host_port = authority.rsplit('@').next()?;
        host_port.split(':').next()?.to_owned()
    } else if let Some(email) = super::super::mail::mime::extract_email_address(trimmed) {
        email
            .rsplit_once('@')
            .map(|(_, domain)| domain.to_owned())?
    } else if let Some(domain_only) = trimmed.strip_prefix('@') {
        domain_only.to_owned()
    } else if trimmed.contains('@') {
        return None;
    } else {
        trimmed.to_owned()
    };
    let domain = candidate
        .trim()
        .trim_start_matches("www.")
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if looks_like_jwt(&domain) || looks_like_secret_token(&domain) {
        return None;
    }
    super::super::mail::mime::is_valid_dns_domain(&domain).then_some(domain)
}

fn brand_label_for_icon(icon: &str) -> Option<&'static str> {
    match icon {
        "github" => Some("GitHub"),
        "gitlab" => Some("GitLab"),
        "bitbucket" => Some("Bitbucket"),
        "stripe" => Some("Stripe"),
        "slack" => Some("Slack"),
        "linear" => Some("Linear"),
        "jira" => Some("Jira"),
        "atlassian" => Some("Atlassian"),
        "sentry" => Some("Sentry"),
        "notion" => Some("Notion"),
        "vercel" => Some("Vercel"),
        "cloudflare" => Some("Cloudflare"),
        "discord" => Some("Discord"),
        "aws" => Some("AWS"),
        "signoz" => Some("SigNoz"),
        "apple" => Some("Apple"),
        "googleplay" => Some("Google Play"),
        "gmail" => Some("Gmail"),
        "supabase" => Some("Supabase"),
        "posthog" => Some("PostHog"),
        "datadog" => Some("Datadog"),
        "intercom" => Some("Intercom"),
        "figma" => Some("Figma"),
        "asana" => Some("Asana"),
        "hubspot" => Some("HubSpot"),
        "paypal" => Some("PayPal"),
        "microsoft365" => Some("Microsoft 365"),
        "netlify" => Some("Netlify"),
        "railway" => Some("Railway"),
        "workos" => Some("WorkOS"),
        "webflow" => Some("Webflow"),
        "canva" => Some("Canva"),
        "rundeck" => Some("Rundeck"),
        _ => None,
    }
}

fn domain_display_name(domain: &str) -> String {
    if let Some(icon) = sikemux_view::work::canonical_external_icon_key_for_domain(domain) {
        if let Some(brand) = brand_label_for_icon(icon) {
            return brand.to_owned();
        }
    }
    domain.to_owned()
}

fn looks_like_secret_token(token: &str) -> bool {
    let trimmed = token.trim_matches(|c: char| {
        matches!(
            c,
            '"' | '\'' | '(' | ')' | '[' | ']' | '{' | '}' | ',' | ';' | ':' | '.'
        )
    });
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("whsec_")
        || lower.starts_with("hook_")
        || lower.starts_with("sig_")
        || lower.starts_with("sk_")
        || lower.starts_with("sk-")
        || lower.starts_with("pk_")
        || lower.starts_with("rk_")
        || lower.starts_with("ghp_")
        || lower.starts_with("gho_")
        || lower.starts_with("ghu_")
        || lower.starts_with("ghs_")
        || lower.starts_with("ghr_")
        || lower.starts_with("github_pat_")
        || lower.starts_with("glpat-")
        || lower.starts_with("xox")
        || lower.starts_with("aiza")
        || lower.starts_with("vault:")
    {
        return trimmed.len() >= 12;
    }
    // Redact high-entropy opaque secret strings (>= 24 chars of mixed alphanumeric/hex with digits).
    if trimmed.len() >= 24
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'+' | b'/' | b'='))
    {
        let has_digit = trimmed.bytes().any(|b| b.is_ascii_digit());
        let has_alpha = trimmed.bytes().any(|b| b.is_ascii_alphabetic());
        if has_digit && has_alpha {
            return true;
        }
    }
    false
}

/// Removes raw email PII (Rule #15), full URLs/query strings, auth headers, and secret tokens
/// from text before projecting into Work `With` or `ExternalBlocker` labels.
pub(crate) fn sanitize_external_wait_text(text: &str) -> String {
    let mut parts: Vec<String> = Vec::new();
    for raw_token in text.split_whitespace() {
        let trimmed = raw_token.trim_matches(|c: char| {
            matches!(
                c,
                '"' | '\'' | '(' | ')' | '[' | ']' | '<' | '>' | ',' | ';'
            )
        });
        let lower = trimmed.to_ascii_lowercase();
        let embedded_url = ["https://", "http://", "wss://", "ws://"]
            .iter()
            .find_map(|scheme| lower.find(scheme).and_then(|idx| trimmed.get(idx..)));
        if let Some(url_str) = embedded_url {
            // Keep only a clean non-secret hostname if present, stripping userinfo/path/query/fragment
            // and any key= prefix (e.g. `url=https://user:pass@host/cb?token=...`).
            if let Some(domain) = clean_domain_from_raw(url_str) {
                parts.push(domain_display_name(&domain));
            }
            continue;
        }
        if trimmed.contains('@') {
            if let Some(domain) = clean_domain_from_raw(trimmed) {
                parts.push(domain_display_name(&domain));
            }
            continue;
        }
        if looks_like_secret_token(trimmed) || looks_like_jwt(trimmed) {
            continue;
        }
        // Strip inline key=value secret query/parameter fragments (e.g. token=abc, secret=xyz).
        if let Some((k, _)) = trimmed.split_once('=').or_else(|| trimmed.split_once(':')) {
            let kl = k.trim_start_matches(['?', '&']);
            if is_secret_filter_key(kl) {
                continue;
            }
        }
        parts.push(raw_token.to_owned());
    }
    let joined = parts.join(" ");
    let scrubbed = crate::server::pii_scrub::scrub_pii(&joined).text;
    scrubbed
        .split_whitespace()
        .filter(|tok| {
            !matches!(
                *tok,
                "<email>" | "<secret>" | "<token>" | "<private-key>" | "<home>"
            )
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn strip_email_pii(text: &str) -> String {
    sanitize_external_wait_text(text)
}

fn mail_wait_identity(
    trigger: &Trigger,
) -> (
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
) {
    let mut domain = trigger.mail.as_ref().and_then(|mail| {
        mail.spec
            .domains
            .iter()
            .find_map(|d| clean_domain_from_raw(d))
            .or_else(|| {
                mail.spec
                    .from
                    .iter()
                    .find_map(|sender| clean_domain_from_raw(sender))
            })
    });
    if domain.is_none() {
        if let TriggerWhen::Mail { summary, .. } = &trigger.when {
            domain = summary.split_whitespace().find_map(|tok| {
                let candidate = tok
                    .strip_prefix("domain:")
                    .or_else(|| tok.strip_prefix("from:"))
                    .unwrap_or(tok);
                clean_domain_from_raw(candidate)
            });
        }
    }
    if domain.is_none() {
        domain = trigger
            .title
            .split_whitespace()
            .find_map(clean_domain_from_raw);
    }

    let brand_icon = domain
        .as_deref()
        .and_then(sikemux_view::work::canonical_external_icon_key)
        .or_else(|| sikemux_view::work::canonical_external_icon_key(&trigger.title));
    let icon_key = brand_icon.unwrap_or("inbox").to_owned();

    let party = if let Some(ref d) = domain {
        domain_display_name(d)
    } else if let Some(brand) = brand_icon.and_then(brand_label_for_icon) {
        brand.to_owned()
    } else {
        let clean_title = strip_email_pii(trigger.title.trim());
        if !clean_title.is_empty() {
            clean_title
        } else if let Some(mail) = &trigger.mail {
            format!("Mail ({})", mail.account_alias)
        } else {
            "Mail".to_owned()
        }
    };

    let label = if let Some(ref d) = domain {
        format!("Waiting on reply from {}", domain_display_name(d))
    } else {
        let clean_title = strip_email_pii(trigger.title.trim());
        if clean_title.is_empty() {
            format!("Waiting on {party}")
        } else {
            format!("Waiting on mail: {clean_title}")
        }
    };

    (
        label,
        Some(icon_key.clone()),
        Some(party),
        domain,
        Some(icon_key),
    )
}

fn collect_webhook_filter_hints(value: &Value, keys: &mut Vec<String>, values: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            for (k, v) in map {
                if is_secret_filter_key(k) {
                    continue;
                }
                keys.push(k.clone());
                collect_webhook_filter_hints(v, keys, values);
            }
        }
        Value::Array(arr) => {
            for item in arr {
                collect_webhook_filter_hints(item, keys, values);
            }
        }
        Value::String(s) if !looks_like_secret_token(s) && !looks_like_jwt(s) => {
            values.push(s.clone());
        }
        _ => {}
    }
}

fn webhook_wait_identity(
    trigger: &Trigger,
) -> (
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
) {
    let mut matched_icon: Option<&'static str> = trigger.from_github.then_some("github");
    let mut domain: Option<String> = trigger.from_github.then(|| "github.com".to_owned());

    if matched_icon.is_none() {
        if let Some(filter) = &trigger.webhook_filter {
            let mut keys = Vec::new();
            let mut values = Vec::new();
            collect_webhook_filter_hints(&filter.to_value(), &mut keys, &mut values);
            for hint in values.iter().chain(keys.iter()) {
                if let Some(icon) = sikemux_view::work::canonical_external_icon_key(hint) {
                    matched_icon = Some(icon);
                    break;
                }
            }
            if domain.is_none() {
                domain = values.iter().find_map(|v| clean_domain_from_raw(v));
            }
        }
    }
    if matched_icon.is_none() {
        matched_icon = sikemux_view::work::canonical_external_icon_key(&trigger.title);
    }
    if domain.is_none() {
        domain = trigger
            .title
            .split_whitespace()
            .find_map(clean_domain_from_raw);
    }

    let icon_key = matched_icon.unwrap_or("bolt").to_owned();
    let party = if let Some(brand) = matched_icon.and_then(brand_label_for_icon) {
        brand.to_owned()
    } else if let Some(ref d) = domain {
        domain_display_name(d)
    } else {
        let clean_title = strip_email_pii(trigger.title.trim());
        if !clean_title.is_empty() {
            clean_title
        } else {
            "Webhook".to_owned()
        }
    };

    let clean_title = strip_email_pii(trigger.title.trim());
    let label = if let Some(brand) = matched_icon.and_then(brand_label_for_icon) {
        if clean_title.is_empty() || clean_title.eq_ignore_ascii_case(brand) {
            format!("Waiting on {brand} webhook")
        } else {
            format!("Waiting on {brand}: {clean_title}")
        }
    } else if !clean_title.is_empty() {
        format!("Waiting on webhook: {clean_title}")
    } else {
        "Waiting on webhook".to_owned()
    };

    (
        label,
        Some(icon_key.clone()),
        Some(party),
        domain,
        Some(icon_key),
    )
}

/// Active external waits (CI, Rundeck, unfired checks, non-standing Mail/Webhook waits, and
/// triggers explicitly linked to an open card's pending `WorkWaitBarrier`) for `folder`.
/// Standing listeners (chief webhooks, schedules, board-fan and standing-work triggers) not bound
/// to a barrier remain excluded.
pub(crate) fn external_waits(
    core: &Core,
    folder: &str,
) -> Vec<sikemux_board::server::board::work::WorkExternalTrigger> {
    let project_ids: Vec<String> = (core.workspaces().projects().into_iter())
        .filter(|project| project.path == std::path::Path::new(folder))
        .map(|project| project.id)
        .collect();
    let project_agents: std::collections::HashSet<String> = core
        .workspaces()
        .agents()
        .into_iter()
        .filter(|agent| project_ids.contains(&agent.project))
        .map(|agent| agent.id)
        .collect();
    let chiefs = core.workspaces().chiefs();
    let open_finite_cards: std::collections::HashSet<u64> = {
        let boards = core.boards().state.locked();
        boards
            .of(folder)
            .map(|board| {
                board
                    .cards
                    .iter()
                    .filter(|card| {
                        !card.is_standing()
                            && card.listed()
                            && !card.is_dropped()
                            && !matches!(
                                card.status,
                                sikemux_board::server::board::CardStatus::Done
                                    | sikemux_board::server::board::CardStatus::Paused
                                    | sikemux_board::server::board::CardStatus::Watching
                            )
                    })
                    .map(|card| card.id)
                    .collect()
            })
            .unwrap_or_default()
    };
    let now = epoch_ms();
    // Snapshot trigger -> open barrier card BEFORE locking `core.triggers().state` so we never
    // invert lock order (`boards -> triggers`) against `work_stream` / `board_view` / `work_triggers`.
    let barrier_trigger_cards = super::super::board::barriers::trigger_cards_waiting(core, folder);
    let state = core.triggers().state.locked();
    state
        .triggers
        .iter()
        .filter(|trigger| !trigger.rests() && !trigger.wait_chaser && !trigger.after_push())
        .filter_map(|trigger| {
            let belongs_to_folder = trigger.project_folder() == Some(folder)
                || project_agents.contains(&trigger.agent_id);
            let barrier_card = belongs_to_folder
                .then(|| barrier_trigger_cards.get(&trigger.id).copied())
                .flatten();
            let (bound_card_id, bound_agent_id) = if let Some(watch) =
                trigger.external_request.as_ref()
            {
                let in_folder = match watch.work_project.as_deref() {
                    Some(proj) => proj == folder,
                    None => {
                        !trigger.is_project_scoped() && project_agents.contains(&trigger.agent_id)
                    }
                };
                if !in_folder && barrier_card.is_none() {
                    return None;
                }
                let agent = (!trigger.agent_id.trim().is_empty()).then(|| trigger.agent_id.clone());
                (barrier_card.or(watch.work_id), agent)
            } else if let Some(bcard) = barrier_card {
                let agent = (!trigger.agent_id.trim().is_empty()).then(|| trigger.agent_id.clone());
                (Some(bcard), agent)
            } else if trigger.board.is_some() {
                return None;
            } else if let Some(wid) = trigger.work_id {
                if trigger.work_project.as_deref() != Some(folder)
                    || !open_finite_cards.contains(&wid)
                {
                    return None;
                }
                let agent = (!trigger.agent_id.trim().is_empty()).then(|| trigger.agent_id.clone());
                (Some(wid), agent)
            } else if !trigger.is_project_scoped() && project_agents.contains(&trigger.agent_id) {
                (None, Some(trigger.agent_id.clone()))
            } else {
                return None;
            };

            let is_non_chief_or_finite_card =
                bound_card_id.is_some() || !chiefs.contains(&trigger.agent_id);

            let (label, can_check_now, source_hint, external_party, domain, icon_key) =
                if let Some(watch) = trigger.external_request.as_ref() {
                    let party = watch.sanitized_party();
                    (
                        watch.wait_label(),
                        false,
                        Some("external_request".to_owned()),
                        party,
                        None,
                        Some("link".to_owned()),
                    )
                } else if trigger.ci.is_some() {
                    let on = match &trigger.when {
                        TriggerWhen::Ci { on } if !on.trim().is_empty() => {
                            format!("Waiting on CI ({on})")
                        }
                        _ => format!("Waiting on CI: {}", trigger.title),
                    };
                    (
                        on,
                        true,
                        Some("github".to_owned()),
                        Some("GitHub CI".to_owned()),
                        Some("github.com".to_owned()),
                        Some("github".to_owned()),
                    )
                } else if trigger.rundeck.is_some() {
                    (
                        format!("Waiting on run: {}", trigger.title),
                        true,
                        Some("rundeck".to_owned()),
                        Some("Rundeck".to_owned()),
                        None,
                        Some("rundeck".to_owned()),
                    )
                } else if trigger.check.as_ref().is_some_and(|check| !check.fired()) {
                    (
                        format!("Waiting on check: {}", trigger.title),
                        true,
                        None,
                        Some("Check".to_owned()),
                        None,
                        Some("timer".to_owned()),
                    )
                } else if (trigger.mail.is_some()
                    || matches!(trigger.when, TriggerWhen::Mail { .. }))
                    && (barrier_card.is_some() || is_non_chief_or_finite_card)
                {
                    let (label, source_hint, party, domain, icon) = mail_wait_identity(trigger);
                    (label, true, source_hint, party, domain, icon)
                } else if (matches!(trigger.when, TriggerWhen::Webhook { .. })
                    || trigger.hook_id.is_some())
                    && (barrier_card.is_some() || is_non_chief_or_finite_card)
                {
                    let (label, source_hint, party, domain, icon) = webhook_wait_identity(trigger);
                    (label, false, source_hint, party, domain, icon)
                } else if barrier_card.is_some() {
                    (
                        format!("Waiting on: {}", trigger.title),
                        false,
                        None,
                        None,
                        None,
                        None,
                    )
                } else {
                    return None;
                };
            let since = trigger
                .set
                .as_ref()
                .map(|set| set.at)
                .filter(|at| *at > 0)
                .unwrap_or(now);
            Some(sikemux_board::server::board::work::WorkExternalTrigger {
                id: trigger.id,
                title: trigger.title.clone(),
                label,
                since,
                next_check_at: trigger.shown_next_at(),
                can_check_now,
                source_hint,
                external_party,
                domain,
                icon_key,
                agent_id: bound_agent_id,
                card_id: bound_card_id,
            })
        })
        .collect()
}

#[cfg(test)]
pub(crate) fn push_for_test(core: &Core, raw: serde_json::Value) {
    let trigger: Trigger = serde_json::from_value(raw).expect("valid test trigger JSON");
    core.triggers().state.locked().triggers.push(trigger);
}

pub(super) fn show(core: &Core, trigger: &Trigger) {
    core.changed(What::Read(super::super::changed::Topic::Playbook));
    super::super::hosts::route::rows_moved(core);
    if trigger.is_replicable() {
        if let Some(arc) = core.arc() {
            let identity = if let Some(folder) = trigger.project_folder() {
                core.workspaces()
                    .projects()
                    .into_iter()
                    .find(|project| project.path.as_os_str() == folder)
                    .and_then(|project| project.identity)
            } else {
                core.workspaces()
                    .projects()
                    .into_iter()
                    .find(|project| project.chief.as_deref() == Some(trigger.agent_id.as_str()))
                    .and_then(|project| project.identity)
            };
            if let Some(identity) = identity {
                super::super::hosts::record::triggers_changed(&arc, vec![identity]);
            }
        }
    }
    if let Some(project) = trigger.project_folder() {
        super::super::board::triggers_changed(core, project);
        return;
    }
    if let Some(feed) = core.chats().heard(&trigger.agent_id) {
        feed.set_triggers(core.triggers().shown(&trigger.agent_id));
    }
    core.changed(What::View);
}

/// Serializes durable board and chief triggers for replication to linked hosts.
pub(crate) fn record(core: &Core, identity: &str) -> Option<Value> {
    let project = core
        .workspaces()
        .projects()
        .into_iter()
        .find(|project| project.identity.as_deref() == Some(identity))?;
    let folder = project.path.to_string_lossy();
    let chief = project.chief.as_deref();
    let state = core.triggers().state.locked();
    let list: Vec<ReplicatedTrigger> = state
        .triggers
        .iter()
        .filter(|trigger| {
            trigger.is_replicable()
                && (trigger.project_folder() == Some(folder.as_ref())
                    || (!trigger.is_project_scoped()
                        && chief.is_some_and(|id| trigger.agent_id == id)))
        })
        .map(|trigger| {
            let ci = trigger.ci.clone().map(|mut watch| {
                watch.dir = super::repo_path::encode_for_core(core, &watch.dir);
                watch
            });
            let check = trigger.check.clone().map(|mut check| {
                check.dir = super::repo_path::encode_for_core(core, &check.dir);
                check
            });
            ReplicatedTrigger {
                for_board: trigger.board.is_some(),
                work_id: trigger.work_id,
                binding: Some(trigger.binding()),
                title: trigger.title.clone(),
                prompt: trigger.prompt.clone(),
                when: trigger.when.clone(),
                next_at: trigger.next_at,
                hook_id: trigger.hook_id.clone(),
                ci,
                rundeck: trigger.rundeck.clone(),
                check,
                watch: trigger.watch.clone(),
                mail: trigger.mail.clone(),
                external_request: trigger.external_request.clone(),
                webhook_filter: trigger.webhook_filter.clone(),
                stopped: trigger.stopped,
                set: trigger.set.clone(),
                from_github: trigger.from_github,
            }
        })
        .collect();
    serde_json::to_value(list).ok()
}

pub(crate) fn mirror(core: &Core, identity: &str, value: Value) -> Result<(), String> {
    let list: Vec<ReplicatedTrigger> = serde_json::from_value(value)
        .map_err(|error| format!("unreadable triggers copy: {error}"))?;
    let save = {
        let mut mirrored = core.triggers().mirrored.locked();
        if list.is_empty() {
            mirrored.remove(identity);
        } else {
            mirrored.insert(identity.to_owned(), list);
        }
        core.triggers().mirrored_kept.prepare(&*mirrored)
    };
    if let Some(save) = save {
        save.write_blocking();
    }
    Ok(())
}

/// Promotes dormant mirrored triggers into active triggers when this host takes over as home.
pub(crate) fn kept_here(core: &Core, identity: &str, project_folder: &str, chief_id: &str) {
    let list = {
        let mut mirrored = core.triggers().mirrored.locked();
        match mirrored.get(identity) {
            Some(list) if !list.is_empty() => list.clone(),
            Some(_) => {
                let save = mirrored
                    .remove(identity)
                    .and_then(|_| core.triggers().mirrored_kept.prepare(&*mirrored));
                drop(mirrored);
                if let Some(save) = save {
                    save.write_blocking();
                }
                return;
            }
            None => return,
        }
    };
    let now = epoch_ms();
    // Insert active triggers before removing from `mirrored` so concurrent webhook deliveries
    // never see a gap where the hook looks orphaned.
    core.triggers().change(|state| {
        for item in list {
            let duplicate = state.triggers.iter().any(|existing| {
                existing.board.is_some() == item.for_board
                    && existing.work_id == item.work_id
                    && existing.title == item.title
                    && existing.prompt == item.prompt
                    && existing.when == item.when
                    && if item.for_board || item.work_id.is_some() {
                        existing.project_folder() == Some(project_folder)
                    } else {
                        existing.agent_id == chief_id
                    }
            });
            if duplicate {
                continue;
            }
            state.next_id += 1;
            let next_at = match item.next_at {
                Some(at) if at > now => Some(at),
                Some(at) => next_after(&item.when, at, now).or(Some(now)),
                None => None,
            };
            state.triggers.push(Trigger {
                id: state.next_id,
                agent_id: chief_id.to_owned(),
                board: item.for_board.then(|| project_folder.to_owned()),
                work_project: item.work_id.map(|_| project_folder.to_owned()),
                work_id: item.work_id,
                title: item.title,
                prompt: item.prompt,
                when: item.when,
                next_at,
                hook_id: item.hook_id,
                paused: None,
                ci: item.ci,
                park: None,
                rundeck: item.rundeck,
                check: item.check,
                watch: item.watch,
                mail: item.mail,
                external_request: item.external_request,
                webhook_filter: item.webhook_filter,
                stopped: item.stopped,
                set: item.set,
                held: Vec::new(),
                held_prompts: Vec::new(),
                dropped: 0,
                from_github: item.from_github,
                timezone: None,
                cloud_id: None,
                scope_id: None,
                wait_chaser: false,
                remaining_fires: None,
            });
        }
    });
    let save = {
        let mut mirrored = core.triggers().mirrored.locked();
        mirrored
            .remove(identity)
            .and_then(|_| core.triggers().mirrored_kept.prepare(&*mirrored))
    };
    if let Some(save) = save {
        save.write_blocking();
    }
    core.triggers().wake.now();
    super::super::board::triggers_changed(core, project_folder);
    core.changed(What::Read(super::super::changed::Topic::Playbook));
}

/// Demotes active replicated triggers into `mirrored` when another host takes over the project.
pub(crate) fn stood_down(
    core: &Core,
    identity: Option<&str>,
    project_folder: &str,
    chief_id: &str,
) {
    let demoted: Vec<Trigger> = {
        let state = core.triggers().state.locked();
        state
            .triggers
            .iter()
            .filter(|trigger| {
                trigger.is_replicable()
                    && (trigger.project_folder() == Some(project_folder)
                        || (!trigger.is_project_scoped() && trigger.agent_id == chief_id))
            })
            .cloned()
            .collect()
    };
    if demoted.is_empty() {
        return;
    }
    let demoted_ids: Vec<u64> = demoted.iter().map(|trigger| trigger.id).collect();
    // Record in `mirrored` before removing from active triggers so concurrent webhook deliveries
    // never treat a handed-over hook as orphaned and delete it remotely.
    if let Some(identity) = identity {
        let list: Vec<ReplicatedTrigger> = demoted
            .into_iter()
            .map(|trigger| {
                let binding = Some(trigger.binding());
                ReplicatedTrigger {
                    for_board: trigger.board.is_some(),
                    work_id: trigger.work_id,
                    binding,
                    title: trigger.title,
                    prompt: trigger.prompt,
                    when: trigger.when,
                    next_at: trigger.next_at,
                    hook_id: trigger.hook_id,
                    ci: trigger.ci,
                    rundeck: trigger.rundeck,
                    check: trigger.check,
                    watch: trigger.watch,
                    mail: trigger.mail,
                    external_request: trigger.external_request,
                    webhook_filter: trigger.webhook_filter,
                    stopped: trigger.stopped,
                    set: trigger.set,
                    from_github: trigger.from_github,
                }
            })
            .collect();
        let save = {
            let mut mirrored = core.triggers().mirrored.locked();
            mirrored.entry(identity.to_owned()).or_insert(list);
            core.triggers().mirrored_kept.prepare(&*mirrored)
        };
        if let Some(save) = save {
            save.write_blocking();
        }
    }
    core.triggers().change(|state| {
        state
            .triggers
            .retain(|trigger| !demoted_ids.contains(&trigger.id));
    });
    super::super::board::triggers_changed(core, project_folder);
    core.changed(What::Read(super::super::changed::Topic::Playbook));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::triggers::{github, hooks, mail};

    fn sample_trigger(title: &str) -> Trigger {
        Trigger {
            id: 1,
            agent_id: "chief".to_owned(),
            board: Some("/project".to_owned()),
            work_project: None,
            work_id: None,
            title: title.to_owned(),
            prompt: "Handle event".to_owned(),
            when: TriggerWhen::Webhook {
                url: "https://hook.test/1".to_owned(),
            },
            next_at: None,
            hook_id: Some("hk_1".to_owned()),
            paused: None,
            ci: None,
            park: None,
            rundeck: None,
            check: None,
            watch: None,
            mail: None,
            external_request: None,
            webhook_filter: None,
            stopped: None,
            set: None,
            held: Vec::new(),
            held_prompts: Vec::new(),
            dropped: 0,
            from_github: false,
            timezone: None,
            cloud_id: None,
            scope_id: None,
            wait_chaser: false,
            remaining_fires: None,
        }
    }

    #[test]
    fn trigger_cards_derive_human_subject_titles_across_github_sentry_stripe_and_mail() {
        let trigger = sample_trigger("raw-trigger-name");

        // 1. GitHub PR event derives `PR #455: Harden auth` and canonical key.
        let gh_headers = vec![("X-GitHub-Event".to_owned(), "pull_request".to_owned())];
        let gh_body = serde_json::json!({
            "action": "opened",
            "number": 455,
            "pull_request": { "number": 455, "title": "Harden auth", "head": { "sha": "abc" } },
            "repository": { "full_name": "nodelike/sikemux" },
            "sender": { "type": "User", "login": "alice" }
        })
        .to_string();
        let github::Read::About(Some(gh_sub)) = github::read(&gh_headers, gh_body.as_bytes())
        else {
            panic!("expected github subject");
        };
        assert_eq!(gh_sub.keys, vec!["github:pr:nodelike/sikemux#455"]);
        assert_eq!(
            derive_board_trigger_title(&trigger, None, Some(&gh_sub)),
            "PR #455: Harden auth"
        );

        // 2. Sentry webhook derives shortId + title and canonical key.
        let sentry_body = serde_json::json!({
            "data": { "issue": { "shortId": "SIKEMUX-API-M", "title": "Timeout in sync" } }
        })
        .to_string();
        let sentry_sub = hooks::generic_subject(&[], sentry_body.as_bytes()).unwrap();
        assert_eq!(sentry_sub.keys, vec!["sentry:issue:SIKEMUX-API-M"]);
        assert_eq!(
            derive_board_trigger_title(&trigger, None, Some(&sentry_sub)),
            "SIKEMUX-API-M: Timeout in sync"
        );

        // 3. Stripe webhook (non-dev finance) derives object title and canonical key.
        let stripe_body = serde_json::json!({
            "type": "invoice.payment_failed",
            "data": { "object": { "object": "invoice", "id": "in_123", "number": "INV-2026-09" } }
        })
        .to_string();
        let stripe_sub = hooks::generic_subject(&[], stripe_body.as_bytes()).unwrap();
        assert_eq!(stripe_sub.keys, vec!["stripe:invoice:in_123"]);
        assert_eq!(
            derive_board_trigger_title(&trigger, None, Some(&stripe_sub)),
            "Stripe invoice in_123: INV-2026-09"
        );

        // 4. Mail event derives thread key and strips email addresses from title (Rule #15).
        let mail_event = mail::InboundMailEvent {
            thread_id: "thr_77".to_owned(),
            subject: "Renewal redline from legal@vendor.com for Q4".to_owned(),
            ..Default::default()
        };
        let mail_sub = mail::build_mail_subject(&mail_event).unwrap();
        assert_eq!(mail_sub.keys, vec!["mail:thread:thr_77"]);
        assert_eq!(
            derive_board_trigger_title(&trigger, None, Some(&mail_sub)),
            "Renewal redline from for Q4"
        );

        // 5. Fallback to FiredRequest.summary when Subject has no title, then trigger.title.
        let req = FiredRequest {
            method: "POST".to_owned(),
            received: "now".to_owned(),
            query: String::new(),
            headers: Vec::new(),
            body: String::new(),
            body_tree: None,
            sender: None,
            summary: Some("Webhook summary title".to_owned()),
        };
        assert_eq!(
            derive_board_trigger_title(&trigger, Some(&req), None),
            "Webhook summary title"
        );
        assert_eq!(
            derive_board_trigger_title(&trigger, None, None),
            "raw-trigger-name"
        );
    }
}
