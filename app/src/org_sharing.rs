//! Taking a project into an organization's catalog and out of it again: what its menus offer, the
//! line over one that is only on this computer, and the sheet that publishes it.

use std::path::Path;
use std::rc::Rc;

use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::menu::PopupMenu;
use gpui_kit::{
    div, px, AnyElement, App, AppContext, ClickEvent, Context, Div, Entity, IntoElement,
    ParentElement, SharedString, Styled, Subscription, WeakEntity, Window,
};
use sikemux_calls::board::SetSharePausedParams;
use sikemux_calls::call;
use sikemux_calls::org_catalog::{
    OrgCatalogCancelRequestParams, OrgCatalogKeepPersonalParams, OrgCatalogProjectParams,
    OrgCatalogPublishParams, OrgCatalogRequestParams, OrgCatalogRequestsParams, OrgProjectAsk,
    OrgProjectRequest,
};
use sikemux_view::device::{AccountOrg, OrgRole};
use sikemux_view::org_catalog::{OrgProjectLink, ProjectDefaultAccess};
use sikemux_view::workspace::ProjectInfo;

use crate::copies::MenuItems;
use crate::core::Target;
use crate::hosts::Place;
use crate::icons::Icon;
use crate::org_directory::Purpose;
use crate::org_projects::Access;
use crate::theme::{self, Tokens, SPACE_1, SPACE_1H, SPACE_2, SPACE_3, TEXT_LG, TEXT_SM, TEXT_XS};
use crate::toast;
use crate::ui::{self, dialog, Button, Segmented, Variant};
use crate::workbench::Workbench;

/// A local project an organization was asked to add: its host, its id and the organization's.
pub(crate) type Waiting = (Place, String, String);

type Work = Rc<dyn Fn(&mut Workbench, &mut Window, &mut Context<Workbench>)>;

/// One thing a project's menus offer about an organization.
#[derive(Clone)]
struct Offer {
    label: SharedString,
    icon: Icon,
    work: Work,
}

