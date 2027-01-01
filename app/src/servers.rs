//! The Sikemux servers this app is signed in to, several at once, and the cards that add one:
//! the person's email finds their company's server or goes on to Sikemux Cloud, a server URL is
//! typed by whoever has one, and a `sikemux://server?url=<origin>` link asks first.

use std::collections::HashSet;
use std::future::Future;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    div, px, AnyElement, App, AppContext, ClickEvent, Context, Div, Entity, FontWeight,
    InteractiveElement, IntoElement, ParentElement, SharedString, StatefulInteractiveElement,
    Styled, Subscription, Window,
};
use sikemux_calls::servers::{
    ServerDiscoveryPreview, ServerIdParams, ServersAddParams, ServersDiscoverParams,
    ServersSignInParams,
};
use sikemux_view::device::{AccountInfo, AccountOrg, ServerAccountView, ServerReach};
use sikemux_view::workspace::ProjectInfo;
use url::Url;

use crate::core::Target;
use crate::icons::Icon;
use crate::theme::{self, Tokens, SPACE_2, SPACE_3, TEXT_XS};
use crate::toast;
use crate::ui::{self, dialog, sign_in, Clicks};
use crate::workbench::{PartSet, Workbench};

const CARD: f32 = 392.;
const MARK: f32 = 26.;

/// Tells one sign-in from the next, so what a closed card asked for changes nothing.
fn next_run() -> u64 {
    static RUN: AtomicU64 = AtomicU64::new(0);
    RUN.fetch_add(1, Ordering::Relaxed)
}

fn is_cloud(server_id: &str) -> bool {
    server_id == sikemux_accounts::CLOUD_SERVER_ID
}

/// A server's host as people read it, such as `sikemux.company.com`.
pub fn host_of(origin: &str) -> String {
    let Ok(url) = Url::parse(origin) else {
        return origin.to_owned();
    };
    let host = url.host_str().unwrap_or(origin);
    match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    }
}

/// The mark of who signs people in, by the name the server gives them.
pub fn provider_icon(label: &str) -> Icon {
    let label = label.to_lowercase();
    match () {
        () if label.contains("microsoft") || label.contains("entra") => Icon::Microsoft365,
        () => Icon::Key,
    }
}

/// The servers the core last listed, the default one first.
#[derive(Default)]
pub struct Servers {
    listed: Vec<ServerAccountView>,
    removing: HashSet<String>,
}

impl Servers {
    /// Takes the core's list, and says whether it moved on.
    pub fn read(&mut self, listed: Vec<ServerAccountView>) -> bool {
        let moved = listed != self.listed;
        self.listed = listed;
        self.removing
            .retain(|id| self.listed.iter().any(|server| server.server_id == *id));
        moved
    }

    /// Every server worth a row. Sikemux Cloud only stands by while someone is signed in
    /// elsewhere, so people on their company's server alone never see it.
    pub fn shown(&self) -> impl Iterator<Item = &ServerAccountView> {
        (self.listed.iter()).filter(|server| !is_cloud(&server.server_id) || signed_in(server))
    }

    pub fn signed_in(&self) -> impl Iterator<Item = &ServerAccountView> {
        self.listed.iter().filter(|server| signed_in(server))
    }

    pub fn at(&self, server_id: &str) -> Option<&ServerAccountView> {
        (self.listed.iter()).find(|server| server.server_id == server_id)
    }

    /// Strict match by canonical server `server_url` (`api_origin`) or `app_origin`.
    pub fn by_origin(&self, origin: &str) -> Option<&ServerAccountView> {
        let canonical = sikemux_accounts::canonical_origin(origin).ok()?;
        (self.listed.iter())
            .find(|server| {
                sikemux_accounts::canonical_origin(&server.server_url)
                    .ok()
                    .as_deref()
                    == Some(canonical.as_str())
            })
            .or_else(|| {
                (self.listed.iter()).find(|server| {
                    sikemux_accounts::canonical_origin(&server.app_origin)
                        .ok()
                        .as_deref()
                        == Some(canonical.as_str())
                })
            })
    }

    /// The server `org` lives on, by the org's own id across servers.
    pub fn of_org(&self, org: &str) -> Option<&ServerAccountView> {
        (self.listed.iter()).find(|server| server.orgs.iter().any(|held| held.id == org))
    }

    /// The server of `org` while it cannot be reached.
    pub fn offline(&self, org: &str) -> Option<&ServerAccountView> {
        self.of_org(org)
            .filter(|server| server.status == ServerReach::Unreachable)
    }
}

pub fn signed_in(server: &ServerAccountView) -> bool {
    server.signed_in
        && !matches!(
            server.status,
            ServerReach::SignedOut | ServerReach::Removed | ServerReach::AuthExpired
        )
}

/// What the org `id` is called, when this host is signed in to it.
pub(crate) fn org_name<'a>(bench: &'a Workbench, id: &str) -> Option<&'a str> {
    let account = bench.this_view().and_then(|view| view.account.as_deref());
    let elsewhere = (bench.servers.listed.iter()).flat_map(|server| &server.orgs);
    (sikemux_accounts::shown_orgs(account).find(|org| org.id == id))
        .map(|org| org.name.as_str())
        .or_else(|| {
            (elsewhere.into_iter())
                .find(|org| org.id == id || org.org_id == id)
                .map(|org| org.name.as_str())
        })
}

/// Whether the person is an owner or an admin of the org `id`.
pub(crate) fn is_org_admin(bench: &Workbench, id: &str) -> bool {
    (orgs(bench).iter()).any(|org| org.id == id && org.role.is_admin())
}

/// The orgs shown in the app: the default server's as its account tells them, then every
/// server's listed orgs (including the primary server, in case the primary switched before the
/// device view caught up). Two orgs of one name also carry their server's name.
pub fn orgs(bench: &Workbench) -> Vec<AccountOrg> {
    let account = bench.this_view().and_then(|view| view.account.as_deref());
    collect_orgs(account, &bench.servers.listed)
}

