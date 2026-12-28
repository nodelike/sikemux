use std::collections::BTreeMap;

use serde_json::json;
use sikemux_drivers::policy::{EgressMode, OrgAutonomyPolicy};
use sikemux_wire::protocol::{BuildIdentity, PermissionMode};

use super::ledger::{LedgerQuery, MandateDisposition, MandateLedger, NewLedgerEntry};
use super::{
    check_harness_mandate, domain_matches, evaluate_rules_slice, extract_amount_and_currency,
    glob_match_ci, ActionAmount, ActionMandateRule, ActionMandates, AmountCeiling,
    MandateActionContext, MandateEffect, MandatePolicyScope, MandateSurface, SecurityInvariants,
    TrustBoundary,
};
use crate::cli::protocol::HarnessRequest;
use crate::server::access::Needs;
use crate::server::auto_classifier::candidate::{
    ActionCandidate, ActionScope, ActionSurface, AuthSnapshot, Reversibility, TaintSnapshot,
};
use crate::server::auto_classifier::deterministic::{
    evaluate_deterministic, evaluate_deterministic_with_mandate, DeterministicOutcome,
};
use crate::server::parts::{PartCore, Parts};
use crate::server::{calls, Core, ServerCore};

fn base_rule(id: &str, surface: MandateSurface, effect: MandateEffect) -> ActionMandateRule {
    ActionMandateRule {
        id: id.to_owned(),
        label: Some(format!("Rule {id}")),
        enabled: true,
        surface,
        trust_boundary: TrustBoundary::External,
        scope_pattern: None,
        group_pattern: None,
        tool_pattern: None,
        domain_pattern: None,
        recipient_pattern: None,
        min_amount: None,
        max_amount: None,
        effect,
        approvers: Vec::new(),
        note: None,
    }
}

fn base_ctx(surface: MandateSurface, action: &str, target: &str) -> MandateActionContext {
    MandateActionContext {
        surface,
        trust_boundary: TrustBoundary::External,
        action: action.to_owned(),
        target: target.to_owned(),
        org_id: Some("org_acme".to_owned()),
        project: "/work/project-alpha".to_owned(),
        scope: Some("workspace:alpha".to_owned()),
        groups: vec!["tier-a".to_owned()],
        domains: vec!["api.partner.example".to_owned()],
        recipients: vec!["ops@partner.example".to_owned()],
        amount: None,
        malformed_amount: false,
    }
}

fn base_candidate(surface: ActionSurface, action: &str, target: &str) -> ActionCandidate {
    ActionCandidate {
        agent_id: "agent-1".to_owned(),
        work_id: None,
        surface,
        action: action.to_owned(),
        target: target.to_owned(),
        summary: json!({}),
        scope: ActionScope::Production,
        reversible: Reversibility::Irreversible,
        taint: TaintSnapshot::default(),
        auth_snapshot: AuthSnapshot {
            policy_version: Some(1),
            taint_epoch: 1,
            permission_mode: PermissionMode::Auto,
            freeze_all: false,
            org_fail_closed: false,
        },
    }
}

#[test]
fn precedence_deny_beats_require_approval_beats_allow_and_project_cannot_weaken_org() {
    let ctx = base_ctx(MandateSurface::Connector, "crm_update_record", "acct-123");

    // Org RequireApproval + Project Allow -> RequireApproval (project never weakens org).
    let mut org_req = base_rule(
        "org.req",
        MandateSurface::Connector,
        MandateEffect::RequireApproval,
    );
    org_req.approvers = vec!["member:lead-1".to_owned()];
    let proj_allow = base_rule(
        "proj.allow",
        MandateSurface::Connector,
        MandateEffect::Allow,
    );

    let eval = evaluate_rules_slice(
        &ctx,
        &[
            (MandatePolicyScope::Org, &org_req),
            (MandatePolicyScope::Project, &proj_allow),
        ],
        SecurityInvariants::default(),
        None,
        1_000,
    );
    assert_eq!(eval.effect, Some(MandateEffect::RequireApproval));
    assert_eq!(eval.primary_rule_id.as_deref(), Some("org.req"));
    assert_eq!(eval.approvers, vec!["member:lead-1".to_owned()]);

    // Org Allow + Project Deny -> Deny (project can always tighten org).
    let org_allow = base_rule("org.allow", MandateSurface::Connector, MandateEffect::Allow);
    let proj_deny = base_rule("proj.deny", MandateSurface::Connector, MandateEffect::Deny);
    let eval_deny = evaluate_rules_slice(
        &ctx,
        &[
            (MandatePolicyScope::Org, &org_allow),
            (MandatePolicyScope::Project, &proj_deny),
        ],
        SecurityInvariants::default(),
        None,
        1_000,
    );
    assert_eq!(eval_deny.effect, Some(MandateEffect::Deny));
    assert_eq!(eval_deny.primary_rule_id.as_deref(), Some("proj.deny"));

    // Org Deny + Project Allow -> Deny.
    let org_deny = base_rule("org.deny", MandateSurface::Connector, MandateEffect::Deny);
    let eval_org_deny = evaluate_rules_slice(
        &ctx,
        &[
            (MandatePolicyScope::Org, &org_deny),
            (MandatePolicyScope::Project, &proj_allow),
        ],
        SecurityInvariants::default(),
        None,
        1_000,
    );
    assert_eq!(eval_org_deny.effect, Some(MandateEffect::Deny));
    assert_eq!(eval_org_deny.primary_rule_id.as_deref(), Some("org.deny"));
}

