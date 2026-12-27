//! Sikemux's own links, followed inside this app: `sikemux://agent/<agent>/<session>?project=`
//! takes an agent's chat up again in its project on this host, as the Mac does. Any message
//! can hold one, so a folder that is not already a project is opened only once the person
//! agrees. `sikemux://slice/<card>?repo=<owner/name>`, which a pull request's description
//! holds, opens that slice in the project whose code host repository it names.
//! `sikemux://hosts/<host>` opens the Hosts page on that host, as the notch's alerts do.
//! `sikemux://artifact/<page>` opens an artifact, as its row in Artifacts does, and with
//! `?ask=<ask>` the one that ask links, as its card does.
//! `sikemux://take-over/<ask>` takes over the live browser tab that ask hands over, as its
//! card's Take over does, for the notch.
//! `sikemux://open-ask/<ask>` opens that ask beside its chat, as its card's Open ask does, for the
//! notch.
//! `sikemux://ask/<number>` opens one of the person's asks, as its card on the board does.
//! `sikemux://install-mod?repo=<owner>/<name>` asks the person to install a mod from GitHub.
//! `sikemux://project/<id>` brings forward the project an organization shares under that id, as
//! the web console's Open in Sikemux does.
//! `sikemux://theme?data=<base64url>` asks the person to save and wear a theme from the web editor.
//! `sikemux://server?url=<origin>` asks the person to add a company's own Sikemux server.
//! `sikemux://join#<token>` accepts an org invite on the signed-in account.

use std::path::PathBuf;

use gpui_kit::{App, Context, Entity, Window};
use url::Url;

use crate::core;
use crate::hosts::{HostChoice, Place};
use crate::toast;
use crate::workbench::Workbench;
use sikemux_calls::call;
use sikemux_calls::layout::ActivateProjectParams;
use sikemux_calls::workspace::SessionChoice;

/// An agent's chat a link asks to take up again.
struct Resume {
    provider: String,
    session: String,
    project: PathBuf,
}

fn parse(link: &str) -> Option<Resume> {
    let url = Url::parse(link).ok()?;
    if url.scheme() != "sikemux" || url.host_str() != Some("agent") {
        return None;
    }
    let mut parts = url
        .path_segments()?
        .filter(|part| !part.is_empty())
        .map(|part| {
            percent_encoding::percent_decode_str(part)
                .decode_utf8_lossy()
                .into_owned()
        });
    let (provider, session) = (parts.next()?, parts.next()?);
    let project = url
        .query_pairs()
        .find(|(key, _)| key == "project")
        .map(|(_, value)| PathBuf::from(value.into_owned()))
        .filter(|project| project.is_absolute())?;
    let plain = |text: &str| {
        !text.is_empty()
            && text
                .chars()
                .all(|letter| letter.is_ascii_alphanumeric() || "-_.:".contains(letter))
    };
    (plain(&provider) && plain(&session)).then_some(Resume {
        provider,
        session,
        project,
    })
}

/// The host a `sikemux://hosts/<host>` link names, empty for every host.
fn hosts_link(link: &str) -> Option<String> {
    let url = Url::parse(link).ok()?;
    if url.scheme() != "sikemux" || url.host_str() != Some("hosts") {
        return None;
    }
    let host = url
        .path_segments()
        .and_then(|mut parts| parts.find(|part| !part.is_empty()))
        .map(|part| {
            percent_encoding::percent_decode_str(part)
                .decode_utf8_lossy()
                .into_owned()
        });
    Some(host.unwrap_or_default())
}

/// The artifact a `sikemux://artifact/<page>` link names, and the ask it says links it.
pub(crate) fn artifact_link(link: &str) -> Option<(String, Option<String>)> {
    let url = Url::parse(link).ok()?;
    if url.scheme() != "sikemux" || url.host_str() != Some("artifact") {
        return None;
    }
    let page = url.path_segments()?.find(|part| !part.is_empty())?;
    let ask = url.query_pairs().find(|(key, _)| key == "ask");
    Some((page.to_owned(), ask.map(|(_, ask)| ask.into_owned())))
}