fn collect_orgs(account: Option<&AccountInfo>, listed: &[ServerAccountView]) -> Vec<AccountOrg> {
    let mut orgs: Vec<AccountOrg> = sikemux_accounts::shown_orgs(account).cloned().collect();
    let from_servers = (listed.iter())
        .flat_map(|server| &server.orgs)
        .filter(|org| !org.hidden)
        .map(|org| AccountOrg {
            id: org.id.clone(),
            name: org.name.clone(),
            role: org.role,
            active: org.active,
            preview: org.preview,
            hidden: org.hidden,
            logo: org.logo.clone(),
        });
    for org in from_servers {
        if let Some(held) = orgs.iter_mut().find(|held| held.id == org.id) {
            if held.logo.is_none() && org.logo.is_some() {
                held.logo = org.logo;
            }
        } else {
            orgs.push(org);
        }
    }
    let names: Vec<String> = orgs.iter().map(|org| org.name.to_lowercase()).collect();
    for (at, org) in orgs.iter_mut().enumerate() {
        let shared = (names.iter().enumerate())
            .any(|(other, name)| other != at && *name == org.name.to_lowercase());
        if let Some(server) = listed
            .iter()
            .find(|server| server.orgs.iter().any(|held| held.id == org.id))
            .filter(|_| shared)
        {
            org.name = format!("{} · {}", org.name, server.server_name);
        }
    }
    orgs
}

/// The server `project` belongs to while it cannot be reached: its org's, or else that of the
/// workspace it sits in.
pub fn offline_for<'a>(
    bench: &'a Workbench,
    project: &ProjectInfo,
) -> Option<&'a ServerAccountView> {
    let org = match &project.org_project {
        Some(link) => &link.org_id,
        None => {
            let spaces = &bench.this_view()?.workspace.spaces;
            let space = spaces
                .iter()
                .find(|space| Some(&space.id) == project.space.as_ref())?;
            space.org_id.as_ref()?
        }
    };
    bench.servers.offline(org)
}

/// What a pointer on an unreachable server's ring says.
pub fn offline_words(server: &ServerAccountView) -> String {
    t!(
        "{name} is unreachable. Connect VPN to sync. Chats on this host still work.",
        name = server.server_name
    )
}

/// The quiet ring beside whatever of `at` lives on a server that cannot be reached.
pub fn offline_ring(at: &str, server: &ServerAccountView, cx: &App) -> AnyElement {
    div()
        .id(SharedString::from(format!("server-offline-{at}")))
        .flex_none()
        .p(px(3.))
        .tooltip(ui::tooltip(offline_words(server)))
        .child(ui::dot(ui::Tone::Idle, cx))
        .into_any_element()
}

/// What the browser is signing in to, and how to take it back.
struct Waiting {
    server_id: String,
    name: String,
    provider: Option<String>,
    /// The page the browser was sent to, once the core has one.
    page: Option<String>,
    /// Added for this sign-in alone, so giving up takes it away again.
    new: bool,
    /// The card to fall back to when the sign-in fails; none closes instead.
    back: Option<Box<Step>>,
}

enum Step {
    Email,
    Url,
    /// The server the email found.
    Found(ServerDiscoveryPreview),
    /// The server a link names, not added or signed in to until the person agrees.
    Trust(ServerDiscoveryPreview),
    Waiting(Waiting),
}

struct Fields {
    email: Entity<InputState>,
    url: Entity<InputState>,
    certificate: Entity<InputState>,
    _typing: Vec<Subscription>,
}

pub struct AddServer {
    run: u64,
    step: Step,
    fields: Option<Fields>,
    /// A server that would not answer may sit behind a company certificate.
    ask_certificate: bool,
    /// What is being looked up, while the core looks.
    busy: Option<SharedString>,
    refused: Option<SharedString>,
    /// Org invite token to complete on this server right after sign-in finishes.
    pending_join: Option<String>,
}

impl AddServer {
    fn new(step: Step) -> Self {
        Self {
            run: next_run(),
            step,
            fields: None,
            ask_certificate: false,
            busy: None,
            refused: None,
            pending_join: None,
        }
    }

    fn with_pending_join(mut self, token: String) -> Self {
        self.pending_join = Some(token);
        self
    }

    fn typed(&self, field: fn(&Fields) -> &Entity<InputState>, cx: &App) -> String {
        (self.fields.as_ref())
            .map(|fields| field(fields).read(cx).value().trim().to_owned())
            .unwrap_or_default()
    }

    fn certificate(&self, cx: &App) -> Option<String> {
        Some(self.typed(|fields| &fields.certificate, cx)).filter(|path| !path.is_empty())
    }
}

impl Fields {
    fn new(window: &mut Window, cx: &mut Context<Workbench>) -> Self {
        let mut typing = Vec::new();
        let mut field = |placeholder: &'static str, cx: &mut Context<Workbench>| {
            let field = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
            typing.push(
                cx.subscribe(&field, |bench, _, event: &InputEvent, cx| match event {
                    InputEvent::Change => {
                        if let Some(adding) = bench.overlays.adding_server.as_mut() {
                            adding.refused = None;
                        }
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } => bench.go_on_adding_server(cx),
                    _ => cx.notify(),
                }),
            );
            field
        };
        Self {
            email: field("name@company.com", cx),
            url: field("https://sikemux.company.com", cx),
            certificate: field("/path/to/company-ca.pem", cx),
            _typing: typing,
        }
    }
}

/// The server a `sikemux://server?url=<origin>` link names, as the whole link the core reads.
pub fn link(link: &str) -> Option<String> {
    let url = Url::parse(link).ok()?;
    let named = url.scheme() == "sikemux"
        && url.host_str() == Some("server")
        && url.query_pairs().any(|(key, _)| key == "url");
    named.then(|| link.to_owned())
}

