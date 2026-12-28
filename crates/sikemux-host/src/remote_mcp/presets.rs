use serde::Serialize;
use url::Url;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Preset {
    pub slug: &'static str,
    pub id: &'static str,
    pub name: &'static str,
    pub url: &'static str,
    pub category: &'static str,
    pub summary: &'static str,
    pub icon_key: &'static str,
    pub request_offline_access: bool,
    pub optional_auth: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub oauth_broker: Option<&'static str>,
    #[serde(skip_serializing)]
    pub default_scopes: &'static [&'static str],
}

pub const PRESETS: &[Preset] = &[
    Preset {
        slug: "notion",
        id: "mcp.notion",
        name: "Notion",
        url: "https://mcp.notion.com/mcp",
        category: "issues",
        summary: "Search pages, read docs and update databases.",
        icon_key: "notion",
        request_offline_access: true,
        optional_auth: false,
        oauth_broker: None,
        default_scopes: &[],
    },
    Preset {
        slug: "sentry",
        id: "mcp.sentry",
        name: "Sentry",
        url: "https://mcp.sentry.dev/mcp",
        category: "obs",
        summary: "Inspect issues, stack traces, releases and Seer root causes.",
        icon_key: "sentry",
        request_offline_access: true,
        optional_auth: false,
        oauth_broker: None,
        default_scopes: &[],
    },
    Preset {
        slug: "atlassian",
        id: "mcp.atlassian",
        name: "Atlassian",
        url: "https://mcp.atlassian.com/v1/mcp",
        category: "issues",
        summary: "Confluence pages, Jira Cloud issues and Rovo search.",
        icon_key: "atlassian",
        request_offline_access: true,
        optional_auth: false,
        oauth_broker: None,
        default_scopes: &[],
    },
    Preset {
        slug: "linear",
        id: "mcp.linear",
        name: "Linear",
        url: "https://mcp.linear.app/mcp",
        category: "issues",
        summary: "Issues, cycles, teams and project updates.",
        icon_key: "linear",
        request_offline_access: true,
        optional_auth: false,
        oauth_broker: None,
        default_scopes: &[],
    },
    Preset {
        slug: "vercel",
        id: "mcp.vercel",
        name: "Vercel",
        url: "https://mcp.vercel.com",
        category: "cloud",
        summary: "Deployments, build logs, domains and project environment.",
        icon_key: "vercel",
        request_offline_access: true,
        optional_auth: false,
        oauth_broker: None,
        default_scopes: &[],
    },
    Preset {
        slug: "cloudflare",
        id: "mcp.cloudflare",
        name: "Cloudflare",
        url: "https://mcp.cloudflare.com/mcp",
        category: "cloud",
        summary: "DNS records, zones, Workers, Pages and Cloudflare API.",
        icon_key: "cloudflare",
        request_offline_access: true,
        optional_auth: false,
        oauth_broker: None,
        default_scopes: &[],
    },
    Preset {
        slug: "stripe",
        id: "mcp.stripe",
        name: "Stripe",
        url: "https://mcp.stripe.com",
        category: "cloud",
        summary: "Customers, invoices, subscriptions and payment logs.",
        icon_key: "stripe",
        request_offline_access: true,
        optional_auth: false,
        oauth_broker: None,
        default_scopes: &[],
    },
    Preset {
        slug: "supabase",
        id: "mcp.supabase",
        name: "Supabase",
        url: "https://mcp.supabase.com/mcp",
        category: "data",
        summary: "Projects, SQL tables, migrations and Edge Functions.",
        icon_key: "supabase",
        request_offline_access: true,
        optional_auth: false,
        oauth_broker: None,
        default_scopes: &[],
    },
    Preset {
        slug: "posthog",
        id: "mcp.posthog",
        name: "PostHog",
        url: "https://mcp.posthog.com/mcp",
        category: "obs",
        summary: "Product analytics, feature flags, errors and insights.",
        icon_key: "posthog",
        request_offline_access: true,
        optional_auth: false,
        oauth_broker: None,
        default_scopes: &[],
    },
    Preset {
        slug: "datadog",
        id: "mcp.datadog",
        name: "Datadog",
        url: "https://mcp.datadoghq.com/api/unstable/mcp-server/mcp",
        category: "obs",
        summary: "Monitors, metrics, logs, traces and incidents.",
        icon_key: "datadog",
        request_offline_access: true,
        optional_auth: false,
        oauth_broker: None,
        default_scopes: &[],
    },
    Preset {
        slug: "intercom",
        id: "mcp.intercom",
        name: "Intercom",
        url: "https://mcp.intercom.com/mcp",
        category: "issues",
        summary: "Conversations, contacts and help center articles.",
        icon_key: "intercom",
        request_offline_access: true,
        optional_auth: false,
        oauth_broker: None,
        default_scopes: &[],
    },
    Preset {
        slug: "neon",
        id: "mcp.neon",
        name: "Neon",
        url: "https://mcp.neon.tech/mcp",
        category: "data",
        summary: "Serverless Postgres branches, schemas and queries.",
        icon_key: "neon",
        request_offline_access: true,
        optional_auth: false,
        oauth_broker: None,
        default_scopes: &[],
    },
    Preset {
        slug: "netlify",
        id: "mcp.netlify",
        name: "Netlify",
        url: "https://netlify-mcp.netlify.app/mcp",
        category: "cloud",
        summary: "Sites, deploys, environment variables and build logs.",
        icon_key: "netlify",
        request_offline_access: true,
        optional_auth: false,
        oauth_broker: None,
        default_scopes: &[],
    },
    Preset {
        slug: "railway",
        id: "mcp.railway",
        name: "Railway",
        url: "https://mcp.railway.com",
        category: "cloud",
        summary: "Services, deployments, variables and runtime logs.",
        icon_key: "railway",
        request_offline_access: true,
        optional_auth: false,
        oauth_broker: None,
        default_scopes: &[],
    },
    Preset {
        slug: "prisma",
        id: "mcp.prisma",
        name: "Prisma",
        url: "https://mcp.prisma.io/mcp",
        category: "data",
        summary: "Prisma Postgres databases, schemas and backups.",
        icon_key: "prisma",
        request_offline_access: true,
        optional_auth: false,
        oauth_broker: None,
        default_scopes: &[],
    },
    Preset {
        slug: "workos",
        id: "mcp.workos",
        name: "WorkOS",
        url: "https://mcp.workos.com/mcp",
        category: "cloud",
        summary: "SSO connections, organizations and AuthKit users.",
        icon_key: "workos",
        request_offline_access: true,
        optional_auth: false,
        oauth_broker: None,
        default_scopes: &[],
    },
    Preset {
        slug: "todoist",
        id: "mcp.todoist",
        name: "Todoist",
        url: "https://ai.todoist.net/mcp",
        category: "issues",
        summary: "Tasks, projects, sections and due dates.",
        icon_key: "todoist",
        request_offline_access: true,
        optional_auth: false,
        oauth_broker: None,
        default_scopes: &[],
    },
    Preset {
        slug: "huggingface",
        id: "mcp.huggingface",
        name: "Hugging Face",
        url: "https://huggingface.co/mcp",
        category: "code",
        summary: "Models, datasets, papers and Spaces.",
        icon_key: "huggingface",
        request_offline_access: true,
        optional_auth: true,
        oauth_broker: None,
        default_scopes: &[],
    },
    Preset {
        slug: "context7",
        id: "mcp.context7",
        name: "Context7",
        url: "https://mcp.context7.com/mcp",
        category: "code",
        summary: "Up-to-date library documentation and code examples.",
        icon_key: "context7",
        request_offline_access: false,
        optional_auth: true,
        oauth_broker: None,
        default_scopes: &[],
    },
    Preset {
        slug: "figma",
        id: "mcp.figma",
        name: "Figma",
        url: "https://mcp.figma.com/mcp",
        category: "code",
        summary: "Frames, design tokens, variables and component specs.",
        icon_key: "figma",
        request_offline_access: true,
        optional_auth: false,
        oauth_broker: Some("figma"),
        default_scopes: &["mcp:connect"],
    },
    Preset {
        slug: "asana",
        id: "mcp.asana",
        name: "Asana",
        url: "https://mcp.asana.com/v2/mcp",
        category: "issues",
        summary: "Tasks, projects, goals and status updates.",
        icon_key: "asana",
        request_offline_access: true,
        optional_auth: false,
        oauth_broker: Some("asana"),
        default_scopes: &["default"],
    },
    Preset {
        slug: "hubspot",
        id: "mcp.hubspot",
        name: "HubSpot",
        url: "https://mcp.hubspot.com",
        category: "issues",
        summary: "CRM contacts, companies, deals and tickets.",
        icon_key: "hubspot",
        request_offline_access: true,
        optional_auth: false,
        oauth_broker: Some("hubspot"),
        default_scopes: &[],
    },
    Preset {
        slug: "slack",
        id: "mcp.slack",
        name: "Slack MCP",
        url: "https://mcp.slack.com/mcp",
        category: "issues",
        summary: "Official Slack remote MCP for messages, channels, threads and canvases.",
        icon_key: "slack",
        request_offline_access: true,
        optional_auth: false,
        oauth_broker: Some("slack"),
        default_scopes: &[],
    },
    Preset {
        slug: "gmail",
        id: "mcp.gmail",
        name: "Gmail",
        url: "https://gmailmcp.googleapis.com/mcp/v1",
        category: "issues",
        summary: "Google Workspace Gmail remote MCP for reading, searching and drafting email.",
        icon_key: "gmail",
        request_offline_access: true,
        optional_auth: false,
        oauth_broker: Some("google"),
        default_scopes: &[
            "https://www.googleapis.com/auth/gmail.readonly",
            "https://www.googleapis.com/auth/gmail.compose",
            "https://www.googleapis.com/auth/gmail.modify",
            "https://www.googleapis.com/auth/userinfo.email",
        ],
    },
    Preset {
        slug: "google_drive",
        id: "mcp.google_drive",
        name: "Google Drive",
        url: "https://drivemcp.googleapis.com/mcp/v1",
        category: "data",
        summary: "Google Workspace Drive remote MCP for searching, reading and managing files.",
        icon_key: "google_drive",
        request_offline_access: true,
        optional_auth: false,
        oauth_broker: Some("google"),
        default_scopes: &[
            "https://www.googleapis.com/auth/drive.file",
            "https://www.googleapis.com/auth/drive.readonly",
            "https://www.googleapis.com/auth/userinfo.email",
        ],
    },
    Preset {
        slug: "google_calendar",
        id: "mcp.google_calendar",
        name: "Google Calendar",
        url: "https://calendarmcp.googleapis.com/mcp/v1",
        category: "issues",
        summary: "Google Workspace Calendar remote MCP for events, schedules and availability.",
        icon_key: "google_calendar",
        request_offline_access: true,
        optional_auth: false,
        oauth_broker: Some("google"),
        default_scopes: &[
            "https://www.googleapis.com/auth/calendar.events",
            "https://www.googleapis.com/auth/calendar.readonly",
            "https://www.googleapis.com/auth/userinfo.email",
        ],
    },
    Preset {
        slug: "google_docs",
        id: "mcp.google_docs",
        name: "Google Docs",
        url: "https://docsmcp.googleapis.com/mcp/v1",
        category: "data",
        summary: "Google Workspace Docs remote MCP for reading, creating and editing documents.",
        icon_key: "google_docs",
        request_offline_access: true,
        optional_auth: false,
        oauth_broker: Some("google"),
        default_scopes: &[
            "https://www.googleapis.com/auth/documents",
            "https://www.googleapis.com/auth/drive.file",
            "https://www.googleapis.com/auth/drive.readonly",
            "https://www.googleapis.com/auth/userinfo.email",
        ],
    },
    Preset {
        slug: "google_sheets",
        id: "mcp.google_sheets",
        name: "Google Sheets",
        url: "https://sheetsmcp.googleapis.com/mcp/v1",
        category: "data",
        summary: "Google Workspace Sheets remote MCP for reading and updating spreadsheets.",
        icon_key: "google_sheets",
        request_offline_access: true,
        optional_auth: false,
        oauth_broker: Some("google"),
        default_scopes: &[
            "https://www.googleapis.com/auth/spreadsheets",
            "https://www.googleapis.com/auth/drive.file",
            "https://www.googleapis.com/auth/drive.readonly",
            "https://www.googleapis.com/auth/userinfo.email",
        ],
    },
    Preset {
        slug: "outlook",
        id: "mcp.outlook",
        name: "Outlook Mail",
        url: "https://graph.microsoft.com/v1.0/me/messages",
        category: "issues",
        summary: "Microsoft 365 Outlook Mail for reading, searching, drafting and sending email.",
        icon_key: "outlook",
        request_offline_access: true,
        optional_auth: false,
        oauth_broker: Some("microsoft"),
        default_scopes: &["offline_access", "User.Read", "Mail.ReadWrite", "Mail.Send"],
    },
    Preset {
        slug: "microsoft_calendar",
        id: "mcp.microsoft_calendar",
        name: "Microsoft Calendar",
        url: "https://graph.microsoft.com/v1.0/me/calendar",
        category: "issues",
        summary: "Microsoft 365 Calendar for listing events, availability and scheduling meetings.",
        icon_key: "microsoft_calendar",
        request_offline_access: true,
        optional_auth: false,
        oauth_broker: Some("microsoft"),
        default_scopes: &["offline_access", "User.Read", "Calendars.ReadWrite"],
    },
    Preset {
        slug: "onedrive",
        id: "mcp.onedrive",
        name: "OneDrive & SharePoint",
        url: "https://graph.microsoft.com/v1.0/me/drive",
        category: "data",
        summary: "Microsoft 365 OneDrive and SharePoint for browsing, searching and reading files.",
        icon_key: "onedrive",
        request_offline_access: true,
        optional_auth: false,
        oauth_broker: Some("microsoft"),
        default_scopes: &[
            "offline_access",
            "User.Read",
            "Files.ReadWrite",
            "Sites.Read.All",
        ],
    },
    Preset {
        slug: "paypal",
        id: "mcp.paypal",
        name: "PayPal",
        url: "https://mcp.paypal.com/mcp",
        category: "cloud",
        summary: "Orders, invoices, disputes and transaction history.",
        icon_key: "paypal",
        request_offline_access: true,
        optional_auth: false,
        oauth_broker: None,
        default_scopes: &[],
    },
    Preset {
        slug: "webflow",
        id: "mcp.webflow",
        name: "Webflow",
        url: "https://mcp.webflow.com/mcp",
        category: "cloud",
        summary: "Sites, CMS collections, items and publishing.",
        icon_key: "webflow",
        request_offline_access: true,
        optional_auth: false,
        oauth_broker: None,
        default_scopes: &[],
    },
    Preset {
        slug: "canva",
        id: "mcp.canva",
        name: "Canva",
        url: "https://mcp.canva.com/mcp",
        category: "code",
        summary: "Designs, brand templates and exported assets.",
        icon_key: "canva",
        request_offline_access: true,
        optional_auth: false,
        oauth_broker: None,
        default_scopes: &[],
    },
];

