//! Reading a mail file from disk with a size ceiling, shared by the GTK
//! file window and the GPUI shell.

use std::path::Path;

use mailrs_domain::translate::gettext;

/// The largest file read: the ceiling mail servers put on a message, so
/// nothing a mail program wrote is refused.
pub const MOST_BYTES: u64 = 64 * 1024 * 1024;

/// The file's bytes, or why they will not do: unreadable, empty, over
/// [`MOST_BYTES`], or without a single mail header.
pub fn read_message(path: &Path) -> Result<Vec<u8>, String> {
    read_message_within(path, MOST_BYTES)
}

/// [`read_message`] with the ceiling at `most` bytes. The size the file
/// reports is checked first, so a huge file costs nothing, and the read
/// itself stops one byte past the ceiling, so a file that grew since, or
/// a pipe that reports no size, is refused rather than read whole.
pub fn read_message_within(path: &Path, most: u64) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let size = std::fs::metadata(path)
        .map_err(|err| err.to_string())?
        .len();
    if size > most {
        return Err(gettext("This file is too large to be a message."));
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(most + 1).read_to_end(&mut bytes))
        .map_err(|err| err.to_string())?;
    if bytes.len() as u64 > most {
        return Err(gettext("This file is too large to be a message."));
    }
    if bytes.is_empty() {
        return Err(gettext("This file is empty."));
    }
    // A file with no header the parser accepts is notes, not mail; shown
    // as a message it would be blank but for its text.
    let summary = mailrs_mime::headers(&bytes);
    let headed = summary.from.is_some()
        || !summary.to.is_empty()
        || !summary.cc.is_empty()
        || !summary.subject.is_empty()
        || summary.date.is_some()
        || summary.message_id.is_some();
    if !headed {
        return Err(gettext("This file does not hold a message."));
    }
    Ok(bytes)
}
