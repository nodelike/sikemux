//! The one table of whether an action that leaves this machine runs. What it touches is read
//! from the facts of what runs. A production place decides by its level. When anything in the
//! action says production, that wins over a place or a name that says otherwise. A place
//! that isn't production, or a target whose name says it isn't, lets it run, and what no fact
//! places runs and is listed as seen.

use crate::server::places::place::PlaceExt;
use sikemux_view::inbox::ShipKind;
use sikemux_view::places::{Level, Recognise};

use super::place::{
    id_of, new_place, says_not_production, says_production, Place, GITHUB_RELEASES,
};
use crate::ship::{Ship, Target, SSH};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Goes {
    Freely,
    /// It runs and the person is told at once.
    Tells,
    /// It waits for the person's yes on a call.
    Asks,
    /// Nothing places it: it runs and is listed as seen.
    Unplaced,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Judged {
    pub goes: Goes,
    /// The place that decided.
    pub place: Option<Place>,
    /// That place, when the core found it in this action and is to keep it.
    pub keep: bool,
    /// Every other place of the list that asks about it too.
    pub also: Vec<Place>,
    pub why: Option<String>,
}

/// Where `ship` lands among `places`, as the person `confirmed` the list or not. `agent` is
/// whose action it is, by name, for a place the core finds in it.
pub fn judged(places: &[Place], confirmed: bool, ship: &Ship, agent: &str) -> Judged {
    judged_reading(places, confirmed, ship, agent, &ship.what, None, false)
}

/// [`judged`] with `addresses`, what `ship` writes to with each address in full. A browser's
/// write is shown and allowed without its address's query, which can still say what it changes.
/// `plain` is the repository `ship` changes when it is a push or merge through git with nothing
/// else to it, and `rewrites` says it is a push that may do more than send commits.
pub fn judged_reading(
    places: &[Place],
    confirmed: bool,
    ship: &Ship,
    agent: &str,
    addresses: &str,
    plain: Option<&str>,
    rewrites: bool,
) -> Judged {
    let recognising: Vec<&Place> = places
        .iter()
        .filter(|place| place.recognises(ship))
        .collect();
    if recognising.is_empty()
        && matches!(
            ship.target.as_ref().map(Target::bare),
            Some(Target::Site { origin }) if is_telemetry_site(origin)
        )
    {
        return Judged {
            goes: Goes::Freely,
            place: None,
            keep: false,
            also: Vec::new(),
            why: None,
        };
    }
    let found_in = Some(format!("@{agent}'s {}", program_of(ship)));
    let freed_by_person = |found: &Place| {
        (recognising.iter()).any(|place| {
            !place.shown.production
                && place.shown.said_by.is_some()
                && found
                    .recognise
                    .iter()
                    .any(|fact| place.recognise.contains(fact))
        })
    };
    let read_at = ship.target.as_ref().and_then(Target::read_at);
    let fact = production_fact(ship, addresses, found_in.clone())
        .map(|found| match read_at {
            Some(at) if !found.recognise.is_empty() => read_from(found, at),
            _ => found,
        })
        .filter(|found| !freed_by_person(found));
    let named = fact.or_else(|| {
        says_production_anywhere(ship, addresses).then(|| {
            let (_, what) = seen_key(ship);
            let fact = Recognise::Command {
                words: ship.what.clone(),
            };
            new_place(&what, true, vec![fact], found_in)
        })
    });
    let resolved = (ship.target.as_ref()).is_some_and(|target| target.resolved_from().is_some());
    let fact_place = named.map(|found| match found.recognise.is_empty() {
        true => (found, false),
        false => (merged(places, found), !resolved),
    });
    let production: Vec<&Place> = (recognising.iter().copied())
        .filter(|place| place.shown.production)
        .collect();
    let covered = |found: &Place| {
        (production.iter()).any(|place| {
            found
                .recognise
                .iter()
                .any(|fact| place.recognise.contains(fact))
        })
    };
    let fact_place = fact_place.filter(|(found, _)| !covered(found));
    let strictest = (fact_place.as_ref().map(|(place, _)| place))
        .into_iter()
        .chain(production.iter().copied())
        .max_by_key(|place| strictness(level_for(place, confirmed, ship, plain, rewrites)));
    if let Some(place) = strictest {
        let from_fact =
            (fact_place.as_ref()).is_some_and(|(found, _)| found.shown.id == place.shown.id);
        let keep = from_fact && fact_place.as_ref().is_some_and(|(_, keep)| *keep);
        let level = level_for(place, confirmed, ship, plain, rewrites);
        let asks = |other: &&Place| {
            other.shown.id != place.shown.id
                && level_for(other, confirmed, ship, plain, rewrites) == Level::Mine
        };
        let also = (fact_place.as_ref().map(|(place, _)| place))
            .into_iter()
            .chain(production.iter().copied())
            .filter(|other| level == Level::Mine && asks(other))
            .cloned()
            .collect();
        return Judged {
            also,
            ..by_level(place, level, keep)
        };
    }
    if let Some(place) = recognising.first() {
        return Judged {
            goes: Goes::Freely,
            place: Some((*place).clone()),
            keep: false,
            also: Vec::new(),
            why: Some(format!("{} isn't production.", place.name())),
        };
    }
    let goes = match not_production_fact(ship) {
        true => Goes::Freely,
        false => Goes::Unplaced,
    };
    Judged {
        goes,
        place: None,
        keep: false,
        also: Vec::new(),
        why: None,
    }
}

/// `found` as read from the tool's own config at `at`, so the same name read elsewhere is
/// another place.
fn read_from(mut found: Place, at: &str) -> Place {
    found.recognise = (found.recognise.into_iter())
        .map(|fact| Recognise::Read {
            at: at.to_owned(),
            fact: Box::new(fact),
        })
        .collect();
    let name = format!("{}, read from {at}", found.shown.name);
    found.shown.id = super::place::id_of(&name);
    found.shown.name = name;
    found
}

/// The place the project keeps with `found`'s id, made production with `found`'s facts
/// added, or `found` itself.
fn merged(places: &[Place], found: Place) -> Place {
    let Some(kept) = places.iter().find(|place| place.shown.id == found.shown.id) else {
        return found;
    };
    let mut place = kept.clone();
    if !kept.shown.production {
        place.shown.production = true;
        place.shown.level = Level::Mine;
    }
    for fact in found.recognise {
        if !place.recognise.contains(&fact) {
            place.recognise.push(fact);
        }
    }
    place
}

fn strictness(level: Level) -> u8 {
    match level {
        Level::Yours => 0,
        Level::TellMe => 1,
        Level::Mine => 2,
    }
}

fn level_for(
    place: &Place,
    confirmed: bool,
    ship: &Ship,
    plain: Option<&str>,
    rewrites: bool,
) -> Level {
    let through = plain.filter(|_| routine(place, ship));
    place.level_for(confirmed, through, ordinary(place, ship, rewrites))
}

/// Whether `ship` is a change that `place` lets run once the person always allowed it on a
/// call: a deploy, and no push that `rewrites`, doing more than send commits. A place that
/// takes tags or GitHub releases has none, since every change there is a release, however it
/// is started.
pub fn ordinary(place: &Place, ship: &Ship, rewrites: bool) -> bool {
    !rewrites && !place.recognise.iter().any(releases) && crate::ship::ordinary_deploy(ship)
}

pub fn scoped_target(ship: &Ship, rewrites: bool) -> Option<(String, String)> {
    if rewrites || !crate::ship::ordinary_deploy(ship) {
        return None;
    }
    match ship.target.as_ref().map(Target::bare)? {
        Target::Workflow {
            file,
            rerun: None,
            unread: false,
            ..
        } if !file.is_empty() => Some((format!("workflow:{file}"), file.clone())),
        Target::RundeckJob { path, .. } if !path.is_empty() => {
            Some((format!("rundeck:{path}"), path.clone()))
        }
        Target::Stage { tool, name } if !name.is_empty() => {
            Some((format!("stage:{tool}:{name}"), format!("{name} on {tool}")))
        }
        Target::AwsProfile { name } if !name.is_empty() => {
            Some((format!("aws:{name}"), format!("AWS {name}")))
        }
        Target::KubeContext { name } if !name.is_empty() => {
            Some((format!("kube:{name}"), name.clone()))
        }
        Target::TerraformWorkspace { name } if !name.is_empty() => {
            Some((format!("terraform:{name}"), name.clone()))
        }
        _ => None,
    }
}

pub(super) fn releases(fact: &Recognise) -> bool {
    match fact {
        Recognise::Tag { .. } => true,
        Recognise::Package { registry } => registry == GITHUB_RELEASES,
        Recognise::Read { fact, .. } => releases(fact),
        _ => false,
    }
}

/// Whether `ship`, a plain push or merge, is the change `place` sees again and again, which the
/// person may say to just be told of: work that deploys from the project's own branch, or a tag
/// of a kind that recurs there. A stable release never is.
pub fn routine(place: &Place, ship: &Ship) -> bool {
    place.recognises(ship)
        && match (ship.kind, &ship.target) {
            (ShipKind::Deploy, Some(Target::Vercel { production: true })) => true,
            (
                ShipKind::Deploy,
                Some(Target::Workflow {
                    rerun: None,
                    unread: false,
                    ..
                }),
            ) => true,
            (ShipKind::Publish, Some(Target::Tag { name })) => place.recurs && !name.is_empty(),
            _ => false,
        }
}

fn by_level(place: &Place, level: Level, keep: bool) -> Judged {
    let (goes, why) = match level {
        Level::Yours => (
            Goes::Freely,
            format!("{} is the agents' to change.", place.name()),
        ),
        Level::TellMe => (
            Goes::Tells,
            format!("{} runs, and the person is told at once.", place.name()),
        ),
        Level::Mine => (
            Goes::Asks,
            format!(
                "{} is production, so a change there waits for the person's yes.",
                place.name()
            ),
        ),
    };
    Judged {
        goes,
        place: Some(place.clone()),
        keep,
        also: Vec::new(),
        why: Some(why),
    }
}

/// A place a deploy tool's stack, stage or app names, which is production when its name says
/// so.
pub fn stage_place(tool: &str, name: &str, found_in: Option<String>) -> Place {
    let fact = Recognise::Stage {
        tool: tool.to_owned(),
        name: name.to_owned(),
    };
    new_place(
        &format!("{name} on {tool}"),
        says_production(name),
        vec![fact],
        found_in,
    )
}

/// The words of `ship` that say where it lands: the origin of a site it writes to, the host
/// it changes over SSH, and every word of any other command.
fn selecting_words(ship: &Ship) -> &str {
    match ship.target.as_ref().map(Target::bare) {
        Some(Target::Site { origin }) => origin,
        Some(Target::Stage { tool, name }) if tool == SSH => name,
        _ => &ship.what,
    }
}

fn says_production_anywhere(ship: &Ship, addresses: &str) -> bool {
    match ship.target.as_ref().map(Target::bare) {
        Some(Target::Site { origin }) if is_browser_site_write(&ship.what) => {
            says_production(origin)
                && browser_write_mutates_production(origin, &ship.what, addresses)
        }
        _ => says_production(selecting_words(ship)),
    }
}

/// Whether a workflow run reaches production: one that couldn't be read, one that names a
/// production environment, or whose file name or inputs say production.
pub fn workflow_asks(target: &Target) -> bool {
    let Target::Workflow {
        file,
        environments,
        inputs,
        unread,
        ..
    } = target
    else {
        return false;
    };
    *unread
        || environments.iter().any(|name| says_production(name))
        || std::iter::once(file)
            .chain(inputs)
            .any(|word| says_production(word))
}

/// The production place a fact of `ship` names by itself, whatever the project's list says:
/// a target its service marks as production, a write to a production database, a write as the
/// person to a GitHub repository, a workflow that reaches production, or a stack, stage, app,
/// profile, context or workspace whose name says production. The gate lets a write to the
/// project's own repositories through before it asks here.
fn production_fact(ship: &Ship, addresses: &str, found_in: Option<String>) -> Option<Place> {
    let place =
        |name: String, fact: Recognise| new_place(&name, true, vec![fact], found_in.clone());
    let target = ship.target.as_ref().map(Target::bare)?;
    match target {
        Target::Vercel { production: true } => Some(place(
            "Production on Vercel".to_owned(),
            Recognise::VercelTarget { production: true },
        )),
        Target::CloudflareZone { zone } => Some(place(
            format!("{zone} on Cloudflare"),
            Recognise::CloudflareZone { zone: zone.clone() },
        )),
        Target::RundeckJob {
            path,
            production: true,
        } => {
            let folder = path.split('/').next().unwrap_or(path);
            Some(place(
                format!("{folder} jobs on Rundeck"),
                Recognise::RundeckJob {
                    path: format!("{folder}/*"),
                },
            ))
        }
        Target::RundeckJob { path, .. } if says_production(path) => Some(place(
            format!("Rundeck job {path}"),
            Recognise::RundeckJob { path: path.clone() },
        )),
        Target::AwsProfile { name } if says_production(name) => Some(place(
            format!("AWS profile {name}"),
            Recognise::AwsProfile { name: name.clone() },
        )),
        Target::KubeContext { name } if says_production(name) => Some(place(
            format!("Kubernetes context {name}"),
            Recognise::KubeContext { name: name.clone() },
        )),
        Target::TerraformWorkspace { name } if says_production(name) => Some(place(
            format!("Terraform workspace {name}"),
            Recognise::TerraformWorkspace { name: name.clone() },
        )),
        Target::Stage { tool, name } if tool == "Netlify" => Some(new_place(
            &format!("{name} on Netlify"),
            true,
            vec![Recognise::Stage {
                tool: tool.clone(),
                name: name.clone(),
            }],
            found_in,
        )),
        Target::Stage { tool, name }
            if tool == "Railway" && !name.is_empty() && !says_not_production(name) =>
        {
            Some(stage_place(tool, name, found_in))
        }
        Target::Stage { tool, name } if says_production(name) => {
            Some(stage_place(tool, name, found_in))
        }
        Target::Package { registry } if registry == super::GITHUB_RELEASES => Some(place(
            "Releases on GitHub".to_owned(),
            Recognise::Package {
                registry: registry.clone(),
            },
        )),
        Target::GitHub { repo, lands, .. } if !repo.is_empty() || lands.is_some() => {
            let name = match repo.is_empty() {
                true => "GitHub".to_owned(),
                false => format!("{repo} on GitHub"),
            };
            Some(new_place(&name, true, Vec::new(), found_in))
        }
        Target::Database { name } => Some(place(
            format!("The {name} database"),
            Recognise::Database { name: name.clone() },
        )),
        Target::Site { origin } if manages_domains(origin, addresses) => {
            let host = origin
                .split_once("://")
                .map_or(origin.as_str(), |(_, host)| host);
            Some(place(
                format!("Domains at {host}"),
                Recognise::Site {
                    origin: origin.clone(),
                },
            ))
        }
        Target::Workflow {
            file,
            environments,
            unread,
            ..
        } if workflow_asks(target) => {
            let name = match environments.iter().find(|name| says_production(name)) {
                Some(environment) => format!("{environment} on GitHub"),
                None if file.is_empty() => "A workflow on GitHub".to_owned(),
                None => format!("The {file} workflow on GitHub"),
            };
            let facts = (!unread && !file.is_empty())
                .then(|| Recognise::Command {
                    words: format!("gh workflow run {file}"),
                })
                .into_iter()
                .collect();
            Some(new_place(&name, true, facts, found_in))
        }
        Target::Rerun { of, .. } => Some(place(
            format!("The workflow of {of} on GitHub"),
            Recognise::Command {
                words: format!("gh run rerun {of}"),
            },
        )),
        _ => None,
    }
}

const ROUTING_KEYS: &[&str] = &[
    "action",
    "act",
    "cmd",
    "command",
    "do",
    "op",
    "operation",
    "task",
    "page",
    "view",
    "tab",
    "section",
    "module",
    "mod",
    "route",
    "mode",
    "panel",
    "area",
    "sub",
    "func",
    "function",
    "method",
];

fn origin_host(origin: &str) -> String {
    let host = origin.split("://").nth(1).unwrap_or(origin);
    host.split([':', '/'])
        .next()
        .unwrap_or(host)
        .trim_end_matches('.')
        .to_ascii_lowercase()
}

fn host_matches(host: &str, domain: &str) -> bool {
    host == domain
        || host
            .strip_suffix(domain)
            .is_some_and(|prefix| prefix.ends_with('.'))
}

fn strip_port(past_host: &str) -> &str {
    match past_host.strip_prefix(':') {
        Some(rest) => rest.trim_start_matches(|c: char| c.is_ascii_digit()),
        None => past_host,
    }
}

fn past_host_of<'a>(word: &'a str, host: &str) -> Option<&'a str> {
    let trimmed = word.trim_matches(['\'', '"', ',']);
    let (scheme, after_scheme) = trimmed.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("https")
        && !scheme.eq_ignore_ascii_case("http")
        && !scheme.eq_ignore_ascii_case("wss")
        && !scheme.eq_ignore_ascii_case("ws")
    {
        return None;
    }
    if !after_scheme
        .get(..host.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(host))
    {
        return None;
    }
    let past_host = after_scheme.get(host.len()..)?;
    (past_host.is_empty() || past_host.starts_with(['/', ':', '?', '#'])).then_some(past_host)
}

