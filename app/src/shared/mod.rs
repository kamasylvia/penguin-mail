//! Plain logic both windows share. Nothing here may name GTK, libadwaita
//! or GPUI: the GTK modules re-export what they need, and the GPUI shell
//! reads the same functions directly.

#![cfg_attr(not(feature = "gtk"), allow(dead_code, unused_imports))]
pub mod about;
pub mod add_account;
#[cfg(feature = "gtk")]
pub mod app;
#[cfg(not(feature = "gtk"))]
pub(crate) use crate::app;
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