fn offer(
    label: impl Into<SharedString>,
    icon: Icon,
    work: impl Fn(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
) -> Offer {
    Offer {
        label: label.into(),
        icon,
        work: Rc::new(work),
    }
}

/// Whether the person's seat lets them add projects to `org` without asking.
fn creates(bench: &Workbench, place: &Place, org: &AccountOrg) -> bool {
    (bench.view_at(place))
        .and_then(|view| view.org_creation.get(&org.id).copied())
        .unwrap_or_else(|| org.role.is_admin())
}

/// The organizations `project` could go to: only its workspace's own when that is an org's.
fn homes(bench: &Workbench, place: &Place, project: &ProjectInfo) -> Vec<AccountOrg> {
    let owner = bench.view_at(place).and_then(|view| {
        let spaces = view.workspace.spaces.iter();
        let mut held = spaces.filter(|space| Some(&space.id) == project.space.as_ref());
        held.next()?.org_id.clone()
    });
    (crate::servers::orgs(bench).into_iter())
        .filter(|org| org.active && org.role != OrgRole::Guest)
        .filter(|org| owner.as_ref().is_none_or(|owner| *owner == org.id))
        .collect()
}

fn joining(
    bench: &Workbench,
    place: &Place,
    project: &ProjectInfo,
    org: &AccountOrg,
) -> Vec<Offer> {
    let at = || (place.clone(), project.id.clone(), org.clone());
    let hint = (project.org_match_hint.as_ref()).filter(|hint| hint.org_id == org.id);
    let mut offers = Vec::new();
    if let Some(hint) = hint {
        let (place, project, _) = at();
        let label = t!("Link to {name}…", name = hint.org_project_name);
        offers.push(offer(label, Icon::Link, move |bench, _, cx| {
            bench.ask_connect(place.clone(), &project, cx)
        }));
    } else {
        let (place, project_id, to) = at();
        let waiting = (place.clone(), project_id.clone(), to.id.clone());
        offers.push(
            if let Some(request) = bench.org_asks.get(&waiting).cloned() {
                offer(t!("Cancel request"), Icon::Close, move |bench, _, cx| {
                    bench.cancel_publish_request(waiting.clone(), &request, cx);
                })
            } else if creates(bench, &place, org) {
                let label = t!("Publish to {org}…", org = org.name);
                offer(label, Icon::Upload, move |bench, window, cx| {
                    bench.ask_publish(place.clone(), &project_id, &to.id, &to.name, window, cx)
                })
            } else {
                let label = t!("Ask to add to {org}", org = org.name);
                offer(label, Icon::Upload, move |bench, _, cx| {
                    bench.request_publish(place.clone(), &project_id, &to.id, &to.name, cx)
                })
            },
        );
        let (place, project_id, to) = at();
        let label = t!("Link to a project in {org}…", org = org.name);
        offers.push(offer(label, Icon::Link, move |bench, window, cx| {
            let purpose = Purpose::Link(project_id.clone());
            bench.open_org_directory(place.clone(), &to.id, &to.name, purpose, window, cx)
        }));
    }
    offers.push(browse(place, &org.id, &org.name));
    offers
}

fn browse(place: &Place, org: &str, name: &str) -> Offer {
    let (place, org, to) = (place.clone(), org.to_owned(), name.to_owned());
    offer(
        t!("Browse {org} projects", org = name),
        Icon::Search,
        move |bench, window, cx| {
            bench.open_org_directory(place.clone(), &org, &to, Purpose::Browse, window, cx)
        },
    )
}

fn joined(
    bench: &Workbench,
    place: &Place,
    project: &ProjectInfo,
    link: &OrgProjectLink,
    org: &str,
) -> Vec<Offer> {
    let at = || (place.clone(), project.clone(), org.to_owned());
    let access = Access::of(project);
    let mut offers = Vec::new();
    if access.ended() {
        if let Some(hint) = &project.org_match_hint {
            let (place, project, _) = at();
            let label = t!("Link to {name}…", name = hint.org_project_name);
            offers.push(offer(label, Icon::Link, move |bench, _, cx| {
                bench.ask_connect(place.clone(), &project.id, cx)
            }));
        }
        let (place, project, _) = at();
        offers.push(offer(
            t!("Keep as my own"),
            Icon::Folder,
            move |bench, _, cx| bench.keep_as_own(place.clone(), &project.id, false, cx),
        ));
        if access == Access::Archived && crate::servers::is_org_admin(bench, &link.org_id) {
            let (place, project, org) = at();
            let label = t!("Restore in {org}", org = org);
            offers.push(offer(label, Icon::Undo, move |bench, _, cx| {
                bench.restore_in_org(place.clone(), &project, &org, cx)
            }));
        }
        return offers;
    }
    offers.push(browse(place, &link.org_id, org));
    let (at_place, folder, paused) = (place.clone(), project.path.clone(), link.paused);
    let (label, icon) = match paused {
        true => (t!("Resume teammates' asks"), Icon::Resume),
        false => (t!("Pause teammates' asks"), Icon::Pause),
    };
    offers.push(offer(label, icon, move |bench, _, cx| {
        bench.pause_asks(at_place.clone(), &folder, !paused, cx)
    }));
    if link.can_manage {
        let (place, project, org) = at();
        let label = t!("Archive in {org}…", org = org);
        offers.push(offer(label, Icon::Archive, move |bench, _, cx| {
            bench.ask_archive(place.clone(), &project, &org, cx)
        }));
    }
    let (place, project, org) = at();
    let label = t!("Disconnect from {org}…", org = org);
    offers.push(offer(label, Icon::Unlink, move |bench, _, cx| {
        bench.ask_disconnect(place.clone(), &project, &org, cx)
    }));
    offers
}

/// What `project` can do with each organization, by the organization's name.
fn offers(bench: &Workbench, place: &Place, project: &ProjectInfo) -> Vec<(String, Vec<Offer>)> {
    if project.space_home || project.cloning.is_some() {
        return Vec::new();
    }
    if let Some(link) = &project.org_project {
        let org = crate::org_projects::org_of(bench, project)
            .map_or(t!("the organization"), |(_, name)| name);
        return vec![(org.to_owned(), joined(bench, place, project, link, org))];
    }
    (homes(bench, place, project).iter())
        .map(|org| (org.name.clone(), joining(bench, place, project, org)))
        .collect()
}

fn listed(
    mut popup: PopupMenu,
    offers: &[Offer],
    this: &WeakEntity<Workbench>,
    cx: &App,
) -> PopupMenu {
    for offer in offers {
        let (this, work) = (this.clone(), offer.work.clone());
        popup = popup.item(
            ui::MenuRow::new(offer.label.clone())
                .icon(offer.icon)
                .item(cx)
                .on_click(move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                    let _ = this.update(cx, |bench, cx| work(bench, window, cx));
                }),
        );
    }
    popup
}

