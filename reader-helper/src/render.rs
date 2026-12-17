//! One page at a time through a single WebKitGTK 4.1 view. See the
//! crate's `lib.rs` for the wire protocol.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk3 as gtk;
use mailrs_reader_helper::{LinkRect, Request, Response, WordRect, decode, encode};
use webkit2gtk::gio;
use webkit2gtk::glib;
use webkit2gtk::{
    LoadEvent, PrintOperation, PrintOperationExt, PrintOperationResponse, SnapshotOptions,
    SnapshotRegion, URISchemeRequestExt, URISchemeResponse, URISchemeResponseExt, WebContextExt,
    WebView, WebViewExt,
};

/// The scheme the shell's pages point their inline pictures at.
const SCHEME: &str = "mailrs-cid";

/// How long one phase may take before the render fails. A page that
/// cannot finish inside this is answered as an error and the shell
/// falls back to its own reader for that message.
const PHASE_LIMIT: Duration = Duration::from_secs(15);

type Pictures = Arc<std::sync::Mutex<HashMap<String, (String, Vec<u8>)>>>;

/// The finder one page runs: it unwraps last time's marks, wraps the
/// query's matches in `mark` elements and marks the `local`-th (1-based)
/// current. The same algorithm the shell runs in its macOS web views
/// (`app/src/gpui/find.rs`); the two copies must agree, since the shell
/// counts matches in Rust and only the page can say where they are.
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
      spans.push(-1);\
    }\
    for (var i = spans.length - 1; i >= 0; i--) {\
      if (spans[i] < 0) continue;\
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
    }\
  });\
};";

pub fn main() {
    gtk::init().expect("GTK 3 initializes");
    let pictures: Pictures = Arc::new(std::sync::Mutex::new(HashMap::new()));
    let (window, view) = build_view(&pictures);
    let stdin = std::io::stdin();
    let mut lines = stdin.lock().lines();
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    for line in lines.by_ref() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let request: Request = match serde_json::from_str(&line) {
            Ok(request) => request,
            Err(error) => {
                eprintln!("reader helper: cannot read a request: {error}");
                continue;
            }
        };
        let response = if request.op == "ping" {
            Response {
                id: request.id,
                ok: true,
                error: None,
                width_px: 0,
                height_px: 0,
                png: String::new(),
                links: Vec::new(),
                css_width: 0.0,
                marks: 0,
                words: Vec::new(),
            }
        } else if request.op == "print" {
            print_page(&window, &view, &pictures, &request)
        } else {
            render(&view, &pictures, &request)
        };
        let Ok(mut text) = serde_json::to_string(&response) else {
            continue;
        };
        text.push('\n');
        if out.write_all(text.as_bytes()).is_err() || out.flush().is_err() {
            break;
        }
    }
}

/// Builds the window and view the renders run in, and registers the
/// inline-picture scheme on the view's context.
fn build_view(pictures: &Pictures) -> (gtk::Window, WebView) {
    let window = gtk::Window::new(gtk::WindowType::Toplevel);
    window.set_title("reader");
    window.set_decorated(false);
    window.set_skip_taskbar_hint(true);
    window.set_skip_pager_hint(true);
    let view = WebView::new();
    let pictures = Arc::clone(pictures);
    let Some(context) = view.context() else {
        return (window, view);
    };
    context.register_uri_scheme(SCHEME, move |request: &webkit2gtk::URISchemeRequest| {
        let uri = request.uri().map(|uri| uri.to_string()).unwrap_or_default();
        let segment = uri.rsplit('/').next().unwrap_or_default();
        let held = pictures.lock().expect("picture slot");
        let found = held
            .get(segment)
            .or_else(|| held.get(&percent_decode(segment)));
        let (bytes, mime, status) = match found {
            Some((mime, bytes)) => (bytes.clone(), mime.clone(), 200),
            None => (Vec::new(), "text/plain".to_string(), 404),
        };
        drop(held);
        let stream = gio::MemoryInputStream::from_bytes(&glib::Bytes::from(&bytes));
        let response = URISchemeResponse::new(&stream, bytes.len() as i64);
        response.set_content_type(&mime);
        response.set_status(status, None);
        request.finish_with_response(&response);
    });
    window.add(&view);
    window.show_all();
    (window, view)
}

