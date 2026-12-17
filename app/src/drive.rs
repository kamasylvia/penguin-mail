//! Drives a debug build on macOS from a script, without touching the
//! person's own mouse or keyboard.
//!
//! `PENGUIN_MAIL_DRIVE=script.txt` names the script. Each step is built as
//! an AppKit event and posted to this process's own queue, where GDK and
//! the web views take it as they would a real one; nothing passes through
//! the system's input, so the cursor stays where the person left it and
//! the window may sit behind others. `shot` saves the window with
//! `screencapture -l`, which reads a covered window as well, into the
//! folder `PENGUIN_MAIL_DRIVE_SHOTS` names, or the script's own.
//!
//! The steps, one a line, `#` starting a comment. Points count from the
//! content view's top left. A shot carries the window's titlebar too, so
//! a point read off a screenshot sits about 32 points below the step
//! that reaches it. A control that moved since the shot, as a card does
//! when an answer lands and adds a line, needs a new shot rather than
//! the old point:
//!
//! ```text
//! wait 500              milliseconds
//! window Penguin Mail   the window whose title holds these words
//! resize 900 600        the window's size, in points
//! click 528 350         also rclick, for the right button
//! drag 220 300 320 300  the left button held from one point to another
//! dclick 528 350        two left clicks in one pair, as AppKit counts them
//! scroll 700 400 -300   pixels, negative to go down
//! touch-scroll 700 400 20 begin  also change or end, for a touchpad gesture
//! key f cmd             a key by name, with cmd, ctrl, alt or shift
//! type Lisbon           text, one key each
//! shot open-thread      saves open-thread.png
//! check-menu            checks the native Settings menu and opens its dialog
//! check-dock 5          checks the Dock unread count; 0 means no badge
//! action win.select-all runs a GTK action on the active window
//! check-web URL         checks scheme task cleanup and a local image-blocking fixture
//! log anything          says it on stderr
//! quit
//! ```
//!
//! Linux has `scripts/demo-shot.sh`, which drives the app over the
//! accessibility bus instead. The GPUI shell runs the same script language
//! through `run_steps` with its own sleeps; see `gpui/drive.rs`. On Linux a
//! debug build with the GPUI shell runs it under Xvfb through `xdotool` and
//! ImageMagick's `import`, which `scripts/drive-gpui-linux.sh` sets up.

use std::path::{Path, PathBuf};
use std::time::Duration;

#[cfg(target_os = "macos")]
use adw::prelude::*;
#[cfg(target_os = "macos")]
use gtk::{gio, glib};
#[cfg(target_os = "macos")]
use objc2::MainThreadMarker;
#[cfg(target_os = "macos")]
use objc2::rc::Retained;
#[cfg(target_os = "macos")]
use objc2_app_kit::{NSApplication, NSEvent, NSEventModifierFlags, NSEventType, NSWindow};
#[cfg(target_os = "macos")]
use objc2_core_graphics::{
    CGEvent, CGEventField, CGEventType, CGMouseButton, CGScrollEventUnit,
};
#[cfg(target_os = "macos")]
use objc2_foundation::{NSPoint, NSString};

/// One line of a script.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Step {
    Wait(u64),
    Window(String),
    Resize {
        width: f64,
        height: f64,
    },
    /// Puts the window's top left at a screen point, so shots land on
    /// the same pixels every run.
    Move { x: f64, y: f64 },
    /// Parks the pointer without pressing, for hovers and submenus.
    Hover { x: f64, y: f64 },
    Click {
        x: f64,
        y: f64,
        right: bool,
    },
    /// A left button held from one point to another, for the dividers
    /// between the columns.
    Drag {
        from: (f64, f64),
        to: (f64, f64),
    },
    /// Two left clicks in one event pair, the way AppKit counts a double
    /// click.
    DoubleClick {
        x: f64,
        y: f64,
    },
    Scroll {
        x: f64,
        y: f64,
        dy: i32,
        phase: Option<i64>,
    },
    Key {
        name: String,
        modifiers: Vec<String>,
    },
    Type(String),
    Shot(String),
    CheckMenu,
    CheckDock(u64),
    Action(String),
    CheckWeb(String),
    Log(String),
    DumpViews,
    Quit,
}

