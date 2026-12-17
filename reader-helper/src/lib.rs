//! The wire protocol between the GPUI shell and its reader helper.
//!
//! The helper is a separate process that holds the only GTK 3 and
//! WebKitGTK 4.1 web view the Linux shell uses: the main process links
//! GTK 4 and WebKitGTK 6 for the GTK window, and the two stacks cannot
//! load into one process. The main process sends one rendered page at a
//! time over the helper's stdin as a single JSON line and reads one JSON
//! line back: a PNG of the page at the width it asked for, its size, the
//! links it carries with their places, and how many find matches it
//! marked. One request is answered before the next is read, so the
//! client needs no request ids of its own; the id rides along only so a
//! late answer can be told from the request that asked for it.
//!
//! `cid:` pictures travel inside the request, keyed by content id. The
//! page the shell builds points them at the `mailrs-cid` scheme, the
//! same address the macOS web view serves, and the helper answers that
//! scheme from the map it was sent. Nothing is fetched in the helper.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use base64::Engine as _;
use serde::{Deserialize, Serialize};

/// One request on the helper's stdin.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Request {
    pub id: u64,
    #[serde(default = "default_op")]
    pub op: String,
    /// The page, cleaned and wrapped the way the macOS reader builds it.
    #[serde(default)]
    pub html: String,
    /// The column width to lay the page out at, in points.
    #[serde(default)]
    pub width: f32,
    /// The reader's text-size zoom.
    #[serde(default = "default_zoom")]
    pub zoom: f32,
    /// Inline pictures by content id.
    #[serde(default)]
    pub cid: HashMap<String, CidPicture>,
    /// The find bar's query and the match it stands on (1-based, the
    /// bar's own numbering), when the bar is open.
    #[serde(default)]
    pub find: Option<Find>,
}

/// One inline picture's type and bytes, base64 on the wire.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CidPicture {
    pub mime: String,
    pub data: String,
}

/// The find state one render carries.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Find {
    pub query: String,
    pub index: usize,
}

/// One answer on the helper's stdout.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Response {
    pub id: u64,
    pub ok: bool,
    /// Why the render failed, when it did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The PNG's own size in pixels. The shell draws it at the width it
    /// asked for and the height this pair gives at that width, so the
    /// picture and the column agree at any zoom.
    #[serde(default)]
    pub width_px: u32,
    #[serde(default)]
    pub height_px: u32,
    /// The rendered page, base64.
    #[serde(default)]
    pub png: String,
    /// The page's links, in CSS pixels from the page's top left.
    #[serde(default)]
    pub links: Vec<LinkRect>,
    /// The CSS width the page was laid out at, so link places can be
    /// scaled to points.
    #[serde(default)]
    pub css_width: f32,
    /// How many matches the find marked in this page.
    #[serde(default)]
    pub marks: usize,
    /// The page's words with their places in CSS pixels, so the shell
    /// can select text over its picture of the page and copy it.
    #[serde(default)]
    pub words: Vec<WordRect>,
}

/// One link's address and place in the page.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LinkRect {
    pub href: String,
    /// The words the link shows, so its click place can be named.
    #[serde(default)]
    pub text: String,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// One word of the page and its place in CSS pixels from the page's
/// top left. A word the layout splits across lines carries one piece
/// per line.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WordRect {
    pub text: String,
    /// The rendered text between the previous word of the page and this
    /// one, exactly as WebKit's own selection copy spells it: spaces,
    /// tabs, line breaks, paragraph gaps and no-break spaces.
    #[serde(default)]
    pub before: String,
    #[serde(default)]
    pub pieces: Vec<WordRectPiece>,
}

/// One line piece of a word. A word the layout breaks across lines has
/// one piece for each line it sits on.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct WordRectPiece {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl WordRect {
    /// Whether any line piece of the word lies inside the drag rectangle.
    pub fn touches(&self, left: f32, top: f32, right: f32, bottom: f32) -> bool {
        self.pieces.iter().any(|piece| {
            piece.x + piece.w > left
                && piece.x < right
                && piece.y + piece.h > top
                && piece.y < bottom
        })
    }

    /// The width and height of the word's first piece, for callers that
    /// only need a sanity check that it was laid out.
    pub fn size(&self) -> Option<(f32, f32)> {
        self.pieces.first().map(|piece| (piece.w, piece.h))
    }
}

fn default_op() -> String {
    "render".to_string()
}

fn default_zoom() -> f32 {
    1.0
}

impl Request {
    /// A liveness check that renders nothing.
    pub fn ping(id: u64) -> Request {
        Request {
            id,
            op: "ping".to_string(),
            html: String::new(),
            width: 0.0,
            zoom: 1.0,
            cid: HashMap::new(),
            find: None,
        }
    }
}