/// Reads a percent-encoded path segment back to the content id it
/// names. Only `%XX` escapes are undone; a `+` stays a plus, as it is
/// in a path.
fn percent_decode(segment: &str) -> String {
    let bytes = segment.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
            if let Ok(value) = u8::from_str_radix(hex, 16) {
                out.push(value);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The answer a request that could not be served gets.
fn failed(request: &Request, error: String) -> Response {
    Response {
        id: request.id,
        ok: false,
        error: Some(error),
        width_px: 0,
        height_px: 0,
        png: String::new(),
        links: Vec::new(),
        css_width: 0.0,
        marks: 0,
        words: Vec::new(),
    }
}

/// Loads one request's page into the view at the width, zoom and scale
/// it was asked for, and waits for the load to finish. The render and
/// the print run share it: both lay the page out the same way, and
/// only what happens after the load differs.
fn load_page(
    view: &WebView,
    pictures: &Pictures,
    request: &Request,
    alloc_w: i32,
    zoom: f64,
    scale: f64,
) -> Result<(), String> {
    {
        let mut held = pictures.lock().expect("picture slot");
        held.clear();
        for (cid, picture) in &request.cid {
            let Ok(bytes) = decode(&picture.data) else {
                continue;
            };
            held.insert(cid.clone(), (picture.mime.clone(), bytes));
        }
    }
    view.set_zoom_level(zoom);
    // The picture is shot over a transparent ground, the way the
    // shell's own web views paint transparent pages over the reader
    // column: the column's own surface shows around the page, in
    // either theme, with no seam to match.
    view.set_background_color(&gtk::gdk::RGBA::new(0.0, 0.0, 0.0, 0.0));
    force_size(view, alloc_w, (600.0 * scale) as i32);
    let finished = Rc::new(Cell::new(false));
    let handler = {
        let finished = Rc::clone(&finished);
        view.connect_load_changed(move |view, event| match event {
            LoadEvent::Started => {
                // A navigation the shell did not ask for (a link the
                // page followed on its own) stops where it stands. The
                // shell's own load starts at its base address.
                let uri = view.uri().unwrap_or_default();
                let own = uri.starts_with("https://reader.invalid/")
                    || uri.starts_with("about:")
                    || uri.starts_with(SCHEME);
                if !own {
                    view.stop_loading();
                }
            }
            LoadEvent::Finished => finished.set(true),
            _ => {}
        })
    };
    view.load_html(&request.html, Some("https://reader.invalid/"));
    let loaded = pump_until(|| finished.get(), PHASE_LIMIT);
    view.disconnect(handler);
    if loaded {
        Ok(())
    } else {
        Err("the page did not finish loading".to_string())
    }
}

/// Renders one request: load, mark the find, measure, resize, snapshot,
/// and read the links back. Every wait pumps the GTK loop with a
/// deadline, so a page that never finishes is an error answer rather
/// than a helper that never answers again.
fn render(view: &WebView, pictures: &Pictures, request: &Request) -> Response {
    let fail = |error: String| failed(request, error);
    let width_pt = if request.width > 0.0 {
        request.width
    } else {
        640.0
    };
    let zoom = request.zoom.clamp(0.5, 4.0) as f64;
    let scale = view.scale_factor().max(1) as f64;
    // The column the shell drew: at this zoom the page lays out narrower
    // by the zoom, and the allocation is the column in device pixels.
    let alloc_w = (width_pt as f64 * scale).round().max(1.0) as i32;
    if let Err(error) = load_page(view, pictures, request, alloc_w, zoom, scale) {
        return fail(error);
    }

    // The find marks go in before the measurement, so the height and
    // the picture carry them, and the count comes back with the render.
    let mut marks = 0_usize;
    if let Some(find) = &request.find
        && !find.query.is_empty()
    {
        let query = serde_json::to_string(&find.query).unwrap_or_else(|_| "\"\"".into());
        let script = format!(
            "{FIND_FN} window.__pmFind({query}, {}); \
             document.querySelectorAll('mark.pm-find').length;",
            find.index
        );
        if let Some(count) = evaluate(view, &script) {
            marks = count.trim().parse().unwrap_or(0);
        }
    }

    // The height walks every element's bottom edge, the way the
    // shell's own pages report it: the document's scroll height would
    // pad a short page to a tall viewport a previous page left behind.
    // The load finishing and the layout settling are not the same
    // moment: a page measured in between reports the previous page's
    // height at the previous zoom, which is how a tall page gets a
    // blank tail. Measure until two reads agree.
    let mut css = serde_json::Value::Null;
    for _ in 0..12 {
        let Some(text) = evaluate(
            view,
            "(function() { \
             var bottom = 0, scroll = window.scrollY || 0; \
             var nodes = document.body ? document.body.querySelectorAll('*') : []; \
             for (var i = 0; i < nodes.length; i++) { \
               var r = nodes[i].getBoundingClientRect(); \
               if (r.width || r.height) bottom = Math.max(bottom, r.bottom + scroll); \
             } \
             var pad = document.body ? (parseFloat(getComputedStyle(document.body).paddingBottom) || 0) : 0; \
             return JSON.stringify({h: bottom + pad, \
               iw: document.documentElement.clientWidth, \
               dpr: window.devicePixelRatio}); })()",
        ) else {
            return fail("the page did not measure".to_string());
        };
        if std::env::var_os("PENGUIN_MAIL_READER_HELPER_DEBUG").is_some() {
            eprintln!("reader helper: measured {text} zoom {zoom} scale {scale}");
        }
        let Ok(now) = serde_json::from_str::<serde_json::Value>(&text) else {
            return fail("the page measured unreadably".to_string());
        };
        let settled = css == now;
        css = now;
        if settled {
            break;
        }
        pump(Duration::from_millis(40));
    }
    let css_h = css["h"].as_f64().unwrap_or(0.0);
    let css_w = css["iw"].as_f64().unwrap_or(0.0);
    // The scroll height is in layout pixels. The zoom enlarges the
    // painting of those pixels, so the view must stand as many device
    // pixels tall as the layout holds, widened by both.
    let alloc_h = ((css_h * zoom * scale).round() as i32).clamp(1, 30_000);
    force_size(view, alloc_w, alloc_h);
    let placed = pump_until(
        || view.allocated_width() == alloc_w && view.allocated_height() == alloc_h,
        Duration::from_secs(3),
    );
    if !placed && std::env::var_os("PENGUIN_MAIL_READER_HELPER_DEBUG").is_some() {
        eprintln!(
            "reader helper: allocation settled at {}x{}, wanted {}x{}",
            view.allocated_width(),
            view.allocated_height(),
            alloc_w,
            alloc_h
        );
    }
    // One more turn of the loop so the resized painting lands before
    // the snapshot reads it.
    pump(Duration::from_millis(30));

    let png = snapshot(view);
    let Some(png) = png else {
        return fail("the page did not snapshot".to_string());
    };
    let (width_px, height_px) = png_size(&png);
    let links = links(view);
    let words = words(view);
    if std::env::var_os("PENGUIN_MAIL_READER_HELPER_DEBUG").is_some() {
        eprintln!(
            "reader helper: snapshot {width_px}x{height_px} css {css_w}x{css_h} links {}",
            links.len()
        );
    }
    Response {
        id: request.id,
        ok: true,
        error: None,
        width_px,
        height_px,
        png: encode(&png),
        links,
        css_width: css_w as f32,
        marks,
        words,
    }
}

/// Runs one script and brings its completion value back as a string.
/// Scripts that must answer structured data return JSON text.
fn evaluate(view: &WebView, script: &str) -> Option<String> {
    let slot = Rc::new(RefCell::new(None));
    let held = Rc::clone(&slot);
    view.evaluate_javascript(
        script,
        None,
        None,
        None::<&gio::Cancellable>,
        move |result: Result<java_script_core::Value, glib::Error>| {
            *held.borrow_mut() = result.ok().map(|value| value.to_string());
        },
    );
    if !pump_until(|| slot.borrow().is_some(), Duration::from_secs(5)) {
        return None;
    }
    slot.take()
}

/// Snapshots the view's whole allocation to PNG bytes.
fn snapshot(view: &WebView) -> Option<Vec<u8>> {
    let slot = Rc::new(RefCell::new(None));
    let held = Rc::clone(&slot);
    view.snapshot(
        SnapshotRegion::Visible,
        SnapshotOptions::TRANSPARENT_BACKGROUND,
        None::<&gio::Cancellable>,
        move |result: Result<cairo::Surface, glib::Error>| {
            *held.borrow_mut() = result.ok();
        },
    );
    if !pump_until(|| slot.borrow().is_some(), PHASE_LIMIT) {
        return None;
    }
    let surface = slot.borrow().as_ref()?.clone();
    let mut bytes = Vec::new();
    surface.write_to_png(&mut bytes).ok()?;
    Some(bytes)
}

/// The page's links with their places, CSS pixels from the page's top
/// left. Taken at the final size with the page scrolled home, which
/// is where the snapshot shows them.
fn links(view: &WebView) -> Vec<LinkRect> {
    let text = evaluate(
        view,
        "window.scrollTo(0, 0); JSON.stringify(\
         Array.from(document.querySelectorAll('a[href]')).map(function(a) {\
           var r = a.getBoundingClientRect();\
           return {href: a.href, text: (a.innerText || '').trim().slice(0, 80), x: r.left + window.scrollX, \
                   y: r.top + window.scrollY, w: r.width, h: r.height};\
         }).filter(function(l) { return l.w > 0 && l.h > 0; }))",
    );
    let Some(text) = text else { return Vec::new() };
    serde_json::from_str(&text).unwrap_or_default()
}

/// The page's words with their places, CSS pixels from the page's top
/// left. Taken with the links, at the final size scrolled home. Words
/// are the selectable runs of the page, and each carries the rendered
/// text before it exactly as the view's own selection copy spells it,
/// so the shell can join the words a drag touches without rewriting
/// their spaces or line breaks. A word the view cannot select (one
/// hidden by visibility) is left out.
fn words(view: &WebView) -> Vec<WordRect> {
    let script = r#"window.scrollTo(0, 0); JSON.stringify((function() {
      var text = '';
      try {
        var selection = window.getSelection();
        var all = document.createRange();
        all.selectNodeContents(document.body);
        selection.removeAllRanges();
        selection.addRange(all);
        text = selection.toString();
        selection.removeAllRanges();
      } catch (e) {}
      var out = [];
      var at = 0;
      var walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT, {
        acceptNode: function(node) {
          var tag = node.parentElement ? node.parentElement.tagName : '';
          return (tag === 'SCRIPT' || tag === 'STYLE' || tag === 'TEXTAREA')
            ? NodeFilter.FILTER_REJECT : NodeFilter.FILTER_ACCEPT;
        }
      });
      var nodes = [];
      while (walker.nextNode()) nodes.push(walker.currentNode);
      nodes.forEach(function(node) {
        var re = /\S+/g; var m;
        while ((m = re.exec(node.nodeValue)) !== null) {
          var range = document.createRange();
          range.setStart(node, m.index);
          range.setEnd(node, m.index + m[0].length);
          var rects = range.getClientRects();
          var pieces = [];
          for (var i = 0; i < rects.length; i++) {
            var b = rects[i];
            if (b.width > 0 && b.height > 0) {
              pieces.push({x: b.left + window.scrollX,
                y: b.top + window.scrollY, w: b.width, h: b.height});
            }
          }
          if (!pieces.length) return;
          var found = text.indexOf(m[0], at);
          if (found < 0) return;
          out.push({text: m[0], before: text.slice(at, found), pieces: pieces});
          at = found + m[0].length;
        }
      });
      return out;
    })())"#;
    let Some(text) = evaluate(view, script) else { return Vec::new() };
    serde_json::from_str(&text).unwrap_or_default()
}