/// An address to look a server up by, or none while it is not one yet.
fn whole_email(typed: &str) -> Option<&str> {
    let (name, domain) = typed.split_once('@')?;
    let domain_reads = domain.contains('.') && !domain.starts_with('.') && !domain.ends_with('.');
    (!name.is_empty() && domain_reads && !typed.contains(char::is_whitespace)).then_some(domain)
}

impl Workbench {
    /// The server the browser is signing in to, while it is.
    pub fn signing_in_to(&self) -> Option<&str> {
        match &self.overlays.adding_server.as_ref()?.step {
            Step::Waiting(waiting) => Some(&waiting.server_id),
            _ => None,
        }
    }

    /// Opens the email card, for the first sign-in as for every server after it.
    pub fn add_server(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.overlays.adding_server = Some(AddServer::new(Step::Email));
        self.show_server_field(Step::Email, window, cx);
    }

    /// Turns to a card that is typed into, its field ready.
    fn show_server_field(&mut self, step: Step, window: &mut Window, cx: &mut Context<Self>) {
        let fresh =
            (self.overlays.adding_server.as_ref()).is_some_and(|adding| adding.fields.is_none());
        let fields = fresh.then(|| Fields::new(window, cx));
        let Some(adding) = self.overlays.adding_server.as_mut() else {
            return;
        };
        if fields.is_some() {
            adding.fields = fields;
        }
        adding.run = next_run();
        adding.busy = None;
        adding.refused = None;
        let field = (adding.fields.as_ref()).map(|fields| match step {
            Step::Url => fields.url.clone(),
            _ => fields.email.clone(),
        });
        adding.step = step;
        if let Some(field) = field {
            field.update(cx, |field, cx| field.focus(window, cx));
        }
        cx.notify();
    }

    /// Shows the servers the core just listed.
    pub fn take_servers(&mut self, listed: Vec<ServerAccountView>, cx: &mut Context<Self>) {
        if self.servers.read(listed) {
            cx.default_global::<crate::picture::OrgLogos>()
                .clear_retry_backoff();
            self.watch_picture(cx);
            crate::settings::servers_changed(self, cx);
            self.redraw(PartSet::SIDE | PartSet::STAGE | PartSet::SHELL, cx);
        }
    }

    /// Asks whether to add the server a link names.
    pub fn offer_server(&mut self, link: String, cx: &mut Context<Self>) {
        let asked = Target::here(&self.asks).servers_discover(ServersDiscoverParams {
            deep_link: Some(link),
            ..Default::default()
        });
        self.report(
            asked,
            t!("This server could not be reached"),
            |bench, found, cx| {
                if bench.already_in(&found.server_id) {
                    return bench.notify(toast::info(already_words(&found.server_name)), cx);
                }
                bench.overlays.adding_server = Some(AddServer::new(Step::Trust(found)));
                cx.notify();
            },
            cx,
        );
    }

    /// Discovers a self-hosted server from a `sikemux://join?server=<origin>#<token>` link,
    /// completing the join immediately if already signed in or carrying the token through sign-in.
    pub fn offer_server_for_join(&mut self, origin: String, token: String, cx: &mut Context<Self>) {
        let asked = Target::here(&self.asks).servers_discover(ServersDiscoverParams {
            url: Some(origin.clone()),
            ..Default::default()
        });
        self.report(
            asked,
            t!("This server could not be reached"),
            move |bench, found, cx| {
                if bench.already_in(&found.server_id)
                    && discovered_matches_origin(&origin, &found.api_origin, &found.app_origin)
                {
                    return bench.send_join_org(token, Some(found.api_origin), cx);
                }
                bench.overlays.adding_server =
                    Some(AddServer::new(Step::Trust(found)).with_pending_join(token));
                cx.notify();
            },
            cx,
        );
    }

    fn already_in(&self, server_id: &str) -> bool {
        self.servers.at(server_id).is_some_and(signed_in)
    }

    /// What Enter and the card's main button do.
    fn go_on_adding_server(&mut self, cx: &mut Context<Self>) {
        let Some(adding) = self.overlays.adding_server.as_mut() else {
            return;
        };
        if adding.busy.is_some() {
            return;
        }
        match &adding.step {
            Step::Email => {
                let email = adding.typed(|fields| &fields.email, cx);
                let Some(domain) = whole_email(&email) else {
                    adding.refused = Some(t!("Enter your full email address").into());
                    return cx.notify();
                };
                let words = t!("Looking up {domain}", domain = domain);
                let params = ServersDiscoverParams {
                    email: Some(email),
                    ..Default::default()
                };
                self.look_up_server(params, words, cx);
            }
            Step::Url => {
                let typed = adding.typed(|fields| &fields.url, cx);
                if typed.is_empty() {
                    adding.refused = Some(t!("Paste your company's server URL").into());
                    return cx.notify();
                }
                let words = t!("Looking up {domain}", domain = host_of(&typed));
                let mut params = ServersDiscoverParams {
                    extra_ca_certs: adding.certificate(cx),
                    ..Default::default()
                };
                match typed.starts_with("sikemux:") {
                    true => params.deep_link = Some(typed),
                    false => params.url = Some(typed),
                }
                self.look_up_server(params, words, cx);
            }
            Step::Found(found) | Step::Trust(found) => {
                let found = found.clone();
                self.sign_in_to_found(found, cx);
            }
            Step::Waiting(_) => {}
        }
    }