pub(crate) fn parse(script: &str) -> Result<Vec<Step>, String> {
    let mut steps = Vec::new();
    for (number, line) in script.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
        let rest = rest.trim();
        let numbers = || -> Result<Vec<f64>, String> {
            rest.split_whitespace()
                .map(|n| {
                    n.parse::<f64>()
                        .map_err(|_| format!("line {}: {n} is no number", number + 1))
                })
                .collect()
        };
        let step =
            match word {
                "wait" => Step::Wait(numbers()?.first().copied().unwrap_or(0.0) as u64),
                "window" => Step::Window(rest.to_string()),
                "resize" => match numbers()?[..] {
                    [width, height] => Step::Resize { width, height },
                    _ => {
                        return Err(format!(
                            "line {}: resize takes a width and a height",
                            number + 1
                        ));
                    }
                },
                "move" => match numbers()?[..] {
                    [x, y] => Step::Move { x, y },
                    _ => {
                        return Err(format!(
                            "line {}: move takes x and y",
                            number + 1
                        ));
                    }
                },
                "hover" => match numbers()?[..] {
                    [x, y] => Step::Hover { x, y },
                    _ => {
                        return Err(format!(
                            "line {}: hover takes x and y",
                            number + 1
                        ));
                    }
                },
                "click" | "rclick" => match numbers()?[..] {
                    [x, y] => Step::Click {
                        x,
                        y,
                        right: word == "rclick",
                    },
                    _ => return Err(format!("line {}: {word} takes x and y", number + 1)),
                },
                "dclick" => match numbers()?[..] {
                    [x, y] => Step::DoubleClick { x, y },
                    _ => return Err(format!("line {}: dclick takes x and y", number + 1)),
                },
                "drag" => match numbers()?[..] {
                    [x1, y1, x2, y2] => Step::Drag {
                        from: (x1, y1),
                        to: (x2, y2),
                    },
                    _ => {
                        return Err(format!(
                            "line {}: drag takes x1, y1, x2 and y2",
                            number + 1
                        ));
                    }
                },
                "scroll" => match numbers()?[..] {
                    [x, y, dy] => Step::Scroll {
                        x,
                        y,
                        dy: dy as i32,
                        phase: None,
                    },
                    _ => return Err(format!("line {}: scroll takes x, y and dy", number + 1)),
                },
                "touch-scroll" => {
                    let parts: Vec<_> = rest.split_whitespace().collect();
                    if parts.len() != 4 {
                        return Err("touch-scroll takes x, y, dy and begin/change/end".into());
                    }
                    let number = |n: usize| {
                        parts[n]
                            .parse::<f64>()
                            .map_err(|_| "touch-scroll needs numbers".to_string())
                    };
                    let phase = match parts[3] {
                        "begin" => 1,
                        "change" => 2,
                        "end" => 4,
                        _ => return Err("touch-scroll phase must be begin, change or end".into()),
                    };
                    Step::Scroll {
                        x: number(0)?,
                        y: number(1)?,
                        dy: number(2)? as i32,
                        phase: Some(phase),
                    }
                }
                "key" => {
                    let mut words = rest.split_whitespace().map(str::to_string);
                    let Some(name) = words.next() else {
                        return Err(format!("line {}: key takes a name", number + 1));
                    };
                    Step::Key {
                        name,
                        modifiers: words.collect(),
                    }
                }
                "type" => Step::Type(rest.to_string()),
                "shot" => Step::Shot(rest.to_string()),
                "check-menu" => Step::CheckMenu,
                "check-dock" => Step::CheckDock(rest.parse().map_err(|_| {
                    format!("line {}: check-dock takes an unread count", number + 1)
                })?),
                "action" => Step::Action(rest.to_string()),
                "check-web" => Step::CheckWeb(rest.to_string()),
                "log" => Step::Log(rest.to_string()),
                "dump-views" => Step::DumpViews,
                "quit" => Step::Quit,
                _ => return Err(format!("line {}: no step called {word}", number + 1)),
            };
        steps.push(step);
    }
    Ok(steps)
}

/// The AppKit key code and the text a key types, on a US layout.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn key_of(name: &str) -> Option<(u16, String)> {
    let named = match name {
        "Return" => Some((36, "\r")),
        "Tab" => Some((48, "\t")),
        "space" => Some((49, " ")),
        "BackSpace" => Some((51, "\u{7f}")),
        "Escape" => Some((53, "\u{1b}")),
        "Left" => Some((123, "\u{f702}")),
        "Right" => Some((124, "\u{f703}")),
        "Down" => Some((125, "\u{f701}")),
        "Up" => Some((126, "\u{f700}")),
        "Page_Up" => Some((116, "\u{f72c}")),
        "Page_Down" => Some((121, "\u{f72d}")),
        "Home" => Some((115, "\u{f729}")),
        "End" => Some((119, "\u{f72b}")),
        _ => None,
    };
    if let Some((code, text)) = named {
        return Some((code, text.to_string()));
    }
    let mut chars = name.chars();
    let (Some(c), None) = (chars.next(), chars.next()) else {
        return None;
    };
    const CODES: &[(char, u16)] = &[
        ('a', 0),
        ('s', 1),
        ('d', 2),
        ('f', 3),
        ('h', 4),
        ('g', 5),
        ('z', 6),
        ('x', 7),
        ('c', 8),
        ('v', 9),
        ('b', 11),
        ('q', 12),
        ('w', 13),
        ('e', 14),
        ('r', 15),
        ('y', 16),
        ('t', 17),
        ('1', 18),
        ('2', 19),
        ('3', 20),
        ('4', 21),
        ('6', 22),
        ('5', 23),
        ('=', 24),
        ('9', 25),
        ('7', 26),
        ('-', 27),
        ('8', 28),
        ('0', 29),
        (']', 30),
        ('o', 31),
        ('u', 32),
        ('[', 33),
        ('i', 34),
        ('p', 35),
        ('l', 37),
        ('j', 38),
        ('\'', 39),
        ('k', 40),
        (';', 41),
        ('\\', 42),
        (',', 43),
        ('/', 44),
        ('n', 45),
        ('m', 46),
        ('.', 47),
        ('`', 50),
        (' ', 49),
    ];
    let lower = c.to_ascii_lowercase();
    let code = CODES
        .iter()
        .find(|(key, _)| *key == lower)
        .map(|(_, code)| *code)?;
    Some((code, c.to_string()))
}