#[test]
fn fail_closed_security_invariants_cannot_be_weakened_by_allow_mandate() {
    // 1. Vault surface can NEVER be auto-allowed by an ActionMandate.
    let vault_rule = base_rule("vault.allow", MandateSurface::Vault, MandateEffect::Allow);
    let vault_ctx = base_ctx(MandateSurface::Vault, "vault.fill", "vlt_abc12345");
    let vault_eval = evaluate_rules_slice(
        &vault_ctx,
        &[(MandatePolicyScope::Org, &vault_rule)],
        SecurityInvariants::default(),
        None,
        1_000,
    );
    assert_eq!(vault_eval.effect, None);
    assert!(vault_eval.hard_block_preserved);

    // 2. Any taint (Lethal-Trifecta, ExternalChatTaint, untrusted, private, personal vault) blocks Allow graduation.
    let allow_rule = base_rule(
        "conn.allow",
        MandateSurface::Connector,
        MandateEffect::Allow,
    );
    let conn_ctx = base_ctx(MandateSurface::Connector, "ticket_comment", "ticket-42");
    for tainted in [
        SecurityInvariants {
            lethal_trifecta: true,
            ..Default::default()
        },
        SecurityInvariants {
            external_chat_taint: true,
            ..Default::default()
        },
        SecurityInvariants {
            read_untrusted: true,
            ..Default::default()
        },
        SecurityInvariants {
            read_private: true,
            ..Default::default()
        },
        SecurityInvariants {
            read_personal_vault: true,
            ..Default::default()
        },
    ] {
        let eval = evaluate_rules_slice(
            &conn_ctx,
            &[(MandatePolicyScope::Org, &allow_rule)],
            tainted,
            None,
            1_000,
        );
        assert_eq!(eval.effect, None, "tainted session must never get Allow");
        assert!(eval.hard_block_preserved);
    }

    // 3. Layer 1 deterministic integration: Allow mandate NEVER bypasses Lethal-Trifecta,
    // ExternalChatTaint, freeze_all, Offline egress, OAuth, CAPTCHA/2FA, quorum, or mail.send.
    let mut bounded_allow_rule =
        base_rule("pay.allow", MandateSurface::Connector, MandateEffect::Allow);
    bounded_allow_rule.max_amount = Some(AmountCeiling {
        value: 100.0,
        currency: Some("USD".to_owned()),
        window_secs: None,
    });
    let mut pay_ctx = base_ctx(MandateSurface::Connector, "stripe_refund", "ch_123");
    pay_ctx.amount = Some(ActionAmount {
        value: 25.0,
        currency: Some("USD".to_owned()),
    });
    let bounded_eval = evaluate_rules_slice(
        &pay_ctx,
        &[(MandatePolicyScope::Org, &bounded_allow_rule)],
        SecurityInvariants::default(),
        None,
        1_000,
    );
    assert_eq!(bounded_eval.effect, Some(MandateEffect::Allow));
    assert!(bounded_eval.bounded_amount_allow);

    // Untainted payment within bounded amount ceiling graduates to FastAllow.
    let untainted_pay = base_candidate(ActionSurface::Plugin, "stripe_refund", "ch_123");
    assert!(matches!(
        evaluate_deterministic_with_mandate(&untainted_pay, None, None, Some(&bounded_eval)),
        DeterministicOutcome::FastAllow { .. }
    ));

    // Tainted payment (read_untrusted) CANNOT graduate even if eval were passed.
    let mut tainted_pay = untainted_pay.clone();
    tainted_pay.taint.read_untrusted = true;
    assert!(matches!(
        evaluate_deterministic_with_mandate(&tainted_pay, None, None, Some(&bounded_eval)),
        DeterministicOutcome::AlwaysHuman {
            category: "payment_gate",
            ..
        }
    ));

    // Lethal-Trifecta always HardDeny even with Allow mandate.
    let mut trifecta = untainted_pay.clone();
    trifecta.taint.read_private = true;
    trifecta.taint.read_untrusted = true;
    trifecta.taint.lethal_trifecta = true;
    assert!(matches!(
        evaluate_deterministic_with_mandate(&trifecta, None, None, Some(&bounded_eval)),
        DeterministicOutcome::HardDeny {
            category: "lethal_trifecta",
            ..
        }
    ));

    // ExternalChatTaint always HardDeny even with Allow mandate.
    let mut ext_chat = untainted_pay.clone();
    ext_chat.taint.external_chat = true;
    assert!(matches!(
        evaluate_deterministic_with_mandate(&ext_chat, None, None, Some(&bounded_eval)),
        DeterministicOutcome::HardDeny {
            category: "external_chat_taint",
            ..
        }
    ));

    // Freeze always AlwaysHuman.
    let mut frozen = untainted_pay.clone();
    frozen.auth_snapshot.freeze_all = true;
    assert!(matches!(
        evaluate_deterministic_with_mandate(&frozen, None, None, Some(&bounded_eval)),
        DeterministicOutcome::AlwaysHuman {
            category: "freeze_all",
            ..
        }
    ));

    // Offline egress always HardDeny.
    let offline_policy = OrgAutonomyPolicy {
        egress_mode: EgressMode::Offline,
        ..Default::default()
    };
    assert!(matches!(
        evaluate_deterministic_with_mandate(
            &untainted_pay,
            Some(&offline_policy),
            None,
            Some(&bounded_eval)
        ),
        DeterministicOutcome::HardDeny {
            category: "egress_offline",
            ..
        }
    ));

    // OAuth, CAPTCHA/2FA, quorum, and mail.send are immutable AlwaysHuman gates.
    let oauth = base_candidate(ActionSurface::Plugin, "oauth_authorize_app", "app-1");
    assert!(matches!(
        evaluate_deterministic_with_mandate(&oauth, None, None, Some(&bounded_eval)),
        DeterministicOutcome::AlwaysHuman {
            category: "oauth_consent",
            ..
        }
    ));
    let captcha = base_candidate(ActionSurface::Browser, "solve_recaptcha", "login");
    assert!(matches!(
        evaluate_deterministic_with_mandate(&captcha, None, None, Some(&bounded_eval)),
        DeterministicOutcome::AlwaysHuman {
            category: "human_verification",
            ..
        }
    ));
    let mail = base_candidate(ActionSurface::Mail, "mail.send", "bob@example.com");
    assert!(matches!(
        evaluate_deterministic_with_mandate(&mail, None, None, Some(&bounded_eval)),
        DeterministicOutcome::AlwaysHuman {
            category: "external_mail",
            ..
        }
    ));
}

