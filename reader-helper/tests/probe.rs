//! The helper renders a real page through a real WebKitGTK 4.1 view:
//! a `cid:` picture served over the helper's own scheme, the measured
//! height that picture gives the page, a find query marked in it, and
//! the page's links with their places.
//!
//! The test needs a display. Under `cargo test` there usually is none,
//! so it borrows `xvfb-run` when one is not set, and skips quietly
//! when neither exists, the way the Docker-backed suites skip.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};

use mailrs_reader_helper::{CidPicture, Client, Find, LinkRect, Request, Response, WordRect};

/// A 8x8 solid red PNG, encoded here so the bytes are certainly red.
fn red_png() -> Vec<u8> {
    fn chunk(tag: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(tag);
        out.extend_from_slice(data);
        let mut crc_input = tag.to_vec();
        crc_input.extend_from_slice(data);
        out.extend_from_slice(&crc32(&crc_input).to_be_bytes());
        out
    }
    fn crc32(bytes: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFFu32;
        for &byte in bytes {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg());
            }
        }
        !crc
    }
    let mut row = vec![0u8];
    row.extend([255, 0, 0].repeat(8));
    let mut raw = Vec::new();
    for _ in 0..8 {
        raw.extend_from_slice(&row);
    }
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&8u32.to_be_bytes());
    ihdr.extend_from_slice(&8u32.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    png.extend(chunk(b"IHDR", &ihdr));
    png.extend(chunk(b"IDAT", &zlib_store(&raw)));
    png.extend(chunk(b"IEND", &[]));
    png
}

/// A stored (uncompressed) zlib stream wrapping `data`: WebKit's PNG
/// decoder reads it as happily as a compressed one.
fn zlib_store(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x78, 0x01];
    let mut chunks = data.chunks(65_535).peekable();
    while let Some(chunk) = chunks.next() {
        out.push(if chunks.peek().is_some() { 0 } else { 1 });
        let len = chunk.len() as u16;
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&(!len).to_le_bytes());
        out.extend_from_slice(chunk);
    }
    if data.is_empty() {
        out.extend_from_slice(&[1, 0, 0, 0xFF, 0xFF]);
    }
    let mut a: u32 = 1;
    let mut b: u32 = 0;
    for &byte in data {
        a = (a + u32::from(byte)) % 65521;
        b = (b + a) % 65521;
    }
    out.extend_from_slice(&((b << 16) | a).to_be_bytes());
    out
}

struct Helper {
    child: Child,
    stdin: std::process::ChildStdin,
    stdout: BufReader<std::process::ChildStdout>,
}

impl Helper {
    fn roundtrip(&mut self, request: &Request) -> Response {
        let mut line = serde_json::to_string(request).expect("serializes");
        line.push('\n');
        self.stdin.write_all(line.as_bytes()).expect("writes");
        self.stdin.flush().expect("flushes");
        let mut answer = String::new();
        let read = self.stdout.read_line(&mut answer).expect("reads");
        assert!(read > 0, "the helper ended without answering");
        serde_json::from_str(&answer).expect("the helper answered JSON")
    }

