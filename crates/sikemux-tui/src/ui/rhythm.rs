//! How the rails space their rows: with the room the Mac app gives its own, whenever the whole
//! list still fits.

use ratatui::text::Line;

/// How much room a rail's list gets, least first. A terminal line is all or nothing, so the
/// room the Mac app puts around a row is a blank line here, and a list that would not fit with
/// it goes without rather than hide rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Rhythm {
    /// Rows on consecutive lines, a blank line only above a section's label.
    Tight,
    /// Room under each label, between sections, and around a row with rows nested under it.
    Grouped,
    /// A blank line between top-level rows too.
    Open,
    /// A blank line between nested rows as well, their stem running through it.
    Airy,
}

/// What a line is to the lines around it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LineKind {
    Label,
    Row,
    /// A top-level row with rows nested under it.
    Parent,
    Nested,
}

pub(crate) struct RailLine {
    pub line: Line<'static>,
    pub kind: LineKind,
    /// The row a click on this line chooses, as its index among the list's rows.
    pub row: Option<usize>,
    /// What a blank line above this one draws: the stem a nested row hangs from.
    pub stem: Option<Line<'static>>,
}

impl RailLine {
    pub(crate) fn new(line: Line<'static>, kind: LineKind, row: Option<usize>) -> Self {
        Self {
            line,
            kind,
            row,
            stem: None,
        }
    }

    pub(crate) fn hanging_from(mut self, stem: Line<'static>) -> Self {
        self.stem = Some(stem);
        self
    }
}

/// The lines of a list that are on screen, and the row each one chooses when clicked.
pub(crate) struct Laid {
    pub lines: Vec<Line<'static>>,
    pub rows: Vec<Option<usize>>,
}

impl Rhythm {
    /// The roomiest rhythm `fits` takes.
    pub(crate) fn roomiest(fits: impl Fn(Self) -> bool) -> Self {
        [Self::Airy, Self::Open, Self::Grouped]
            .into_iter()
            .find(|rhythm| fits(*rhythm))
            .unwrap_or(Self::Tight)
    }

    /// The blank lines above a list's first line.
    pub(crate) fn lead(self) -> u16 {
        u16::from(self > Self::Tight)
    }

    /// The blank lines between a section's last line and the next section's label.
    pub(crate) fn above_label(self) -> usize {
        1 + usize::from(self > Self::Tight)
    }

    fn gap(self, above: LineKind, below: LineKind) -> usize {
        let from = |rhythm: Self| usize::from(self >= rhythm);
        match (above, below) {
            (_, LineKind::Label) => self.above_label(),
            (LineKind::Label, _) => from(Self::Grouped),
            (_, LineKind::Nested) => from(Self::Airy),
            (LineKind::Nested, _) | (_, LineKind::Parent) => from(Self::Grouped),
            _ => from(Self::Open),
        }
    }

    fn gaps(self, lines: &[RailLine]) -> impl Iterator<Item = usize> + '_ {
        let mut above = None;
        lines.iter().map(move |line| {
            let gap = above.map_or(0, |above| self.gap(above, line.kind));
            above = Some(line.kind);
            gap
        })
    }

    /// How many lines `lines` take in this rhythm.
    pub(crate) fn height(self, lines: &[RailLine]) -> usize {
        lines.len() + self.gaps(lines).sum::<usize>()
    }

    /// `lines` spaced in this rhythm in `height` lines. The first `pinned` of them stay put and
    /// the rest scroll under them, just far enough that the `selected` row is on screen.
    pub(crate) fn lay(
        self,
        lines: Vec<RailLine>,
        pinned: usize,
        height: usize,
        selected: usize,
    ) -> Laid {
        let gaps: Vec<usize> = self.gaps(&lines).collect();
        let mut spaced = Vec::with_capacity(self.height(&lines));
        let mut rows = Vec::with_capacity(spaced.capacity());
        let (mut head, mut selected_at) = (0, 0);
        for (at, (line, gap)) in lines.into_iter().zip(gaps).enumerate() {
            for _ in 0..gap {
                spaced.push(line.stem.clone().unwrap_or_default());
                rows.push(None);
            }
            if at == pinned {
                head = spaced.len();
            }
            if line.row == Some(selected) {
                selected_at = spaced.len();
            }
            spaced.push(line.line);
            rows.push(line.row);
        }
        let head = head.min(height);
        let scroll = (selected_at + 1).saturating_sub(height);
        let shown = |at: &usize| *at < head || *at >= head + scroll;
        let on_screen = |at: usize| shown(&at).then_some(at);
        Laid {
            lines: (spaced.into_iter().enumerate())
                .filter_map(|(at, line)| on_screen(at).map(|_| line))
                .take(height)
                .collect(),
            rows: (rows.into_iter().enumerate())
                .filter_map(|(at, row)| on_screen(at).map(|_| row))
                .take(height)
                .collect(),
        }
    }
}
