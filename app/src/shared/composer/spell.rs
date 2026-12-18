//! Spell-check dictionaries and word splitting, shared by the GTK
//! composer and the GPUI shell.

use std::cell::RefCell;
use std::collections::HashSet;
use std::ops::Range;
use std::path::{Path, PathBuf};


use crate::richtext::BlockKind;

/// How many corrections the menu offers.
const SUGGESTIONS: usize = 6;

/// Hunspell dictionaries, plus the words this person told Penguin Mail to
/// accept. Every composer shares one of these, because reading a dictionary
/// costs long enough that doing it twice would show.
pub struct Dictionaries {
    pub(crate) loaded: Vec<spellbook::Dictionary>,
    /// Words from Add to Dictionary, which Preferences keeps.
    pub(crate) known: RefCell<HashSet<String>>,
    /// Words from Ignore, which last until the app closes.
    pub(crate) ignored: RefCell<HashSet<String>>,
}

impl Dictionaries {
    /// Reads a Hunspell dictionary for each of `languages`, skipping any it
    /// cannot find or parse. Slow enough to belong on a worker thread.
    pub fn load(languages: &[String], known: &[String]) -> Dictionaries {
        let mut loaded = Vec::new();
        for language in languages {
            let Some((aff, dic)) = dictionary_files(language) else {
                tracing::info!(
                    language,
                    "no dictionary installed; not checking this language"
                );
                continue;
            };
            match (std::fs::read_to_string(&aff), std::fs::read_to_string(&dic)) {
                (Ok(aff), Ok(dic)) => match spellbook::Dictionary::new(&aff, &dic) {
                    Ok(dictionary) => loaded.push(dictionary),
                    Err(err) => tracing::warn!(language, error = %err, "unreadable dictionary"),
                },
                _ => tracing::warn!(language, "could not read the dictionary files"),
            }
        }
        Dictionaries {
            loaded,
            known: RefCell::new(known.iter().map(|w| w.to_lowercase()).collect()),
            ignored: RefCell::new(HashSet::new()),
        }
    }

    /// With no dictionary installed the composer draws nothing at all.
    pub fn is_empty(&self) -> bool {
        self.loaded.is_empty()
    }

    /// Whether any dictionary, or the person, accepts `word`.
    pub fn accepts(&self, word: &str) -> bool {
        let lower = word.to_lowercase();
        self.known.borrow().contains(&lower)
            || self.ignored.borrow().contains(&lower)
            || self.loaded.iter().any(|d| d.check(word))
    }

    /// Corrections to offer for `word`, best first, across every language.
    pub fn suggest(&self, word: &str) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for dictionary in &self.loaded {
            let mut from_this = Vec::new();
            dictionary.suggest(word, &mut from_this);
            for suggestion in from_this {
                if !out.iter().any(|s| s == &suggestion) {
                    out.push(suggestion);
                }
            }
        }
        out.truncate(SUGGESTIONS);
        out
    }

    /// Accepts `word` from now on. Preferences keeps the list.
    pub fn remember(&self, word: &str) {
        self.known.borrow_mut().insert(word.to_lowercase());
    }

    /// Accepts `word` until the app closes.
    pub fn ignore(&self, word: &str) {
        self.ignored.borrow_mut().insert(word.to_lowercase());
    }
}

/// Where dictionaries live: `$DICPATH` first, then the user's own, then the
/// two directories Debian and Fedora put Hunspell files in.
fn dictionary_paths() -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = std::env::var_os("DICPATH")
        .iter()
        .flat_map(std::env::split_paths)
        .collect();
    if let Some(home) = std::env::var_os("HOME") {
        paths.push(Path::new(&home).join(".local/share/hunspell"));
    }
    paths.push(PathBuf::from("/usr/share/hunspell"));
    paths.push(PathBuf::from("/usr/share/myspell/dicts"));
    paths
}

/// The `.aff` and `.dic` pair for `language`, if both are there.
fn dictionary_files(language: &str) -> Option<(PathBuf, PathBuf)> {
    dictionary_paths().into_iter().find_map(|dir| {
        let aff = dir.join(format!("{language}.aff"));
        let dic = dir.join(format!("{language}.dic"));
        (aff.is_file() && dic.is_file()).then_some((aff, dic))
    })
}

