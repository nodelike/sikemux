//! What the host in front says of its mods, for the ones an agent opens on its desk.

use sikemux_calls::mods::ModInfo;

use crate::icons::Icon;
use crate::workbench::Workbench;

/// The icon a mod's `mod.json` names, or the one every mod without one wears.
pub fn icon_named(name: Option<&str>) -> Icon {
    name.and_then(Icon::named).unwrap_or(Icon::Puzzle)
}

impl Workbench {
    /// What the host in front lists of the mod `id`.
    pub fn mod_info(&self, id: &str) -> Option<&ModInfo> {
        let list = self.feeds.in_front().mods.as_ref()?;
        list.mods.iter().find(|shown| shown.id == id)
    }
}
