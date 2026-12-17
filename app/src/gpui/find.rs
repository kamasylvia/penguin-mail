//! The find bar over an open conversation.
//!
//! The web engine does the finding on macOS, through a script each web
//! view runs; the count reads the same words in Rust, since only the
//! page can say where they are. What is kept here is the query, the
//! place among the matches, and the words the count reads.

use gpui_kit::component::input::InputState;
use gpui_kit::Entity;
use mailrs_domain::translate::{fill_plural, gettext};
use mailrs_mime::html::html_to_text;

use super::bridge::ReaderBody;

/// The find bar over the reader: its entry, and where the search stands.
pub(super) struct Find {
    pub(super) entry: Entity<InputState>,
    pub(super) place: FindPlace,
}

/// Where a find stands: the query, how many matches the reader holds,
/// and which one is highlighted.
#[derive(Default)]
pub(super) struct FindPlace {
    pub(super) query: String,
    pub(super) matches: usize,
    /// 1 to `matches`, and 0 until something has found anything.
    pub(super) at: usize,
}

impl FindPlace {
    /// Starts over on `query`, before anything has answered.
    pub(super) fn start(&mut self, query: &str) {
        self.query = query.to_string();
        self.matches = 0;
        self.at = 0;
    }

    /// The reader counted the matches.
    pub(super) fn counted(&mut self, matches: usize) {
        self.matches = matches;
        self.at = match matches {
            0 => 0,
            _ => self.at.clamp(1, matches),
        };
    }

    /// Moves to the next match, or the previous one, wrapping at the ends
    /// the way the engine's own search does.
    pub(super) fn step(&mut self, forward: bool) {
        if self.matches == 0 {
            return;
        }
        self.at = match forward {
            true => self.at % self.matches + 1,
            false => match self.at {
                0 | 1 => self.matches,
                at => at - 1,
            },
        };
    }

    /// What the bar says beside the entry.
    pub(super) fn label(&self) -> String {
        if self.query.is_empty() {
            return String::new();
        }
        if self.matches == 0 {
            return gettext("No matches");
        }
        let values = [
            ("position", self.at.to_string()),
            ("total", self.matches.to_string()),
        ];
        let values: Vec<(&str, &str)> = values.iter().map(|(k, v)| (*k, v.as_str())).collect();
        fill_plural(
            "{position} of {total} match",
            "{position} of {total} matches",
            self.matches,
            &values,
        )
    }
}

/// The text a find counts over, in the order it shows on screen: the
/// From line, the Subject line, then the body the reader draws. A body
/// with HTML counts as the words of its HTML, since both readers show
/// that in place of the plain part, which stays out so nothing counts
/// twice; the plain part counts when it is what the reader draws, the
/// snippet while no body has arrived.
pub(super) fn find_text(body: &ReaderBody) -> String {
    let drawn = match &body.html {
        Some(html) => html_to_text(html),
        None => body.text.clone(),
    };
    format!("From: {}\nSubject: {}\n{drawn}", body.from, body.subject)
}

/// Whether the query asks for the capitals it carries. Every editor reads
/// a lower-case query as either case and a capital as a capital, and
/// nobody has to be told.
fn case_sensitive(query: &str) -> bool {
    query.chars().any(char::is_uppercase)
}

/// The query's matches in `text`, the way the bar counts plain bodies:
/// non-overlapping, in order, case after [`case_sensitive`]. Matching
/// walks characters, so a capital with a multi-byte lower case never
/// splits a boundary.
pub(super) fn match_ranges(text: &str, query: &str) -> Vec<std::ops::Range<usize>> {
    if query.is_empty() {
        return Vec::new();
    }
    let sensitive = case_sensitive(query);
    let needle: Vec<char> = match sensitive {
        true => query.chars().collect(),
        false => query.to_lowercase().chars().collect(),
    };
    let mut haystack: Vec<(char, std::ops::Range<usize>)> = Vec::new();
    for (start, ch) in text.char_indices() {
        let range = start..start + ch.len_utf8();
        if sensitive {
            haystack.push((ch, range));
        } else {
            for lower in ch.to_lowercase() {
                haystack.push((lower, range.clone()));
            }
        }
    }
    if needle.is_empty() || needle.len() > haystack.len() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut at = 0;
    while at + needle.len() <= haystack.len() {
        let matched = (0..needle.len()).all(|i| haystack[at + i].0 == needle[i]);
        if matched {
            out.push(haystack[at].1.start..haystack[at + needle.len() - 1].1.end);
            at += needle.len();
        } else {
            at += 1;
        }
    }
    out
}

