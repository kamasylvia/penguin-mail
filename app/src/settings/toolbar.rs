//! The conversation toolbar's saved button order. GTK and GPUI read
//! the same list; each maps slots to its own buttons.

use serde::{Deserialize, Serialize};

/// One button of the conversation header bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Slot {
    Reply,
    ReplyAll,
    Forward,
    Edit,
    Archive,
    Trash,
    Junk,
    Read,
    Flag,
    Labels,
    Tags,
    Print,
    Source,
}

impl Slot {
    pub const ALL: [Slot; 13] = [
        Slot::Reply,
        Slot::ReplyAll,
        Slot::Forward,
        Slot::Edit,
        Slot::Archive,
        Slot::Trash,
        Slot::Junk,
        Slot::Read,
        Slot::Flag,
        Slot::Labels,
        Slot::Tags,
        Slot::Print,
        Slot::Source,
    ];

    /// The layout before anyone customizes it, which Restore Defaults
    /// puts back: the replies, the draft, filing, labels, tags and the
    /// flag. Both windows read it, so their headers start the same.
    pub const DEFAULT: [Slot; 10] = [
        Slot::Reply,
        Slot::ReplyAll,
        Slot::Forward,
        Slot::Edit,
        Slot::Archive,
        Slot::Trash,
        Slot::Junk,
        Slot::Labels,
        Slot::Tags,
        Slot::Flag,
    ];
}