/// Starts the script `PENGUIN_MAIL_DRIVE` names, if it names one, once the
/// first window is up.
#[cfg(target_os = "macos")]
pub fn from_env() {
    // Under `--gpui` no glib loop runs, so the future below would never
    // execute; the GPUI driver reads the same variable there.
    if std::env::args_os().any(|arg| arg == "--gpui") {
        return;
    }
    let Some((steps, shots)) = script_from_env() else {
        return;
    };
    glib::spawn_future_local(async move {
        run_steps(steps, shots, glib::timeout_future, gtk_step).await;
    });
}

/// The script `PENGUIN_MAIL_DRIVE` names and where its shots land, or
/// `None` when it names none. A script that cannot be read or parsed is
/// reported and counts as none.
pub(crate) fn script_from_env() -> Option<(Vec<Step>, PathBuf)> {
    let path = std::env::var_os("PENGUIN_MAIL_DRIVE").map(PathBuf::from)?;
    let steps = match std::fs::read_to_string(&path)
        .map_err(|err| err.to_string())
        .and_then(|script| parse(&script))
    {
        Ok(steps) => steps,
        Err(err) => {
            eprintln!("drive: {}: {err}", path.display());
            return None;
        }
    };
    let shots = std::env::var_os("PENGUIN_MAIL_DRIVE_SHOTS")
        .map(PathBuf::from)
        .or_else(|| path.parent().map(Path::to_path_buf))
        .unwrap_or_default();
    Some((steps, shots))
}

/// Runs `steps` against the window `Driver` finds, waiting out each
/// pause through `sleep`. The steps only the GTK window answers go to
/// `gtk_step`; the GPUI driver refuses those.
pub(crate) async fn run_steps<S, SFut, G, GFut>(
    steps: Vec<Step>,
    shots: PathBuf,
    sleep: S,
    gtk_step: G,
) where
    S: Fn(Duration) -> SFut,
    SFut: Future<Output = ()>,
    G: Fn(Step) -> GFut,
    GFut: Future<Output = ()>,
{
    let mut driver = Driver {
        window: None,
        title: "Penguin Mail".to_string(),
        shots,
    };
    // The first window arrives a moment after the loop does.
    while driver.target().is_none() {
        sleep(Duration::from_millis(200)).await;
    }
    sleep(Duration::from_millis(800)).await;
    for step in steps {
        driver.run(step, &sleep, &gtk_step).await;
    }
}

/// The steps only the GTK window answers: running a GTK action,
/// checking the native Settings menu, and the web fixture check.
#[cfg(target_os = "macos")]
async fn gtk_step(step: Step) {
    match step {
        Step::CheckWeb(url) => crate::web::check_macos(&url).await,
        Step::Action(name) => {
            let app = gio::Application::default()
                .unwrap()
                .downcast::<gtk::Application>()
                .unwrap();
            let window = app.active_window().expect("GTK tracks the active window");
            gtk::prelude::WidgetExt::activate_action(&window, &name, None)
                .expect("the action exists");
            glib::timeout_future(Duration::from_millis(120)).await;
        }
        Step::CheckMenu => {
            let native = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
            let menu = native
                .mainMenu()
                .expect("the application owns a native menu");
            let app_menu = menu.itemArray().firstObject().unwrap().submenu().unwrap();
            let settings = app_menu
                .itemArray()
                .iter()
                .find(|item| item.keyEquivalent().to_string() == ",")
                .expect("Settings has the Command-comma shortcut");
            assert!(
                settings
                    .keyEquivalentModifierMask()
                    .contains(NSEventModifierFlags::Command)
            );
            let app = gio::Application::default()
                .unwrap()
                .downcast::<gtk::Application>()
                .unwrap();
            let window = app
                .active_window()
                .expect("GTK tracks the active window")
                .downcast::<adw::Window>()
                .unwrap();
            assert!(app.is_action_enabled("preferences"));
            assert!(window.visible_dialog().is_none());
            app_menu.performActionForItemAtIndex(app_menu.indexOfItem(&settings));
            glib::timeout_future(Duration::from_millis(400)).await;
            let dialog = window
                .visible_dialog()
                .expect("the native menu opens Settings");
            assert!(dialog.has_css_class("mail-preferences"));
            app_menu.performActionForItemAtIndex(app_menu.indexOfItem(&settings));
            glib::timeout_future(Duration::from_millis(400)).await;
            dialog.close();
            glib::timeout_future(Duration::from_millis(600)).await;
            assert!(
                window.visible_dialog().is_none(),
                "a second Settings press opens no second dialog"
            );
            eprintln!("drive: native Settings menu and Command-comma passed");
        }
        other => eprintln!("drive: {other:?} is no GTK step"),
    }
}