/// Counts the query's matches in `text`, the way the bar counts plain
/// bodies: non-overlapping, in order, case after [`case_sensitive`].
pub(super) fn count_matches(text: &str, query: &str) -> usize {
    match_ranges(text, query).len()
}

/// Clears the find highlight in one reader web view. Safe before the
/// finder exists: a view that never highlighted has nothing to clear.
#[cfg(target_os = "macos")]
pub(super) const FIND_CLEAR: &str = "window.__pmFind && window.__pmFind('', 0);";

/// The finder one reader web view runs: it unwraps last time's marks,
/// wraps the query's matches in `mark` elements, and scrolls the
/// `local`-th into view, or none when 0. wry exposes no find API, so
/// the shell carries its own. Case follows the bar: a lower-case query
/// matches either case and a capital asks for its capitals.
#[cfg(target_os = "macos")]
const FIND_FN: &str = "window.__pmFind = function(query, local) {\
  document.querySelectorAll('mark.pm-find').forEach(function(m) {\
    m.parentNode.replaceChild(document.createTextNode(m.textContent), m);\
  });\
  document.body.normalize();\
  var style = document.getElementById('pm-find-style');\
  if (!style) {\
    style = document.createElement('style');\
    style.id = 'pm-find-style';\
    style.textContent = 'mark.pm-find{background:#ffe066;color:inherit;}\
mark.pm-find-current{background:#ff922b;color:inherit;outline:1px solid #e67700;}';\
    (document.head || document.documentElement).appendChild(style);\
  }\
  if (!query) return;\
  var sensitive = /\\p{Lu}/u.test(query);\
  var needle = sensitive ? query : query.toLowerCase();\
  var walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT, {\
    acceptNode: function(node) {\
      var tag = node.parentElement ? node.parentElement.tagName : '';\
      return (tag === 'SCRIPT' || tag === 'STYLE' || tag === 'TEXTAREA')\
        ? NodeFilter.FILTER_REJECT : NodeFilter.FILTER_ACCEPT;\
    }\
  });\
  var nodes = [];\
  while (walker.nextNode()) nodes.push(walker.currentNode);\
  nodes.forEach(function(node) {\
    var hay = sensitive ? node.nodeValue : node.nodeValue.toLowerCase();\
    var from = 0, spans = [], at;\
    while ((at = hay.indexOf(needle, from)) !== -1) {\
      spans.push(at);\
      from = at + needle.length;\
    }\
    for (var i = spans.length - 1; i >= 0; i--) {\
      try {\
        var range = document.createRange();\
        range.setStart(node, spans[i]);\
        range.setEnd(node, spans[i] + needle.length);\
        var mark = document.createElement('mark');\
        mark.className = 'pm-find';\
        range.surroundContents(mark);\
      } catch (e) {\
        break;\
      }\
    }\
  });\
  var ordinal = 0;\
  document.querySelectorAll('mark.pm-find').forEach(function(mark) {\
    ordinal++;\
    if (ordinal === local) {\
      mark.classList.add('pm-find-current');\
      if (mark.scrollIntoView) mark.scrollIntoView({block: 'center'});\
    }\
  });\
};";

