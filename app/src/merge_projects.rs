//! Folding projects that are really a part of another one into it: the quiet line that offers it,
//! the sheet that asks which, and the way back.

use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::{
    div, px, AnyElement, App, Context, Entity, FontWeight, InteractiveElement, IntoElement,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, Window,
};
use sikemux_calls::call;
use sikemux_calls::merge_projects::{
    MergePreview, MergeProjectsParams, MergeProjectsResult, MergeSource, UndoProjectMergeParams,
};
use sikemux_calls::workspace::{AttachProjectRepoParams, UpdateProjectParams};
use sikemux_view::org_catalog::{OrgProjectLink, OrgSyncState};
use sikemux_view::workspace::ProjectInfo;

use crate::copies::MenuItems;
use crate::core::Target;
use crate::hosts::Place;
use crate::icons::Icon;
use crate::org_projects::{check_list, check_row};
use crate::rail::Rail;
use crate::theme::{self, Tokens, SPACE_2, SPACE_3, TEXT_2XS_H, TEXT_SM, TEXT_XS};
use crate::toast;
use crate::ui::{self, dialog, Button, IconButton, Variant};
use crate::workbench::Workbench;

/// The projects being folded into another one, while the sheet asking is open.
pub struct Merging {
    place: Place,
    target: String,
    /// Id and name of each project offered.
    offered: Vec<(String, String)>,
    picked: BTreeSet<String>,
    /// What each project holds, as the core counts it.
    held: HashMap<String, MergeSource>,
    refusal: Option<String>,
    counting: bool,
    merging: bool,
    folder: Option<Folder>,
}

/// A folder being attached that is a project already.
struct Folder {
    path: PathBuf,
    name: String,
    merge: bool,
}

impl Merging {
    fn params(&self, stop_chief: bool) -> MergeProjectsParams {
        MergeProjectsParams {
            target_project_id: self.target.clone(),
            source_project_ids: self.picked.iter().cloned().collect(),
            stop_chief,
        }
    }

    fn sources(&self) -> impl Iterator<Item = &MergeSource> {
        self.picked.iter().filter_map(|id| self.held.get(id))
    }

    fn chief_working(&self) -> Option<&MergeSource> {
        self.sources().find(|source| source.chief_working)
    }
}

/// Whether the core would fold `source` into `target`: a project everyone in an org has stays
/// where it is, one that has left its org takes nothing in and only goes back there, and code
/// that belongs to one org never lands in another's project.
fn can_join(source: &ProjectInfo, target: &ProjectInfo) -> bool {
    let active = |link: &OrgProjectLink| link.org_sync_state == OrgSyncState::Active;
    let into = target.org_project.as_ref();
    let from = source.org_project.as_ref();
    let owner = (source.org_match_hint.as_ref().map(|hint| &hint.org_id))
        .or_else(|| source.org_affinity.as_ref().map(|org| &org.org_id));
    into.is_none_or(|into| active(into) && owner.is_none_or(|owner| *owner == into.org_id))
        && from
            .is_none_or(|from| !active(from) && into.is_some_and(|into| into.org_id == from.org_id))
}

/// The projects that are also repositories of `project` and could be folded into it, unless
/// they are to stay separate.
fn duplicates(bench: &Workbench, project: &ProjectInfo) -> Vec<(String, String)> {
    let mut found: Vec<(String, String)> = Vec::new();
    for hint in project
        .repos
        .iter()
        .filter_map(|r| r.existing_project.as_ref())
    {
        let kept = project.kept_separate.contains(&hint.project_id);
        let joins = (bench.project_on(&bench.place(), &hint.project_id))
            .is_some_and(|source| can_join(source, project));
        if !kept && joins && found.iter().all(|(id, _)| *id != hint.project_id) {
            found.push((hint.project_id.clone(), hint.project_name.clone()));
        }
    }
    found
}