/// Prints one request's page the way GTK's reader prints from its web
/// view: a print operation over the loaded page, with the desktop's
/// print dialog parented on the helper's own window. The dialog runs
/// its nested loop while the shell waits on the pipe, so the answer
/// comes back when the person closes it. A file the environment names
/// takes the dialog's place for the probe: the same operation, set to
/// print to that file without a person in the loop.
fn print_page(
    window: &gtk::Window,
    view: &WebView,
    pictures: &Pictures,
    request: &Request,
) -> Response {
    let zoom = request.zoom.clamp(0.5, 4.0) as f64;
    let scale = view.scale_factor().max(1) as f64;
    let width_pt = if request.width > 0.0 {
        request.width
    } else {
        800.0
    };
    let alloc_w = (width_pt as f64 * scale).round().max(1.0) as i32;
    if let Err(error) = load_page(view, pictures, request, alloc_w, zoom, scale) {
        return failed(request, error);
    }
    // One turn of the loop so the layout the print operation reads is
    // the settled one.
    pump(Duration::from_millis(400));
    let done = || Response {
        id: request.id,
        ok: true,
        error: None,
        width_px: 0,
        height_px: 0,
        png: String::new(),
        links: Vec::new(),
        css_width: 0.0,
        marks: 0,
        words: Vec::new(),
    };
    if let Ok(path) = std::env::var("PENGUIN_MAIL_READER_HELPER_PRINT_TO_FILE") {
        let settings = gtk::PrintSettings::new();
        settings.set_printer("Print to File");
        settings.set("output-uri", Some(&format!("file://{path}")));
        let operation = PrintOperation::new(view);
        operation.set_print_settings(&settings);
        let finished = Rc::new(Cell::new(false));
        let broke = Rc::new(Cell::new(false));
        {
            let finished = Rc::clone(&finished);
            operation.connect_finished(move |_| finished.set(true));
        }
        {
            let broke = Rc::clone(&broke);
            operation.connect_failed(move |_, _| broke.set(true));
        }
        operation.print();
        if !pump_until(
            || finished.get() || broke.get(),
            Duration::from_secs(30),
        ) {
            return failed(request, "printing did not finish".to_string());
        }
        if broke.get() {
            return failed(request, "printing failed".to_string());
        }
        return done();
    }
    let operation = PrintOperation::new(view);
    match operation.run_dialog(Some(window)) {
        PrintOperationResponse::Print => done(),
        _ => failed(request, "print cancelled".to_string()),
    }
}