/// The window and the folder a Linux run drives, through the X server.
#[cfg(target_os = "linux")]
pub(crate) struct Driver {
    window: Option<u64>,
    title: String,
    shots: PathBuf,
}

/// The steps `drive-gpui-linux.sh` runs under Xvfb: input goes through
/// xdotool (XTest), so the X server hands it to this process's own window
/// as real input, and shots go through ImageMagick's import.
#[cfg(target_os = "linux")]
impl Driver {
    /// The window whose title holds the words asked for.
    fn target(&mut self) -> Option<u64> {
        let mut pattern = String::new();
        for c in self.title.chars() {
            if ".^$*+?()[]{}|\\".contains(c) {
                pattern.push('\\');
            }
            pattern.push(c);
        }
        let output = std::process::Command::new("xdotool")
            .args(["search", "--onlyvisible", "--name", &pattern])
            .output()
            .ok()?;
        let id = String::from_utf8_lossy(&output.stdout)
            .lines()
            .next()?
            .trim()
            .parse()
            .ok()?;
        self.window = Some(id);
        Some(id)
    }

    /// Where the window's own top left sits on the display.
    fn origin(&self, window: u64) -> (f64, f64) {
        let id = window.to_string();
        let mut x = 0.0;
        let mut y = 0.0;
        if let Ok(output) = std::process::Command::new("xdotool")
            .args(["getwindowgeometry", "--shell", &id])
            .output()
        {
            for line in String::from_utf8_lossy(&output.stdout).lines() {
                if let Some(value) = line.strip_prefix("X=") {
                    x = value.trim().parse().unwrap_or(0.0);
                }
                if let Some(value) = line.strip_prefix("Y=") {
                    y = value.trim().parse().unwrap_or(0.0);
                }
            }
        }
        (x, y)
    }

    fn focus(&self, window: u64) {
        let id = window.to_string();
        xdotool(&["windowfocus", &id]);
    }

    fn mouse(&self, window: u64, x: f64, y: f64) {
        let (left, top) = self.origin(window);
        let sx = (left + x).round().to_string();
        let sy = (top + y).round().to_string();
        xdotool(&["mousemove", &sx, &sy]);
    }