/// The script that installs the finder in one reader web view and marks
/// the query's matches there, scrolling the `local`-th into view. The
/// query rides JSON-encoded, so a quote in it never breaks the script.
#[cfg(target_os = "macos")]
pub(super) fn find_script(query: &str, local: usize) -> String {
    let quoted = serde_json::to_string(query).unwrap_or_else(|_| "\"\"".to_string());
    format!("{FIND_FN}window.__pmFind({quoted}, {local});")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn find_counts_without_overlaps_and_reads_case_like_an_editor() {
        assert_eq!(count_matches("anything", ""), 0);
        assert_eq!(count_matches("nothing here", "zzz"), 0);
        assert_eq!(count_matches("aaa", "aa"), 1);
        // A lower-case query matches either case; a capital asks for capitals.
        assert_eq!(count_matches("Chapter chapter CHAPTER", "chapter"), 3);
        assert_eq!(count_matches("Chapter chapter CHAPTER", "Chapter"), 1);
        assert_eq!(count_matches("Chapter chapter CHAPTER", "CHAPTER"), 1);
        assert_eq!(count_matches("caf\u{e9} CAF\u{c9}", "caf\u{e9}"), 2);
        assert_eq!(count_matches("caf\u{e9} CAF\u{c9}", "CAF\u{c9}"), 1);
    }

    #[::core::prelude::v1::test]
    fn find_counts_across_multibyte_boundaries() {
        // \u{130} lower-cases to two characters; the walk never splits one.
        assert_eq!(count_matches("a\u{130}b", "i\u{307}b"), 1);
        assert_eq!(count_matches("a\u{130}b", "A\u{130}B"), 0);
    }

    #[::core::prelude::v1::test]
    fn find_marks_cover_the_original_bytes() {
        let text = "caf\u{e9} CAF\u{c9}";
        let ranges = match_ranges(text, "caf\u{e9}");
        assert_eq!(ranges.len(), 2);
        assert_eq!(&text[ranges[0].clone()], "caf\u{e9}");
        assert_eq!(&text[ranges[1].clone()], "CAF\u{c9}");
        let ranges = match_ranges("a\u{130}b", "i\u{307}b");
        assert_eq!(ranges.len(), 1);
        assert_eq!(&"a\u{130}b"[ranges[0].clone()], "\u{130}b");
        assert!(match_ranges("text", "").is_empty());
    }

    fn body_with(html: Option<&str>, text: &str) -> ReaderBody {
        ReaderBody {
            html: html.map(str::to_string),
            text: text.to_string(),
            ..ReaderBody::default()
        }
    }

    #[::core::prelude::v1::test]
    fn find_counts_an_html_bodys_own_words() {
        // Tags and entities fall away, so the words read as the page
        // draws them, under the case rule the script runs: a capital in
        // the query asks for a capital, a lower-case one takes either.
        let body = body_with(Some("<p>Am <b>sterdam</b> &amp; caf\u{e9}</p>"), "");
        let text = find_text(&body);
        assert_eq!(count_matches(&text, "am"), 2);
        assert_eq!(count_matches(&text, "Am"), 1);
    }

    #[::core::prelude::v1::test]
    fn find_counts_only_the_body_the_reader_shows() {
        // A message carrying both parts draws its HTML, as GTK's page
        // does, so its plain part must not count a second time.
        let both = body_with(Some("<p>alpha</p>"), "alpha alpha");
        assert_eq!(count_matches(&find_text(&both), "alpha"), 1);
        let plain = body_with(None, "alpha alpha");
        assert_eq!(count_matches(&find_text(&plain), "alpha"), 2);
    }

    #[::core::prelude::v1::test]
    fn find_steps_wrap_at_the_ends_and_word_the_count() {
        let mut place = FindPlace::default();
        assert_eq!(place.label(), "");
        place.start("chapter");
        assert_eq!(place.label(), "No matches");
        place.counted(3);
        assert_eq!(place.label(), "1 of 3 matches");
        place.step(true);
        assert_eq!(place.label(), "2 of 3 matches");
        place.step(true);
        place.step(true);
        assert_eq!(place.label(), "1 of 3 matches");
        place.step(false);
        assert_eq!(place.label(), "3 of 3 matches");
        place.start("zzz");
        place.counted(0);
        place.step(true);
        assert_eq!(place.label(), "No matches");
        place.start("chapter");
        place.counted(1);
        assert_eq!(place.label(), "1 of 1 match");
    }

    #[cfg(target_os = "macos")]
    #[::core::prelude::v1::test]
    fn find_script_quotes_the_query() {
        let script = find_script("a\"b\\c", 2);
        assert!(script.starts_with("window.__pmFind = function"), "{script}");
        assert!(script.contains(r#"window.__pmFind("a\"b\\c", 2);"#), "{script}");
    }
}