    fn render(&mut self, request: &mut Request) -> Response {
        request.id = 41;
        self.roundtrip(request)
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn spawn() -> Option<Helper> {
    let bin = env!("CARGO_BIN_EXE_penguin-mail-reader-helper");
    let mut command;
    if std::env::var_os("DISPLAY").is_some_and(|d| !d.is_empty()) {
        command = Command::new(bin);
    } else if which("xvfb-run") {
        command = Command::new("xvfb-run");
        command.args(["-a", "-s", "-screen 0 1600x1200x24", bin]);
    } else {
        eprintln!("skipping helper probe: no DISPLAY and no xvfb-run");
        return None;
    }
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .ok()?;
    let stdin = child.stdin.take()?;
    let stdout = BufReader::new(child.stdout.take()?);
    Some(Helper {
        child,
        stdin,
        stdout,
    })
}

fn which(program: &str) -> bool {
    std::env::var_os("PATH")
        .map(|paths| std::env::split_paths(&paths).any(|dir| dir.join(program).exists()))
        .unwrap_or(false)
}

fn page(with_picture: bool) -> String {
    let img = if with_picture {
        "<img src=\"mailrs-cid://acct/msg/0/poster@arts\" alt=\"poster\" \
         width=\"120\" height=\"80\">"
    } else {
        ""
    };
    format!(
        "<style>body{{margin:0;font-family:sans-serif}}\
         .reader-page{{padding:10px}}</style>\
         <div class=\"reader-page\"><h1>Season opener</h1>\
         <p>Findme word here and \
         <a href=\"https://example.com/tickets\">book tickets</a> now.</p>\
         {img}<p>findme again</p></div>"
    )
}

fn request(html: String, cid: HashMap<String, CidPicture>) -> Request {
    Request {
        id: 0,
        op: "render".to_string(),
        html,
        width: 640.0,
        zoom: 1.0,
        cid,
        find: None,
    }
}

#[test]
fn renders_cid_height_find_and_links() {
    let Some(mut helper) = spawn() else {
        return;
    };
    let ping = helper.roundtrip(&Request::ping(1));
    assert!(ping.ok, "ping failed: {:?}", ping.error);

    let mut with_cid = HashMap::new();
    with_cid.insert(
        "poster@arts".to_string(),
        CidPicture {
            mime: "image/png".to_string(),
            data: mailrs_reader_helper::encode(&red_png()),
        },
    );
    let laden = helper.render(&mut request(page(true), with_cid));
    assert!(laden.ok, "render failed: {:?}", laden.error);
    assert_eq!(laden.width_px, 640);
    assert!(
        laden.height_px > 150,
        "renders suspiciously short: {}",
        laden.height_px
    );
    assert!(!laden.png.is_empty());
    let bare = helper.render(&mut request(page(false), HashMap::new()));
    assert!(bare.ok, "render failed: {:?}", bare.error);
    assert!(
        laden.height_px >= bare.height_px + 60,
        "the 80px poster should add its height: with {} without {}",
        laden.height_px,
        bare.height_px
    );

    let link: &LinkRect = laden
        .links
        .iter()
        .find(|link| link.href == "https://example.com/tickets")
        .expect("the page's link comes back");
    assert_eq!(link.text, "book tickets");
    assert!(link.w > 10.0 && link.h > 5.0, "link sized oddly: {link:?}");
    assert!(
        laden
            .words
            .iter()
            .any(|word| word.text == "Findme"
                && word.size().is_some_and(|(w, h)| w > 5.0 && h > 5.0)),
        "the page's words come back with their places"
    );
    assert!(
        laden.words.iter().any(|word| word.text == "book"),
        "a word inside a link is a word too"
    );

    let mut marked = request(page(true), HashMap::new());
    marked.find = Some(Find {
        query: "findme".to_string(),
        index: 2,
    });
    let found = helper.render(&mut marked);
    assert!(found.ok, "find render failed: {:?}", found.error);
    assert_eq!(
        found.marks, 2,
        "both Findme/findme count, case-insensitively"
    );

    // The client half of the crate speaks the same protocol.
    let _ = Client::locate();
}

#[test]
fn renders_receipt_card_links() {
    let Some(mut helper) = spawn() else {
        return;
    };
    let html = "<div class=\"receipt-card\">\
                <a class=\"pill\" href=\"mailrs:receipt/send/m1\">Send Receipt</a>\
                <a class=\"pill\" href=\"mailrs:receipt/decline/m1\">Don't Send</a></div>"
        .to_string()
        + &page(false);
    let rendered = helper.render(&mut request(html, HashMap::new()));
    assert!(rendered.ok, "render failed: {:?}", rendered.error);
    assert!(
        rendered
            .links
            .iter()
            .any(|link| link.href == "mailrs:receipt/send/m1"),
        "the card's send answer comes back as a link place: {:?}",
        rendered.links
    );
    assert!(
        rendered
            .links
            .iter()
            .any(|link| link.href == "mailrs:receipt/decline/m1"),
        "the card's decline answer comes back as a link place"
    );
}

/// Joins the words of a rendered page the way the shell copies them:
/// each word after the first carries the exact separator before it.
fn words_text(words: &[WordRect]) -> String {
    let mut text = String::new();
    for (at, word) in words.iter().enumerate() {
        if at > 0 {
            text.push_str(&word.before);
        }
        text.push_str(&word.text);
    }
    text
}

#[test]
fn words_keep_the_pages_own_spacing_and_breaks() {
    let Some(mut helper) = spawn() else {
        return;
    };
    let html = "<div style=\"white-space:pre-wrap\">one   two\n  three</div>\
                <p>para  one</p><p>para two</p>\
                <div>alpha&nbsp;&nbsp;beta</div>\
                <div style=\"width:60px;overflow-wrap:anywhere\">\
                alpha supercalifragilisticexpialidocious beta</div>"
        .to_string();
    let rendered = helper.render(&mut request(html, HashMap::new()));
    assert!(rendered.ok, "render failed: {:?}", rendered.error);
    let expected = "one   two\n  three\npara one\n\npara two\n\n\
                    alpha\u{a0}\u{a0}beta\n\
                    alpha supercalifragilisticexpialidocious beta";
    assert_eq!(
        words_text(&rendered.words),
        expected,
        "the separators reproduce WebKit's own selection copy, spacing and all"
    );
    let long = rendered
        .words
        .iter()
        .find(|word| word.text == "supercalifragilisticexpialidocious")
        .expect("the wrapped word comes back");
    assert!(
        long.pieces.len() > 1,
        "the wrapped word carries one piece per line: {:?}",
        long.pieces
    );
    assert_eq!(
        rendered
            .words
            .iter()
            .filter(|word| word.text == "supercalifragilisticexpialidocious")
            .count(),
        1,
        "a word the layout splits across lines is still one word"
    );
}

#[test]
fn prints_a_page_to_file() {
    let path = std::env::temp_dir().join("penguin-mail-helper-probe-print.pdf");
    let _ = std::fs::remove_file(&path);
    // Set before the spawn: the helper reads it per print, from the
    // environment it was started with, the way the probe's other
    // renders never print and never see it.
    // SAFETY: the only other reader of this variable is a print
    // request, which no other test in this binary sends.
    unsafe {
        std::env::set_var("PENGUIN_MAIL_READER_HELPER_PRINT_TO_FILE", &path);
    }
    let Some(mut helper) = spawn() else {
        return;
    };
    let mut cid = HashMap::new();
    cid.insert(
        "poster@arts".to_string(),
        CidPicture {
            mime: "image/png".to_string(),
            data: mailrs_reader_helper::encode(&red_png()),
        },
    );
    let mut printed = request(page(true), cid);
    printed.op = "print".to_string();
    let answer = helper.render(&mut printed);
    assert!(answer.ok, "print failed: {:?}", answer.error);
    let bytes = std::fs::read(&path).expect("the print wrote its file");
    assert!(
        bytes.starts_with(b"%PDF"),
        "the printed file is a PDF, headed: {:?}",
        String::from_utf8_lossy(&bytes[..bytes.len().min(16)])
    );
}