/// The long-lived helper process, spoken to one request at a time.
pub struct Client {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next: u64,
}

impl Client {
    /// Starts the helper at `program`. Its stderr stays attached to the
    /// shell's own, so a renderer failure reads in the shell's log.
    pub fn spawn(program: &std::path::Path) -> std::io::Result<Client> {
        let mut child = Command::new(program)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let stdin = child.stdin.take().expect("piped stdin");
        let stdout = BufReader::new(child.stdout.take().expect("piped stdout"));
        Ok(Client {
            child,
            stdin,
            stdout,
            next: 0,
        })
    }

    /// Where the helper binary lives next to a running copy of the app,
    /// or where `PENGUIN_MAIL_READER_HELPER` points. `None` asks the
    /// caller to fall back to the in-process reader.
    pub fn locate() -> Option<std::path::PathBuf> {
        if let Ok(asked) = std::env::var("PENGUIN_MAIL_READER_HELPER")
            && !asked.is_empty()
        {
            let path = std::path::PathBuf::from(asked);
            if path.exists() {
                return Some(path);
            }
        }
        let exe = std::env::current_exe().ok()?;
        let sibling = exe.parent()?.join("penguin-mail-reader-helper");
        sibling.exists().then_some(sibling)
    }

    /// Sends one request and waits for its answer. The helper answers
    /// in order, so the next line on its stdout belongs to this request.
    pub fn roundtrip(&mut self, request: &Request) -> Result<Response, String> {
        let mut line = serde_json::to_string(request).map_err(|e| e.to_string())?;
        line.push('\n');
        self.stdin
            .write_all(line.as_bytes())
            .map_err(|e| format!("writing to the reader helper: {e}"))?;
        self.stdin
            .flush()
            .map_err(|e| format!("writing to the reader helper: {e}"))?;
        let mut answer = String::new();
        let read = self
            .stdout
            .read_line(&mut answer)
            .map_err(|e| format!("reading from the reader helper: {e}"))?;
        if read == 0 {
            return Err("the reader helper ended without answering".to_string());
        }
        let response: Response = serde_json::from_str(&answer)
            .map_err(|e| format!("the reader helper answered: {e}"))?;
        if response.id != request.id {
            return Err("the reader helper answered a different request".to_string());
        }
        Ok(response)
    }

    /// Renders one page. Answers `Err` only when the helper could not
    /// be spoken to; a page that failed to render comes back in the
    /// response with `ok` off.
    pub fn render(&mut self, request: &mut Request) -> Result<Response, String> {
        self.next += 1;
        request.id = self.next;
        self.roundtrip(request)
    }

    /// Asks whether the helper still answers.
    pub fn ping(&mut self) -> bool {
        self.next += 1;
        self.roundtrip(&Request::ping(self.next))
            .is_ok_and(|r| r.ok)
    }

    /// Whether the process is still running.
    pub fn alive(&mut self) -> bool {
        self.child.try_wait().is_ok_and(|s| s.is_none())
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Encodes bytes the way the wire carries them.
pub fn encode(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// Decodes what the wire carried.
pub fn decode(text: &str) -> Result<Vec<u8>, base64::DecodeError> {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.decode(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_round_trips_through_json() {
        let mut cid = HashMap::new();
        cid.insert(
            "poster@arts".to_string(),
            CidPicture {
                mime: "image/png".to_string(),
                data: encode(&[1, 2, 3]),
            },
        );
        let request = Request {
            id: 7,
            op: "render".to_string(),
            html: "<p>hi</p>".to_string(),
            width: 640.0,
            zoom: 1.25,
            cid,
            find: Some(Find {
                query: "hi".to_string(),
                index: 1,
            }),
        };
        let line = serde_json::to_string(&request).expect("serializes");
        let back: Request = serde_json::from_str(&line).expect("reads back");
        assert_eq!(back.id, 7);
        assert_eq!(back.width, 640.0);
        assert_eq!(back.zoom, 1.25);
        assert_eq!(
            decode(&back.cid["poster@arts"].data).expect("decodes"),
            vec![1, 2, 3]
        );
        assert_eq!(back.find.expect("find").query, "hi");
    }

    #[test]
    fn a_response_without_optional_fields_reads() {
        let response: Response = serde_json::from_str(r#"{"id":3,"ok":true}"#).expect("reads");
        assert_eq!(response.width_px, 0);
        assert!(response.links.is_empty());
        assert!(response.error.is_none());
    }

    #[test]
    fn png_bytes_survive_the_wire_encoding() {
        let bytes = decode(&encode(&[0xff, 0xd8, 0, 1, 2])).expect("decodes");
        assert_eq!(bytes, vec![0xff, 0xd8, 0, 1, 2]);
    }
}
