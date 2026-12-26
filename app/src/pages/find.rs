//! The Library's artifacts as ⌘P and the composer's `+` list them beside the project's files.

use std::sync::Arc;

use sikemux_view::workspace::ProjectInfo;

use super::folder_of;
use super::library::Kind;
use crate::hosts::Place;
use crate::icons::Icon;
use crate::workbench::Workbench;

/// Artifacts shown among a project's files.
const AMONG_FILES: usize = 3;
/// Files that stay above the artifacts among them.
const FILES_FIRST: usize = 5;

#[derive(Clone)]
pub(crate) struct FoundPage {
    pub id: String,
    pub title: String,
    pub icon: Icon,
}

/// What a search of the project in front covers.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Searches {
    Files,
    FilesAndLibrary,
    /// No folder of the project is on this host.
    Library,
}

impl Searches {
    pub fn of(project: &ProjectInfo) -> Self {
        match project.local_roots().len() {
            0 => Self::Library,
            1 => Self::Files,
            _ => Self::FilesAndLibrary,
        }
    }
}

/// The best of `pages` for `query`. Among files only a title that holds the words counts, and
/// an empty query lists files alone.
pub(crate) fn rank_pages(
    query: &str,
    pages: &[FoundPage],
    searches: Searches,
    limit: usize,
) -> Vec<usize> {
    let titles = pages.iter().map(|page| page.title.as_str());
    let query = query.trim();
    match searches {
        Searches::Files => Vec::new(),
        Searches::Library => crate::fuzzy::rank(query, titles, limit),
        Searches::FilesAndLibrary if query.is_empty() => Vec::new(),
        Searches::FilesAndLibrary => {
            let words = query.to_lowercase();
            let mut found = crate::fuzzy::rank(query, titles, AMONG_FILES);
            found.retain(|&place| {
                (pages.get(place)).is_some_and(|page| page.title.to_lowercase().contains(&words))
            });
            found
        }
    }
}

/// `files` with `pages` under the first few.
pub(crate) fn among<T>(mut files: Vec<T>, pages: Vec<T>, limit: usize) -> Vec<T> {
    let at = files.len().min(FILES_FIRST);
    files.splice(at..at, pages);
    files.truncate(limit);
    files
}

impl Workbench {
    pub(crate) fn searches(&self) -> Searches {
        self.project().map_or(Searches::Files, Searches::of)
    }

    /// The artifacts of the project in front in the Library's order, once its list has come.
    pub(crate) fn found_pages(&self) -> Option<Arc<Vec<FoundPage>>> {
        let listed = (self.pages).listed_in(&self.place(), &folder_of(self.project()?))?;
        let pages = listed.iter().map(|page| FoundPage {
            id: page.id.clone(),
            title: page.title.clone(),
            icon: Kind::of(page).icon(),
        });
        Some(Arc::new(pages.collect()))
    }

    /// Whether the Library's list is still on its way.
    pub(crate) fn reads_library(&self) -> bool {
        self.project().is_some_and(|project| {
            let (place, folder) = (self.place(), folder_of(project));
            self.pages.has_listed(&place, &folder)
                && self.pages.listed_in(&place, &folder).is_none()
        })
    }

    /// Ranks open searches again, once the Library of the project in front has first come or
    /// failed to.
    pub(super) fn library_listed(
        &mut self,
        place: &Place,
        folder: &str,
        cx: &mut gpui_kit::Context<Self>,
    ) {
        let in_front = *place == self.place()
            && (self.project()).is_some_and(|project| folder_of(project) == folder);
        if in_front && self.searches() != Searches::Files {
            self.rank(cx);
            self.files_listed(cx);
        }
    }
}