fn identifier_tokens(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    for chunk in text.split(|c: char| !c.is_ascii_alphanumeric()) {
        if chunk.is_empty() {
            continue;
        }
        let mut current = String::new();
        let mut chars = chunk.chars().peekable();
        let mut prev: Option<char> = None;
        while let Some(curr) = chars.next() {
            let next_lower = chars.peek().is_some_and(char::is_ascii_lowercase);
            let split = prev.is_some_and(|p| {
                (p.is_ascii_lowercase() && curr.is_ascii_uppercase())
                    || (p.is_ascii_uppercase() && curr.is_ascii_uppercase() && next_lower)
            });
            if split && !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
            current.push(curr.to_ascii_lowercase());
            prev = Some(curr);
        }
        if !current.is_empty() {
            tokens.push(current);
        }
    }
    tokens
}

/// Pure event-collection, analytics, RUM and conversion-tracking endpoints that pages ping
/// in the background (never admin dashboards or registrar panels).
fn is_telemetry_site(origin: &str) -> bool {
    const DOMAINS: &[&str] = &[
        "analytics.google.com",
        "google-analytics.com",
        "googletagmanager.com",
        "doubleclick.net",
        "googleadservices.com",
        "googlesyndication.com",
        "connect.facebook.net",
        "bat.bing.com",
        "c.bing.com",
        "analytics.tiktok.com",
        "ct.pinterest.com",
        "px.ads.linkedin.com",
        "tr.snapchat.com",
        "api.segment.io",
        "api.segment.com",
        "api.mixpanel.com",
        "api-js.mixpanel.com",
        "api-eu.mixpanel.com",
        "api.amplitude.com",
        "api2.amplitude.com",
        "api.eu.amplitude.com",
        "i.posthog.com",
        "clarity.ms",
        "in.hotjar.com",
        "vc.hotjar.io",
        "rs.fullstory.com",
        "edge.fullstory.com",
        "c.heapanalytics.com",
        "nr-data.net",
        "omtrdc.net",
        "2o7.net",
        "demdex.net",
        "clevertap-prod.com",
        "wzrkt.com",
        "c.webengage.com",
        "c.webengage.io",
        "notify.bugsnag.com",
        "sessions.bugsnag.com",
        "events.launchdarkly.com",
        "clientstream.launchdarkly.com",
        "cloudflareinsights.com",
        "r.lr-ingest.io",
        "r.ingest-lr.com",
        "api2.branch.io",
        "websdk.appsflyer.com",
        "wa.appsflyer.com",
    ];
    let host = origin_host(origin);
    DOMAINS.iter().any(|domain| host_matches(&host, domain))
        || ((host.starts_with("mpc-prod-") || host.starts_with("mpc2-prod-"))
            && host.ends_with(".a.run.app"))
        || (host.ends_with(".sentry.io") && host.split('.').any(|label| label == "ingest"))
        || ((host.ends_with("datadoghq.com") || host.ends_with("datadoghq.eu"))
            && host.contains("browser-intake-"))
        || (host.starts_with("sdk-") && host.ends_with(".moengage.com"))
}