/// Says some of the project's repositories are projects of their own too, and offers to fold
/// them in. Pointing at it lights their rows in the rail.
pub(crate) fn duplicate_line(
    bench: &Workbench,
    project: &ProjectInfo,
    this: &Entity<Workbench>,
    cx: &App,
) -> Option<AnyElement> {
    let found = duplicates(bench, project);
    let words = match found.as_slice() {
        [] => return None,
        [(_, name)] => t!("{name} is also a project in the rail.", name = name),
        many => t!(
            "{count} repos here are also projects in the rail.",
            count = many.len()
        ),
    };
    let label = match found.len() {
        1 => t!("Merge it…").to_owned(),
        count => t!("Merge all {count}…", count = count),
    };
    let t = Tokens::get(cx);
    let place = bench.place();
    let ids: Vec<String> = found.iter().map(|(id, _)| id.clone()).collect();
    let (pointed, asked, kept) = (this.clone(), this.clone(), this.clone());
    let (into, keeper) = (project.id.clone(), project.id.clone());
    let separate: Vec<String> = (project.kept_separate.iter())
        .chain(&ids)
        .cloned()
        .collect();
    Some(
        div()
            .id("duplicate-projects")
            .h(px(35.))
            .flex()
            .items_center()
            .gap(SPACE_2)
            .on_hover(move |over, _, cx| {
                let lit = if *over { ids.clone() } else { Vec::new() };
                pointed.update(cx, |bench, cx| bench.light_projects(lit, cx));
            })
            .child(ui::icon(Icon::Merge, 14.).text_color(t.accent))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(theme::ui_text(TEXT_XS))
                    .text_color(t.text_secondary)
                    .child(words),
            )
            .child(
                Button::new("duplicates-merge", label, Variant::Outline)
                    .sized(24., 9., TEXT_2XS_H)
                    .on_click(move |_, _, cx| {
                        let (place, found) = (place.clone(), found.clone());
                        asked.update(cx, |bench, cx| bench.ask_merge(place, &into, found, cx));
                    }),
            )
            .child(
                IconButton::new("duplicates-keep", Icon::Close, t!("Keep separate"))
                    .small()
                    .on_click(move |_, _, cx| {
                        let separate = separate.clone();
                        kept.update(cx, |bench, cx| bench.keep_separate(&keeper, separate, cx));
                    }),
            )
            .into_any_element(),
    )
}

/// The menu rows that fold the project in front at `place` into another: one for each project
/// that lists it as a repository, then a menu of the others in its Space.
pub(crate) fn merge_menus(
    bench: &Workbench,
    place: &Place,
    source: &str,
    cx: &Context<Workbench>,
) -> (Option<MenuItems>, Option<MenuItems>) {
    let Some(projects) = bench.view_at(place).map(|view| &view.workspace.projects) else {
        return (None, None);
    };
    let Some(source) = (projects.iter())
        .find(|project| project.id == source && !project.space_home && project.cloning.is_none())
    else {
        return (None, None);
    };
    let (hosts, others): (Vec<_>, Vec<_>) = (projects.iter())
        .filter(|other| {
            other.id != source.id
                && !other.space_home
                && other.cloning.is_none()
                && can_join(source, other)
        })
        .partition(|other| {
            (other
                .repos
                .iter()
                .filter_map(|repo| repo.existing_project.as_ref()))
            .any(|hint| hint.project_id == source.id)
        });
    let rows = |into: Vec<&ProjectInfo>, icon, label: fn(&str) -> String| -> Option<MenuItems> {
        if into.is_empty() {
            return None;
        }
        let into: Vec<_> = (into.iter())
            .map(|project| (project.id.clone(), label(&project.name)))
            .collect();
        let (this, place) = (cx.weak_entity(), place.clone());
        let offered = vec![(source.id.clone(), source.name.clone())];
        Some(Rc::new(move |mut popup, _, cx| {
            for (id, label) in &into {
                let (this, place, offered, id) =
                    (this.clone(), place.clone(), offered.clone(), id.clone());
                popup = popup.item(
                    ui::MenuRow::new(label.clone())
                        .icon(icon)
                        .item(cx)
                        .on_click(move |_, _, cx| {
                            let (place, offered) = (place.clone(), offered.clone());
                            let _ = this
                                .update(cx, |bench, cx| bench.ask_merge(place, &id, offered, cx));
                        }),
                );
            }
            popup
        }))
    };
    let joins = rows(hosts, Icon::Merge, |name| {
        t!("Merge into {name}…", name = name)
    });
    let nearby = (others.into_iter())
        .filter(|other| other.space == source.space)
        .collect();
    let submenu = rows(nearby, Icon::Folder, str::to_owned).filter(|_| joins.is_none());
    (joins, submenu)
}

