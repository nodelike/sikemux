//! What opens over the window or in place of part of it: pickers, dialogs, the welcome, a
//! title being edited. Each is held here, and [`Overlay`] says of each what it does with the keys
//! and where it draws, so the window answers what is open from one list.

use gpui_kit::{AnyElement, Context, IntoElement};

use crate::agents::retitle::Retitling;
use crate::asking::Asking;
use crate::workbench::Workbench;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Layer {
    /// The pickers, in their own part over the stage.
    Finder,
    /// Over the whole window, in the part that covers it.
    Over,
    /// A dialog over the window, in the order this table lists them.
    Dialog,
    /// Where it belongs: a card on the stage, a field in a row, a question.
    InPlace,
}

/// An open dialog under the name that tells it from the others.
pub type Dialog = (&'static str, AnyElement);

/// What stands over the window, drawn alone so the window is dimmed only once.
pub enum Front {
    Finder,
    Over,
    Dialog(AnyElement),
}

macro_rules! overlays {
    ($(
        $(#[$doc:meta])*
        $field:ident: $held:ty => $overlay:ident, $layer:ident, $keys:literal $(, $draw:path)?;
    )*) => {
        #[derive(Clone, Copy, PartialEq, Eq, Debug)]
        pub enum Overlay {
            $($overlay,)*
        }

        impl Overlay {
            /// Whether the keyboard stays with it while it is open, rather than going back to the
            /// view in front when nothing drawn holds it.
            pub fn takes_keys(self) -> bool {
                match self {
                    $(Overlay::$overlay => $keys,)*
                }
            }

            pub fn layer(self) -> Layer {
                match self {
                    $(Overlay::$overlay => Layer::$layer,)*
                }
            }
        }

        /// Draws the dialogs open, each from its row of the table.
        fn dialogs(bench: &Workbench, cx: &mut Context<Workbench>) -> Vec<Dialog> {
            let mut drawn = Vec::new();
            $($(drawn.extend(
                $draw(bench, cx).map(|dialog| (stringify!($field), dialog.into_any_element())),
            );)?)*
            drawn
        }

        #[derive(Default)]
        pub struct Overlays {
            $($(#[$doc])* pub $field: Option<$held>,)*
            /// What dims the window, by name, in the order it opened.
            opened: Vec<&'static str>,
        }

        impl Overlays {
            pub fn open(&self) -> impl Iterator<Item = Overlay> {
                [$((self.$field.is_some(), Overlay::$overlay),)*]
                    .into_iter()
                    .filter_map(|(open, overlay)| open.then_some(overlay))
            }
        }
    };
}

overlays! {
    /// The question the shell is putting to the person, over the window.
    asking: Asking => Asking, InPlace, true;
    palette: crate::palette::Palette => Palette, Finder, true;
    finder: crate::pickers::finder::Finder => Finder, Finder, true;
    switcher: crate::pickers::switcher::PlaceSwitcher => Switcher, Finder, true;
    recents: crate::recents::RecentSwitcher => RecentSwitcher, Finder, true;
    /// The process the person is writing in the Add a process dialog, while it is open.
    adding_task: crate::tasks::add_task::AddTask => AddingTask, Dialog, true, crate::tasks::add_task::view;
    adding_provider: crate::add_provider::AddProvider => AddingProvider, Dialog, true, crate::add_provider::view;
    adding_server: crate::servers::AddServer => AddingServer, Dialog, true, crate::servers::view;
    adding_browser_profile: crate::browser_profiles::AddBrowserProfile => AddingBrowserProfile, Dialog, true, crate::browser_profiles::add_modal_view;
    buddy_picker: crate::buddy_picker::BuddyPicker => BuddyPicker, Dialog, true, crate::buddy_picker::view;
    sharing: crate::share::Sharing => Sharing, Dialog, true, crate::share::view;
    sending_teammate: crate::send_to::SendToTeammate => SendToTeammate, Dialog, true, crate::send_to::view;
    installing_mod: crate::mod_install::Installing => InstallingMod, Dialog, true, crate::mod_install::view;
    installing_theme: crate::theme_install::Installing => InstallingTheme, Dialog, true, crate::theme_install::view;
    merging_projects: crate::merge_projects::Merging => MergingProjects, Dialog, true, crate::merge_projects::view;
    making_project: crate::new_project::Making => MakingProject, Dialog, true, crate::new_project::view;
    connecting_project: crate::org_projects::Connecting => ConnectingProject, Dialog, true, crate::org_projects::connect_view;
    publishing: crate::org_sharing::Publishing => Publishing, Dialog, true, crate::org_sharing::view;
    org_directory: crate::org_directory::Directory => OrgDirectory, Dialog, true, crate::org_directory::view;
    asking_for_project: crate::org_requests::Asking => AskingForProject, Dialog, true, crate::org_requests::ask_view;
    reviewing_request: crate::org_requests::Reviewing => ReviewingRequest, Dialog, true, crate::org_requests::review_view;
    getting_code: crate::get_code::GettingCode => GettingCode, Dialog, true, crate::get_code::view;
    renaming_folder: crate::rename_folder::Renaming => RenamingFolder, Dialog, true, crate::rename_folder::view;
    /// The bug report the person is writing, and then the issue it was filed as.
    reporting_bug: crate::screens::bug_report::Reporting => ReportingBug, Dialog, true, crate::screens::bug_report::view;
    /// A task its checks held back, waiting on the person. Its card hangs under the top bar and
    /// asks nothing of the keys.
    run_check: crate::tasks::run_check::RunCheck => RunCheck, InPlace, false;
    /// The welcome, the release notes or the diagnostics.
    experience: crate::screens::experience::Experience => Experience, Over, true;
    /// A custom command running in a terminal over the window.
    command_popup: crate::command_popup::Popup => CommandPopup, Over, true;
    /// The agent whose title is being edited in place, in its header or its rail row.
    retitling: Retitling => Retitling, InPlace, true;
    /// The project whose name is being edited in its rail row.
    naming_project: crate::rename_project::Naming => NamingProject, InPlace, true;
}

impl Overlays {
    /// Whether an open overlay keeps the keyboard.
    pub fn take_keys(&self) -> bool {
        self.open().any(Overlay::takes_keys)
    }

    pub fn in_layer(&self, layer: Layer) -> bool {
        self.open().any(|overlay| overlay.layer() == layer)
    }
}

impl Workbench {
    /// The last thing opened over the window. What it stands in for stays open and comes back as
    /// it closes.
    pub(crate) fn front(
        &mut self,
        asked: Option<AnyElement>,
        cx: &mut Context<Self>,
    ) -> Option<Front> {
        let this = cx.entity();
        if (self.overlays.connecting_project.as_ref()).is_some_and(|asked| !asked.stands(self)) {
            self.overlays.connecting_project = None;
        }
        crate::org_directory::close_if_gone(self);
        crate::org_requests::follow_asks(self, cx);
        crate::org_sharing::close_if_gone(self);
        let mut open = Vec::new();
        if self.over_shown() {
            open.push(("over", Front::Over));
        }
        let account = crate::settings::account_dialog(self, &this, cx);
        let setup = crate::agents::setup::sheet(self, &this, cx);
        let connector = crate::connector_sign_in::dialog(self, &this, cx);
        let dialogs = (dialogs(self, cx).into_iter())
            .chain(crate::settings::dialogs(self, &this, cx))
            .chain(account.map(|dialog| ("account", dialog.into_any_element())))
            .chain(setup.map(|dialog| ("setup", dialog)))
            .chain(connector.map(|dialog| ("connector", dialog)))
            .chain(asked.map(|dialog| ("asked", dialog)));
        open.extend(dialogs.map(|(name, dialog)| (name, Front::Dialog(dialog))));
        if self.overlays.in_layer(Layer::Finder) {
            open.push(("finder", Front::Finder));
        }
        let opened = &mut self.overlays.opened;
        opened.retain(|name| open.iter().any(|(is, _)| is == name));
        for (name, _) in &open {
            if !opened.contains(name) {
                opened.push(name);
            }
        }
        let last = *opened.last()?;
        (open.into_iter()).find_map(|(name, front)| (name == last).then_some(front))
    }
}