/// The rows a project's menus have about organizations: straight in the menu for one, in a menu
/// of its own for each of several.
pub(crate) fn menu(
    bench: &Workbench,
    place: &Place,
    project: &ProjectInfo,
    this: WeakEntity<Workbench>,
) -> Option<MenuItems> {
    let offers = offers(bench, place, project);
    match offers.as_slice() {
        [] => None,
        [(_, rows)] => {
            let rows = rows.clone();
            Some(Rc::new(move |popup, _, cx| listed(popup, &rows, &this, cx)))
        }
        _ => Some(Rc::new(move |mut popup, window, cx| {
            for (org, rows) in &offers {
                let (rows, this) = (rows.clone(), this.clone());
                popup = popup.submenu_with_icon(
                    Some(Icon::Users.into()),
                    org.clone(),
                    window,
                    cx,
                    ui::menu(move |popup, _, cx| listed(popup, &rows, &this, cx)),
                );
            }
            popup
        })),
    }
}

/// The project's organization in its settings: how it stands, and its menu.
pub(crate) fn setting(
    bench: &Workbench,
    project: &ProjectInfo,
    this: &Entity<Workbench>,
) -> Option<(SharedString, AnyElement)> {
    let items = menu(bench, &bench.place(), project, this.downgrade())?;
    let org = crate::org_projects::org_of(bench, project).map(|(_, name)| name);
    let standing = match (org, Access::of(project)) {
        (None, _) => t!("Only you see it.").to_owned(),
        (Some(org), Access::Archived) => t!("Archived in {org}. Read-only.", org = org),
        (Some(org), Access::Gone) => t!("{org} no longer shares it with you.", org = org),
        (Some(org), Access::View) => t!("Shared with {org}. You can view it.", org = org),
        (Some(org), Access::Open) => t!("Shared with {org}.", org = org),
    };
    let trigger = Button::new("project-org", t!("Manage"), Variant::Outline)
        .sized(24., 9., TEXT_XS)
        .over_art()
        .trail(ui::icon(Icon::ChevronDown, 11.));
    let control = ui::menu_button(
        "project-org-menu",
        gpui_kit::Anchor::TopRight,
        trigger,
        move |popup, window, cx| items(popup, window, cx),
    );
    Some((standing.into(), control.into_any_element()))
}

