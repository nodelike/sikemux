//! Every page of settings, and every place in them a search can find.

use crate::i18n::tr;
use gpui_kit::App;

use super::pages;
use crate::icons::Icon;
use crate::keymap;
use crate::workbench::Workbench;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Page {
    Account,
    Servers,
    Team,
    Vault,
    #[default]
    General,
    Voice,
    Workspaces,
    Browser,
    Appearance,
    Keyboard,
    Agents,
    Skills,
    Models,
    Connectors,
    Developer,
    Usage,
    About,
}

use Page::*;

/// The pages in the list on the left, under their groups. Account, Servers, Usage
/// and About close it, outside any group.
pub const GROUPS: [(&str, &[Page]); 3] = [
    (
        n!("App"),
        &[General, Voice, Workspaces, Appearance, Keyboard],
    ),
    (n!("Agents"), &[Agents, Models, Skills]),
    (n!("Access"), &[Connectors, Browser, Vault, Developer]),
];

/// The pages below the groups, at the foot of the list, right under Account.
pub const FOOT: [Page; 2] = [Usage, About];

/// A view a row of a page opens in the page's place, with a way back to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sub {
    Notch,
    Picture,
    Archived,
    AddModels,
}

impl Sub {
    /// The page it opens from, and what its header calls it.
    fn info(self) -> (Page, &'static str) {
        match self {
            Sub::Notch => (General, n!("Notch island")),
            Sub::Picture => (Appearance, n!("Backdrop picture")),
            Sub::Archived => (Agents, n!("Archived chats")),
            Sub::AddModels => (Models, n!("Add models")),
        }
    }

    pub fn page(self) -> Page {
        self.info().0
    }

    pub fn name(self) -> &'static str {
        self.info().1
    }

    /// Whether this system has the view.
    pub fn here(self) -> bool {
        cfg!(target_os = "macos") || self != Sub::Notch
    }
}

/// Sections only the Mac has, on pages every system has: dictation, the notch and the
/// simulators. Other systems neither show them nor find them.
const MAC_ONLY_SECTIONS: &[(Page, &str)] = &[
    (Developer, "Phones and simulators"),
    (Developer, "iPhone and iPad"),
    (Developer, "Android"),
];

/// Rows only the Mac has, on pages every system has.
const MAC_ONLY_ROWS: &[(Page, &str)] = &[
    (Appearance, "See-through window"),
    (Appearance, "Blur behind the window"),
    (Voice, "Offline Mac fallback (Parakeet)"),
    (General, "Notch island"),
    (General, "Play a sound"),
];

impl Page {
    /// What the list calls it, one line under its name on what it holds, and its icon.
    fn info(self) -> (&'static str, &'static str, Icon) {
        match self {
            Account => (
                n!("Account"),
                n!("Who you are here, and the hosts you've linked."),
                Icon::User,
            ),
            Servers => (
                n!("Servers"),
                n!("Where you are signed in. Each one keeps its own orgs, hosts and sign-in."),
                Icon::Server,
            ),
            Team => (
                n!("Team"),
                n!("Projects this host connects to your orgs."),
                Icon::Users,
            ),
            Vault => (
                n!("Vault"),
                n!("What agents can fill in for you, without reading it."),
                Icon::Lock,
            ),
            General => (
                n!("General"),
                n!("How Sikemux behaves on this host."),
                Icon::Settings,
            ),
            Voice => (
                n!("Voice"),
                n!("One voice system for dictation and live calls. Your phone uses these same settings."),
                Icon::Mic,
            ),
            Workspaces => (
                n!("Workspaces"),
                n!("Group projects by org and browser profile."),
                Icon::Stack,
            ),
            Browser => (
                n!("Browser"),
                n!("Each profile keeps its own sign-ins and cookies."),
                Icon::Globe,
            ),
            Appearance => (
                n!("Appearance"),
                n!("Make Sikemux look and read the way you like."),
                Icon::Contrast,
            ),
            Keyboard => (
                n!("Keyboard"),
                n!("Click a shortcut, then press the new keys."),
                Icon::Keyboard,
            ),
            Agents => (
                n!("Agents"),
                n!("What agents may do, and the ones you run."),
                Icon::Agent,
            ),
            Skills => (
                n!("Skills"),
                n!("Instructions your agents pick up when a job calls."),
                Icon::Book,
            ),
            Models => (
                n!("Models"),
                n!("Your own keys, plans and local models for any agent."),
                Icon::Cube,
            ),
            Connectors => (
                n!("Connectors"),
                n!("Services your agents can work in, using your sign-in"),
                Icon::Plug,
            ),
            Developer => (
                n!("Developer"),
                n!("Reach Sikemux from a terminal, other apps and simulators."),
                Icon::Terminal,
            ),
            Usage => (
                n!("Usage"),
                n!("What your agents did, counted on this host."),
                Icon::Activity,
            ),
            About => (
                n!("About"),
                n!("This build, and how it stays up to date."),
                Icon::InfoCircle,
            ),
        }
    }