    async fn run<S, SFut, G, GFut>(&mut self, step: Step, sleep: &S, gtk_step: &G)
    where
        S: Fn(Duration) -> SFut,
        SFut: Future<Output = ()>,
        G: Fn(Step) -> GFut,
        GFut: Future<Output = ()>,
    {
        if matches!(
            step,
            Step::Action(_) | Step::CheckMenu | Step::CheckWeb(_)
        ) {
            gtk_step(step).await;
            return;
        }
        let pause = Duration::from_millis(120);
        match &step {
            Step::Wait(_)
            | Step::Window(_)
            | Step::Log(_)
            | Step::DumpViews
            | Step::Quit
            | Step::Action(_)
            | Step::CheckMenu
            | Step::CheckWeb(_) => {}
            _ => {
                for _ in 0..180 {
                    if self.target().is_some() {
                        break;
                    }
                    sleep(Duration::from_millis(500)).await;
                }
            }
        }
        match step {
            Step::Wait(ms) => sleep(Duration::from_millis(ms)).await,
            Step::Window(title) => {
                self.title = title;
                self.window = None;
                if self.target().is_none() {
                    eprintln!("drive: no window called {:?}", self.title);
                }
            }
            Step::Resize { width, height } => {
                if let Some(window) = self.target() {
                    let id = window.to_string();
                    let width = width.round().to_string();
                    let height = height.round().to_string();
                    xdotool(&["windowsize", &id, &width, &height]);
                }
                sleep(Duration::from_millis(400)).await;
            }
            Step::Move { x, y } => {
                if let Some(window) = self.target() {
                    let id = window.to_string();
                    let x = x.round().to_string();
                    let y = y.round().to_string();
                    xdotool(&["windowmove", &id, &x, &y]);
                }
                sleep(Duration::from_millis(400)).await;
            }
            Step::Hover { x, y } => {
                if let Some(window) = self.target() {
                    self.focus(window);
                    self.mouse(window, x, y);
                }
                sleep(Duration::from_millis(120)).await;
            }
            Step::Click { x, y, right } => {
                if let Some(window) = self.target() {
                    self.focus(window);
                    self.mouse(window, x, y);
                    sleep(Duration::from_millis(40)).await;
                    xdotool(&["click", "--delay", "40", if right { "3" } else { "1" }]);
                    sleep(Duration::from_millis(40)).await;
                }
                sleep(pause).await;
            }
            Step::DoubleClick { x, y } => {
                if let Some(window) = self.target() {
                    self.focus(window);
                    self.mouse(window, x, y);
                    sleep(Duration::from_millis(40)).await;
                    xdotool(&["click", "--repeat", "2", "--delay", "40", "1"]);
                }
                sleep(pause).await;
            }
            Step::Drag { from, to } => {
                if let Some(window) = self.target() {
                    self.focus(window);
                    self.mouse(window, from.0, from.1);
                    sleep(Duration::from_millis(40)).await;
                    xdotool(&["mousedown", "1"]);
                    sleep(Duration::from_millis(40)).await;
                    for step in 1..=10 {
                        let at = step as f64 / 10.0;
                        let x = from.0 + (to.0 - from.0) * at;
                        let y = from.1 + (to.1 - from.1) * at;
                        self.mouse(window, x, y);
                        sleep(Duration::from_millis(16)).await;
                    }
                    xdotool(&["mouseup", "1"]);
                }
                sleep(pause).await;
            }
            Step::Scroll { x, y, dy, .. } => {
                if let Some(window) = self.target() {
                    self.focus(window);
                    self.mouse(window, x, y);
                    // xdotool's wheel buttons send 3 lines each; one click per
                    // 60 pixels gives the scripts' macOS pixel deltas a match.
                    if dy != 0 {
                        let clicks = (dy.unsigned_abs() as f64 / 60.0).ceil().max(1.0) as i32;
                        let repeat = clicks.to_string();
                        let button = if dy > 0 { "4" } else { "5" };
                        xdotool(&["click", "--repeat", &repeat, "--delay", "16", button]);
                    }
                }
                sleep(pause).await;
            }
            Step::Key { name, modifiers } => {
                if let Some(window) = self.target() {
                    self.focus(window);
                    let mut chord = Vec::new();
                    for modifier in &modifiers {
                        match modifier.as_str() {
                            // cmd is the platform shortcut key: control on Linux.
                            "cmd" | "ctrl" => chord.push("ctrl"),
                            "alt" => chord.push("alt"),
                            "shift" => chord.push("shift"),
                            other => eprintln!("drive: no modifier called {other}"),
                        }
                    }
                    let key = key_name(&name);
                    chord.push(&key);
                    xdotool(&["key", "--delay", "30", &chord.join("+")]);
                }
                sleep(pause).await;
            }
            Step::Type(text) => {
                if let Some(window) = self.target() {
                    self.focus(window);
                    xdotool(&["type", "--delay", "30", &text]);
                }
                sleep(pause).await;
            }
            Step::Shot(name) => {
                // Let whatever the last step set off draw first.
                sleep(Duration::from_millis(300)).await;
                if let Some(window) = self.target() {
                    let path = self.shots.join(format!("{name}.png"));
                    let id = window.to_string();
                    let saved = std::process::Command::new("import")
                        .args(["-window", &id])
                        .arg(&path)
                        .status();
                    match saved {
                        Ok(status) if status.success() => {
                            eprintln!("drive: shot {}", path.display());
                        }
                        other => eprintln!("drive: could not save {}: {other:?}", path.display()),
                    }
                }
            }
            Step::CheckDock(unread) => {
                eprintln!("drive: check-dock {unread} is macOS-only");
            }
            Step::Log(words) => eprintln!("drive: {words}"),
            Step::DumpViews => eprintln!("drive: dump-views is macOS-only"),
            Step::Quit => {
                eprintln!("drive: done");
                std::process::exit(0);
            }
            Step::Action(_) | Step::CheckMenu | Step::CheckWeb(_) => {}
        }
    }
}

/// The X keysym name xdotool wants for one of the script's key names.
#[cfg(target_os = "linux")]
fn key_name(name: &str) -> String {
    match name {
        "," => "comma".into(),
        "." => "period".into(),
        "/" => "slash".into(),
        "=" => "equal".into(),
        "-" => "minus".into(),
        "`" => "grave".into(),
        "'" => "apostrophe".into(),
        ";" => "semicolon".into(),
        "[" => "bracketleft".into(),
        "]" => "bracketright".into(),
        "\\" => "backslash".into(),
        other => other.into(),
    }
}

#[cfg(target_os = "linux")]
fn xdotool(args: &[&str]) {
    let _ = std::process::Command::new("xdotool").args(args).status();
}

#[cfg(target_os = "macos")]
pub(crate) struct Driver {
    window: Option<Retained<NSWindow>>,
    title: String,
    shots: PathBuf,
}

#[cfg(target_os = "macos")]
impl Driver {
    /// The window whose title holds the words asked for, found again
    /// whenever the one before closed.
    fn target(&mut self) -> Option<Retained<NSWindow>> {
        if let Some(window) = &self.window
            && window.isVisible()
        {
            return Some(window.clone());
        }
        let mtm = MainThreadMarker::new()?;
        let found = NSApplication::sharedApplication(mtm)
            .windows()
            .iter()
            .find(|window| window.isVisible() && window.title().to_string().contains(&self.title));
        self.window = found.clone();
        found
    }

