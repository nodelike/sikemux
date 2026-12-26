/// A key of its own type, so one can never be passed where another belongs. It is wiped when dropped.
macro_rules! secret_key {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Clone)]
        pub struct $name(zeroize::Zeroizing<$crate::aead::Key>);

        impl $name {
            pub fn generate() -> Option<Self> {
                $crate::aead::random_key().map(Self::from_bytes)
            }

            pub fn from_bytes(bytes: $crate::aead::Key) -> Self {
                Self(zeroize::Zeroizing::new(bytes))
            }

            pub fn as_bytes(&self) -> &$crate::aead::Key {
                &self.0
            }

            pub(crate) fn from_plain(plain: Vec<u8>) -> Option<Self> {
                let plain = zeroize::Zeroizing::new(plain);
                Some(Self::from_bytes(plain.as_slice().try_into().ok()?))
            }
        }
    };
}
pub(crate) use secret_key;

/// What a sealed key is bound to: `label` and `parts` joined by `|`. A part that is empty or holds
/// a `|` is refused, so two different places never read the same.
pub(crate) fn context(label: &str, parts: &[&str]) -> Option<String> {
    let mut out = label.to_owned();
    for part in parts {
        if part.is_empty() || part.contains('|') {
            return None;
        }
        out.push('|');
        out.push_str(part);
    }
    Some(out)
}