    pub fn name(self) -> &'static str {
        self.info().0
    }

    pub fn about(self) -> &'static str {
        self.info().1
    }

    pub fn icon(self) -> Icon {
        self.info().2
    }

    /// Every page on this system, in the order the list shows them.
    pub fn all() -> impl Iterator<Item = Page> {
        GROUPS
            .iter()
            .flat_map(|(_, pages)| pages.iter().copied())
            .chain([Account, Servers, Team])
            .chain(FOOT)
    }

    /// The page called `name`, as the list on the left shows it.
    pub fn named(name: &str) -> Option<Page> {
        Page::all().find(|page| page.name().eq_ignore_ascii_case(name))
    }

    /// The page after or before this one in the list, wrapping around.
    pub fn step(self, forward: bool) -> Page {
        let all: Vec<Page> = Page::all().collect();
        let at = all.iter().position(|page| *page == self).unwrap_or(0);
        let next = match forward {
            true => (at + 1) % all.len(),
            false => (at + all.len() - 1) % all.len(),
        };
        all.get(next).copied().unwrap_or(self)
    }
}

/// One place in settings a search can take the person to: a section, or a
/// row in one.
#[derive(Clone, Copy, Debug)]
pub struct Entry {
    pub page: Page,
    /// The view of the page it is in, when it is not on the page itself.
    pub sub: Option<Sub>,
    pub section: &'static str,
    pub label: &'static str,
    pub keywords: &'static str,
    /// The command a search for its shortcut found, which the page filters to.
    pub shortcut: Option<&'static str>,
}

pub(super) const fn section(page: Page, title: &'static str, keywords: &'static str) -> Entry {
    Entry {
        page,
        sub: None,
        section: title,
        label: title,
        keywords,
        shortcut: None,
    }
}

pub(super) const fn row(
    page: Page,
    section: &'static str,
    label: &'static str,
    keywords: &'static str,
) -> Entry {
    Entry {
        page,
        sub: None,
        section,
        label,
        keywords,
        shortcut: None,
    }
}

/// `entry`, in the view `sub` of its page.
pub(super) const fn within(sub: Sub, entry: Entry) -> Entry {
    Entry {
        sub: Some(sub),
        ..entry
    }
}

/// Every place a search can find, each page's kept with the page, in the order they rank.
fn entries() -> impl Iterator<Item = &'static Entry> {
    [
        pages::account::ENTRIES,
        pages::servers::ENTRIES,
        pages::team::ENTRIES,
        pages::vault::ENTRIES,
        pages::general::ENTRIES,
        pages::voice::ENTRIES,
        pages::workspaces::ENTRIES,
        pages::browser_profiles::ENTRIES,
        pages::keybindings::ENTRIES,
        pages::general::NOTIFICATIONS,
        pages::appearance::ENTRIES,
        pages::agents::setup::ENTRIES,
        pages::agents::sessions::ENTRIES,
        pages::settled::ENTRIES,
        pages::agents::skills::ENTRIES,
        pages::agents::providers::HELPERS,
        pages::agents::accounts::ENTRIES,
        pages::agents::providers::MODELS,
        pages::agents::device::ENTRIES,
        pages::connectors::ENTRIES,
        pages::actions::ENTRIES,
        pages::cli::ENTRIES,
        pages::outside::ENTRIES,
        pages::activity::ENTRIES,
        pages::about::ENTRIES,
    ]
    .into_iter()
    .flatten()
}