    async fn run<S, SFut, G, GFut>(&mut self, step: Step, sleep: &S, gtk_step: &G)
    where
        S: Fn(Duration) -> SFut,
        SFut: Future<Output = ()>,
        G: Fn(Step) -> GFut,
        GFut: Future<Output = ()>,
    {
        if matches!(
            step,
            Step::Action(_) | Step::CheckMenu | Step::CheckWeb(_)
        ) {
            gtk_step(step).await;
            return;
        }
        let pause = Duration::from_millis(120);
        // The app's first paint can lag a cold start by half a minute.
        // Steps that need the window wait for it instead of dropping
        // their key or click silently.
        match &step {
            Step::Wait(_)
            | Step::Window(_)
            | Step::Log(_)
            | Step::DumpViews
            | Step::Quit
            | Step::Action(_)
            | Step::CheckMenu
            | Step::CheckWeb(_) => {}
            _ => {
                for _ in 0..180 {
                    if self.target().is_some() {
                        break;
                    }
                    sleep(Duration::from_millis(500)).await;
                }
            }
        }
        match step {
            Step::Wait(ms) => sleep(Duration::from_millis(ms)).await,
            Step::Window(title) => {
                self.title = title;
                self.window = None;
                if self.target().is_none() {
                    eprintln!("drive: no window called {:?}", self.title);
                }
            }
            Step::Resize { width, height } => {
                if let Some(window) = self.target() {
                    window.setContentSize(objc2_foundation::NSSize::new(width, height));
                }
                sleep(Duration::from_millis(400)).await;
            }
            Step::Move { x, y } => {
                if let Some(window) = self.target() {
                    // Cocoa frames run from the screen's bottom left.
                    let top = window.screen().map_or(0.0, |screen| {
                        let main = MainThreadMarker::new()
                            .and_then(|mtm| {
                                objc2_app_kit::NSScreen::screens(mtm).firstObject()
                            })
                            .unwrap_or(screen);
                        main.frame().size.height
                    });
                    let frame = window.frame();
                    let point = objc2_foundation::NSPoint::new(x, top - y - frame.size.height);
                    window.setFrameOrigin(point);
                }
                sleep(Duration::from_millis(400)).await;
            }
            Step::Hover { x, y } => {
                self.mouse(NSEventType::MouseMoved, x, y);
                sleep(Duration::from_millis(120)).await;
            }
            Step::Click { x, y, right } => {
                self.mouse(NSEventType::MouseMoved, x, y);
                sleep(Duration::from_millis(40)).await;
                match right {
                    // The right button goes out as a CGEvent, which keeps
                    // the number GPUI reads the button from.
                    true => {
                        self.right_button(x, y, true);
                        sleep(Duration::from_millis(40)).await;
                        self.right_button(x, y, false);
                    }
                    false => {
                        self.mouse(NSEventType::LeftMouseDown, x, y);
                        sleep(Duration::from_millis(40)).await;
                        self.mouse(NSEventType::LeftMouseUp, x, y);
                    }
                }
                sleep(pause).await;
            }
            Step::DoubleClick { x, y } => {
                self.mouse(NSEventType::MouseMoved, x, y);
                sleep(Duration::from_millis(40)).await;
                for count in 1..=2 {
                    self.mouse_clicked(NSEventType::LeftMouseDown, x, y, count);
                    sleep(Duration::from_millis(20)).await;
                    self.mouse_clicked(NSEventType::LeftMouseUp, x, y, count);
                    sleep(Duration::from_millis(20)).await;
                }
                sleep(pause).await;
            }
            Step::Drag { from, to } => {
                self.mouse(NSEventType::MouseMoved, from.0, from.1);
                sleep(Duration::from_millis(40)).await;
                self.mouse(NSEventType::LeftMouseDown, from.0, from.1);
                sleep(Duration::from_millis(40)).await;
                // Ten steps, as a slow hand moves.
                for step in 1..=10 {
                    let at = step as f64 / 10.0;
                    let x = from.0 + (to.0 - from.0) * at;
                    let y = from.1 + (to.1 - from.1) * at;
                    self.mouse(NSEventType::LeftMouseDragged, x, y);
                    sleep(Duration::from_millis(16)).await;
                }
                self.mouse(NSEventType::LeftMouseUp, to.0, to.1);
                sleep(pause).await;
            }
            Step::Scroll { x, y, dy, phase } => {
                self.mouse(NSEventType::MouseMoved, x, y);
                if phase.is_some() {
                    self.scroll(x, y, dy, phase);
                } else {
                    // Ten small steps, as a wheel sends them.
                    for _ in 0..10 {
                        self.scroll(x, y, dy / 10, None);
                        sleep(Duration::from_millis(16)).await;
                    }
                }
                sleep(pause).await;
            }
            Step::Key { name, modifiers } => {
                match key_of(&name) {
                    Some((code, text)) => self.key(code, &text, &modifiers),
                    None => eprintln!("drive: no key called {name}"),
                }
                sleep(pause).await;
            }
            Step::Type(text) => {
                for c in text.chars() {
                    let (code, typed) = key_of(&c.to_string()).unwrap_or((0, c.to_string()));
                    let shift = c.is_ascii_uppercase().then(|| "shift".to_string());
                    self.key(code, &typed, &shift.into_iter().collect::<Vec<_>>());
                    sleep(Duration::from_millis(30)).await;
                }
                sleep(pause).await;
            }
            Step::Shot(name) => {
                // Let whatever the last step set off draw first.
                sleep(Duration::from_millis(300)).await;
                self.shot(&name);
            }
            Step::CheckDock(unread) => {
                let native = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
                let label = native
                    .dockTile()
                    .badgeLabel()
                    .map(|label| label.to_string());
                assert_eq!(
                    label,
                    (unread > 0).then(|| unread.to_string()),
                    "Dock unread count"
                );
                eprintln!("drive: Dock unread count is {unread}");
            }
            Step::Log(words) => eprintln!("drive: {words}"),
            Step::DumpViews => {
                if let Some(window) = self.target() {
                    fn walk(view: &objc2_app_kit::NSView, depth: usize) {
                        let frame = view.frame();
                        eprintln!(
                            "drive: view d{depth} {} frame=({},{} {}x{}) subviews={}",
                            view.class().name().to_str().unwrap_or("?"),
                            frame.origin.x,
                            frame.origin.y,
                            frame.size.width,
                            frame.size.height,
                            view.subviews().len(),
                        );
                        for sub in view.subviews() {
                            if depth < 4 {
                                walk(&sub, depth + 1);
                            }
                        }
                    }
                    if let Some(content) = window.contentView() {
                        walk(&content, 0);
                    }
                }
            }
            Step::Quit => {
                eprintln!("drive: done");
                std::process::exit(0);
            }
            Step::Action(_) | Step::CheckMenu | Step::CheckWeb(_) => {}
        }
    }