#[test]
fn amount_thresholds_rolling_window_and_multi_currency_fail_closed() {
    let mut usd_allow = base_rule(
        "spend.usd.small",
        MandateSurface::Connector,
        MandateEffect::Allow,
    );
    usd_allow.max_amount = Some(AmountCeiling {
        value: 100.0,
        currency: Some("USD".to_owned()),
        window_secs: Some(3_600),
    });
    usd_allow.approvers = vec!["member:approver-1".to_owned()];

    let mut eur_allow = base_rule(
        "spend.eur.small",
        MandateSurface::Connector,
        MandateEffect::Allow,
    );
    eur_allow.max_amount = Some(AmountCeiling {
        value: 80.0,
        currency: Some("EUR".to_owned()),
        window_secs: None,
    });

    let mut high_req = base_rule(
        "spend.usd.cap",
        MandateSurface::Connector,
        MandateEffect::RequireApproval,
    );
    high_req.min_amount = Some(AmountCeiling {
        value: 100.01,
        currency: Some("USD".to_owned()),
        window_secs: None,
    });
    high_req.max_amount = Some(AmountCeiling {
        value: 500.0,
        currency: Some("USD".to_owned()),
        window_secs: None,
    });

    let rules = vec![
        (MandatePolicyScope::Org, &usd_allow),
        (MandatePolicyScope::Org, &eur_allow),
        (MandatePolicyScope::Org, &high_req),
    ];
    let ledger = MandateLedger::new(None);
    let t0 = 10_000_000u64;

    // $40 USD <= $100 -> Allow.
    let mut ctx = base_ctx(MandateSurface::Connector, "payout_create", "vendor-1");
    ctx.amount = Some(ActionAmount {
        value: 40.0,
        currency: Some("USD".to_owned()),
    });
    let ev1 = evaluate_rules_slice(
        &ctx,
        &rules,
        SecurityInvariants::default(),
        Some(&ledger),
        t0,
    );
    assert_eq!(ev1.effect, Some(MandateEffect::Allow));
    assert!(ev1.bounded_amount_allow);

    // Record $60 + $30 in the rolling 1h ledger -> $90 spent, $10 remaining.
    for amt in [60.0, 30.0] {
        ledger.record_at(
            NewLedgerEntry {
                org_id: ctx.org_id.clone(),
                project: ctx.project.clone(),
                agent_id: Some("agent-1".to_owned()),
                surface: MandateSurface::Connector,
                trust_boundary: TrustBoundary::External,
                action: "payout_create".to_owned(),
                target: "vendor-1".to_owned(),
                amount: Some(amt),
                currency: Some("USD".to_owned()),
                mandate_rule_id: Some("spend.usd.small".to_owned()),
                effect: MandateEffect::Allow,
                disposition: MandateDisposition::ExecutedAuto,
                actor: "auto".to_owned(),
                reason: None,
            },
            t0 + 1_000,
        );
    }

    // $10 USD fits within remaining $10 -> Allow.
    ctx.amount = Some(ActionAmount {
        value: 10.0,
        currency: Some("USD".to_owned()),
    });
    let ev_fit = evaluate_rules_slice(
        &ctx,
        &rules,
        SecurityInvariants::default(),
        Some(&ledger),
        t0 + 2_000,
    );
    assert_eq!(ev_fit.effect, Some(MandateEffect::Allow));

    // $15 USD pushes rolling total to $105 > $100 -> escalates to RequireApproval!
    ctx.amount = Some(ActionAmount {
        value: 15.0,
        currency: Some("USD".to_owned()),
    });
    let ev_over = evaluate_rules_slice(
        &ctx,
        &rules,
        SecurityInvariants::default(),
        Some(&ledger),
        t0 + 2_000,
    );
    assert_eq!(ev_over.effect, Some(MandateEffect::RequireApproval));
    assert_eq!(ev_over.approvers, vec!["member:approver-1".to_owned()]);

    // After rolling window expires (t0 + 3_700_000 ms), $90 USD is allowed again.
    ctx.amount = Some(ActionAmount {
        value: 90.0,
        currency: Some("USD".to_owned()),
    });
    let ev_after = evaluate_rules_slice(
        &ctx,
        &rules,
        SecurityInvariants::default(),
        Some(&ledger),
        t0 + 3_700_000,
    );
    assert_eq!(ev_after.effect, Some(MandateEffect::Allow));

    // $600 USD exceeds RequireApproval max_amount ($500) -> escalates to Deny!
    ctx.amount = Some(ActionAmount {
        value: 600.0,
        currency: Some("USD".to_owned()),
    });
    let ev_hard_cap = evaluate_rules_slice(
        &ctx,
        &rules,
        SecurityInvariants::default(),
        Some(&ledger),
        t0 + 3_700_000,
    );
    assert_eq!(ev_hard_cap.effect, Some(MandateEffect::Deny));

    // Multi-currency: 50 EUR matches EUR rule without colliding with USD rule!
    ctx.amount = Some(ActionAmount {
        value: 50.0,
        currency: Some("EUR".to_owned()),
    });
    let ev_eur = evaluate_rules_slice(
        &ctx,
        &rules,
        SecurityInvariants::default(),
        Some(&ledger),
        t0 + 2_000,
    );
    assert_eq!(ev_eur.effect, Some(MandateEffect::Allow));
    assert_eq!(ev_eur.primary_rule_id.as_deref(), Some("spend.eur.small"));

    // Missing amount on an amount-capped Allow rule -> fail-closed RequireApproval.
    ctx.amount = None;
    let ev_missing_amt = evaluate_rules_slice(
        &ctx,
        &rules,
        SecurityInvariants::default(),
        Some(&ledger),
        t0 + 2_000,
    );
    assert_eq!(ev_missing_amt.effect, Some(MandateEffect::RequireApproval));

    // Missing currency on a currency-pinned Allow rule -> fail-closed RequireApproval.
    ctx.amount = Some(ActionAmount {
        value: 20.0,
        currency: None,
    });
    let ev_missing_ccy = evaluate_rules_slice(
        &ctx,
        &rules,
        SecurityInvariants::default(),
        Some(&ledger),
        t0 + 2_000,
    );
    assert_eq!(ev_missing_ccy.effect, Some(MandateEffect::RequireApproval));

    // Negative / NaN / malformed amount -> fail-closed Deny.
    ctx.amount = Some(ActionAmount {
        value: -5.0,
        currency: Some("USD".to_owned()),
    });
    let ev_neg = evaluate_rules_slice(
        &ctx,
        &rules,
        SecurityInvariants::default(),
        Some(&ledger),
        t0 + 2_000,
    );
    assert_eq!(ev_neg.effect, Some(MandateEffect::Deny));
    assert_eq!(
        ev_neg.primary_rule_id.as_deref(),
        Some("system.malformed_amount")
    );

    // Extraction handles currency symbols, cents, and malformed strings fail-closed.
    let (amt_sym, bad_sym) = extract_amount_and_currency(&json!({ "amount": "$1,250.50" }));
    assert!(!bad_sym);
    assert_eq!(
        amt_sym,
        Some(ActionAmount {
            value: 1250.5,
            currency: Some("USD".to_owned())
        })
    );
    let (amt_cents, bad_cents) =
        extract_amount_and_currency(&json!({ "amountCents": 4999, "currency": "eur" }));
    assert!(!bad_cents);
    assert_eq!(
        amt_cents,
        Some(ActionAmount {
            value: 49.99,
            currency: Some("EUR".to_owned())
        })
    );
    let (amt_bad, bad_flag) = extract_amount_and_currency(&json!({ "amount": "not-a-number" }));
    assert!(amt_bad.is_none());
    assert!(bad_flag);
}