/// The id a `sikemux://<kind>/<id>` link names.
fn id_link(kind: &str, link: &str) -> Option<String> {
    let url = Url::parse(link).ok()?;
    if url.scheme() != "sikemux" || url.host_str() != Some(kind) {
        return None;
    }
    let id = url.path_segments()?.find(|part| !part.is_empty())?;
    Some(
        percent_encoding::percent_decode_str(id)
            .decode_utf8_lossy()
            .into_owned(),
    )
}

/// The invite token a `sikemux://join#<token>` (or `?token=`) link carries.
fn join_link(link: &str) -> Option<String> {
    let url = Url::parse(link).ok()?;
    if url.scheme() != "sikemux" || url.host_str() != Some("join") {
        return None;
    }
    let raw = url
        .fragment()
        .filter(|part| !part.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            url.query_pairs()
                .find(|(key, _)| key == "token")
                .map(|(_, value)| value.into_owned())
        })?;
    crate::pairing::valid_invite_token(&raw).then_some(raw)
}

/// Takes what the system hands this app to open: each `sikemux://` link, such as one clicked
/// in another app, brings the window to the front for it, and files and folders, such as
/// from Finder's Open With, open as `sikemux open` would; a start with nothing to open, as
/// Linux hands over, brings the window forward. What is handed over while the app is still
/// opening waits for its window.
pub fn follow_opened(
    store: Entity<crate::store::AppStore>,
    mut opened: tokio::sync::mpsc::UnboundedReceiver<Vec<String>>,
    cx: &mut App,
) {
    cx.spawn(async move |cx| {
        while let Some(urls) = opened.recv().await {
            let (files, links): (Vec<_>, Vec<_>) =
                urls.into_iter().partition(|url| url.starts_with("file:"));
            let paths: Vec<PathBuf> = files
                .iter()
                .filter_map(|file| Url::parse(file).ok()?.to_file_path().ok())
                .collect();
            let forward = files.is_empty() || !links.is_empty();
            let target = cx.update(|cx| store.read(cx).route_target(None, None, None));
            let Some((_, _, bench)) = target else {
                continue;
            };
            let _ = bench.update(cx, |bench, cx| {
                bench.open_handed_paths(paths, cx);
                for link in links {
                    follow(bench, &link, cx);
                }
                if forward {
                    bench.bring_window_forward(cx);
                }
            });
        }
    })
    .detach();
}

