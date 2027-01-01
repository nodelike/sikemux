use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use gpui_kit::{
    div, px, AnyView, Context, Entity, IntoElement, ParentElement, Render, SharedString, Styled,
    Subscription, WeakEntity, Window,
};
use sikemux_view::chat::{ChatPart, WorkFold, WorkStretch, WorkWake};

use super::live_window::{LiveWindow, Staged};
use super::working::Live;
use super::{bug_cards, edit, status, tools, vault_cards, ChatRow};
use crate::workbench::Workbench;

#[derive(Default)]
pub(super) struct RowIndex {
    subagent_cards: HashMap<String, (usize, usize)>,
    prev_ended_at: Vec<u64>,
    /// Each wake of a quiet stretch by the row it is drawn on: the row holding the stretch, and
    /// which of its wakes.
    wakes: HashMap<String, (usize, usize)>,
    pub(super) dirty: bool,
}

impl RowIndex {
    pub(super) fn sync(&mut self, rows: &[ChatRow]) {
        if !self.dirty && self.prev_ended_at.len() == rows.len() {
            return;
        }
        self.dirty = false;
        self.subagent_cards.clear();
        self.wakes.clear();
        self.prev_ended_at.clear();
        self.prev_ended_at.reserve(rows.len());
        let mut prev_ended = 0u64;
        for (row_ix, row) in rows.iter().enumerate() {
            self.prev_ended_at.push(prev_ended);
            if let Some(end) = row.message.ended_at {
                prev_ended = end;
            }
            let stretch = (row.message.fold.as_ref()).and_then(|fold| fold.stretch.as_ref());
            for (wake_ix, wake) in stretch
                .iter()
                .flat_map(|stretch| stretch.wakes.iter().enumerate())
            {
                self.wakes.insert(wake.id.clone(), (row_ix, wake_ix));
            }
            for (part_ix, part) in row.message.parts.iter().enumerate() {
                if let ChatPart::Subagent { subagent, .. } = part {
                    if !self
                        .subagent_cards
                        .get(&subagent.session_id)
                        .is_some_and(|&(prev_row, _)| prev_row == row_ix)
                    {
                        self.subagent_cards
                            .insert(subagent.session_id.clone(), (row_ix, part_ix));
                    }
                }
            }
        }
    }

    pub(super) fn subagent_card(&self, session: &str) -> Option<(usize, usize)> {
        self.subagent_cards.get(session).copied()
    }

    pub(super) fn prev_ended_at(&self) -> &[u64] {
        &self.prev_ended_at
    }

    /// The quiet stretch `fold` is part of, read off the row that holds it.
    pub(super) fn stretch<'a>(
        &self,
        rows: &'a [ChatRow],
        fold: &WorkFold,
    ) -> Option<&'a WorkStretch> {
        let &(row, _) = self.wakes.get(&fold.id)?;
        let held = rows.get(row)?.message.fold.as_ref()?;
        held.stretch.as_deref().filter(|_| held.id == fold.id)
    }

    /// The wake drawn on the row `id`, and whether it is its stretch's first and its last.
    pub(super) fn wake<'a>(
        &self,
        rows: &'a [ChatRow],
        fold: &WorkFold,
        id: &str,
    ) -> Option<(&'a WorkWake, bool, bool)> {
        let &(_, at) = self.wakes.get(id)?;
        let stretch = self.stretch(rows, fold)?;
        let wake = stretch.wakes.get(at).filter(|wake| wake.id == id)?;
        Some((wake, at == 0, at + 1 == stretch.wakes.len()))
    }
}

/// The rows the core says are the running turn's work.
#[derive(Clone, PartialEq)]
pub(super) struct LiveRows {
    pub from: String,
    /// Its last row, asked for only when the chat shows one ask alone, which may not be what runs.
    pub last: Option<String>,
    /// Whether the chat has rows above the ones held, where `from` may be.
    pub more_above: bool,
}

#[derive(Default)]
pub(super) struct Reading {
    pub(super) opened: HashSet<String>,
    pub(super) folds: HashMap<String, bool>,
    /// The first row held of the work the running turn folds away in `Quiet`, when it has any.
    pub(super) live_work: Option<String>,
    /// Which rows the core says that work is, for rows drawn before `live_work` catches up.
    pub(super) live_rows: Option<LiveRows>,
    /// Whether the reader opened that work, which folds again once it is over or another
    /// message takes over from it.
    pub(super) live_open: bool,
    /// The line that heads the running turn's work, saying what the agent is doing.
    pub(super) live_head: Option<AnyView>,
    /// The window that work streams through in `Quiet`, and the one before it, until the reply
    /// under that has settled.
    pub(super) live_window: Option<Staged>,
    pub(super) held_window: Option<Staged>,
    pub(super) tools: tools::Opened,
    pub(super) subagents: HashMap<String, Vec<ChatRow>>,
    pub(super) running: Rc<Cell<bool>>,
    /// What the line under the last row says.
    pub(super) foot: status::Foot,
    pub(super) editable: bool,
    pub(super) editing: Option<edit::Editing>,
    pub(super) earlier_lost: bool,
    pub(super) streamed: HashSet<String>,
    pub(super) unfolded: HashSet<SharedString>,
    pub(super) finding: bool,
    pub(super) teams: HashMap<String, bool>,
    pub(super) shown: Vec<sikemux_view::shown::TurnShown>,
    pub(super) row_index: RowIndex,
    pub(super) briefs: HashMap<u64, Result<sikemux_view::chat::RotationBrief, String>>,
    pub(super) quoting: Option<(SharedString, usize)>,
    pub(super) quoting_button: Option<(SharedString, usize)>,
}