    fn look_up_server(
        &mut self,
        params: ServersDiscoverParams,
        words: String,
        cx: &mut Context<Self>,
    ) {
        let by_url = params.email.is_none();
        let asked = Target::here(&self.asks).servers_discover(params);
        let Some(adding) = self.overlays.adding_server.as_mut() else {
            return;
        };
        adding.busy = Some(words.into());
        adding.refused = None;
        let run = adding.run;
        cx.notify();
        cx.spawn(async move |bench, cx| {
            let answer = asked.await;
            let _ = bench.update(cx, |bench, cx| {
                let known = answer
                    .as_ref()
                    .is_ok_and(|found| bench.already_in(&found.server_id));
                let Some(adding) = bench.adding_server_in(run) else {
                    return;
                };
                adding.busy = None;
                match answer {
                    Ok(found) if known => {
                        adding.refused = Some(already_words(&found.server_name).into());
                    }
                    Ok(found) if is_cloud(&found.server_id) => {
                        return bench.sign_in_to_found(found, cx);
                    }
                    Ok(found) => adding.step = Step::Found(found),
                    Err(error) => {
                        adding.refused = Some(error.into());
                        adding.ask_certificate |= by_url;
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn adding_server_in(&mut self, run: u64) -> Option<&mut AddServer> {
        (self.overlays.adding_server.as_mut()).filter(|adding| adding.run == run)
    }

    fn sign_in_to_found(&mut self, found: ServerDiscoveryPreview, cx: &mut Context<Self>) {
        let Some(adding) = self.overlays.adding_server.as_mut() else {
            return;
        };
        let certificate = adding.certificate(cx);
        let named = found.already_added && certificate.is_none();
        let params = ServersSignInParams {
            server_id: named.then(|| found.server_id.clone()),
            url: (!named).then(|| found.api_origin.clone()),
            extra_ca_certs: certificate.clone(),
        };
        let waiting = Waiting {
            server_id: found.server_id,
            name: found.server_name,
            provider: found.provider_label,
            page: None,
            new: !found.already_added,
            back: Some(Box::new(std::mem::replace(&mut adding.step, Step::Email))),
        };
        self.wait_for_server(waiting, params, certificate, cx);
    }

    /// Signs in again to a server already listed.
    pub fn sign_in_to_server(&mut self, server_id: &str, cx: &mut Context<Self>) {
        self.start_server_sign_in(server_id, None, cx);
    }

    /// Signs in to an already-listed server and completes an org invite once signed in.
    pub fn sign_in_to_server_for_join(
        &mut self,
        server_id: &str,
        token: String,
        cx: &mut Context<Self>,
    ) {
        self.start_server_sign_in(server_id, Some(token), cx);
    }

    fn start_server_sign_in(
        &mut self,
        server_id: &str,
        pending_join: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(server) = self.servers.at(server_id) else {
            return;
        };
        let waiting = Waiting {
            server_id: server.server_id.clone(),
            name: server.server_name.clone(),
            provider: server.provider_label.clone(),
            page: None,
            new: false,
            back: None,
        };
        let params = ServersSignInParams {
            server_id: Some(server.server_id.clone()),
            ..Default::default()
        };
        let mut adding = AddServer::new(Step::Email);
        adding.pending_join = pending_join;
        self.overlays.adding_server = Some(adding);
        self.wait_for_server(waiting, params, None, cx);
    }

    fn wait_for_server(
        &mut self,
        waiting: Waiting,
        params: ServersSignInParams,
        certificate: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(adding) = self.overlays.adding_server.as_mut() else {
            return;
        };
        let run = next_run();
        let (server_id, new) = (waiting.server_id.clone(), waiting.new);
        adding.run = run;
        adding.refused = None;
        adding.busy = None;
        adding.step = Step::Waiting(waiting);
        self.redraw(PartSet::SIDE | PartSet::STAGE | PartSet::SHELL, cx);
        cx.notify();
        let here = Target::here(&self.asks);
        cx.spawn(async move |bench, cx| {
            let page = match here.servers_sign_in(params).await {
                Ok(page) => page,
                Err(error) => {
                    if new {
                        let _ = here.servers_remove(ServerIdParams { server_id }).await;
                    }
                    let _ = bench.update(cx, |bench, cx| bench.server_refused(run, error, cx));
                    return;
                }
            };
            let server_id = page.server_id;
            let waited = bench.update(cx, |bench, cx| {
                let Some(Step::Waiting(waiting)) =
                    (bench.adding_server_in(run)).map(|adding| &mut adding.step)
                else {
                    return false;
                };
                waiting.page = Some(page.url.clone());
                waiting.server_id = server_id.clone();
                cx.open_url(&page.url);
                cx.notify();
                true
            });
            if !waited.unwrap_or(false) {
                return take_back(&here, server_id, new).await;
            }
            let signed = here
                .servers_sign_in_finish(ServerIdParams { server_id })
                .await;
            let _ = bench.update(cx, |bench, cx| match signed {
                Ok(server) => bench.server_signed_in(run, server, certificate, new, cx),
                Err(error) => bench.server_refused(run, error, cx),
            });
        })
        .detach();
    }

    fn server_refused(&mut self, run: u64, error: String, cx: &mut Context<Self>) {
        let Some(adding) = self.adding_server_in(run) else {
            return;
        };
        let back = match &mut adding.step {
            Step::Waiting(waiting) => waiting.back.take(),
            _ => None,
        };
        match back {
            Some(step) => {
                adding.step = *step;
                adding.refused = Some(error.into());
            }
            None => {
                self.overlays.adding_server = None;
                self.notify(
                    toast::error(t!("Sikemux could not sign in: {error}", error = error))
                        .autohide(false),
                    cx,
                );
            }
        }
        self.redraw(PartSet::SIDE | PartSet::STAGE | PartSet::SHELL, cx);
        cx.notify();
    }

    fn server_signed_in(
        &mut self,
        run: u64,
        server: ServerAccountView,
        certificate: Option<String>,
        new: bool,
        cx: &mut Context<Self>,
    ) {
        let (waited, pending_join) = match self.adding_server_in(run) {
            Some(adding) => (true, adding.pending_join.take()),
            None => (false, None),
        };
        if waited {
            self.overlays.adding_server = None;
        }
        let others: Vec<String> = (self.servers.signed_in())
            .filter(|other| other.server_id != server.server_id)
            .map(|other| other.server_name.clone())
            .collect();
        let name = &server.server_name;
        let done = match others.as_slice() {
            [other] if new => t!(
                "{name} added. {other} kept running.",
                name = name,
                other = other
            ),
            [_, ..] if new => t!("{name} added", name = name),
            _ => t!("Signed in to {name}", name = name),
        };
        self.notify(toast::success(done), cx);
        crate::settings::server_added(self, &server.server_id, cx);
        if others.is_empty() && !server.primary {
            self.make_server_default(&server, certificate, false, cx);
        }
        if server.primary || others.is_empty() {
            crate::pairing::offer_account_phones(self, cx);
        }
        crate::screens::welcome::signed_in(self, waited, cx);
        if let Some(token) = pending_join {
            self.send_join_org(token, Some(server.server_url.clone()), cx);
        }
        self.redraw(PartSet::SIDE | PartSet::STAGE | PartSet::SHELL, cx);
        cx.notify();
    }

    /// Has new projects, hosts and the account picture come from `server` first.
    pub fn make_server_default(
        &mut self,
        server: &ServerAccountView,
        certificate: Option<String>,
        say: bool,
        cx: &mut Context<Self>,
    ) {
        let asked = Target::here(&self.asks).servers_add(ServersAddParams {
            url: server.server_url.clone(),
            extra_ca_certs: certificate,
            make_primary: Some(true),
        });
        self.report(
            asked,
            t!("The default server did not change"),
            move |bench, server, cx| {
                if say {
                    let done = t!("{name} is the default server", name = server.server_name);
                    bench.notify(toast::success(done), cx);
                }
            },
            cx,
        );
    }

    /// Signs out of a server after asking. Another one the person is signed in to takes over as
    /// the default.
    pub fn ask_sign_out_of(&mut self, server_id: &str, cx: &mut Context<Self>) {
        let Some(server) = self.servers.at(server_id).cloned() else {
            return;
        };
        let others: Vec<ServerAccountView> = (self.servers.signed_in())
            .filter(|other| other.server_id != server_id)
            .cloned()
            .collect();
        let body = match others.as_slice() {
            [] => t!("Its projects and chats stay on this host.").to_owned(),
            [other] => t!(
                "Its projects and chats stay on this host. {other} stays signed in.",
                other = other.server_name
            ),
            _ => t!("Its projects and chats stay on this host. Your other servers stay signed in.")
                .to_owned(),
        };
        let title = t!("Sign out of {name}?", name = server.server_name);
        self.confirm(
            title,
            body,
            t!("Sign out"),
            true,
            move |bench, yes, _, cx| {
                if !yes {
                    return;
                }
                let next = (others.iter())
                    .find(|other| other.status == ServerReach::Connected)
                    .or(others.first())
                    .filter(|_| server.primary)
                    .cloned();
                let left = Target::here(&bench.asks).servers_sign_out(ServerIdParams {
                    server_id: server.server_id.clone(),
                });
                let failed = t!("Sikemux could not sign out");
                let done = t!(
                    "Signed out of {name}. Its projects stay on this host.",
                    name = server.server_name
                );
                bench.report(
                    left,
                    failed,
                    move |bench, _, cx| {
                        bench.notify(toast::success(done), cx);
                        if let Some(next) = next {
                            bench.make_server_default(&next, None, false, cx);
                        }
                    },
                    cx,
                );
            },
            cx,
        );
    }

    /// Takes a server off the list after asking.
    pub fn ask_remove_server(&mut self, server_id: &str, cx: &mut Context<Self>) {
        if self.servers.removing.contains(server_id) {
            return;
        }
        let Some(server) = self.servers.at(server_id).cloned() else {
            return;
        };
        self.confirm(
            t!("Remove {name}?", name = server.server_name),
            t!("Its projects and chats stay on this host. Add it again with your work email."),
            t!("Remove"),
            true,
            move |bench, yes, _, cx| {
                if !yes || !bench.servers.removing.insert(server.server_id.clone()) {
                    return;
                }
                let server_id = server.server_id.clone();
                let removed = Target::here(&bench.asks).servers_remove(ServerIdParams {
                    server_id: server_id.clone(),
                });
                let done = t!("{name} removed", name = server.server_name);
                cx.spawn(async move |bench, cx| {
                    let answer = removed.await;
                    let _ = bench.update(cx, |bench, cx| {
                        bench.servers.removing.remove(&server_id);
                        match answer {
                            Ok(()) => bench.notify(toast::success(done), cx),
                            Err(error) => bench.notify(
                                toast::error(t!(
                                    "{what}: {error}",
                                    what = t!("The server could not be removed"),
                                    error = error
                                ))
                                .autohide(false),
                                cx,
                            ),
                        }
                    });
                })
                .detach();
            },
            cx,
        );
    }

    /// Closes the card, and takes back a sign-in the browser has not finished.
    pub fn stop_adding_server(&mut self, cx: &mut Context<Self>) {
        let Some(adding) = self.overlays.adding_server.take() else {
            return;
        };
        if let Step::Waiting(waiting) = adding.step {
            // Without a page yet, whoever waits for it takes the sign-in back.
            if waiting.page.is_some() {
                let here = Target::here(&self.asks);
                cx.spawn(async move |_, _| {
                    take_back(&here, waiting.server_id, waiting.new).await;
                })
                .detach();
            }
        }
        self.redraw(
            PartSet::SIDE | PartSet::STAGE | PartSet::SHELL | PartSet::OVER,
            cx,
        );
        cx.notify();
    }
}

fn already_words(name: &str) -> String {
    t!("You are already signed in to {name}", name = name)
}

fn take_back(here: &Target, server_id: String, new: bool) -> impl Future<Output = ()> + use<> {
    let params = ServerIdParams { server_id };
    let cancelled = here.servers_sign_in_cancel(params.clone());
    let here = here.clone();
    async move {
        let _ = cancelled.await;
        if new {
            let _ = here.servers_remove(params).await;
        }
    }
}

/// One line about a server on its card: a mark, what it is, and what stands at its end.
fn fact(mark: impl IntoElement, words: Div, end: Option<AnyElement>, cx: &App) -> Div {
    let t = Tokens::get(cx);
    div()
        .w_full()
        .h(px(34.))
        .px(SPACE_3)
        .flex()
        .items_center()
        .gap(SPACE_2)
        .text_size(theme::ui_text(TEXT_XS))
        .text_color(t.text_secondary)
        .child(mark)
        .child(words.flex_1().min_w_0().truncate().text_left())
        .children(end)
}

fn facts(rows: Vec<Div>, cx: &App) -> Div {
    let t = Tokens::get(cx);
    div()
        .w_full()
        .flex()
        .flex_col()
        .rounded(theme::radius_2())
        .border(theme::border())
        .border_color(t.border)
        .children(rows.into_iter().enumerate().map(|(at, row)| {
            row.when(at > 0, |row| {
                row.border_t(theme::border()).border_color(t.line)
            })
        }))
}

/// Where the server is. The core only answers for an `https` one whose certificate it checked.
fn host_fact(found: &ServerDiscoveryPreview, cx: &App) -> Div {
    let t = Tokens::get(cx);
    let checked = found.api_origin.starts_with("https://");
    let (tone, words) = match checked {
        true => (t.live, t!("Verified")),
        false => (t.warn, t!("Not encrypted")),
    };
    let end = div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(4.))
        .text_color(tone)
        .when(checked, |end| end.child(ui::icon(Icon::Check, 12.)))
        .child(words);
    fact(
        ui::icon(Icon::Lock, 13.).text_color(tone).flex_none(),
        div()
            .font_family(theme::mono_font())
            .text_color(t.text_primary)
            .child(host_of(&found.app_origin)),
        Some(end.into_any_element()),
        cx,
    )
}

type Act = Rc<dyn Fn(&mut Workbench, &mut Window, &mut Context<Workbench>)>;

fn on(
    this: &Entity<Workbench>,
    act: impl Fn(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    let (this, act): (_, Act) = (this.clone(), Rc::new(act));
    move |_, window, cx| this.update(cx, |bench, cx| act(bench, window, cx))
}

pub fn view(bench: &Workbench, cx: &mut Context<Workbench>) -> Option<AnyElement> {
    let adding = bench.overlays.adding_server.as_ref()?;
    let t = Tokens::get(cx).clone();
    let this = cx.entity();
    let cancel = |label: &'static str| {
        sign_in::link("add-server-cancel", label, cx)
            .clicks(on(&this, |bench, _, cx| bench.stop_adding_server(cx)))
    };
    let main = |label: SharedString| match &adding.busy {
        Some(words) => sign_in::progress("add-server-busy", words.clone(), cx).into_any_element(),
        None => ui::Button::new("add-server-go", label, ui::Variant::Primary)
            .wide()
            .on_click(on(&this, |bench, _, cx| bench.go_on_adding_server(cx)))
            .into_any_element(),
    };
    let refused = (adding.refused.clone()).map(|refused| sign_in::error(refused, cx));
    let first = bench.servers.signed_in().next().is_none();
    let screen =
        match &adding.step {
            Step::Email => {
                let screen = match first {
                    true => sign_in::Screen::new(
                        "add-server",
                        ui::picture(Icon::Logo, MARK, t.text_primary),
                        t!("Sign in to Sikemux"),
                    ),
                    false => sign_in::Screen::new(
                        "add-server",
                        ui::icon(Icon::Server, 22.),
                        t!("Add a server"),
                    )
                    .lede(staying(bench)),
                };
                screen
                    .children(adding.fields.as_ref().map(|fields| {
                        sign_in::Field::new(t!("Work or personal email"), &fields.email)
                    }))
                    .children(refused)
                    .child(main(t!("Continue").into()))
                    .child(
                        sign_in::links()
                            .child(
                                sign_in::link("add-server-url", t!("Use a server URL"), cx)
                                    .clicks(on(&this, |bench, window, cx| {
                                        bench.show_server_field(Step::Url, window, cx)
                                    }))
                                    .test_support(),
                            )
                            .child(cancel(t!("Cancel"))),
                    )
            }
            Step::Url => sign_in::Screen::new(
                "add-server",
                ui::icon(Icon::Link, 22.),
                t!("Connect to a server"),
            )
            .lede(t!("Paste the link from your company's Sikemux page."))
            .children(
                (adding.fields.as_ref())
                    .map(|fields| sign_in::Field::new(t!("Server URL"), &fields.url).mono()),
            )
            .children(
                (adding.fields.as_ref())
                    .filter(|_| adding.ask_certificate)
                    .map(|fields| {
                        sign_in::Field::new(
                            t!("Company certificate file, if your IT gave you one"),
                            &fields.certificate,
                        )
                        .mono()
                    }),
            )
            .children(refused)
            .child(main(t!("Continue").into()))
            .child(
                sign_in::links()
                    .child(
                        sign_in::link("add-server-email", t!("Use email instead"), cx)
                            .clicks(on(&this, |bench, window, cx| {
                                bench.show_server_field(Step::Email, window, cx)
                            })),
                    )
                    .child(cancel(t!("Cancel"))),
            ),
            Step::Found(found) => sign_in::Screen::new(
                "add-server",
                letter(&found.server_name, &t),
                found.server_name.clone(),
            )
            .lede(t!("Your company's Sikemux server"))
            .child(facts(vec![host_fact(found, cx)], cx))
            .children(refused)
            .child(continue_with(found, &this, &t))
            .child(
                sign_in::links().child(
                    sign_in::link("add-server-email", t!("Use a different email"), cx)
                        .clicks(on(&this, |bench, window, cx| {
                            bench.show_server_field(Step::Email, window, cx)
                        })),
                ),
            ),
            Step::Trust(found) => {
                let by = found.provider_label.as_ref().map(|label| {
                    let words = t!("Signs in with {provider}", provider = label);
                    fact(
                        ui::picture(provider_icon(label), 13., t.text_secondary),
                        div().child(words),
                        None,
                        cx,
                    )
                });
                let rows = std::iter::once(host_fact(found, cx)).chain(by).collect();
                sign_in::Screen::new(
                    "add-server",
                    letter(&found.server_name, &t),
                    t!("Connect to {name}?", name = found.server_name),
                )
                .lede(t!(
                    "Adds {name}'s own Sikemux server to this app.",
                    name = found.server_name
                ))
                .child(facts(rows, cx))
                .children(refused)
                .child(main(
                    t!("Continue to {name}", name = found.server_name).into(),
                ))
                .child(sign_in::links().child(cancel(t!("Cancel"))))
            }
            Step::Waiting(waiting) => waiting_card(waiting, &t, cx).child(
                sign_in::links()
                    .children(waiting.page.clone().map(|page| {
                        sign_in::link("add-server-again", t!("Open it again"), cx)
                            .clicks(move |_, _, cx| cx.open_url(&page))
                    }))
                    .child(cancel(t!("Cancel"))),
            ),
        };
    let yes: dialog::Answer = {
        let this = this.clone();
        Rc::new(move |_, cx| this.update(cx, |bench, cx| bench.go_on_adding_server(cx)))
    };
    let no: dialog::Answer =
        Rc::new(move |_, cx| this.update(cx, |bench, cx| bench.stop_adding_server(cx)));
    Some(dialog::floating(px(CARD), div().child(screen), yes, no).into_any_element())
}

/// The server's first letter, untinted: its org's own colour is known only after sign-in.
fn letter(name: &str, t: &Tokens) -> Div {
    let letter: String = name.chars().take(1).flat_map(char::to_uppercase).collect();
    div()
        .text_size(px(MARK))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(t.text_primary)
        .child(letter)
}

fn waiting_card(waiting: &Waiting, t: &Tokens, cx: &App) -> sign_in::Screen {
    let cloud = is_cloud(&waiting.server_id);
    let mark = match cloud {
        true => ui::picture(Icon::Logo, MARK, t.text_primary),
        false => letter(&waiting.name, t).into_any_element(),
    };
    let provider = waiting.provider.as_ref().filter(|_| !cloud);
    let (lede, words) = match provider {
        Some(provider) => (
            t!(
                "{provider} sign-in for {name} is open in your browser. This closes by itself when you are done.",
                provider = provider,
                name = waiting.name
            ),
            t!("Waiting for {provider}", provider = provider),
        ),
        None => (
            t!(
                "{name} sign-in is open in your browser. This closes by itself when you are done.",
                name = if cloud { "Sikemux" } else { waiting.name.as_str() }
            ),
            t!("Waiting for sign-in").to_owned(),
        ),
    };
    sign_in::Screen::new("add-server", mark, t!("Finish in your browser"))
        .lede(lede)
        .child(sign_in::progress("add-server-waiting", words, cx).children(
            provider.map(|label| ui::picture(provider_icon(label), 13., t.text_secondary)),
        ))
}

/// "NODELIKE stays signed in and keeps running.", by the one server's org when it has just one.
fn staying(bench: &Workbench) -> String {
    let signed: Vec<&ServerAccountView> = bench.servers.signed_in().collect();
    match signed.as_slice() {
        [server] => {
            let name = match server.orgs.as_slice() {
                [org] => &org.name,
                _ => &server.server_name,
            };
            t!("{name} stays signed in and keeps running.", name = name)
        }
        _ => t!("Your other servers stay signed in and keep running.").to_owned(),
    }
}

/// The company's own sign-in, in its provider's dress where that is one people know.
fn continue_with(
    found: &ServerDiscoveryPreview,
    this: &Entity<Workbench>,
    t: &Tokens,
) -> ui::Button {
    let label = match &found.provider_label {
        Some(provider) => t!("Continue with {name}", name = provider),
        None => t!("Continue").to_owned(),
    };
    let icon = found.provider_label.as_deref().map(provider_icon);
    let microsoft = icon == Some(Icon::Microsoft365);
    let variant = match microsoft {
        true => ui::Variant::Outline,
        false => ui::Variant::Primary,
    };
    ui::Button::new("add-server-go", label, variant)
        .wide()
        .when_some(icon.filter(|_| !microsoft), ui::Button::icon)
        .when(microsoft, |button| {
            button.lead(ui::picture(Icon::Microsoft365, 14., t.text_primary))
        })
        .when(microsoft && t.dark, |button| {
            let paper = gpui_kit::white();
            button
                .solid(paper, paper.opacity(0.92))
                .ink(gpui_kit::black().opacity(0.88))
        })
        .on_click(on(this, |bench, _, cx| bench.go_on_adding_server(cx)))
}

/// A film's stand-in for the card a server's answer brings: what an email found, what a link
/// asks to trust, or the wait on the browser, which no film opens.
#[cfg(feature = "drive")]
pub fn stage_card(
    bench: &mut Workbench,
    card: &str,
    found: ServerDiscoveryPreview,
    cx: &mut Context<Workbench>,
) -> Result<(), String> {
    let step = match card {
        "found" => Step::Found(found),
        "trust" => Step::Trust(found),
        "waiting" => Step::Waiting(Waiting {
            server_id: found.server_id,
            name: found.server_name,
            provider: found.provider_label,
            page: Some(found.app_origin),
            new: false,
            back: None,
        }),
        other => return Err(format!("no server card {other}")),
    };
    bench.overlays.adding_server = Some(AddServer::new(step));
    bench.redraw(PartSet::SIDE | PartSet::STAGE | PartSet::SHELL, cx);
    cx.notify();
    Ok(())
}

/// Ensures an unauthenticated `/v1/auth/config` response claiming an already-signed-in server's
/// `apiOrigin` cannot bypass `Step::Trust` unless the requested origin matches the discovered
/// `api_origin` or `app_origin`.
fn discovered_matches_origin(requested_origin: &str, api_origin: &str, app_origin: &str) -> bool {
    let Ok(requested) = sikemux_accounts::canonical_origin(requested_origin) else {
        return false;
    };
    sikemux_accounts::canonical_origin(api_origin)
        .ok()
        .as_deref()
        == Some(requested.as_str())
        || sikemux_accounts::canonical_origin(app_origin)
            .ok()
            .as_deref()
            == Some(requested.as_str())
}

#[cfg(test)]
mod join_trust_tests {
    use super::discovered_matches_origin;

    #[test]
    fn already_in_join_shortcut_requires_origin_match() {
        let api = "https://api.sikemux.swishx.com";
        let app = "https://app.sikemux.swishx.com";

        assert!(discovered_matches_origin(api, api, app));
        assert!(discovered_matches_origin(
            "HTTPS://API.SIKEMUX.SWISHX.COM:443/",
            api,
            app
        ));
        assert!(discovered_matches_origin(app, api, app));

        // Untrusted origin spoofing an already-signed-in server's apiOrigin/appOrigin must NOT match
        assert!(!discovered_matches_origin("https://evil.example", api, app));
        assert!(!discovered_matches_origin(
            "http://api.sikemux.swishx.com",
            api,
            app
        ));
        assert!(!discovered_matches_origin("https://evil.example", "", ""));
    }

    #[test]
    fn collect_orgs_keeps_primary_self_hosted_org_and_logo_when_device_view_account_is_absent() {
        use sikemux_view::device::{OrgRole, ServerAccountView, ServerOrgView, ServerReach};

        let listed = vec![ServerAccountView {
            server_id: "srv_aae0550a1b664088".into(),
            server_name: "SwishX".into(),
            server_url: "https://api.sikemux.swishx.com".into(),
            app_origin: "https://app.sikemux.swishx.com".into(),
            icon_url: None,
            is_cloud: false,
            primary: true,
            auth_mode: "oidc".into(),
            provider_kind: None,
            provider_label: None,
            status: ServerReach::Connected,
            status_reason: None,
            signed_in: true,
            user_name: Some("Member".into()),
            picture_hash: None,
            pending_approval: false,
            pending_approval_reason: None,
            orgs: vec![ServerOrgView {
                id: "srv_aae0550a1b664088/org_swishx".into(),
                org_id: "org_swishx".into(),
                name: "SwishX".into(),
                role: OrgRole::Member,
                active: true,
                preview: false,
                hidden: false,
                logo: Some("8ca15963-d1ba-4590-892e-db18bce7fac1".into()),
                server_id: "srv_aae0550a1b664088".into(),
                server_name: "SwishX".into(),
                server_reach: ServerReach::Connected,
            }],
        }];

        let orgs = super::collect_orgs(None, &listed);
        assert_eq!(orgs.len(), 1);
        assert_eq!(orgs[0].id, "srv_aae0550a1b664088/org_swishx");
        assert_eq!(
            orgs[0].logo.as_deref(),
            Some("8ca15963-d1ba-4590-892e-db18bce7fac1")
        );
    }

    #[test]
    fn collect_orgs_fills_logo_from_server_view_when_account_snapshot_lacks_it() {
        use sikemux_view::device::{
            AccountInfo, AccountOrg, OrgRole, ServerAccountView, ServerOrgView, ServerReach,
        };

        let account = AccountInfo {
            name: Some("Member".into()),
            email: None,
            picture_hash: None,
            staff: false,
            flags: Vec::new(),
            features: None,
            orgs: vec![AccountOrg {
                id: "srv_aae0550a1b664088/org_swishx".into(),
                name: "SwishX".into(),
                role: OrgRole::Member,
                active: true,
                preview: false,
                hidden: false,
                logo: None,
            }],
            last_fold_id: None,
            pending_approval: false,
            pending_approval_reason: None,
        };
        let listed = vec![ServerAccountView {
            server_id: "srv_aae0550a1b664088".into(),
            server_name: "SwishX".into(),
            server_url: "https://api.sikemux.swishx.com".into(),
            app_origin: "https://app.sikemux.swishx.com".into(),
            icon_url: None,
            is_cloud: false,
            primary: true,
            auth_mode: "oidc".into(),
            provider_kind: None,
            provider_label: None,
            status: ServerReach::Connected,
            status_reason: None,
            signed_in: true,
            user_name: Some("Member".into()),
            picture_hash: None,
            pending_approval: false,
            pending_approval_reason: None,
            orgs: vec![ServerOrgView {
                id: "srv_aae0550a1b664088/org_swishx".into(),
                org_id: "org_swishx".into(),
                name: "SwishX".into(),
                role: OrgRole::Member,
                active: true,
                preview: false,
                hidden: false,
                logo: Some("8ca15963-d1ba-4590-892e-db18bce7fac1".into()),
                server_id: "srv_aae0550a1b664088".into(),
                server_name: "SwishX".into(),
                server_reach: ServerReach::Connected,
            }],
        }];

        let orgs = super::collect_orgs(Some(&account), &listed);
        assert_eq!(orgs.len(), 1);
        assert_eq!(
            orgs[0].logo.as_deref(),
            Some("8ca15963-d1ba-4590-892e-db18bce7fac1")
        );
    }
}