/// Follows a `sikemux://` link. One with nothing after it only brings Sikemux forward. A link
/// this app does not understand goes nowhere, rather than to whichever app the system would
/// pick, and the window says so.
pub fn follow(bench: &mut Workbench, link: &str, cx: &mut Context<Workbench>) {
    if link.trim_end_matches('/') == "sikemux:" {
        return;
    }
    if let Some(id) = crate::opened_task::link(link) {
        return bench.open_task(id, cx);
    }
    if let Some(host) = hosts_link(link) {
        return bench.open_hosts(Some(host).filter(|host| !host.is_empty()), cx);
    }
    if let Some((page, ask)) = artifact_link(link) {
        return match ask.filter(|ask| bench.call_at(ask).is_some()) {
            Some(ask) => bench.open_call_page_on_its_desk(&ask, &page, cx),
            None => bench.open_page(&page, None, bench.target(), cx),
        };
    }
    if let Some(ask) = id_link("open-ask", link) {
        return bench.open_ask(&ask, cx);
    }
    if let Some(ask) = id_link("take-over", link) {
        return bench.take_over_call_tab(&ask, cx);
    }
    if let Some(id) = id_link("project", link) {
        return open_org_project(bench, &id, cx);
    }
    if let Some(token) = join_link(link) {
        return bench.join_org_by_token(token, cx);
    }
    if let Some(repo) = crate::mod_install::link(link) {
        return bench.offer_repo_mod(repo, cx);
    }
    if let Some(origin) = crate::servers::link(link) {
        return bench.offer_server(origin, cx);
    }
    if let Some(theme) = crate::theme_install::link(link) {
        return match theme {
            Ok(theme) => bench.offer_theme(theme, cx),
            Err(error) => bench.notify(
                toast::error(t!(
                    "This theme link couldn't be opened: {error}",
                    error = error
                )),
                cx,
            ),
        };
    }
    let resume = parse(link).filter(|resume| {
        bench
            .launchers()
            .iter()
            .any(|launcher| launcher.provider == resume.provider)
    });
    let Some(resume) = resume else {
        return bench.notify(
            toast::error(t!("Sikemux couldn't open {link}", link = link)),
            cx,
        );
    };
    let open = bench.this_view().and_then(|view| {
        view.chats
            .iter()
            .find(|chat| {
                chat.provider == resume.provider
                    && chat.session_id.as_deref() == Some(resume.session.as_str())
            })
            .map(|chat| chat.agent_id.clone())
    });
    if let Some(agent) = open {
        bench.open_agent(&agent, cx);
        return;
    }
    let known = bench.this_view().is_some_and(|view| {
        view.workspace
            .projects
            .iter()
            .any(|project| project.path == resume.project)
    });
    if known {
        take_up(bench, resume, false, cx);
        return;
    }
    let body = t!(
        "A link asks to resume a chat with {agent} in {folder}, which is not one of your projects.\nThe agent starts there at once and follows the folder's own settings and hooks. Go ahead only if you trust it.",
        agent = bench.agent_name(&resume.provider),
        folder = resume.project.display(),
    );
    let resume = std::rc::Rc::new(resume);
    bench.confirm(
        t!("Open this folder as a project?"),
        body,
        t!("Open project"),
        false,
        move |bench, yes, _: &mut Window, cx| {
            if yes {
                let resume = Resume {
                    provider: resume.provider.clone(),
                    session: resume.session.clone(),
                    project: resume.project.clone(),
                };
                take_up(bench, resume, true, cx);
            }
        },
        cx,
    );
}

/// Brings an organization's project on this host forward, by the id the organization knows it by.
fn open_org_project(bench: &mut Workbench, id: &str, cx: &mut Context<Workbench>) {
    let project = bench
        .projects_at(&Place::This)
        .iter()
        .find(|project| {
            (project.org_project.as_ref()).is_some_and(|link| link.org_project_id == id)
        })
        .map(|project| project.id.clone());
    let Some(project) = project else {
        return bench.notify(
            toast::error(t!(
                "That project isn't in Sikemux on this computer. Sign in with the account that can open it."
            )),
            cx,
        );
    };
    bench.choose_host(HostChoice::This, cx);
    bench.follow_space_of(&project, cx);
    core::Target::here(&bench.asks)
        .call_typed::<call::ActivateProject>(ActivateProjectParams { project });
}

/// Takes the chat up again on this host's core, opening its folder as a project first when
/// asked, then brings its tab forward.
fn take_up(bench: &mut Workbench, resume: Resume, add: bool, cx: &mut Context<Workbench>) {
    let asks = bench.asks.clone();
    let path = resume.project.to_string_lossy().into_owned();
    cx.spawn(async move |bench, cx| {
        if add {
            let Ok(added) = bench.update(cx, |bench, cx| bench.add_project(&path, cx)) else {
                return;
            };
            if added.await.is_none() {
                return;
            }
        }
        let taken = core::Target::here(&asks)
            .request_typed::<call::ResumeSession>(SessionChoice {
                provider: resume.provider.clone(),
                session_id: resume.session.clone(),
                project: path.clone().into(),
                cwd: None,
                title: None,
            })
            .await;
        let _ = bench.update(cx, |bench, cx| match taken {
            Ok(taken) => {
                bench.open_agent(&taken.agent_id, cx);
            }
            Err(error) => bench.notify(
                toast::error(t!("The chat did not open: {error}", error = error)),
                cx,
            ),
        });
    })
    .detach();
}