pub fn by_id(id: &str) -> Option<&'static Preset> {
    PRESETS.iter().find(|preset| preset.id == id)
}

pub fn by_slug(slug: &str) -> Option<&'static Preset> {
    PRESETS
        .iter()
        .find(|preset| preset.slug.eq_ignore_ascii_case(slug))
}

pub fn lookup(named: &str) -> Option<&'static Preset> {
    let trimmed = named.trim();
    let (base, _) = split_instance_id(trimmed);
    let bare = base
        .strip_prefix("sikemux.")
        .or_else(|| base.strip_prefix("SIKEMUX."))
        .unwrap_or(base);
    if bare.eq_ignore_ascii_case("jira") || bare.eq_ignore_ascii_case("confluence") {
        return by_slug("atlassian");
    }
    if bare.eq_ignore_ascii_case("microsoft_outlook") || bare.eq_ignore_ascii_case("outlook_mail") {
        return by_slug("outlook");
    }
    if bare.eq_ignore_ascii_case("ms_calendar") || bare.eq_ignore_ascii_case("outlook_calendar") {
        return by_slug("microsoft_calendar");
    }
    if bare.eq_ignore_ascii_case("sharepoint") || bare.eq_ignore_ascii_case("onedrive_sharepoint") {
        return by_slug("onedrive");
    }
    PRESETS.iter().find(|preset| {
        preset.id.eq_ignore_ascii_case(base)
            || preset.slug.eq_ignore_ascii_case(bare)
            || preset.name.eq_ignore_ascii_case(bare)
    })
}

