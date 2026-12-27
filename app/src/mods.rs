//! What the person does with the mods of the host in front: open one, pin it to a project, turn
//! it off, remove it, or ask an agent to make or change one.

use gpui_kit::{Context, Window};
use sikemux_calls::mods::ModInfo;
use tokio::sync::oneshot;

use crate::icons::Icon;
use crate::palette::{Mark, Row, Spec};
use crate::toast;
use crate::workbench::{Strip, Workbench};
use sikemux_calls::call;
use sikemux_calls::chat::PromptChatParams;
use sikemux_calls::mods::change_prompt;
use sikemux_calls::mods::make_prompt;
use sikemux_calls::mods::ModParams;
use sikemux_calls::mods::OffParams;
use sikemux_calls::mods::PinModParams;

/// The palette's row that asks an agent for a new mod.
const MAKE: &str = "mods:make";
/// How the palette's rows that copy an example start.
const EXAMPLE: &str = "example:";

/// The icon a mod's `mod.json` names, or the one every mod without one wears.
pub(crate) mod list;

pub fn icon(shown: &ModInfo) -> Icon {
    icon_named(shown.icon.as_deref())
}

pub fn icon_named(name: Option<&str>) -> Icon {
    name.and_then(Icon::named).unwrap_or(Icon::Puzzle)
}

impl Workbench {
    /// The mods that show here, to open one, and a row that asks an agent for a new one.
    pub fn toggle_mods_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut rows: Vec<Row> = self
            .mods_here()
            .map(|shown| {
                Row::new(shown.id.clone(), shown.name.clone())
                    .meta(
                        shown
                            .badge
                            .clone()
                            .unwrap_or_else(|| shown.description.clone()),
                    )
                    .mark(Mark::Icon(icon(shown)))
            })
            .collect();
        let examples = self
            .feeds
            .in_front()
            .mods
            .iter()
            .flat_map(|list| &list.examples);
        rows.extend(examples.filter(|example| !example.added).map(|example| {
            Row::new(format!("{EXAMPLE}{}", example.id), example.name.clone())
                .meta(t!("An example to copy and change"))
                .mark(Mark::Icon(Icon::Plus))
        }));
        rows.push(
            Row::new(MAKE, t!("Make a mod with an agent"))
                .meta(t!("Say what it should show"))
                .mark(Mark::Icon(Icon::Sparkle)),
        );
        let spec = Spec::new(
            "palette.mods",
            t!("open a mod…"),
            rows,
            |row, bench, _, cx| match row.key.as_ref() {
                MAKE => bench.ask_for_mod(None, cx),
                key => match key.strip_prefix(EXAMPLE) {
                    Some(id) => bench.add_example_mod(id, cx),
                    None => bench.open_mod(key, cx),
                },
            },
        )
        .width(440.);
        self.toggle_palette(spec, window, cx);
    }

    /// The mods the host in front lists that are on and show in the project in front.
    pub fn mods_here(&self) -> impl Iterator<Item = &ModInfo> {
        let project = self
            .project()
            .map(|project| project.path.to_string_lossy().into_owned());
        self.feeds
            .in_front()
            .mods
            .iter()
            .flat_map(|list| list.mods.iter())
            .filter(move |shown| {
                !shown.off
                    && shown
                        .project
                        .as_ref()
                        .is_none_or(|pinned| Some(pinned) == project.as_ref())
            })
    }

    /// What the host in front lists of the mod `id`.
    pub fn mod_info(&self, id: &str) -> Option<&ModInfo> {
        let list = self.feeds.in_front().mods.as_ref()?;
        list.mods.iter().find(|shown| shown.id == id)
    }

    pub fn add_example_mod(&self, id: &str, cx: &mut Context<Self>) {
        let added = self
            .target()
            .request_typed::<call::AddExampleMod>(ModParams { id: id.to_owned() });
        let id = id.to_owned();
        self.report(
            added,
            t!("The example mod was not added"),
            move |bench, _, cx| bench.open_mod(&id, cx),
            cx,
        );
    }

    /// Shows `id` only in the project in front, or again in every project when it is pinned.
    pub fn pin_mod(&self, id: &str, pinned: bool) {
        let project = (!pinned)
            .then(|| self.project())
            .flatten()
            .map(|project| project.path.to_string_lossy().into_owned());
        self.target().call_typed::<call::PinMod>(PinModParams {
            id: id.to_owned(),
            project,
        });
    }

    pub fn turn_mod_off(&self, id: &str, off: bool) {
        self.target().call_typed::<call::TurnModOff>(OffParams {
            id: id.to_owned(),
            off,
        });
    }

    pub fn remove_mod(&mut self, shown: &ModInfo, cx: &mut Context<Self>) {
        let id = shown.id.clone();
        self.confirm(
            t!("Remove {name}?", name = shown.name),
            t!("Its folder moves to the Trash."),
            t!("Remove"),
            true,
            move |bench, yes, _, _| {
                if yes {
                    bench
                        .target()
                        .call_typed::<call::RemoveMod>(ModParams { id: id.clone() });
                }
            },
            cx,
        );
    }

    /// Asks what the person wants of a new mod, or of `editing`, and hands it to an agent in the
    /// project in front.
    pub fn ask_for_mod(&mut self, editing: Option<ModInfo>, cx: &mut Context<Self>) {
        let kept = (self.project())
            .filter(|project| !self.runs_there(&self.place(), &project.id))
            .map(|project| project.name.clone());
        if let Some(name) = kept {
            let words = t!(
                "Mods are made on this host, and {name} doesn't run here. Open another project to make one.",
                name = name
            );
            return self.notify(toast::info(words), cx);
        }
        let title = match &editing {
            Some(shown) => t!("What should change in {name}?", name = shown.name),
            None => t!("What should the new mod show?").to_owned(),
        };
        self.prompt(
            title,
            String::new(),
            move |bench, asked, window, cx| {
                bench.hand_mod_to_agent(&asked, editing.as_ref(), window, cx)
            },
            cx,
        );
    }

    fn hand_mod_to_agent(
        &mut self,
        asked: &str,
        editing: Option<&ModInfo>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let asked = asked.trim();
        if asked.is_empty() {
            return;
        }
        let Some(Strip::Project(project)) = self.strip() else {
            return;
        };
        if !self.runs_there(&self.place(), &project) {
            return self.say_kept(&self.place(), &project, cx);
        }
        let Some(launcher) = self
            .launcher()
            .map(|launcher| self.new_chat_launcher(launcher))
        else {
            return self.toggle_agent_palette(window, cx);
        };
        let folder = self
            .feeds
            .in_front()
            .mods
            .as_ref()
            .map(|list| list.folder.display().to_string())
            .unwrap_or_else(|| "~/.config/sikemux/mods".to_owned());
        let prompt = match editing {
            Some(shown) => change_prompt(&shown.name, &folder, &shown.id, asked),
            None => make_prompt(asked, &folder),
        };
        let (started, agent) = oneshot::channel();
        let target = self.target();
        target.start_chat(launcher, project, None, Some(started));
        cx.spawn(async move |_, _| {
            if let Ok(agent) = agent.await {
                target.call_typed::<call::PromptChat>(PromptChatParams::new(agent, prompt));
            }
        })
        .detach();
    }
}