/// Whether `entry` is on this system, and its page draws it for this account and host now.
fn here(entry: &Entry, signed_in: bool, bench: &Workbench, cx: &App) -> bool {
    let mac_only = entry.sub.is_some_and(|sub| !sub.here())
        || MAC_ONLY_SECTIONS.contains(&(entry.page, entry.section))
        || MAC_ONLY_ROWS.contains(&(entry.page, entry.label));
    (signed_in || entry.page != Team)
        && (cfg!(target_os = "macos") || !mac_only)
        && drawn_now(entry, bench, cx)
}

/// Whether the page draws `entry` now, for the rows only some hosts or settings show.
fn drawn_now(entry: &Entry, bench: &Workbench, cx: &App) -> bool {
    match (entry.page, entry.section, entry.label) {
        (Appearance, _, "Follow Omarchy background") => pages::appearance::on_omarchy(bench),
        (General, _, "Step aside for Sikemux Dev") => {
            pages::agents::device::dev_island_runs(bench, cx)
        }
        (Developer, "iPhone and iPad" | "Android", _)
        | (Developer, _, "Show the device's frame") => bench.preferences().ios_simulator,
        _ => true,
    }
}

/// Whether a section of `page` is drawn on this system.
pub fn section_here(page: Page, section: &str) -> bool {
    cfg!(target_os = "macos") || !MAC_ONLY_SECTIONS.contains(&(page, section))
}

/// The places whose words hold every word of `query`, those whose label
/// starts with it first, then those whose label holds it. Every command is a
/// place too, found by its name, what it does or its keys.
pub fn search(query: &str, bench: &Workbench, cx: &App) -> Vec<Entry> {
    let query = query.trim().to_lowercase();
    let words: Vec<&str> = query.split_whitespace().collect();
    if words.is_empty() {
        return Vec::new();
    }
    let signed_in = bench
        .this_view()
        .and_then(|view| view.account.as_deref())
        .is_some();
    let shortcuts = keymap::shortcuts().iter().map(|shortcut| {
        let keys = keymap::hint_named(shortcut.id, cx).unwrap_or_default();
        let entry = Entry {
            page: Keyboard,
            sub: None,
            section: "Shortcuts",
            label: shortcut.label,
            keywords: shortcut.detail,
            shortcut: Some(shortcut.id),
        };
        (entry, format!("shortcut {keys}"))
    });
    let mut found: Vec<(usize, usize, Entry)> = entries()
        .filter(|entry| here(entry, signed_in, bench, cx))
        .map(|entry| (*entry, String::new()))
        .chain(shortcuts)
        .enumerate()
        .filter(|(_, (entry, more))| {
            let haystack = format!(
                "{} {} {} {} {} {} {} {more}",
                entry.label,
                tr(entry.label),
                entry.section,
                tr(entry.section),
                entry.page.name(),
                tr(entry.page.name()),
                entry.keywords
            )
            .to_lowercase();
            words.iter().all(|word| haystack.contains(word))
        })
        .map(|(order, (entry, _))| {
            let label = tr(entry.label).to_lowercase();
            let rank = match () {
                _ if label.starts_with(&query) => 0,
                _ if label.contains(&query) => 1,
                _ => 2,
            };
            (rank, order, entry)
        })
        .collect();
    found.sort_by_key(|(rank, order, _)| (*rank, *order));
    found.into_iter().map(|(_, _, entry)| entry).collect()
}