/// The width and height a PNG declares in its first chunk.
fn png_size(png: &[u8]) -> (u32, u32) {
    if png.len() >= 24 && &png[12..16] == b"IHDR" {
        let word = |at: usize| u32::from_be_bytes([png[at], png[at + 1], png[at + 2], png[at + 3]]);
        (word(16), word(20))
    } else {
        (0, 0)
    }
}

/// Asks for a view size and resizes its window to match. A size
/// request alone does not shrink a shown window that a previous,
/// taller page stretched, which would leave the next page measured
/// and pictured at the old height.
fn force_size(view: &WebView, width: i32, height: i32) {
    view.set_size_request(width, height);
    if let Some(window) = view
        .toplevel()
        .and_then(|top| top.downcast::<gtk::Window>().ok())
    {
        window.resize(width, height);
    }
}

/// Pumps the GTK loop for a fixed span.
fn pump(span: Duration) {
    let until = Instant::now() + span;
    while Instant::now() < until {
        while gtk::events_pending() {
            gtk::main_iteration_do(false);
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// Pumps the GTK loop until `done` holds or the deadline passes.
fn pump_until(done: impl Fn() -> bool, limit: Duration) -> bool {
    let until = Instant::now() + limit;
    loop {
        while gtk::events_pending() {
            gtk::main_iteration_do(false);
        }
        if done() {
            return true;
        }
        if Instant::now() >= until {
            return done();
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_decoding_undoes_only_escapes() {
        assert_eq!(percent_decode("poster%40arts"), "poster@arts");
        assert_eq!(percent_decode("a+b"), "a+b");
        assert_eq!(percent_decode("%zz"), "%zz");
    }

    #[test]
    fn png_size_reads_the_header() {
        // A 1x1 transparent PNG.
        let png = decode(
            "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8Xw8AAwMCAO+ip1sAAAAASUVORK5CYII=",
        )
        .expect("decodes");
        assert_eq!(png_size(&png), (1, 1));
    }
}