impl Reading {
    pub(super) fn folds(&self, row: &str, part: &SharedString) -> bool {
        !self.finding && !self.streamed.contains(row) && !self.unfolded.contains(part)
    }

    pub(super) fn toggle(&mut self, id: &str) {
        if !self.opened.remove(id) {
            self.opened.insert(id.to_owned());
        }
    }

    pub(super) fn fold_open(&self, key: &str, default_open: bool) -> bool {
        self.folds.get(key).copied().unwrap_or(default_open)
    }

    pub(super) fn toggle_fold(&mut self, key: &str, default_open: bool) {
        let open = self.fold_open(key, default_open);
        self.folds.insert(key.to_owned(), !open);
    }

    pub(super) fn toggle_team(&mut self, id: &str) {
        if self.teams.remove(id).is_none() {
            self.teams.insert(id.to_owned(), false);
        }
    }

    pub(super) fn team_open(&self, id: &str) -> bool {
        self.teams.contains_key(id)
    }

    pub(super) fn team_open_with(&self, id: &str, default_open: bool) -> bool {
        if let Some(&open) = self.folds.get(&format!("team-open:{id}")) {
            return open;
        }
        if default_open {
            true
        } else {
            self.teams.contains_key(id)
        }
    }

    pub(super) fn toggle_team_with(&mut self, id: &str, default_open: bool) {
        if default_open {
            let key = format!("team-open:{id}");
            let open = self.team_open_with(id, true);
            self.folds.insert(key, !open);
            if !open {
                self.teams.entry(id.to_owned()).or_insert(false);
            }
        } else {
            self.folds.remove(&format!("team-open:{id}"));
            self.toggle_team(id);
        }
    }

    pub(super) fn team_all(&self, id: &str) -> bool {
        self.teams.get(id).copied().unwrap_or(false)
    }

    pub(super) fn clear_detail_overrides(&mut self) {
        self.opened.clear();
        self.folds.clear();
        self.teams.clear();
        self.live_open = false;
    }

    /// The window over the work now under way.
    pub(super) fn open_window(&mut self, live: &Live, new: impl FnOnce() -> Entity<LiveWindow>) {
        let staged =
            (self.live_window).get_or_insert_with(|| Staged::new(live.from.clone(), new()));
        (staged.from, staged.began) = (live.from.clone(), live.began);
    }

    /// Leaves the window to the work it was over, now done, which the reader had open or not.
    pub(super) fn pass_window(&mut self, open: bool) {
        if let Some(staged) = self.live_window.take() {
            self.held_window = Some(staged.hold(open));
        }
    }
}

pub(super) struct Footer {
    bench: WeakEntity<Workbench>,
    agent: String,
    calls: Entity<crate::calls::InChat>,
    activity: Entity<status::Activity>,
    _calls: Subscription,
    _vault: Subscription,
    _activity: Subscription,
}

impl Footer {
    pub(super) fn new(
        bench: WeakEntity<Workbench>,
        agent: String,
        calls: Entity<crate::calls::InChat>,
        activity: Entity<status::Activity>,
        vault: &Entity<()>,
        cx: &mut Context<Self>,
    ) -> Self {
        let _calls = cx.observe(&calls, |_, _, cx| cx.notify());
        let _vault = cx.observe(vault, |_, _, cx| cx.notify());
        let _activity = cx.observe(&activity, |_, _, cx| cx.notify());
        Self {
            bench,
            agent,
            calls,
            activity,
            _calls,
            _vault,
            _activity,
        }
    }
}

impl Render for Footer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (settled, open) = {
            let calls = self.calls.read(cx);
            (calls.settled(cx), calls.open(self.calls.downgrade(), cx))
        };
        let vault = self.bench.upgrade().and_then(|bench| {
            let mut cards =
                vault_cards::cards_for(bench.read(cx), &self.agent, bench.downgrade(), cx);
            cards.extend(bug_cards::cards_for(
                bench.read(cx),
                &self.agent,
                bench.downgrade(),
                cx,
            ));
            (!cards.is_empty()).then(|| {
                div()
                    .w_full()
                    .pt(crate::theme::SPACE_3)
                    .flex()
                    .flex_col()
                    .gap(crate::theme::SPACE_3)
                    .children(cards)
            })
        });
        div()
            .w_full()
            .flex()
            .flex_col()
            .pb(px(status::END_SPACE))
            .children(settled)
            .children((!self.activity.read(cx).heads_rows()).then(|| self.activity.clone()))
            .children(open)
            .children(vault)
    }
}