/// Splits a Remote MCP server id into its base preset id and optional opaque account slug
/// (e.g. `"mcp.gmail:work"` -> `("mcp.gmail", Some("work"))`).
pub fn split_instance_id(id: &str) -> (&str, Option<&str>) {
    match id.split_once(':') {
        Some((base, suffix)) => (base, Some(suffix)),
        None => (id, None),
    }
}

/// Builds a multi-account preset instance id (e.g. `"mcp.gmail:work"`).
pub fn instance_id(preset_id: &str, account_slug: &str) -> String {
    format!("{preset_id}:{account_slug}")
}

/// Resolves either a base preset id (`"mcp.gmail"`) or a valid multi-account preset instance id
/// (`"mcp.gmail:work"`) to its curated preset and optional account slug.
pub fn parse_instance_id(id: &str) -> Option<(&'static Preset, Option<&str>)> {
    let (base, suffix) = split_instance_id(id);
    let preset = by_id(base)?;
    match suffix {
        None => Some((preset, None)),
        Some(slug) if is_valid_account_slug(slug) => Some((preset, Some(slug))),
        Some(_) => None,
    }
}

/// Resolves a base preset id or multi-account instance id to its curated preset.
pub fn for_instance_id(id: &str) -> Option<&'static Preset> {
    parse_instance_id(id).map(|(preset, _)| preset)
}