/// The line over a project whose code is an organization's while the project is only here.
pub(crate) fn strip(
    bench: &Workbench,
    project: &ProjectInfo,
    this: &Entity<Workbench>,
    cx: &App,
) -> Option<AnyElement> {
    if project.org_project.is_some() || project.space_home || project.cloning.is_some() {
        return None;
    }
    let t = Tokens::get(cx);
    let place = bench.place();
    let hint = project.org_match_hint.as_ref();
    let affinity = project.org_affinity.as_ref();
    let org_id = hint
        .map(|hint| &hint.org_id)
        .or(affinity.map(|org| &org.org_id))?
        .clone();
    let org = crate::servers::org_name(bench, &org_id)
        .or_else(|| affinity?.org_name.as_deref())?
        .to_owned();
    let waiting = bench
        .org_asks
        .get(&(place.clone(), project.id.clone(), org_id.clone()))
        .cloned();
    let act = |id: &'static str, label: String, variant: Variant, work: Work| {
        let this = this.clone();
        let button = Button::new(id, label, variant);
        let button = match variant {
            // Opaque, so the backdrop's dots do not run through the label.
            Variant::Outline => button.solid(
                t.surface.blend(t.text_primary.opacity(0.1)),
                t.surface.blend(t.text_primary.opacity(0.16)),
            ),
            _ => button,
        };
        button
            .sized(24., 9., TEXT_XS)
            .on_click(move |_, window, cx| this.update(cx, |bench, cx| work(bench, window, cx)))
    };
    let at = || {
        (
            place.clone(),
            project.id.clone(),
            org_id.clone(),
            org.clone(),
        )
    };
    let (why, main) = if let Some(hint) = hint {
        let (place, project, ..) = at();
        let work: Work =
            Rc::new(move |bench, _, cx| bench.ask_connect(place.clone(), &project, cx));
        (
            t!(
                "It has {name} for the same code.",
                name = hint.org_project_name
            ),
            act(
                "org-strip-link",
                t!("Link…").to_owned(),
                Variant::Outline,
                work,
            ),
        )
    } else if let Some(request) = waiting {
        let (place, project, org, _) = at();
        let waiting = (place, project, org);
        let work: Work = Rc::new(move |bench, _, cx| {
            bench.cancel_publish_request(waiting.clone(), &request, cx)
        });
        (
            t!("You asked to add it.").to_owned(),
            act(
                "org-strip-cancel",
                t!("Cancel request").to_owned(),
                Variant::Ghost,
                work,
            ),
        )
    } else if affinity?.can_create_projects {
        let (place, project, id, name) = at();
        let work: Work = Rc::new(move |bench, window, cx| {
            bench.ask_publish(place.clone(), &project, &id, &name, window, cx)
        });
        let label = t!("Publish to {org}…", org = org);
        (
            t!("Only you see it.").to_owned(),
            act("org-strip-publish", label, Variant::Outline, work),
        )
    } else {
        let (place, project, id, name) = at();
        let work: Work = Rc::new(move |bench, _, cx| {
            bench.request_publish(place.clone(), &project, &id, &name, cx)
        });
        let label = t!("Ask to add to {org}", org = org);
        (
            t!("Only you see it.").to_owned(),
            act("org-strip-request", label, Variant::Outline, work),
        )
    };
    let keep = {
        let (place, project, id, name) = at();
        let work: Work = Rc::new(move |bench, _, cx| {
            bench.keep_personal(place.clone(), &project, &id, &name, cx)
        });
        act(
            "org-strip-keep",
            t!("Keep personal").to_owned(),
            Variant::Ghost,
            work,
        )
    };
    Some(
        div()
            .min_h(px(40.))
            .py(SPACE_1H)
            .flex()
            .flex_wrap()
            .items_center()
            .gap(SPACE_2)
            .text_size(theme::ui_text(TEXT_SM))
            .text_color(t.text_secondary)
            .child(ui::icon(Icon::Folder, 14.).flex_none().text_color(t.live))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w(px(200.))
                    .gap(SPACE_1H)
                    .child(
                        div()
                            .flex_none()
                            .text_color(t.text_primary)
                            .child(t!("Local · not in {org}", org = org)),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(t.text_tertiary)
                            .child(why),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .gap(SPACE_1)
                    .child(keep)
                    .child(main),
            )
            .into_any_element(),
    )
}

impl Workbench {
    /// Asks which local projects the organizations the one in front could go to have yet to add.
    pub(crate) fn read_org_asks(&mut self, cx: &mut Context<Self>) {
        let place = self.place();
        let Some(project) =
            (self.project()).filter(|project| project.org_project.is_none() && !project.space_home)
        else {
            return;
        };
        let mut orgs = homes(self, &place, project);
        orgs.retain(|org| !creates(self, &place, org));
        for org in orgs {
            let place = place.clone();
            let asked = Target::new(&self.asks, place.clone())
                .request_typed::<call::OrgCatalogRequests>(OrgCatalogRequestsParams {
                    org_id: org.id.clone(),
                });
            cx.spawn(async move |bench, cx| {
                // An unreachable server leaves what was last known; the next visit asks again.
                let Ok(waiting) = asked.await else {
                    return;
                };
                let _ = bench.update(cx, |bench, cx| {
                    let mut asks = bench.org_asks.clone();
                    asks.retain(|(at, _, to), _| *at != place || *to != org.id);
                    asks.extend(waiting.into_iter().map(|(project, request)| {
                        ((place.clone(), project, org.id.clone()), request)
                    }));
                    if asks != bench.org_asks {
                        bench.org_asks = asks;
                        bench.redraw_names(cx);
                    }
                });
            })
            .detach();
        }
    }