fn is_browser_site_write(what: &str) -> bool {
    let mut any = false;
    for entry in what.split(", ") {
        let Some((method, url)) = entry.split_once(' ') else {
            return false;
        };
        if method.is_empty() || !method.bytes().all(|b| b.is_ascii_uppercase()) {
            return false;
        }
        if !(url.starts_with("https://")
            || url.starts_with("http://")
            || url.starts_with("wss://")
            || url.starts_with("ws://"))
            || url.contains(char::is_whitespace)
        {
            return false;
        }
        any = true;
    }
    any
}

fn browser_write_mutates_production(origin: &str, what: &str, addresses: &str) -> bool {
    const ADMIN_HOST_WORDS: &[&str] = &[
        "admin",
        "console",
        "dashboard",
        "dash",
        "panel",
        "ops",
        "infra",
        "deploy",
        "manage",
        "management",
        "backoffice",
        "internal",
        "cms",
        "k8s",
        "kube",
        "grafana",
        "argocd",
        "jenkins",
        "rundeck",
        "vault",
        "billing",
        "checkout",
        "pay",
        "payment",
        "payments",
    ];
    const MUTATION_WORDS: &[&str] = &[
        "deploy",
        "deployment",
        "deployments",
        "redeploy",
        "release",
        "releases",
        "rollback",
        "promote",
        "publish",
        "unpublish",
        "restart",
        "reboot",
        "shutdown",
        "terminate",
        "scale",
        "migrate",
        "migration",
        "migrations",
        "provision",
        "deprovision",
        "delete",
        "destroy",
        "remove",
        "purge",
        "revoke",
        "drop",
        "truncate",
        "wipe",
        "flush",
        "invalidate",
        "kill",
        "ban",
        "suspend",
        "deactivate",
        "admin",
        "settings",
        "webhook",
        "webhooks",
        "secret",
        "secrets",
        "apikey",
        "apikeys",
        "credential",
        "credentials",
        "permission",
        "permissions",
        "role",
        "roles",
        "policy",
        "policies",
        "acl",
        "firewall",
        "certificate",
        "certificates",
        "pay",
        "checkout",
        "purchase",
        "charge",
        "charges",
        "billing",
        "refund",
        "refunds",
        "transfer",
        "withdraw",
        "payout",
        "payouts",
        "confirm",
        "commit",
    ];
    const TRANSACTION_WORDS: &[&str] = &[
        "payment", "payments", "book", "booking", "bookings", "order", "orders",
    ];
    const READ_ONLY_WORDS: &[&str] = &[
        "search",
        "availability",
        "available",
        "session",
        "token",
        "baggage",
        "promo",
        "promos",
        "promotion",
        "promotions",
        "fare",
        "fares",
        "quote",
        "quotes",
        "price",
        "pricing",
        "offer",
        "offers",
        "ancillary",
        "ssr",
        "seat",
        "seats",
        "seatmap",
        "schedule",
        "calendar",
        "status",
        "lookup",
        "query",
        "list",
        "fetch",
        "get",
        "validate",
        "check",
        "verify",
        "eligibility",
        "estimate",
        "calculate",
        "preview",
        "info",
        "details",
        "options",
        "methods",
        "summary",
        "catalog",
        "inventory",
        "history",
        "count",
        "filter",
        "suggest",
        "retrieve",
    ];

    let host = origin_host(origin);
    if host
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|part| ADMIN_HOST_WORDS.contains(&part))
    {
        return true;
    }
    if what.split(", ").any(|entry| entry.starts_with("DELETE ")) {
        return true;
    }
    let url_mutates = |word: &str| {
        let Some(past_host) = past_host_of(word, &host) else {
            return false;
        };
        let past_host = strip_port(past_host);
        let past_host = past_host.split('#').next().unwrap_or(past_host);
        let (path, query) = past_host.split_once('?').unwrap_or((past_host, ""));
        let mut tokens = identifier_tokens(path);
        for pair in query.split('&') {
            if let Some((key, value)) = pair.split_once('=') {
                if ROUTING_KEYS.contains(&key.to_ascii_lowercase().as_str()) {
                    tokens.extend(identifier_tokens(value));
                }
            }
        }
        if tokens
            .iter()
            .any(|token| MUTATION_WORDS.contains(&token.as_str()))
        {
            return true;
        }
        tokens
            .iter()
            .any(|token| TRANSACTION_WORDS.contains(&token.as_str()))
            && !tokens
                .iter()
                .any(|token| READ_ONLY_WORDS.contains(&token.as_str()))
    };
    addresses.split_whitespace().any(&url_mutates) || what.split_whitespace().any(&url_mutates)
}

