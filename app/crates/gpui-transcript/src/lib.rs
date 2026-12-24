//! A streaming chat view for GPUI.
//!
//! - [`Markdown`] holds one message's blocks and applies the patches its text
//!   grows by, so only the blocks a patch reaches are laid out again.
//! - [`Pen`] draws those blocks, and lets a transcript select and copy their text.
//! - [`Transcript`] holds a chat's rows by stable id and draws them in a
//!   windowed list anchored to the bottom. It applies the changes pushed to it
//!   (put, update, drop from, keep, prepend a page) once per frame, asks for
//!   earlier pages as the reader nears the top, and selects and copies text.

#[cfg(feature = "counts")]
pub mod counts;
mod draw;
mod find;
mod markdown;
mod math_text;
pub mod scroll_latch;
mod select;
mod transcript;

pub use draw::{
    Chip, CodeCard, CodeColours, CodeIcon, CodeRuns, DrawFence, DrawImage, Fence, FenceReply,
    Fences, FileChip, FileIcon, FileKind, FileOf, FilePress, LinkIcon, OnFile, OnLink, OnTask, Pen,
    PictureSize, Reply, Style, Tints,
};
pub use find::{DocFind, FoundChanged, Query};
pub use markdown::{Kind, Markdown, Marks, Node, Passage, Picture, Piece, Rich, Table};
pub use select::DocSelect;
pub use transcript::{init, AwayChanged, Change, Copy, EmptyChanged, Row, RowsChanged, Transcript};
