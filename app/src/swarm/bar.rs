//! The swarm's glyph in the window's top bar: the way into its page, with a dot on it while the
//! swarm is frozen or its spend is past where it warns. What it spends and its brake are on the
//! page.

use gpui_kit::{div, AnyElement, Context, IntoElement, ParentElement, Styled};
use sikemux_view::swarm_safety::FreezeReason;

use crate::icons::Icon;
use crate::theme::Tokens;
use crate::ui;
use crate::workbench::actions;
use crate::workbench::{PartSet, Workbench};

pub(crate) fn chip(bench: &Workbench, cx: &mut Context<Workbench>) -> AnyElement {
    let t = Tokens::get(cx);
    let swarm = (bench.this_view()).and_then(|view| view.swarm_safety.as_ref());
    let alert = swarm.and_then(|swarm| match (swarm.frozen, swarm.freeze_reason) {
        (true, Some(FreezeReason::SpendLimit)) => Some(t.danger),
        (true, _) => Some(t.accent),
        (false, _) => swarm.soft_warn_tripped.then_some(t.warn),
    });
    let tip = match crate::keymap::hint(actions::FocusSwarm::ID, cx) {
        Some(keys) => t!(
            "Swarm: your agents, what they spend, and the brake · {keys}",
            keys = keys
        ),
        None => t!("Swarm: your agents, what they spend, and the brake").to_owned(),
    };
    let glyph = crate::tabs::glyph_chip("swarm", Icon::Agents, tip)
        .pressed(bench.swarm_in_front())
        .on_click(cx.listener(|bench, _, _, cx| {
            bench.open_swarm();
            bench.redraw(PartSet::BAR | PartSet::STAGE, cx);
        }));
    div()
        .relative()
        .child(glyph)
        .children(alert.map(|color| ui::corner_dot(color, cx)))
        .into_any_element()
}