/// Whether a write to the site at `origin` changes where a domain points: one to a registrar's
/// or a DNS host's panel, or one of whose `addresses` names nameserver, DNS or domain management
/// in its path or routing query parameter. What the request sends is not read.
fn manages_domains(origin: &str, addresses: &str) -> bool {
    const PANELS: &[&str] = &[
        "godaddy.com",
        "namecheap.com",
        "dash.cloudflare.com",
        "porkbun.com",
        "name.com",
        "namesilo.com",
        "gandi.net",
        "dynadot.com",
        "hover.com",
        "domains.squarespace.com",
        "ionos.com",
        "networksolutions.com",
        "enom.com",
        "hostinger.com",
        "route53.console.aws.amazon.com",
        "domains.google.com",
    ];
    const WORDS: &[&str] = &["nameserver", "dns", "domain", "registrar", "whois"];
    const DNS_KEYS: &[&str] = &[
        "nameserver",
        "dnssec",
        "dns_record",
        "dnsrecord",
        "registrar",
        "whois",
        "rrset",
    ];
    let host = origin_host(origin);
    let at_panel = PANELS.iter().any(|panel| host_matches(&host, panel));
    let addresses = addresses.to_ascii_lowercase();
    let named = addresses.split_whitespace().any(|word| {
        let Some(past_host) = past_host_of(word, &host) else {
            return false;
        };
        let past_host = strip_port(past_host);
        let past_host = past_host.split('#').next().unwrap_or(past_host);
        let (path, query) = past_host.split_once('?').unwrap_or((past_host, ""));
        let in_path = path
            .split(|letter: char| !letter.is_ascii_alphanumeric())
            .any(|part| WORDS.iter().any(|word| part.starts_with(word)));
        let in_query = query.split('&').any(|pair| {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            DNS_KEYS.iter().any(|word| key.starts_with(word))
                || (ROUTING_KEYS.contains(&key)
                    && value
                        .split(|letter: char| !letter.is_ascii_alphanumeric())
                        .any(|part| WORDS.iter().any(|word| part.starts_with(word))))
        });
        in_path || in_query
    });
    at_panel || named
}

