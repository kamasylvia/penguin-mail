pub mod aftermath;
pub mod categories;
pub mod invitation;
pub mod message_menu;
pub mod previews;
pub mod storage;
pub mod text;
pub mod undo_send;

pub(crate) use text::{
    attachment_name, deleted_forever_message, done_message, unique_path,
};
#[cfg(not(feature = "gtk"))]
pub(crate) use invitation::{file_name, moved, replied, went};