/// Every language a dictionary is installed for, such as `en_US` and
/// `pt_BR`, sorted and without repeats.
pub fn installed_languages() -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for dir in dictionary_paths() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            if path.extension().is_some_and(|e| e == "dic")
                && dir.join(format!("{stem}.aff")).is_file()
                && !names.iter().any(|n| n == stem)
            {
                names.push(stem.to_string());
            }
        }
    }
    names.sort();
    names
}

/// The dictionary tag the app's locale asks for, such as `pt_BR` from
/// `pt_BR.UTF-8`. `en_US` when the environment says nothing.
pub fn locale_language() -> String {
    for key in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        let Ok(value) = std::env::var(key) else {
            continue;
        };
        let tag = value
            .split(['.', '@'])
            .next()
            .unwrap_or("")
            .replace('-', "_");
        if !tag.is_empty() && tag != "C" && tag != "POSIX" {
            return tag;
        }
    }
    "en_US".to_string()
}

/// Which dictionaries to read, given what the account asks for and what is
/// installed. `wanted` is the account's override, empty to follow `locale`.
///
/// A request for `pt_BR` settles for `pt_PT` when only that is installed,
/// because a Portuguese dictionary is far better than none. A request for a
/// language with nothing installed drops out, and an empty answer means the
/// composer shows no squiggles at all.
pub fn languages_to_load(wanted: &[String], locale: &str, installed: &[String]) -> Vec<String> {
    let asked: Vec<&str> = match wanted.is_empty() {
        true => vec![locale],
        false => wanted.iter().map(String::as_str).collect(),
    };
    let mut out: Vec<String> = Vec::new();
    for tag in asked {
        let base = tag.split('_').next().unwrap_or(tag);
        let best = installed
            .iter()
            .find(|i| i.eq_ignore_ascii_case(tag))
            .or_else(|| installed.iter().find(|i| *i == base))
            .or_else(|| installed.iter().find(|i| i.split('_').next() == Some(base)));
        if let Some(found) = best
            && !out.contains(found)
        {
            out.push(found.clone());
        }
    }
    out
}

/// Whether a line of this kind holds the writer's own prose. A quoted
/// reply is someone else's words, and a code block is not prose at all, so
/// neither gets a squiggle. The buffer carries the kind on every line, in
/// rich text and in Markdown alike, so nothing here has to read the text to
/// find out.
pub fn checks_prose(kind: BlockKind) -> bool {
    !matches!(kind, BlockKind::Quote | BlockKind::Code)
}

/// Whether a line opens or closes a fenced code block. Rich text gives
/// fenced code its own kind, but Markdown keeps the fences as text, so the
/// lines between them have to be counted out.
pub(crate) fn is_fence(line: &str) -> bool {
    let line = line.trim_start();
    line.starts_with("```") || line.starts_with("~~~")
}
/// The words in `text` a dictionary should judge, with their byte offsets.
///
/// Whitespace splits the text into tokens first, and a token carrying a
/// digit, an underscore, an `@`, or a slash is dropped whole: it is an
/// address, a path, or an identifier, and the dictionary would mark every
/// part of it. Only then does a token break into words.
pub fn words_in(text: &str) -> Vec<(Range<usize>, &str)> {
    let mut words = Vec::new();
    let mut at = 0;
    for token in text.split_inclusive(char::is_whitespace) {
        let start = at;
        at += token.len();
        if token.contains(['@', '_', '/', '\\']) || token.chars().any(char::is_numeric) {
            continue;
        }
        let mut from: Option<usize> = None;
        for (offset, c) in token.char_indices() {
            // An apostrophe holds a word together, as in "doesn't", but only
            // between letters: the ones around a quotation are punctuation.
            let inside = matches!(c, '\'' | '\u{2019}') && from.is_some();
            if c.is_alphabetic() || inside {
                from.get_or_insert(offset);
            } else if let Some(word_at) = from.take() {
                push_word(token, word_at, offset, start, &mut words);
            }
        }
        if let Some(word_at) = from {
            push_word(token, word_at, token.len(), start, &mut words);
        }
    }
    words
}

/// Keeps `token[from..to]` as a word, minus any trailing apostrophe.
fn push_word<'a>(
    token: &'a str,
    from: usize,
    to: usize,
    offset: usize,
    out: &mut Vec<(Range<usize>, &'a str)>,
) {
    let word = token[from..to].trim_end_matches(['\'', '\u{2019}']);
    // One letter is "I" or "a". Neither is worth a squiggle.
    if word.chars().count() >= 2 {
        out.push((offset + from..offset + from + word.len(), word));
    }
}
