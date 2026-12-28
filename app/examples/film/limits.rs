//! The accounts and plan limits a scene's file lists, in the core's own shape.

use anyhow::Context as _;
use serde::Deserialize;
use sikemux_calls::agent_accounts::AccountUsage;
use sikemux_gpui::drive::StagedAccounts;
use sikemux_view::agent_accounts::{
    AccountStatus, Book, Profile, ResetKind, Resets, Usage, UsageResetAt, UsageWindow,
};

const MINUTE_MS: u64 = 60 * 1000;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Listed {
    smart: bool,
    accounts: Vec<Account>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Account {
    provider: String,
    name: String,
    /// The name its agent gives for the account.
    advertised: Option<String>,
    /// The team it belongs to.
    organization: Option<String>,
    /// Never signed in when it has none.
    email: Option<String>,
    /// Signed out since, so its name and email are the last ones known.
    #[serde(default)]
    signed_out: bool,
    /// The account new chats of its agent start on.
    #[serde(default)]
    picked: bool,
    tier: Option<String>,
    /// Why it has no limits.
    reason: Option<String>,
    #[serde(default)]
    windows: Vec<Window>,
    #[serde(default)]
    resets: Vec<Reset>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Window {
    scope: Option<String>,
    /// `5h` or `7d`.
    lasts: String,
    used: f64,
    refills_in_minutes: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Reset {
    label: String,
    window: Option<String>,
    left: u32,
    use_by_minutes: u64,
}

pub(super) fn staged(listed: &serde_json::Value) -> anyhow::Result<StagedAccounts> {
    let listed = Listed::deserialize(listed).context("not a list of accounts")?;
    let now = sikemux_process::clock::epoch_ms();
    let mut book = Book {
        profiles: Vec::new(),
        selected: Default::default(),
        smart: listed.smart,
        projects: Default::default(),
    };
    let (mut statuses, mut usage) = (Vec::new(), Vec::new());
    for (at, account) in listed.accounts.into_iter().enumerate() {
        let id = format!("film-{at}");
        let signed_in = account.email.is_some() && !account.signed_out;
        if account.picked {
            (book.selected).insert(account.provider.clone(), id.clone());
        }
        let resets: Vec<ResetKind> = (account.resets.into_iter())
            .map(|reset| ResetKind {
                id: Some(reset.label.clone()),
                label: reset.label,
                left: reset.left,
                use_by: Some(now + reset.use_by_minutes * MINUTE_MS),
                window: reset.window,
                usable: true,
            })
            .collect();
        usage.push(AccountUsage {
            launcher: format!("{}:{id}", account.provider),
            provider: account.provider.clone(),
            label: account.name.clone(),
            name: account.advertised.clone(),
            email: account.email.clone(),
            signed_in,
            usage: Some(Usage {
                provider: account.provider.clone(),
                plan: None,
                tier: account.tier,
                windows: (account.windows.into_iter())
                    .map(|window| {
                        let refills = now + window.refills_in_minutes * MINUTE_MS;
                        UsageWindow::new(
                            window.scope.as_deref(),
                            &window.lasts,
                            window.used,
                            Some(UsageResetAt::Unix(refills / 1000)),
                            Some(if window.lasts == "5h" { 300 } else { 10_080 }),
                        )
                    })
                    .collect(),
                unavailable_reason: account.reason,
                resets: (!resets.is_empty()).then(|| Resets {
                    left: resets.iter().map(|kind| kind.left).sum(),
                    kinds: resets,
                }),
                light: false,
            }),
            read_at: Some(now),
            problem: None,
            next: account.picked,
            kept: Vec::new(),
        });
        statuses.push(AccountStatus {
            signed_in,
            name: account.advertised,
            email: account.email,
            plan: None,
            organization: account.organization,
            method: Some("subscription".to_owned()),
            sessions: None,
        });
        book.profiles.push(Profile {
            name: account.name,
            accent: "#e0663a".to_owned(),
            executable_path: None,
            config_path: Some(format!("/film/{id}")),
            environment_keys: Vec::new(),
            provider: account.provider,
            id,
        });
    }
    Ok(StagedAccounts {
        book,
        statuses,
        usage,
    })
}
