//! Who wrote which lines of the changes and commits the pane shows.

use super::*;
use crate::git::WhoWrote;
use sikemux_view::owners::{CheckoutParams, CommitParams};

impl GitPane {
    pub(crate) fn read_owners(&mut self, cx: &mut Context<Self>) {
        let params = CheckoutParams {
            dir: self.repo.clone().into(),
            staged: false,
        };
        let repo = self.repo.clone();
        let answer = self.core.request_typed::<call::ChangeOwners>(params);
        cx.spawn(async move |pane, cx| {
            let owners = answer.await.unwrap_or_default();
            pane.update(cx, |pane, cx| {
                if pane.repo == repo {
                    pane.owners = owners;
                    pane.annotate();
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Who wrote the lines a diff shows, as the core last said.
    pub(in crate::git) fn owners_of(&self) -> WhoWrote<'_> {
        if self.review.commit().is_some() {
            WhoWrote::of_commit(&self.commit_lines)
        } else {
            WhoWrote::of_checkout(&self.owners)
        }
    }

    pub(crate) fn read_commit_lines(&mut self, hash: &str, cx: &mut Context<Self>) {
        self.commit_lines = CommitLines::default();
        let answer = self.core.request_typed::<call::CommitLines>(CommitParams {
            dir: self.repo.clone().into(),
            commit: hash.to_owned(),
        });
        let hash = hash.to_owned();
        cx.spawn(async move |pane, cx| {
            let lines = answer.await.unwrap_or_default();
            pane.update(cx, |pane, cx| {
                if pane.asked_commit.as_deref() == Some(hash.as_str()) {
                    pane.commit_lines = lines;
                    pane.annotate();
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Notes beside the lines the review shows who wrote them.
    pub(crate) fn annotate(&mut self) {
        let owners = match self.review.commit() {
            Some(_) => WhoWrote::of_commit(&self.commit_lines),
            None => WhoWrote::of_checkout(&self.owners),
        };
        self.review.annotate(&owners);
    }

    /// Short display label of who edited `path`, e.g. `"@Wren"` or `"you"`.
    pub(in crate::git) fn file_author(&self, path: &str) -> Option<SharedString> {
        let file = self.owners.files.iter().find(|file| file.path == path)?;
        let author_ix = file
            .lines
            .first()
            .map(|run| run.author)
            .or_else(|| file.removed.first().map(|rem| rem.author))?;
        let author = self.owners.authors.get(author_ix)?;
        if author.name.is_empty() {
            None
        } else {
            Some(author.name.clone().into())
        }
    }
}