pub fn is_google_preset(preset: &Preset) -> bool {
    preset.oauth_broker == Some("google")
}

pub fn is_microsoft_preset(preset: &Preset) -> bool {
    preset.oauth_broker == Some("microsoft")
}

pub fn is_microsoft_graph_url(raw: &str) -> bool {
    Url::parse(raw)
        .ok()
        .is_some_and(|u| u.scheme() == "https" && u.host_str() == Some("graph.microsoft.com"))
}

/// Returns `true` when `raw` looks like or embeds an email address (PII forbidden in UI labels).
pub fn contains_email_pii(raw: &str) -> bool {
    raw.split(|c: char| {
        c.is_whitespace() || matches!(c, ',' | ';' | '(' | ')' | '<' | '>' | '"' | '\'')
    })
    .any(|token| {
        let Some((local, domain)) = token.split_once('@') else {
            return false;
        };
        if local.is_empty() || domain.is_empty() || domain.contains('@') {
            return false;
        }
        let mut parts = domain.split('.');
        let first = parts.next().unwrap_or_default();
        let rest_valid = parts.clone().any(|part| !part.is_empty());
        !first.is_empty() && rest_valid && !domain.starts_with('.') && !domain.ends_with('.')
    })
}

pub fn is_valid_account_slug(slug: &str) -> bool {
    !slug.is_empty()
        && slug.len() <= 40
        && !slug.starts_with('_')
        && !slug.ends_with('_')
        && slug
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// Normalizes a user/org-chosen opaque account slug (e.g. `"personal"`, `"work"`, `"acme_ops"`),
/// rejecting email addresses so raw PII never enters connector IDs or tool family names.
pub fn sanitize_account_slug(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("enter an opaque account slug such as \"personal\" or \"work\"".into());
    }
    if contains_email_pii(trimmed) {
        return Err(
            "account slug cannot be an email address; use an opaque label like \"personal\" or \"work\""
                .into(),
        );
    }
    let mut out = String::new();
    let mut prev_sep = false;
    for ch in trimmed.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_sep = false;
        } else if !prev_sep && !out.is_empty() {
            out.push('_');
            prev_sep = true;
        }
    }
    let cleaned = out.trim_end_matches('_').to_owned();
    if !is_valid_account_slug(&cleaned) {
        return Err(
            "account slug must contain 1 to 40 ASCII letters, digits or underscores".into(),
        );
    }
    Ok(cleaned)
}

