//! Writing the composer's recipient field after a suggestion is picked.

use crate::contacts::current_token;

/// The field's text once `chosen`, a formatted address, replaces the word
/// being typed in `text`, followed by a comma for the next one.
pub fn picked_text(text: &str, chosen: &str) -> String {
    let (start, _) = current_token(text);
    let head = text[..start].trim_end();
    if head.is_empty() {
        format!("{chosen}, ")
    } else {
        format!("{head} {chosen}, ")
    }
}