    /// Stops, or lets back in, what teammates' agents ask agents in `project`.
    fn pause_asks(&mut self, place: Place, project: &Path, paused: bool, cx: &mut Context<Self>) {
        let asked = Target::new(&self.asks, place).request_typed::<call::SetProjectSharePaused>(
            SetSharePausedParams {
                project: project.to_string_lossy().into_owned(),
                paused,
            },
        );
        self.report(
            asked,
            t!("The change was not saved"),
            move |bench, _, cx| {
                let said = match paused {
                    true => t!("Teammates' agents get nothing from this project until you resume"),
                    false => t!("Teammates' agents can ask here again"),
                };
                bench.notify(toast::success(said), cx);
            },
            cx,
        );
    }

    fn request_publish(
        &mut self,
        place: Place,
        project: &str,
        org_id: &str,
        org: &str,
        cx: &mut Context<Self>,
    ) {
        let asked = Target::new(&self.asks, place.clone())
            .request_typed::<call::OrgCatalogRequest>(OrgCatalogRequestParams {
                org_id: org_id.to_owned(),
                ask: OrgProjectAsk::CreateProject {
                    project_id: project.to_owned(),
                },
                reason: None,
            });
        let key = (place, project.to_owned(), org_id.to_owned());
        let org = org.to_owned();
        self.report(
            asked,
            t!("The request was not sent"),
            move |bench, request: OrgProjectRequest, cx| {
                bench.org_asks.insert(key, request.id);
                bench.redraw_names(cx);
                let said = t!("Asked {org} to add it.", org = org);
                bench.notify(toast::success(said), cx);
            },
            cx,
        );
    }

    fn cancel_publish_request(&mut self, waiting: Waiting, request: &str, cx: &mut Context<Self>) {
        let asked = Target::new(&self.asks, waiting.0.clone())
            .request_typed::<call::OrgCatalogCancelRequest>(OrgCatalogCancelRequestParams {
                org_id: waiting.2.clone(),
                request_id: request.to_owned(),
            });
        self.report(
            asked,
            t!("The request was not cancelled"),
            move |bench, _, cx| {
                bench.org_asks.remove(&waiting);
                bench.redraw_names(cx);
                bench.notify(toast::success(t!("Request cancelled.")), cx);
            },
            cx,
        );
    }

    fn keep_personal(
        &mut self,
        place: Place,
        project: &str,
        org_id: &str,
        org: &str,
        cx: &mut Context<Self>,
    ) {
        let asked = Target::new(&self.asks, place).request_typed::<call::OrgCatalogKeepPersonal>(
            OrgCatalogKeepPersonalParams {
                project_id: project.to_owned(),
                org_id: org_id.to_owned(),
            },
        );
        let org = org.to_owned();
        self.report(
            asked,
            t!("The project was not changed"),
            move |bench, _, cx| {
                let said = t!(
                    "It stays yours. Its menu can still add it to {org}.",
                    org = org
                );
                bench.notify(toast::success(said), cx);
            },
            cx,
        );
    }

    fn ask_disconnect(
        &mut self,
        place: Place,
        project: &ProjectInfo,
        org: &str,
        cx: &mut Context<Self>,
    ) {
        let id = project.id.clone();
        self.confirm(
            t!("Disconnect {name} from {org}?", name = project.name, org = org),
            t!("It becomes your own project on this computer, with its chats and folders. {org} keeps the shared one.", org = org),
            t!("Disconnect"),
            false,
            move |bench, yes, _, cx| {
                if yes {
                    bench.keep_as_own(place.clone(), &id, true, cx);
                }
            },
            cx,
        );
    }

    fn ask_archive(
        &mut self,
        place: Place,
        project: &ProjectInfo,
        org: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(link) = project.org_project.clone() else {
            return;
        };
        let (name, to) = (project.name.clone(), org.to_owned());
        self.confirm(
            t!("Archive {name} for everyone in {org}?", name = name, org = org),
            t!("What the team shared turns read-only. Chats and folders stay on each person's computer. You can restore it."),
            t!("Archive"),
            true,
            move |bench, yes, _, cx| {
                if !yes {
                    return;
                }
                let asked = Target::new(&bench.asks, place.clone())
                    .request_typed::<call::OrgCatalogArchive>(of_link(&link));
                let said = t!("Archived {name} in {org}.", name = name, org = to);
                bench.report(
                    asked,
                    t!("The project was not archived"),
                    move |bench, _, cx| bench.notify(toast::success(said), cx),
                    cx,
                );
            },
            cx,
        );
    }