/// Validates an opaque UI account label (e.g. `"Personal"`, `"Work"`, `"Ops"`), rejecting raw
/// email addresses so PII is never displayed in connector lists.
pub fn sanitize_account_label(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("account label cannot be empty".into());
    }
    if trimmed.chars().any(char::is_control) {
        return Err("account label cannot contain control characters".into());
    }
    if trimmed.chars().count() > 48 {
        return Err("account label must be 48 characters or fewer".into());
    }
    if contains_email_pii(trimmed) {
        return Err(
            "account label cannot contain an email address; use an opaque label like \"Personal\" or \"Work\""
                .into(),
        );
    }
    Ok(trimmed.to_owned())
}

/// Infers a stateless OAuth broker provider for custom remote MCP servers hosted on
/// known non-DCR platforms (such as tenant-scoped Microsoft Agent 365 or extra Google Workspace MCPs).
pub fn inferred_broker_for_url(url: &Url) -> Option<&'static str> {
    let host = url.host_str()?.to_ascii_lowercase();
    if host == "graph.microsoft.com" || host.ends_with(".svc.cloud.microsoft") {
        return Some("microsoft");
    }
    if host == "mcp.googleapis.com" || host.ends_with("mcp.googleapis.com") {
        return Some("google");
    }
    match host.as_str() {
        "mcp.slack.com" => Some("slack"),
        "mcp.figma.com" => Some("figma"),
        "mcp.asana.com" => Some("asana"),
        "mcp.hubspot.com" => Some("hubspot"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn google_workspace_presets_and_least_privilege_scopes() {
        let expected = [
            (
                "mcp.gmail",
                "gmail",
                "https://gmailmcp.googleapis.com/mcp/v1",
                &[
                    "https://www.googleapis.com/auth/gmail.readonly",
                    "https://www.googleapis.com/auth/gmail.compose",
                    "https://www.googleapis.com/auth/gmail.modify",
                    "https://www.googleapis.com/auth/userinfo.email",
                ][..],
            ),
            (
                "mcp.google_drive",
                "google_drive",
                "https://drivemcp.googleapis.com/mcp/v1",
                &[
                    "https://www.googleapis.com/auth/drive.file",
                    "https://www.googleapis.com/auth/drive.readonly",
                    "https://www.googleapis.com/auth/userinfo.email",
                ][..],
            ),
            (
                "mcp.google_calendar",
                "google_calendar",
                "https://calendarmcp.googleapis.com/mcp/v1",
                &[
                    "https://www.googleapis.com/auth/calendar.events",
                    "https://www.googleapis.com/auth/calendar.readonly",
                    "https://www.googleapis.com/auth/userinfo.email",
                ][..],
            ),
            (
                "mcp.google_docs",
                "google_docs",
                "https://docsmcp.googleapis.com/mcp/v1",
                &[
                    "https://www.googleapis.com/auth/documents",
                    "https://www.googleapis.com/auth/drive.file",
                    "https://www.googleapis.com/auth/drive.readonly",
                    "https://www.googleapis.com/auth/userinfo.email",
                ][..],
            ),
            (
                "mcp.google_sheets",
                "google_sheets",
                "https://sheetsmcp.googleapis.com/mcp/v1",
                &[
                    "https://www.googleapis.com/auth/spreadsheets",
                    "https://www.googleapis.com/auth/drive.file",
                    "https://www.googleapis.com/auth/drive.readonly",
                    "https://www.googleapis.com/auth/userinfo.email",
                ][..],
            ),
        ];

        for (id, slug, url, scopes) in expected {
            let preset = by_id(id).expect("Google preset missing");
            assert_eq!(preset.slug, slug);
            assert_eq!(preset.url, url);
            assert_eq!(preset.oauth_broker, Some("google"));
            assert!(is_google_preset(preset));
            assert_eq!(preset.default_scopes, scopes);
            assert_eq!(
                inferred_broker_for_url(&Url::parse(url).unwrap()),
                Some("google")
            );
        }

        // Broad unrestricted write/delete scopes must not appear in defaults.
        let gmail = by_id("mcp.gmail").unwrap();
        assert!(gmail
            .default_scopes
            .contains(&"https://www.googleapis.com/auth/gmail.modify"));
        assert!(!gmail.default_scopes.contains(&"https://mail.google.com/"));
        let drive = by_id("mcp.google_drive").unwrap();
        assert!(drive
            .default_scopes
            .contains(&"https://www.googleapis.com/auth/drive.readonly"));
        assert!(!drive
            .default_scopes
            .contains(&"https://www.googleapis.com/auth/drive"));
        let sheets = by_id("mcp.google_sheets").unwrap();
        assert!(sheets
            .default_scopes
            .contains(&"https://www.googleapis.com/auth/drive.readonly"));
        let cal = by_id("mcp.google_calendar").unwrap();
        assert!(!cal
            .default_scopes
            .contains(&"https://www.googleapis.com/auth/calendar"));
    }

    #[test]
    fn instance_id_parsing_and_email_pii_rejection() {
        let (preset, slug) = parse_instance_id("mcp.gmail:work").unwrap();
        assert_eq!(preset.id, "mcp.gmail");
        assert_eq!(slug, Some("work"));
        assert_eq!(
            for_instance_id("mcp.google_docs:acme_ops").unwrap().slug,
            "google_docs"
        );
        assert!(parse_instance_id("mcp.gmail:Bad!Slug").is_none());
        assert!(parse_instance_id("mcp.unknown:work").is_none());

        assert_eq!(sanitize_account_slug("Personal").unwrap(), "personal");
        assert_eq!(sanitize_account_slug("Acme Ops 2").unwrap(), "acme_ops_2");
        assert!(sanitize_account_slug("alice@example.com").is_err());

        assert_eq!(sanitize_account_label("Work").unwrap(), "Work");
        assert_eq!(sanitize_account_label("Client Ops").unwrap(), "Client Ops");
        assert!(sanitize_account_label("alice@company.io").is_err());
        assert!(sanitize_account_label("Work (alice@company.io)").is_err());
    }

    #[test]
    fn microsoft_365_presets_and_graph_broker_inference() {
        let outlook = by_id("mcp.outlook").expect("Outlook preset missing");
        assert_eq!(outlook.oauth_broker, Some("microsoft"));
        assert!(is_microsoft_preset(outlook));
        assert!(is_microsoft_graph_url(outlook.url));
        assert!(outlook.default_scopes.contains(&"Mail.ReadWrite"));
        assert!(outlook.default_scopes.contains(&"Mail.Send"));

        let cal = by_id("mcp.microsoft_calendar").expect("Microsoft Calendar preset missing");
        assert_eq!(cal.oauth_broker, Some("microsoft"));
        assert!(is_microsoft_graph_url(cal.url));
        assert!(cal.default_scopes.contains(&"Calendars.ReadWrite"));

        let drive = by_id("mcp.onedrive").expect("OneDrive preset missing");
        assert_eq!(drive.oauth_broker, Some("microsoft"));
        assert!(is_microsoft_graph_url(drive.url));
        assert!(drive.default_scopes.contains(&"Files.ReadWrite"));
        assert!(drive.default_scopes.contains(&"Sites.Read.All"));

        assert_eq!(
            inferred_broker_for_url(&Url::parse("https://graph.microsoft.com/v1.0/me").unwrap()),
            Some("microsoft")
        );
        assert_eq!(lookup("sharepoint").map(|p| p.id), Some("mcp.onedrive"));
        assert_eq!(lookup("outlook_mail").map(|p| p.id), Some("mcp.outlook"));
        assert_eq!(
            lookup("ms_calendar").map(|p| p.id),
            Some("mcp.microsoft_calendar")
        );
    }
}