impl Workbench {
    fn light_projects(&mut self, lit: Vec<String>, cx: &mut Context<Self>) {
        if self.rails.lit != lit {
            self.rails.lit = lit;
            self.redraw_rail(Rail::Side, cx);
        }
    }

    fn keep_separate(&mut self, project: &str, separate: Vec<String>, cx: &mut Context<Self>) {
        self.light_projects(Vec::new(), cx);
        let asked =
            self.target()
                .request_typed::<call::UpdateProject>(UpdateProjectParams::kept_separate(
                    project, separate,
                ));
        self.report(
            asked,
            t!("The projects were not kept separate"),
            |bench, _, cx| {
                let said = t!("Kept separate. Right-click a project to merge it later.");
                bench.notify(toast::success(said), cx);
            },
            cx,
        );
    }

    /// Asks which of `offered` to fold into the project `target`; all of them to begin with.
    pub(crate) fn ask_merge(
        &mut self,
        place: Place,
        target: &str,
        offered: Vec<(String, String)>,
        cx: &mut Context<Self>,
    ) {
        self.open_merge(place, target, offered, None, cx);
    }

    /// Asks whether the project at `path` joins `target` or only its repository does. False when
    /// no project that could join is there.
    pub(crate) fn ask_attach_project(
        &mut self,
        place: &Place,
        target: &str,
        path: &std::path::Path,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(found) = (self.view_at(place))
            .and_then(|view| {
                let projects = &view.workspace.projects;
                let into = projects.iter().find(|project| project.id == target)?;
                (projects.iter())
                    .find(|project| project.path == path && project.id != target)
                    .filter(|project| can_join(project, into))
            })
            .filter(|project| !project.space_home)
        else {
            return false;
        };
        let folder = Folder {
            path: path.to_owned(),
            name: found.name.clone(),
            merge: true,
        };
        let offered = vec![(found.id.clone(), found.name.clone())];
        self.open_merge(place.clone(), target, offered, Some(folder), cx);
        true
    }

    fn open_merge(
        &mut self,
        place: Place,
        target: &str,
        offered: Vec<(String, String)>,
        folder: Option<Folder>,
        cx: &mut Context<Self>,
    ) {
        self.overlays.merging_projects = Some(Merging {
            place,
            target: target.to_owned(),
            picked: offered.iter().map(|(id, _)| id.clone()).collect(),
            offered,
            held: HashMap::new(),
            refusal: None,
            counting: false,
            merging: false,
            folder,
        });
        self.count_merge(cx);
        cx.notify();
    }

