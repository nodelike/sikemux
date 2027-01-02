use super::super::*;

pub(super) fn names_simulator(call: &PersonCall) -> bool {
    matches!(
        call.front,
        Some(sikemux_view::calls::CallFront::Simulator { named: true, .. })
    )
}