#[test]
fn structural_matching_domains_recipients_scopes_groups_and_no_redos() {
    assert!(domain_matches("*.partner.example", "api.partner.example"));
    assert!(domain_matches("*.partner.example", "a.b.partner.example"));
    assert!(!domain_matches("*.partner.example", "evil-partner.example"));
    assert!(!domain_matches("*.partner.example", "partner.example"));
    assert!(domain_matches("partner.example", "PARTNER.EXAMPLE."));

    // Adversarial pathological wildcard pattern stays linear/fast (ReDoS-safe).
    let evil_pat = "*a*a*a*a*a*a*a*a*a*a*a*b";
    let evil_txt = "a".repeat(200);
    assert!(!glob_match_ci(evil_pat, &evil_txt));

    // User-defined custom group/scope patterns (Rule #134: zero hardcoded departments).
    let mut custom = base_rule(
        "custom.scope.group",
        MandateSurface::Mail,
        MandateEffect::RequireApproval,
    );
    custom.scope_pattern = Some("workspace:*".to_owned());
    custom.group_pattern = Some("tier-*".to_owned());
    custom.domain_pattern = Some("*.partner.example".to_owned());
    custom.recipient_pattern = Some("*@partner.example".to_owned());

    let ctx = base_ctx(MandateSurface::Mail, "mail.send", "ops@partner.example");
    let ev = evaluate_rules_slice(
        &ctx,
        &[(MandatePolicyScope::Org, &custom)],
        SecurityInvariants::default(),
        None,
        1_000,
    );
    assert_eq!(ev.effect, Some(MandateEffect::RequireApproval));

    // Non-matching recipient fails to match.
    let mut other_ctx = ctx.clone();
    other_ctx.recipients = vec!["ops@other.example".to_owned()];
    other_ctx.target = "ops@other.example".to_owned();
    let ev_miss = evaluate_rules_slice(
        &other_ctx,
        &[(MandatePolicyScope::Org, &custom)],
        SecurityInvariants::default(),
        None,
        1_000,
    );
    assert_eq!(ev_miss.effect, None);
}

