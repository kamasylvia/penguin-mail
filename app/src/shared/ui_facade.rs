//! What the GPUI shell sees as `crate::ui` in a build without the GTK
//! frontend: every path it reads resolves to the shared module that holds
//! the plain logic. With the `gtk` feature on, `crate::ui` is the GTK
//! module tree instead, which re-exports the same shared pieces.

pub use crate::shared::about;
pub use crate::shared::add_account;
pub use crate::shared::autocomplete;
pub use crate::shared::calendar;
pub use crate::shared::composer;
pub use crate::shared::eml_file;
pub use crate::shared::hide_my_email;
pub use crate::shared::ics_file;
pub use crate::shared::invitation;
pub use crate::shared::key_import;
pub use crate::shared::labels::{LABEL_COLORS, label_color_name};
pub use crate::shared::list_feed;
pub use crate::shared::manage_folders;
pub use crate::shared::moving;
pub use crate::shared::narrow_header;
pub use crate::shared::preferences;
pub use crate::shared::sidebar;
pub use crate::shared::thread_row;
pub use crate::shared::toolbar;
pub use crate::shared::unsubscribe;
pub use crate::shared::vacation;
pub use crate::shared::window;