/// Whether a fact of `ship` says it lands somewhere that isn't production. Only asked once
/// nothing in the action says production.
fn not_production_fact(ship: &Ship) -> bool {
    match ship.target.as_ref().map(Target::bare) {
        Some(Target::Vercel { production: false }) => true,
        Some(Target::RundeckJob { path, .. }) => {
            (path.split('/').next()).is_some_and(says_not_production)
        }
        Some(Target::AwsProfile { name })
        | Some(Target::KubeContext { name })
        | Some(Target::TerraformWorkspace { name })
        | Some(Target::Stage { name, .. }) => says_not_production(name),
        _ => false,
    }
}

fn program_of(ship: &Ship) -> String {
    match ship.target.as_ref().map(Target::bare) {
        Some(Target::Database { .. }) => "database write".to_owned(),
        Some(Target::CloudflareZone { .. }) => "Cloudflare write".to_owned(),
        Some(Target::GitHub { .. }) => "GitHub write".to_owned(),
        _ => match ship.kind {
            ShipKind::Publish => "publish".to_owned(),
            _ => "deploy".to_owned(),
        },
    }
}

/// What an action nothing places is listed under once, however often it runs: where it
/// went, and an id for that.
pub fn seen_key(ship: &Ship) -> (String, String) {
    let what = match ship.target.as_ref().map(Target::bare) {
        Some(Target::Site { origin }) => origin
            .split_once("://")
            .map_or(origin.as_str(), |(_, host)| host)
            .to_owned(),
        Some(Target::RundeckJob { path, .. }) => format!("Rundeck job {path}"),
        Some(Target::AwsProfile { name }) => format!("AWS profile {name}"),
        Some(Target::KubeContext { name }) => format!("Kubernetes context {name}"),
        Some(Target::TerraformWorkspace { name }) => format!("Terraform workspace {name}"),
        Some(Target::Workflow { file, .. }) => format!("the {file} workflow"),
        Some(Target::Stage { tool, name }) => format!("{name} on {tool}"),
        Some(Target::CloudflareZone { zone }) => format!("{zone} on Cloudflare"),
        _ => {
            let words: Vec<&str> = (ship.what.split_whitespace())
                .filter(|word| !word.starts_with('-') && !word.contains('='))
                .take(2)
                .collect();
            words.join(" ")
        }
    };
    (id_of(&what), what)
}