    /// Where a point from the window's top left is in the window's own
    /// coordinates, which run from its bottom left.
    fn at(window: &NSWindow, x: f64, y: f64) -> NSPoint {
        let height = window
            .contentView()
            .map_or(0.0, |view| view.frame().size.height);
        NSPoint::new(x, height - y)
    }

    /// Presses or lifts the right button at a point from the window's
    /// top left. The press comes from Core Graphics: AppKit's
    /// `mouseEventWithType:` leaves a right press's button number at 0,
    /// and GPUI picks the button from that number, so a right click built
    /// there arrives as a left one. The window takes the event itself,
    /// since an event with no window of its own falls out of the app's
    /// queue, and AppKit reads such an event's point as a screen point
    /// without taking the window's origin off, so the point is worked back
    /// into the window's own coordinates.
    fn right_button(&mut self, x: f64, y: f64, down: bool) {
        let Some(window) = self.target() else { return };
        let kind = match down {
            true => CGEventType::RightMouseDown,
            false => CGEventType::RightMouseUp,
        };
        let Some(event) =
            CGEvent::new_mouse_event(None, kind, NSPoint::new(0., 0.), CGMouseButton::Right)
        else {
            return;
        };
        let local = Driver::at(&window, x, y);
        // Core Graphics places points from the main screen's top left.
        let top = window
            .screen()
            .map_or(0.0, |screen| screen.frame().size.height);
        CGEvent::set_location(Some(&event), NSPoint::new(local.x, top - local.y));
        if let Some(event) = NSEvent::eventWithCGEvent(&event) {
            window.sendEvent(&event);
        }
    }

    /// The point a step names, in the screen coordinates CGEvent wants
    /// (which run from the main screen's top left), with the number of the
    /// window under it.
    fn on_screen(window: &NSWindow, x: f64, y: f64) -> (NSPoint, i64) {
        let on_screen = window.convertPointToScreen(Driver::at(window, x, y));
        let top = window.screen().map_or(0.0, |screen| {
            let main = MainThreadMarker::new()
                .and_then(|mtm| objc2_app_kit::NSScreen::screens(mtm).firstObject())
                .unwrap_or(screen);
            main.frame().size.height
        });
        (
            NSPoint::new(on_screen.x, top - on_screen.y),
            i64::try_from(window.windowNumber()).unwrap_or_default(),
        )
    }

    fn mouse(&mut self, kind: NSEventType, x: f64, y: f64) {
        self.mouse_clicked(kind, x, y, 1);
    }