    /// Asks the core what the ticked projects hold and whether they can be merged.
    fn count_merge(&mut self, cx: &mut Context<Self>) {
        let Some(merging) = self.overlays.merging_projects.as_mut() else {
            return;
        };
        if merging.picked.is_empty() || merging.counting || merging.merging {
            return;
        }
        merging.counting = true;
        let params = merging.params(false);
        let (target, asked_for) = (merging.target.clone(), merging.picked.clone());
        let asked = Target::new(&self.asks, merging.place.clone())
            .request_typed::<call::PreviewMergeProjects>(params);
        cx.spawn(async move |bench, cx| {
            let answer: Result<MergePreview, String> = asked.await;
            let _ = bench.update(cx, |bench, cx| {
                let Some(merging) = (bench.overlays.merging_projects.as_mut())
                    .filter(|merging| merging.target == target)
                else {
                    return;
                };
                merging.counting = false;
                match answer {
                    Ok(preview) => {
                        merging.refusal = preview.refusal;
                        for source in preview.sources {
                            merging.held.insert(source.project_id.clone(), source);
                        }
                    }
                    Err(error) => merging.refusal = Some(error),
                }
                if merging.picked != asked_for {
                    bench.count_merge(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Counts again while the sheet waits on a chief that is mid-turn, as the core's view moves.
    pub(crate) fn follow_merge(&mut self, cx: &mut Context<Self>) {
        let waiting = (self.overlays.merging_projects.as_ref())
            .is_some_and(|merging| merging.chief_working().is_some());
        if waiting {
            self.count_merge(cx);
        }
    }

    fn close_merge(&mut self, cx: &mut Context<Self>) {
        self.overlays.merging_projects = None;
        cx.notify();
    }

    fn merge_picked(&mut self, cx: &mut Context<Self>) {
        let Some(merging) = self.overlays.merging_projects.as_mut() else {
            return;
        };
        if merging.merging {
            return;
        }
        if let Some(folder) = (merging.folder.as_ref()).filter(|folder| !folder.merge) {
            let (place, path) = (merging.place.clone(), folder.path.clone());
            let (target, name) = (merging.target.clone(), folder.name.clone());
            self.close_merge(cx);
            return self.attach_only(place, target, path, name, cx);
        }
        if merging.picked.is_empty() || merging.refusal.is_some() {
            return;
        }
        merging.merging = true;
        let attached = merging.folder.is_some();
        let place = merging.place.clone();
        let asked = Target::new(&self.asks, place.clone()).request_typed::<call::MergeProjects>(
            merging.params(merging.chief_working().is_some()),
        );
        cx.notify();
        cx.spawn(async move |bench, cx| {
            let answer: Result<MergeProjectsResult, String> = asked.await;
            let _ = bench.update(cx, |bench, cx| match answer {
                Ok(merged) => {
                    bench.close_merge(cx);
                    bench.light_projects(Vec::new(), cx);
                    bench.refresh_git_repos(cx);
                    bench.say_merged(place, merged, attached, cx);
                }
                Err(error) => {
                    if let Some(merging) = bench.overlays.merging_projects.as_mut() {
                        merging.merging = false;
                    }
                    let said = t!("Not merged: {error}", error = error);
                    bench.notify(toast::error(said).autohide(false), cx);
                    bench.count_merge(cx);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn attach_only(
        &mut self,
        place: Place,
        project: String,
        path: PathBuf,
        name: String,
        cx: &mut Context<Self>,
    ) {
        let asked = Target::new(&self.asks, place).request_typed::<call::AttachProjectRepo>(
            AttachProjectRepoParams {
                project_id: project,
                path,
                name: None,
                primary: false,
            },
        );
        self.report(
            asked,
            t!("Not attached"),
            move |bench, _, cx| {
                let said = t!(
                    "Attached {name}. It stays its own project too.",
                    name = name
                );
                bench.notify(toast::success(said), cx);
            },
            cx,
        );
    }

    /// Says what was merged, with Undo for as long as the core can take it back.
    fn say_merged(
        &self,
        place: Place,
        merged: MergeProjectsResult,
        attached: bool,
        cx: &mut Context<Self>,
    ) {
        struct Merged;
        let into = &merged.project.name;
        let said = match merged.merged.as_slice() {
            [only] if attached => t!("Attached {name} and merged its project", name = only),
            [only] => t!("Merged {name} into {project}", name = only, project = into),
            many => t!(
                "Merged {count} projects into {project}",
                count = many.len(),
                project = into
            ),
        };
        let now = chrono::Utc::now().timestamp_millis().unsigned_abs();
        let left = Duration::from_millis(merged.undo_until.saturating_sub(now));
        let this = cx.weak_entity();
        let undo = toast::undoable(said, move |_, cx| {
            let (place, merge_id) = (place.clone(), merged.merge_id.clone());
            let _ = this.update(cx, |bench, cx| {
                let asked = Target::new(&bench.asks, place)
                    .request_typed::<call::UndoProjectMerge>(UndoProjectMergeParams { merge_id });
                bench.report(
                    asked,
                    t!("The merge was not undone"),
                    |bench, (), cx| {
                        bench.refresh_git_repos(cx);
                        let said = t!("Undone. Everything is back where it was.");
                        bench.notify(toast::success(said), cx);
                    },
                    cx,
                );
            });
        });
        self.notify_for::<Merged>(undo, left, cx);
    }
}

/// "2 chats, 12 tasks, 8 notes", leaving out what there is none of.
fn counted(source: &MergeSource) -> Option<String> {
    let parts: Vec<String> = [
        match source.chats {
            0 => None,
            1 => Some(t!("1 chat").to_owned()),
            count => Some(t!("{count} chats", count = count)),
        },
        match source.tasks {
            0 => None,
            1 => Some(t!("1 task").to_owned()),
            count => Some(t!("{count} tasks", count = count)),
        },
        match source.notes + source.decisions {
            0 => None,
            1 => Some(t!("1 note").to_owned()),
            count => Some(t!("{count} notes", count = count)),
        },
    ]
    .into_iter()
    .flatten()
    .collect();
    (!parts.is_empty()).then(|| parts.join(", "))
}

/// What else the person should know before merging, a sentence each.
fn notes(bench: &Workbench, merging: &Merging, target: &ProjectInfo) -> String {
    let name = &target.name;
    let mut said = vec![match merging.picked.len() {
        1 => t!(
            "It leaves the rail, and everything in it moves to **{name}**. No folder moves.",
            name = name
        ),
        _ => t!(
            "They leave the rail, and everything in them moves to **{name}**. No folder moves.",
            name = name
        ),
    }];
    match merging
        .sources()
        .map(|source| source.working)
        .sum::<usize>()
    {
        0 => {}
        1 => said.push(t!("The agent that's working isn't interrupted.").to_owned()),
        _ => said.push(t!("The agents that are working aren't interrupted.").to_owned()),
    }
    for source in merging.sources().filter(|source| source.chief_steps_down) {
        said.push(t!(
            "**{name}'s @Chief becomes a normal chat**, because a project has one.",
            name = source.name
        ));
    }
    if let Some(source) = merging.chief_working() {
        said.push(t!(
            "**{name}'s @Chief is mid-turn.** Merge once it's done, or stop it now.",
            name = source.name
        ));
    }
    if let Some((_, org)) = crate::org_projects::org_of(bench, target) {
        said.push(match merging.picked.len() {
            1 => t!(
                "Everyone in {org} who's in **{name}** will see its tasks, decisions and memory.",
                org = org,
                name = name
            ),
            _ => t!(
                "Everyone in {org} who's in **{name}** will see their tasks, decisions and memory.",
                org = org,
                name = name
            ),
        });
    }
    said.join(" ")
}

pub fn view(bench: &Workbench, cx: &mut Context<Workbench>) -> Option<AnyElement> {
    let merging = bench.overlays.merging_projects.as_ref()?;
    let target = bench.project_on(&merging.place, &merging.target)?;
    let this = cx.entity();
    let t = Tokens::get(cx).clone();
    let attach_only = (merging.folder.as_ref()).is_some_and(|folder| !folder.merge);
    let asked = match &merging.folder {
        Some(folder) => attach_choice(merging, folder, target, &this, cx),
        None => project_rows(merging, &this, cx),
    };
    let refusal = (merging.refusal.as_ref()).filter(|_| !attach_only && !merging.picked.is_empty());
    let note = match refusal {
        Some(refusal) => Some(
            dialog::prose(refusal.clone(), &t)
                .text_color(t.warn)
                .into_any_element(),
        ),
        None if attach_only || merging.picked.is_empty() => None,
        None => Some(dialog::fine_print(&notes(bench, merging, target), cx).into_any_element()),
    };
    let body = dialog::marked_body()
        .pt(SPACE_2)
        .gap(SPACE_3)
        .child(asked)
        .children(note)
        .into_any_element();
    let close: dialog::Answer = {
        let this = this.clone();
        Rc::new(move |_: &mut Window, cx| this.update(cx, |bench, cx| bench.close_merge(cx)))
    };
    let merge: dialog::Answer =
        Rc::new(move |_, cx| this.update(cx, |bench, cx| bench.merge_picked(cx)));
    let label = match (&merging.folder, merging.picked.len()) {
        (Some(folder), _) if !folder.merge => t!("Attach").to_owned(),
        _ if merging.chief_working().is_some() => t!("Stop it and merge").to_owned(),
        (Some(_), _) => t!("Attach and merge").to_owned(),
        (None, count) if count > 1 => t!("Merge {count} projects", count = count),
        (None, _) => t!("Merge").to_owned(),
    };
    let foot = dialog::hinted_foot(dialog::escape(t!("cancel"), cx), cx)
        .child(dialog::button(
            "merge-cancel",
            t!("Cancel").into(),
            None,
            close.clone(),
            cx,
        ))
        .child(
            dialog::button("merge-yes", label.into(), Some(t.accent), merge.clone(), cx)
                .disabled(merging.picked.is_empty() || refusal.is_some())
                .busy(merging.merging),
        );
    let (icon, title) = match &merging.folder {
        Some(folder) => (
            Icon::Git,
            t!("{name} is already a project", name = folder.name),
        ),
        None => (Icon::Merge, t!("Merge into {name}", name = target.name)),
    };
    Some(dialog::marked_sheet(icon, title.into(), body, foot, merge, close, cx).into_any_element())
}

fn project_rows(merging: &Merging, this: &Entity<Workbench>, cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    let aside = |id: &str| -> Option<SharedString> {
        let source = merging.held.get(id)?;
        Some(counted(source).map_or_else(|| t!("No chats yet").into(), Into::into))
    };
    if let [(id, name)] = merging.offered.as_slice() {
        return div()
            .h(px(32.))
            .flex()
            .items_center()
            .gap(SPACE_2)
            .child(crate::rail::project_glyph(14., cx))
            .child(
                ui::text(name.clone(), TEXT_SM, FontWeight::MEDIUM)
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(t.text_primary),
            )
            .children(aside(id).map(|aside| {
                ui::text(aside, TEXT_2XS_H, FontWeight::NORMAL).text_color(t.text_tertiary)
            }))
            .into_any_element();
    }
    let rows = (merging.offered.iter())
        .map(|(id, name)| {
            let (this, ticked) = (this.clone(), id.clone());
            check_row(
                format!("merge-{id}"),
                name.clone(),
                aside(id),
                merging.picked.contains(id),
                merging.merging,
                move |cx| {
                    this.update(cx, |bench, cx| {
                        if let Some(merging) = bench.overlays.merging_projects.as_mut() {
                            if !merging.picked.remove(&ticked) {
                                merging.picked.insert(ticked.clone());
                            }
                        }
                        bench.count_merge(cx);
                        cx.notify();
                    })
                },
                cx,
            )
        })
        .collect();
    check_list("merge-list", rows, cx)
}

/// Whether the folder's project comes along with it, or only its repository.
fn attach_choice(
    merging: &Merging,
    folder: &Folder,
    target: &ProjectInfo,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let held = merging.sources().next().and_then(counted);
    let moves = match held {
        Some(held) => t!(
            "Its {held} move here, and its row leaves the rail.",
            held = held
        ),
        None => t!("Its row leaves the rail.").to_owned(),
    };
    let offered = [
        (
            t!("Merge it into {name}", name = target.name).into(),
            moves.into(),
        ),
        (
            t!("Attach the repo only").into(),
            t!(
                "{name} stays its own project too. Good for a library several projects use.",
                name = folder.name
            )
            .into(),
        ),
    ];
    let this = this.clone();
    let pick = move |at: usize, cx: &mut App| {
        this.update(cx, |bench, cx| {
            let folder = (bench.overlays.merging_projects.as_mut())
                .filter(|merging| !merging.merging)
                .and_then(|merging| merging.folder.as_mut());
            if let Some(folder) = folder {
                folder.merge = at == 0;
            }
            cx.notify();
        })
    };
    dialog::choices("attach-as", offered, usize::from(!folder.merge), pick, cx).into_any_element()
}
