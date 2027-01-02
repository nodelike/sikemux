//! Cross-host personal data store and sync (`sikemux-personal`: preferences, skills, themes,
//! personal memory, and Shared Space documents).

pub(crate) mod data;
mod sync;
pub(super) use sync::{catch_up, heard};

use std::path::Path;
use std::sync::Arc;

use super::Core;

pub(crate) struct Mods {
    data: data::Store,
    sync: sync::Sync,
}

impl Mods {
    /// Something of the person's changed here, so their other hosts hear of it in a moment.
    pub(crate) fn personal_changed(&self) {
        self.sync.changed();
    }

    pub(crate) fn data(&self) -> &data::Store {
        &self.data
    }

    pub(crate) fn new(data_dir: Option<&Path>) -> Self {
        Self {
            data: data::Store::new(data_dir),
            sync: sync::Sync::default(),
        }
    }
}

impl super::part::Part for Mods {
    fn start(&self, core: &Arc<Core>) -> Vec<tokio::task::JoinHandle<()>> {
        self.data.attach(core);
        vec![sikemux_base::runtime::spawn_task(sync::run(
            Arc::downgrade(core),
        ))]
    }
}
