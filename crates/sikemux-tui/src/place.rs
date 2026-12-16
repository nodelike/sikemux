//! Identifies which host a view or RPC targets so multi-host (`sikemux-linked`) drops into
//! the same state map without reshaping the store.

#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Place {
    #[default]
    This,
    Host(String),
}

impl Place {
    pub fn is_this(&self) -> bool {
        matches!(self, Self::This)
    }

    pub fn host_id(&self) -> Option<&str> {
        match self {
            Self::This => None,
            Self::Host(id) => Some(id.as_str()),
        }
    }
}
