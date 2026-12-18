//! Plain logic the GPUI shell reads. Nothing here may name GPUI.
// GPUI reads parts of this tree; the rest served the removed GTK
// window and stays until it is pruned item by item.

#![allow(dead_code, unused_imports)]

pub mod about;
pub mod add_account;
pub mod autocomplete;
pub mod calendar;
pub mod composer;
pub mod eml_file;
pub mod hide_my_email;
pub mod ics_file;
pub mod invitation;
pub mod key_import;
pub mod labels;
pub mod list_feed;
pub mod manage_folders;
pub mod moving;
pub mod narrow_header;
pub mod preferences;
pub mod sidebar;
pub mod thread_list;
pub mod thread_row;
pub mod toolbar;
pub mod unsubscribe;
pub mod vacation;
#[cfg(target_os = "macos")]
pub mod web_filter;
pub mod web_rendering;
pub mod window;