    fn mouse_clicked(&mut self, kind: NSEventType, x: f64, y: f64, click_count: isize) {
        let Some(window) = self.target() else { return };
        let event = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
            kind,
            Driver::at(&window, x, y),
            NSEventModifierFlags::empty(),
            now(),
            window.windowNumber(),
            None,
            0,
            if kind == NSEventType::MouseMoved {
                0
            } else {
                click_count
            },
            if kind == NSEventType::MouseMoved { 0.0 } else { 1.0 },
        );
        post(event);
    }

    fn scroll(&mut self, x: f64, y: f64, dy: i32, phase: Option<i64>) {
        let Some(window) = self.target() else { return };
        let Some(event) =
            CGEvent::new_scroll_wheel_event2(None, CGScrollEventUnit::Pixel, 1, dy, 0, 0)
        else {
            return;
        };
        if let Some(phase) = phase {
            CGEvent::set_integer_value_field(
                Some(&event),
                CGEventField::ScrollWheelEventIsContinuous,
                1,
            );
            CGEvent::set_integer_value_field(
                Some(&event),
                CGEventField::ScrollWheelEventScrollPhase,
                phase,
            );
        }
        let (point, number) = Driver::on_screen(&window, x, y);
        CGEvent::set_location(Some(&event), point);
        // The window under the pointer, as the window server would say.
        CGEvent::set_integer_value_field(Some(&event), CGEventField(91), number);
        CGEvent::set_integer_value_field(Some(&event), CGEventField(92), number);
        post(NSEvent::eventWithCGEvent(&event));
    }

    fn key(&mut self, code: u16, text: &str, modifiers: &[String]) {
        let Some(window) = self.target() else { return };
        let mut flags = NSEventModifierFlags::empty();
        for modifier in modifiers {
            flags |= match modifier.as_str() {
                "cmd" => NSEventModifierFlags::Command,
                "ctrl" => NSEventModifierFlags::Control,
                "alt" => NSEventModifierFlags::Option,
                "shift" => NSEventModifierFlags::Shift,
                other => {
                    eprintln!("drive: no modifier called {other}");
                    NSEventModifierFlags::empty()
                }
            };
        }
        let typed = NSString::from_str(text);
        let plain = NSString::from_str(&text.to_lowercase());
        for kind in [NSEventType::KeyDown, NSEventType::KeyUp] {
            let event = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
                kind,
                NSPoint::new(0.0, 0.0),
                flags,
                now(),
                window.windowNumber(),
                None,
                &typed,
                &plain,
                false,
                code,
            );
            post(event);
        }
    }

    fn shot(&mut self, name: &str) {
        let Some(window) = self.target() else { return };
        let path = self.shots.join(format!("{name}.png"));
        let saved = std::process::Command::new("screencapture")
            .args(["-x", "-o", "-l", &window.windowNumber().to_string()])
            .arg(&path)
            .status();
        match saved {
            Ok(status) if status.success() => eprintln!("drive: shot {}", path.display()),
            other => eprintln!("drive: could not save {}: {other:?}", path.display()),
        }
    }
}

#[cfg(target_os = "macos")]
fn now() -> f64 {
    objc2_foundation::NSProcessInfo::processInfo().systemUptime()
}

/// Puts an event at the end of this process's own queue.
#[cfg(target_os = "macos")]
fn post(event: Option<Retained<NSEvent>>) {
    let (Some(event), Some(mtm)) = (event, MainThreadMarker::new()) else {
        return;
    };
    NSApplication::sharedApplication(mtm).postEvent_atStart(&event, false);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn touchpad_steps_keep_their_native_phase() {
        assert_eq!(
            parse("touch-scroll 700 400 20 begin").unwrap(),
            vec![Step::Scroll {
                x: 700.0,
                y: 400.0,
                dy: 20,
                phase: Some(1),
            }]
        );
        assert!(parse("touch-scroll 700 400 20 typo").is_err());
        assert!(parse("touch-scroll 700 400").is_err());
    }

    #[test]
    fn a_script_reads_as_its_steps() {
        let steps = parse(
            "# open the first thread\nwait 500\nclick 528 350\nrclick 10 20\n\
             scroll 700 400 -300\nkey f cmd shift\ntype Lisbon\nshot open\ncheck-menu\ncheck-dock 5\ncheck-dock 0\naction win.select-all\nquit\n",
        )
        .unwrap();
        assert_eq!(
            steps,
            vec![
                Step::Wait(500),
                Step::Click {
                    x: 528.0,
                    y: 350.0,
                    right: false
                },
                Step::Click {
                    x: 10.0,
                    y: 20.0,
                    right: true
                },
                Step::Scroll {
                    x: 700.0,
                    y: 400.0,
                    dy: -300,
                    phase: None
                },
                Step::Key {
                    name: "f".into(),
                    modifiers: vec!["cmd".into(), "shift".into()]
                },
                Step::Type("Lisbon".into()),
                Step::Shot("open".into()),
                Step::CheckMenu,
                Step::CheckDock(5),
                Step::CheckDock(0),
                Step::Action("win.select-all".into()),
                Step::Quit,
            ]
        );
    }

    #[test]
    fn a_line_it_cannot_read_says_where() {
        assert_eq!(parse("click 1").unwrap_err(), "line 1: click takes x and y");
        assert_eq!(parse("\nhop").unwrap_err(), "line 2: no step called hop");
    }

    #[test]
    fn keys_are_found_by_name_or_letter() {
        assert_eq!(key_of("f"), Some((3, "f".to_string())));
        assert_eq!(key_of("L"), Some((37, "L".to_string())));
        assert_eq!(key_of("Escape").map(|(code, _)| code), Some(53));
        assert_eq!(key_of("Hyper"), None);
    }
}
