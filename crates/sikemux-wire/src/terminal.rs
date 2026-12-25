use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Mods {
    pub shift: bool,
    pub alt: bool,
    pub ctrl: bool,
    pub meta: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MouseAction {
    Press,
    Release,
    Move,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MouseButton {
    Left,
    Middle,
    Right,
    None,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum TerminalInput {
    Key {
        key: String,
        #[serde(default)]
        mods: Mods,
    },
    Text {
        text: String,
    },
    Paste {
        text: String,
    },
    Paths {
        paths: Vec<String>,
    },
    Mouse {
        action: MouseAction,
        button: MouseButton,
        col: u16,
        row: u16,
        #[serde(default)]
        mods: Mods,
    },
    /// Negative `lines` scrolls upward.
    Wheel {
        col: u16,
        row: u16,
        lines: i32,
        #[serde(default)]
        mods: Mods,
    },
    Focus {
        focused: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct GridPoint {
    pub line: u64,
    pub col: u16,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FindOptions {
    #[serde(default)]
    pub case_sensitive: bool,
    #[serde(default)]
    pub regex: bool,
    #[serde(default)]
    pub whole_word: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FindResult {
    pub epoch: u32,
    pub current: Option<usize>,
    pub matches: Vec<(GridPoint, GridPoint)>,
    pub more: bool,
}

const _: () = {
    assert!(std::mem::size_of::<Mods>() <= 4);
    assert!(std::mem::size_of::<MouseAction>() <= 1);
    assert!(std::mem::size_of::<MouseButton>() <= 1);
    assert!(std::mem::size_of::<GridPoint>() <= 16);
    assert!(std::mem::size_of::<FindOptions>() <= 3);
};

#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(std::mem::size_of::<TerminalInput>() <= 32);
    assert!(std::mem::size_of::<FindResult>() <= 48);
};