#[test]
fn policy_tamper_protection_blocks_mandate_and_egress_files() {
    for target in [
        "/Users/u/.sikemux/action-mandates.json",
        "/Users/u/.sikemux/action-mandate-ledger.json",
        "/Users/u/.sikemux/summary-egress-policies.json",
    ] {
        let mut cand = base_candidate(ActionSurface::FileWrite, "write_file", target);
        cand.scope = ActionScope::Internal;
        cand.reversible = Reversibility::Reversible;
        assert!(
            matches!(
                evaluate_deterministic(&cand, None, None),
                DeterministicOutcome::HardDeny {
                    category: "policy_tamper",
                    ..
                }
            ),
            "tampering with {target} must be HardDeny"
        );
    }
}

#[test]
fn harness_hook_rpc_permissions_ledger_scrubbing_and_persistence() {
    // 1. Verify RPC access rules: mutation is Owner + App-only; reads/dry-run are Watch + any_program.
    assert!(matches!(
        calls::row("actionMandatesSet").needs,
        Needs::Owner
    ));
    assert!(matches!(
        calls::row("actionMandatesList").needs,
        Needs::Watch
    ));
    assert!(matches!(
        calls::row("actionMandateTest").needs,
        Needs::Watch
    ));
    assert!(matches!(
        calls::row("actionMandateLedger").needs,
        Needs::Watch
    ));

    // 2. End-to-end persistence & harness enforcement test.
    let dir = tempfile::tempdir().expect("tempdir");
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).expect("data dir");
    let project = "/tmp/wave2c-test-project";

    let core = Core::new(BuildIdentity::default(), Some(&data)).expect("core");
    let mut deny_domain = base_rule(
        "block.competitor.browser",
        MandateSurface::Browser,
        MandateEffect::Deny,
    );
    deny_domain.domain_pattern = Some("*.blocked.example".to_owned());

    core.action_mandates()
        .upsert_rule(MandatePolicyScope::Project, project, deny_domain)
        .expect("upsert rule");

    // Harness hook denies navigation to blocked domain and logs scrubbed Denied entry to ledger.
    let req = HarnessRequest {
        id: "req-1".to_owned(),
        method: "browser.navigate".to_owned(),
        params: json!({
            "url": "https://portal.blocked.example/account?user=alice@secret.example"
        }),
        project: project.to_owned(),
        agent_id: Some("agent-test".to_owned()),
    };
    let err = check_harness_mandate(&core, &req, false)
        .expect_err("denied domain must fail check_harness_mandate");
    assert!(err.contains("Blocked by ActionMandate"));

    let report = core.action_mandates().ledger().query(&LedgerQuery {
        project: Some(project.to_owned()),
        ..Default::default()
    });
    assert_eq!(report.total_matched, 1);
    let entry = report.entries.first().expect("ledger entry");
    assert_eq!(entry.disposition, MandateDisposition::Denied);
    assert_eq!(
        entry.mandate_rule_id.as_deref(),
        Some("block.competitor.browser")
    );
    // Rule #15: raw email in URL target must be scrubbed before persisting in ledger!
    assert!(
        !entry.target.contains("alice@secret.example"),
        "ledger target must not contain raw email PII: {}",
        entry.target
    );

    // Flush and verify rules + ledger survive restart on disk.
    core.flush_parts();
    assert!(data.join("action-mandates.json").is_file());
    assert!(data.join("action-mandate-ledger.json").is_file());

    let reloaded = ActionMandates::new(Some(&data));
    let (_, proj_rules) = reloaded.list_rules(None, Some(project));
    assert_eq!(proj_rules.len(), 1);
    assert_eq!(proj_rules[0].id, "block.competitor.browser");
    let reloaded_ledger = reloaded.ledger().query(&LedgerQuery::default());
    assert_eq!(reloaded_ledger.total_matched, 1);

    // Ensure spend totals map starts empty for non-monetary denied action.
    assert_eq!(reloaded_ledger.spend_totals_by_currency, BTreeMap::new());
}
