//! The Keyboard Shortcuts dialog: one section per kind of work, one
//! line per key the shell answers. GTK's dialog and its keys all read
//! one table; this one lists only what the shell does today, in GTK's
//! words, so a line never promises a key that does nothing. Lines join
//! as their keys land.

use gpui_kit::component::StyledExt;
use gpui_kit::component::label::Label as UiLabel;
use gpui_kit::*;
use mailrs_domain::translate::gettext;

/// One line of the dialog: what the key does, and the keys that do it.
pub(super) struct Entry {
    pub(super) description: fn() -> String,
    /// The keys as the dialog shows them, in platform words.
    pub(super) keys: &'static [&'static str],
}

/// One section of the dialog and the lines under it.
pub(super) struct Section {
    pub(super) title: fn() -> String,
    pub(super) entries: &'static [Entry],
}

/// The dialog's sections, in GTK's order, holding only the keys the
/// shell answers: the main window's keys and the divider keys. Escape
/// closes what is open: the find bar first, then the narrow reader.
pub(super) static SECTIONS: &[Section] = &[
    Section {
        title: || gettext("Reading"),
        entries: &[
            Entry {
                description: || gettext("Next or previous conversation"),
                keys: &["Up", "Down"],
            },
            Entry {
                description: || gettext("Find in the conversation"),
                keys: &["Cmd+F"],
            },
            Entry {
                description: || gettext("Check for mail"),
                keys: &["Cmd+R"],
            },
            Entry {
                description: || gettext("Open in a new window"),
                keys: &["Cmd+O"],
            },
            Entry {
                description: || gettext("View source"),
                keys: &["Cmd+Alt+U"],
            },
        ],
    },
    Section {
        title: || gettext("Writing"),
        entries: &[
            Entry {
                description: || gettext("New message"),
                keys: &["Cmd+N"],
            },
        ],
    },
    Section {
        title: || gettext("General"),
        entries: &[
            Entry {
                description: || gettext("Keyboard shortcuts"),
                keys: &["Cmd+?"],
            },
            Entry {
                description: || gettext("Close window"),
                keys: &["Cmd+W"],
            },
            Entry {
                description: || gettext("Scroll the reader a page"),
                keys: &["Page Up", "Page Down"],
            },
            Entry {
                description: || gettext("Close what is open"),
                keys: &["Escape"],
            },
            Entry {
                description: || gettext("Resize the focused divider"),
                keys: &["Left", "Right", "Home", "End"],
            },
        ],
    },
];

/// The dialog's lines as section title and rows of description and keys,
/// for the shell to draw.
pub(super) fn rows() -> Vec<(String, Vec<(String, String)>)> {
    SECTIONS
        .iter()
        .map(|section| {
            let entries = section
                .entries
                .iter()
                .map(|entry| ((entry.description)(), entry.keys.join("  ")))
                .collect();
            ((section.title)(), entries)
        })
        .collect()
}

/// The dialog's heading.
pub(super) fn title() -> String {
    gettext("Keyboard Shortcuts")
}

/// One row of the dialog: the description and its keys, side by side.
pub(super) fn row(description: &str, keys: &str, index: usize) -> impl IntoElement {
    div()
        .h_flex()
        .justify_between()
        .gap_4()
        .child(UiLabel::new(description.to_string()).id(format!("shortcuts-line-{index}")))
        .child(UiLabel::new(keys.to_string()).id(format!("shortcuts-keys-{index}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn every_line_names_a_key() {
        for section in SECTIONS {
            assert!(!section.entries.is_empty(), "a section holds no lines");
            for entry in section.entries {
                assert!(!entry.keys.is_empty(), "a line names no key");
                assert!(!(entry.description)().is_empty(), "a line says nothing");
            }
        }
    }

    #[::core::prelude::v1::test]
    fn rows_keep_gtk_section_order() {
        let shown: Vec<String> = rows().into_iter().map(|(title, _)| title).collect();
        assert_eq!(shown, vec!["Reading", "Writing", "General"]);
    }
}