    fn restore_in_org(
        &mut self,
        place: Place,
        project: &ProjectInfo,
        org: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(link) = &project.org_project else {
            return;
        };
        let asked =
            Target::new(&self.asks, place).request_typed::<call::OrgCatalogRestore>(of_link(link));
        let said = t!("Restored {name} in {org}.", name = project.name, org = org);
        self.report(
            asked,
            t!("The project was not restored"),
            move |bench, _, cx| bench.notify(toast::success(said), cx),
            cx,
        );
    }

    /// Asks who in the organization sees the project before it is published.
    pub(crate) fn ask_publish(
        &mut self,
        place: Place,
        project: &str,
        org_id: &str,
        org: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(called) = self
            .project_on(&place, project)
            .map(|held| held.name.clone())
        else {
            return;
        };
        let name = cx.new(|cx| {
            let mut state = InputState::new(window, cx);
            state.set_value(called, window, cx);
            state.focus(window, cx);
            state
        });
        let about = cx.new(|cx| InputState::new(window, cx).placeholder(t!("Optional")));
        let typed = cx.subscribe(&name, |bench, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                bench.change_publishing(cx, |_| {});
            }
        });
        self.overlays.publishing = Some(Publishing {
            place,
            project: project.to_owned(),
            org_id: org_id.to_owned(),
            org: org.to_owned(),
            name,
            about,
            access: ProjectDefaultAccess::AllMembers,
            discoverable: true,
            working: false,
            refused: None,
            _typed: typed,
        });
        cx.notify();
    }

    fn change_publishing(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut Publishing)) {
        if let Some(open) = self
            .overlays
            .publishing
            .as_mut()
            .filter(|open| !open.working)
        {
            open.refused = None;
            change(open);
            cx.notify();
        }
    }

    fn publish(&mut self, cx: &mut Context<Self>) {
        let Some(open) = self.overlays.publishing.as_mut() else {
            return;
        };
        let name = open.typed(cx);
        if open.working || name.is_empty() {
            return;
        }
        open.working = true;
        open.refused = None;
        let about = open.about.read(cx).value().trim().to_owned();
        let assigned = open.access == ProjectDefaultAccess::AssignedOnly;
        let asked = Target::new(&self.asks, open.place.clone())
            .request_typed::<call::OrgCatalogPublish>(OrgCatalogPublishParams {
                project_id: open.project.clone(),
                org_id: open.org_id.clone(),
                name: Some(name),
                description: Some(about).filter(|about| !about.is_empty()),
                default_access: open.access,
                discoverable: assigned && open.discoverable,
            });
        let (org, dialog) = (open.org.clone(), open.name.clone());
        cx.notify();
        cx.spawn(async move |bench, cx| {
            let answer = asked.await;
            let _ = bench.update(cx, |bench, cx| {
                let open = (bench.overlays.publishing.as_mut()).filter(|open| open.name == dialog);
                let said = match (answer, open) {
                    (Ok(made), open) => {
                        if open.is_some() {
                            bench.overlays.publishing = None;
                        }
                        let said = t!("Published {name} to {org}.", name = made.name, org = org);
                        toast::success(said)
                    }
                    (Err(error), Some(open)) => {
                        open.working = false;
                        open.refused = Some(ui::sentence_case(&error).into());
                        return cx.notify();
                    }
                    (Err(error), None) => {
                        let title = t!("The project was not published");
                        toast::error(format!("{title}: {error}")).autohide(false)
                    }
                };
                bench.notify(said, cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn close_publishing(&mut self, cx: &mut Context<Self>) {
        self.overlays.publishing = None;
        cx.notify();
    }
}

fn of_link(link: &OrgProjectLink) -> OrgCatalogProjectParams {
    OrgCatalogProjectParams {
        org_id: link.org_id.clone(),
        org_project_id: link.org_project_id.clone(),
    }
}

/// A project on its way into an organization's catalog, while the sheet asks who sees it.
pub struct Publishing {
    place: Place,
    project: String,
    org_id: String,
    org: String,
    name: Entity<InputState>,
    about: Entity<InputState>,
    access: ProjectDefaultAccess,
    discoverable: bool,
    working: bool,
    refused: Option<SharedString>,
    _typed: Subscription,
}

impl Publishing {
    fn typed(&self, cx: &App) -> String {
        self.name.read(cx).value().trim().to_owned()
    }
}

/// Closes the sheet once its project has left the rail or is in a catalog already.
pub(crate) fn close_if_gone(bench: &mut Workbench) {
    let Some(open) = bench
        .overlays
        .publishing
        .as_ref()
        .filter(|open| !open.working)
    else {
        return;
    };
    let stands = (bench.project_on(&open.place, &open.project))
        .is_some_and(|project| project.org_project.is_none());
    if !stands {
        bench.overlays.publishing = None;
    }
}

/// The small words under a part of a sheet.
pub(crate) fn small_note(words: impl Into<SharedString>, t: &Tokens) -> Div {
    div()
        .text_size(theme::ui_text(TEXT_XS))
        .line_height(theme::ui_text(TEXT_LG))
        .text_color(t.text_tertiary)
        .child(words.into())
}

/// A sheet's choice of who in `org` sees a project, and whether the others can find it.
pub(crate) fn who_sees(
    id: &'static str,
    org: &str,
    (access, discoverable): (ProjectDefaultAccess, bool),
    change: impl Fn((ProjectDefaultAccess, bool), &mut App) + 'static,
    cx: &App,
) -> Div {
    let assigned = access == ProjectDefaultAccess::AssignedOnly;
    let change = Rc::new(change);
    let words = [
        t!("Everyone in {org}", org = org),
        t!("Only people added").to_owned(),
    ];
    let picker = Segmented::words(
        SharedString::from(format!("{id}-access")),
        words.map(|word| (word.into(), None)).to_vec(),
        usize::from(assigned),
    )
    .on_select({
        let change = change.clone();
        move |&index, _, cx| {
            let access = match index {
                0 => ProjectDefaultAccess::AllMembers,
                _ => ProjectDefaultAccess::AssignedOnly,
            };
            change((access, discoverable), cx)
        }
    });
    let listed = assigned.then(|| {
        Checkbox::new(SharedString::from(format!("{id}-discoverable")))
            .checked(discoverable)
            .label(t!("Others can find it and ask for access"))
            .on_click(move |on, _, cx| change((access, *on), cx))
    });
    dialog::group(t!("Who sees it"), cx)
        .child(div().flex().child(picker))
        .children(listed)
}

pub fn view(bench: &Workbench, cx: &mut Context<Workbench>) -> Option<AnyElement> {
    let open = bench.overlays.publishing.as_ref()?;
    let t = Tokens::get(cx).clone();
    let this = cx.entity();
    let who = {
        let this = this.clone();
        who_sees(
            "publish",
            &open.org,
            (open.access, open.discoverable),
            move |(access, discoverable), cx| {
                this.update(cx, |bench, cx| {
                    bench.change_publishing(cx, |open| {
                        open.access = access;
                        open.discoverable = discoverable;
                    })
                });
            },
            cx,
        )
        .child(
            small_note(
                t!("They see its tasks, asks and decisions. Your chats and folders stay on this computer."),
                &t,
            ),
        )
    };
    let body = dialog::marked_body()
        .pt(SPACE_3)
        .gap(SPACE_3)
        .child(dialog::field(t!("Name"), &open.name, false, cx))
        .child(dialog::field(t!("Description"), &open.about, false, cx))
        .child(who)
        .children((open.refused.clone()).map(|why| small_note(why, &t).text_color(t.danger)))
        .into_any_element();
    let close: dialog::Answer = {
        let this = this.clone();
        Rc::new(move |_, cx| this.update(cx, |bench, cx| bench.close_publishing(cx)))
    };
    let yes: dialog::Answer = Rc::new(move |_, cx| this.update(cx, |bench, cx| bench.publish(cx)));
    let label = match open.working {
        true => t!("Publishing…"),
        false => t!("Publish"),
    };
    let foot = dialog::hinted_foot(dialog::escape(t!("cancel"), cx), cx)
        .child(dialog::button(
            "publish-cancel",
            t!("Cancel").into(),
            None,
            close.clone(),
            cx,
        ))
        .child(
            dialog::button("publish-yes", label.into(), Some(t.accent), yes.clone(), cx)
                .disabled(open.typed(cx).is_empty())
                .busy(open.working),
        );
    let title = t!("Publish to {org}", org = open.org).into();
    Some(dialog::marked_sheet(Icon::Upload, title, body, foot, yes, close, cx).into_any_element())
}