/// The fact that makes a seen action a production place, when the person counts it as one.
pub fn fact_of_seen(ship: &Ship) -> Recognise {
    match ship.target.as_ref().map(Target::bare) {
        Some(Target::Site { origin }) => Recognise::Site {
            origin: origin.clone(),
        },
        Some(Target::RundeckJob { path, .. }) => Recognise::RundeckJob { path: path.clone() },
        Some(Target::AwsProfile { name }) => Recognise::AwsProfile { name: name.clone() },
        Some(Target::KubeContext { name }) => Recognise::KubeContext { name: name.clone() },
        Some(Target::TerraformWorkspace { name }) => {
            Recognise::TerraformWorkspace { name: name.clone() }
        }
        Some(Target::Workflow { file, .. }) => Recognise::Command {
            words: format!("gh workflow run {file}"),
        },
        Some(Target::Stage { tool, name }) => Recognise::Stage {
            tool: tool.clone(),
            name: name.clone(),
        },
        Some(Target::CloudflareZone { zone }) => Recognise::CloudflareZone { zone: zone.clone() },
        _ => Recognise::Command {
            words: seen_key(ship).1,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::super::place::StepPass;
    use super::*;

    fn job(name: &str, production: bool, path: &str, step: StepPass) -> Place {
        let mut place = new_place(
            name,
            production,
            vec![Recognise::RundeckJob {
                path: path.to_owned(),
            }],
            None,
        );
        place.step = Some(step);
        place
    }

    fn deploy(target: Option<Target>) -> Ship {
        Ship {
            kind: ShipKind::Deploy,
            what: "rundeck_run {}".to_owned(),
            target,
        }
    }

    fn at(path: &str, production: bool) -> Option<Target> {
        Some(Target::RundeckJob {
            path: path.to_owned(),
            production,
        })
    }

    fn project() -> Vec<Place> {
        vec![
            job("Dev", false, "dev/*", StepPass::Deploy),
            job("Staging", false, "staging/*", StepPass::Check),
            job("Production", true, "prod/*", StepPass::Deploy),
        ]
    }

    #[test]
    fn production_holds() {
        let judged = judged(&project(), true, &deploy(at("prod/deploy", false)), "Ada");
        assert_eq!(judged.goes, Goes::Asks);
        assert_eq!(
            judged.place.map(|place| place.shown.name),
            Some("Production".into())
        );
    }

    /// Unknown counted as production until 2026-11-12, when the chief PRD reversed it on
    /// purpose: what nothing places runs and is listed as seen.
    #[test]
    fn what_cannot_be_placed_runs_as_unplaced() {
        for ship in [deploy(None), deploy(at("backend/deploy", false))] {
            let judged = judged(&project(), true, &ship, "Ada");
            assert_eq!(judged.goes, Goes::Unplaced);
            assert_eq!(judged.place, None);
        }
        assert_eq!(
            judged(&project(), true, &deploy(at("qa/deploy", false)), "Ada").goes,
            Goes::Freely
        );
    }

    #[test]
    fn a_fact_that_says_production_holds_whatever_the_project_marked_it() {
        let judged = judged(&project(), true, &deploy(at("dev/deploy", true)), "Ada");
        assert_eq!(judged.goes, Goes::Asks);
    }

    #[test]
    fn the_strictest_place_that_matches_decides() {
        let mut both = vec![
            job("Shared", true, "shared/*", StepPass::Deploy),
            job("Payments", true, "shared/pay*", StepPass::Deploy),
        ];
        both[0].shown.level = Level::Yours;
        let judged = judged(&both, true, &deploy(at("shared/payments", false)), "Ada");
        assert_eq!(judged.goes, Goes::Asks);
        assert_eq!(
            judged.place.map(|place| place.shown.name),
            Some("Payments".into())
        );
    }

    /// An agent changed a live domain's nameservers in its registrar's panel with the desk
    /// browser on 2026-11-23; nothing placed the site, so the write ran unheld and took the
    /// live site down.
    #[test]
    fn a_registrar_panel_write_holds_and_ordinary_sites_do_not() {
        let submit = |what: &str, origin: &str| Ship {
            kind: ShipKind::Publish,
            what: what.to_owned(),
            target: Some(Target::Site {
                origin: origin.into(),
            }),
        };
        let nameservers = submit(
            "POST https://my.registrar.example/clientarea.php",
            "https://my.registrar.example",
        );
        let judged = judged_reading(
            &[],
            true,
            &nameservers,
            "Otter",
            "POST https://my.registrar.example/clientarea.php?action=domaindetails",
            None,
            false,
        );
        assert_eq!(judged.goes, Goes::Asks);
        assert!(judged.keep);
        let own_panel = submit(
            "POST https://hosting.example.com/clientarea.php",
            "https://hosting.example.com",
        );
        let judged = judged_reading(
            &[],
            true,
            &own_panel,
            "Otter",
            "POST https://hosting.example.com/clientarea.php?action=domaindns",
            None,
            false,
        );
        assert_eq!(judged.goes, Goes::Asks);
        let search = submit(
            "GET https://www.google.com/search",
            "https://www.google.com",
        );
        assert_eq!(judged_on(&search), Goes::Unplaced);
        let chat = submit(
            "curl -X POST https://hooks.chat.example/services/T0 -d {\"text\":\"fixed the domain model\"}",
            "https://hooks.chat.example",
        );
        assert_eq!(judged_on(&chat), Goes::Unplaced);
    }

    /// Cloudflare's dashboard saves a DNS record from its own script, which the browser holds
    /// and puts to the gate as the request it would have sent.
    #[test]
    fn a_script_save_on_a_registrar_panel_holds() {
        let save = Ship {
            kind: ShipKind::Publish,
            what: "PUT https://dash.cloudflare.com/api/v4/zones/023e105f/dns_records/372e6795"
                .to_owned(),
            target: Some(Target::Site {
                origin: "https://dash.cloudflare.com".into(),
            }),
        };
        let judged = judged(&[], true, &save, "Otter");
        assert_eq!(judged.goes, Goes::Asks);
        assert!(judged.keep);
    }

    fn judged_on(ship: &Ship) -> Goes {
        judged(&[], true, ship, "Otter").goes
    }

    #[test]
    fn production_writes_hold_whatever_is_set() {
        let ship = Ship {
            kind: ShipKind::ProductionWrite,
            what: "dev".to_owned(),
            target: Some(Target::Database {
                name: "main".into(),
            }),
        };
        let judged = judged(&project(), true, &ship, "Ada");
        assert_eq!(judged.goes, Goes::Asks);
        assert!(judged.keep);
    }

    #[test]
    fn cloudflare_zone_writes_hold_by_default_and_respect_per_zone_level() {
        let write = |zone: &str| Ship {
            kind: ShipKind::ProductionWrite,
            what: format!("cloudflare_dns_upsert {{\"zone\":\"{zone}\"}}"),
            target: Some(Target::CloudflareZone {
                zone: zone.to_owned(),
            }),
        };
        let prod = judged(&[], true, &write("sikemux.com"), "Ada");
        assert_eq!(prod.goes, Goes::Asks);
        assert!(prod.keep);
        assert_eq!(
            prod.place.as_ref().map(|place| place.shown.name.as_str()),
            Some("sikemux.com on Cloudflare")
        );
        assert_eq!(
            prod.place.as_ref().map(|place| place.shown.kind),
            Some(sikemux_view::places::PlaceKind::Cloudflare)
        );

        let mut relaxed = new_place(
            "sandbox.example on Cloudflare",
            true,
            vec![Recognise::CloudflareZone {
                zone: "sandbox.example".into(),
            }],
            None,
        );
        relaxed.shown.level = Level::Yours;
        assert_eq!(
            judged(&[relaxed.clone()], true, &write("sandbox.example"), "Ada").goes,
            Goes::Freely
        );
        assert_eq!(
            judged(&[relaxed], true, &write("sikemux.com"), "Ada").goes,
            Goes::Asks
        );
    }

    #[test]
    fn analytics_telemetry_and_capi_beacons_do_not_trigger_gates_or_domains() {
        let web_write = |what: &str, origin: &str, with_queries: &str| {
            let ship = Ship {
                kind: ShipKind::Publish,
                what: what.to_owned(),
                target: Some(Target::Site {
                    origin: origin.to_owned(),
                }),
            };
            judged_reading(&[], true, &ship, "Otter", with_queries, None, false)
        };

        let ga4 = web_write(
            "POST https://analytics.google.com/g/collect",
            "https://analytics.google.com",
            "POST https://analytics.google.com/g/collect?v=2&tid=G-123&ep.domain=goindigo.in&cookie_domain=.goindigo.in&dl=https%3A%2F%2Fwww.goindigo.in%2F",
        );
        assert_eq!(ga4.goes, Goes::Freely);
        assert_eq!(ga4.place, None);
        assert!(!ga4.keep);

        for (origin, path) in [
            (
                "https://mpc2-prod-21-is5qnl632q-uc.a.run.app",
                "/events/123",
            ),
            ("https://mpc-prod-24-s6uit34pua-uw.a.run.app", "/events/456"),
            ("https://o123.ingest.us.sentry.io", "/api/1/envelope/"),
            ("https://browser-intake-datadoghq.com", "/api/v2/rum"),
            ("https://api.segment.io", "/v1/t"),
            ("https://eu1.clevertap-prod.com", "/a1"),
        ] {
            let what = format!("POST {origin}{path}");
            let judged = web_write(&what, origin, &what);
            assert_eq!(judged.goes, Goes::Freely, "{origin}{path}");
            assert!(!judged.keep);
        }

        let non_telemetry_domain_query = web_write(
            "POST https://travel.example.com/search",
            "https://travel.example.com",
            "POST https://travel.example.com/search?ep.domain=goindigo.in&cookie_domain=.goindigo.in&domain=IN#dns",
        );
        assert_eq!(non_telemetry_domain_query.goes, Goes::Unplaced);
        assert_eq!(non_telemetry_domain_query.place, None);
    }

    #[test]
    fn third_party_prod_readonly_posts_do_not_gate_while_real_prod_mutations_still_do() {
        let web_write = |places: &[Place], what: &str, origin: &str, with_queries: &str| {
            let ship = Ship {
                kind: ShipKind::Publish,
                what: what.to_owned(),
                target: Some(Target::Site {
                    origin: origin.to_owned(),
                }),
            };
            judged_reading(places, true, &ship, "Otter", with_queries, None, false)
        };

        for (origin, path) in [
            (
                "https://prod-bl.qp.akasaair.com",
                "/api/v1/availability/search",
            ),
            ("https://prod-bl.qp.akasaair.com", "/api/v1/booking/baggage"),
            ("https://api-prod-skyplus.goindigo.in", "/v1/promo/validate"),
            (
                "https://api-prod-skyplus.goindigo.in",
                "/v1/baggage/options",
            ),
            (
                "https://api-prod-flight-skyplus6e.goindigo.in",
                "/v1/flight/search",
            ),
            (
                "https://api-prod-session-skyplus6e.goindigo.in",
                "/v1/session/create",
            ),
            (
                "https://api-prod-skyplus.goindigo.in",
                "/v1/getBookingDetails",
            ),
        ] {
            let what = format!("POST {origin}{path}");
            let judged = web_write(&[], &what, origin, &what);
            assert_eq!(judged.goes, Goes::Unplaced, "{what}");
        }

        for (method, origin, path, query) in [
            (
                "POST",
                "https://prod-bl.qp.akasaair.com",
                "/api/v1/payment/initiate",
                "",
            ),
            (
                "POST",
                "https://api-prod-skyplus.goindigo.in",
                "/v1/booking/commit",
                "",
            ),
            ("POST", "https://prod.shop.example", "/api/v1/checkout", ""),
            ("POST", "https://prod.shop.example", "/api/v1/orders", ""),
            ("POST", "https://prod.mycompany.com", "/deploy", ""),
            (
                "POST",
                "https://prod.mycompany.com",
                "/api/v1/deployService",
                "",
            ),
            (
                "POST",
                "https://prod.mycompany.com",
                "/manage.php",
                "?action=rollback",
            ),
            (
                "DELETE",
                "https://api-prod.mycompany.com",
                "/v1/services/web",
                "",
            ),
            ("POST", "https://admin.prod.mycompany.com", "/users", ""),
            (
                "POST",
                "https://panel.example.com",
                "/manage.php",
                "?nameserver1=ns1.example.com",
            ),
        ] {
            let what = format!("{method} {origin}{path}");
            let with_queries = format!("{what}{query}");
            let judged = web_write(&[], &what, origin, &with_queries);
            assert_eq!(judged.goes, Goes::Asks, "{with_queries}");
        }

        let configured = new_place(
            "My Prod API",
            true,
            vec![Recognise::Site {
                origin: "https://api-prod.mycompany.com".into(),
            }],
            None,
        );
        let configured_search = web_write(
            &[configured],
            "POST https://api-prod.mycompany.com/v1/search",
            "https://api-prod.mycompany.com",
            "POST https://api-prod.mycompany.com/v1/search",
        );
        assert_eq!(configured_search.goes, Goes::Asks);

        let cli_curl = Ship {
            kind: ShipKind::Publish,
            what: "curl -X POST https://api.prod.mycompany.com/v1/search".to_owned(),
            target: Some(Target::Site {
                origin: "https://api.prod.mycompany.com".into(),
            }),
        };
        assert_eq!(judged_on(&cli_curl), Goes::Asks);

        let sentry_admin = web_write(
            &[],
            "POST https://sentry.io/api/0/projects/org/app/keys/",
            "https://sentry.io",
            "POST https://sentry.io/api/0/projects/org/app/keys/",
        );
        assert_eq!(sentry_admin.goes, Goes::Unplaced);
    }
}
