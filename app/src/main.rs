//! Penguin Mail: mail and calendar for Linux.

#[cfg(test)]
mod accent_contrast;
mod add_account;
#[path = "shared/app/mod.rs"]
mod app;
#[cfg(any(feature = "packaging-appimage", test))]
mod appimage;
mod attachcheck;
mod autostart;
#[cfg(target_os = "macos")]
mod bundle;
mod clock_format;
mod compose;
mod contacts;
mod core;
mod demo;
mod diff;
#[cfg(all(target_os = "macos", debug_assertions))]
mod drive;
mod event_reminders;
mod exe;
mod format;
mod gmail_password;
mod goa;
mod goa_notice;
#[cfg(feature = "gpui")]
mod gpui;
mod images;
mod keyring_plug;
mod language;
mod language_names;
mod link_safety;
mod locale_time;
mod logging;
mod notify;
mod offered;
#[cfg(target_os = "linux")]
mod old_id;
mod open_thread;
mod own_project;
mod packaging;
mod permission;
mod pgp;
mod protection;
mod quoted;
mod recent;
mod render;
mod richtext;
mod route_choice;
mod rules;
mod sanitize;
mod search;
mod servers;
mod settings;
mod smime;
mod shared;
mod starting;
mod stray_markdown;
mod templates;
mod tray;
#[path = "shared/ui_facade.rs"]
mod ui;
mod unread;
mod unsubscribe_page;
pub(crate) mod update;
mod wanted;

#[cfg(not(feature = "gpui"))]
compile_error!("enable the gpui feature");

use std::ffi::OsString;
use gio::prelude::FileExt;
use mailrs_domain::translate::{fill, gettext};

use settings::Settings;

/// The ID this copy registers on the bus and names its desktop file and
/// icon by. Flathub asks for one ending in the repository's name, and
/// a Flatpak may own only names under its own ID, so the Flatpak is
/// `io.github.c9dev.penguin-mail` while every other package keeps the ID
/// people's launchers, login items and mail handlers already name.
/// `scripts/stage.sh` installs the files under the same ID.
pub const APP_ID: &str = if cfg!(feature = "packaging-flatpak") {
    "io.github.c9dev.penguin-mail"
} else {
    "io.github.c9dev.PenguinMail"
};

fn usage() -> String {
    gettext(
        "Usage: penguin-mail [--background] [--demo] [--compose [mailto:ADDRESS]] [FILE.ics]

  --version      print the version and quit
  --background   start in the tray without opening a window
  --demo         open sample mail in a throwaway store; nothing syncs
  --compose      open a new message, addressed to ADDRESS when given
  mailto:...     the same as --compose mailto:...
  FILE.ics       open a calendar file, to add its events to a calendar",
    )
}

/// Gives this process a stack big enough for a window's layout. A debug
/// build spends it: `MailShell::render` is entered with 8,064,753 bytes
/// of an 8 MiB stack already used, so any element added to the shell's
/// tree runs into the guard page. macOS fixes the main thread's stack at
/// link time instead (see `app/build.rs`); Linux grows it on demand, up
/// to this limit, so it has to be raised before the stack is touched
/// that deep.
#[cfg(target_os = "linux")]
fn raise_stack_limit() {
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    let wanted = 64 << 20;
    // SAFETY: getrlimit and setrlimit read and write only this process's
    // own limits.
    unsafe {
        if libc::getrlimit(libc::RLIMIT_STACK, &mut limit) != 0 || limit.rlim_cur >= wanted {
            return;
        }
        limit.rlim_cur = wanted.min(limit.rlim_max);
        libc::setrlimit(libc::RLIMIT_STACK, &limit);
    }
}

fn main() -> std::process::ExitCode {
    #[cfg(feature = "packaging-appimage")]
    appimage::prepare().expect("could not prepare the AppImage");
    #[cfg(target_os = "macos")]
    bundle::prepare().expect("could not prepare the application bundle");
    #[cfg(target_os = "linux")]
    raise_stack_limit();

    // async-imap logs passwords and mail at trace level; `quiet` drops
    // those lines whatever RUST_LOG says.
    tracing_subscriber::util::SubscriberInitExt::init(mailrs_imap::quiet(
        tracing_subscriber::fmt()
            .with_writer(logging::Writer {
                details: logging::details(),
            })
            .with_env_filter(
                tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| {
                    // zbus warns when a portal request object has gone
                    // before its property cache fills, which is every
                    // request that answers quickly; the call itself
                    // still succeeds.
                    tracing_subscriber::EnvFilter::new(
                        "warn,penguin_mail=info,mailrs_sync=info,zbus::proxy=error",
                    )
                }),
            )
            .finish(),
    ));
    // A panic inside a window callback cannot unwind through C, so the
    // process aborts right after the hook runs. The default hook writes
    // to standard error alone, and a packaged copy's standard error goes
    // nowhere, so the message and where it came from go to the log first.
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        tracing::error!(
            %info,
            backtrace = %std::backtrace::Backtrace::force_capture(),
            "the app panicked"
        );
        default_hook(info);
    }));
    // A repeating event with no zone repeats in the computer's. Reading
    // that zone once here keeps the file reads off the calendar's first
    // expansion.
    mailrs_domain::calendar::local::zone();
    // `std::env::args` panics on an argument that is not UTF-8, such as a
    // calendar file's name in an old encoding. The flags read the lossy
    // copy; the file keeps its bytes.
    let raw_args: Vec<OsString> = std::env::args_os().collect();
    let args: Vec<String> = raw_args
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    // The language is the one preference read before the window exists,
    // because every word after this point has to come out in it. A demo
    // keeps its own throwaway preferences, but not this one: it is the
    // person's own copy of the app they are looking at.
    let early = Settings::load(&Settings::default_path());
    language::bind(&early.language);
    // So is the renderer: the web engine reads its environment when its
    // first process starts, before any window.
    #[cfg(target_os = "linux")]
    if early.software_rendering {
        shared::web_rendering::draw_without_gpu();
    }
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{}", usage());
        return std::process::ExitCode::SUCCESS;
    }
    if args.iter().any(|a| a == "--version") {
        println!("penguin-mail {}", env!("CARGO_PKG_VERSION"));
        return std::process::ExitCode::SUCCESS;
    }
    if let Some(unknown) = args.iter().skip(1).find(|a| {
        a.starts_with('-')
            && !matches!(
                a.as_str(),
                "--background" | "--demo" | "--compose" | "--gpui"
            )
    }) {
        let line = fill(
            &gettext("penguin-mail: unknown option {option}"),
            &[("option", unknown)],
        );
        eprintln!("{line}\n\n{}", usage());
        return std::process::ExitCode::FAILURE;
    }
    // `Some("")` opens a blank message; `Some(address)` addresses it.
    let compose = args
        .iter()
        .find_map(|a| a.strip_prefix("mailto:").map(mailto_recipient))
        .or_else(|| args.iter().any(|a| a == "--compose").then(String::new));
    let file = std::env::current_dir()
        .ok()
        .and_then(|here| named_file(&raw_args, &here));
    let demo = args.iter().any(|a| a == "--demo");
    let background = args.iter().any(|a| a == "--background");

    #[cfg(target_os = "linux")]
    if !demo {
        old_id::carry_over_on_start();
    }
    let mail_file = file
        .as_ref()
        .filter(|file| file.kind == FileKind::Mail)
        .map(|file| file.path.clone());
    let calendar_file = file
        .as_ref()
        .filter(|file| file.kind == FileKind::Calendar)
        .map(|file| file.path.clone());
    match gpui::run(demo, background, compose.clone(), mail_file, calendar_file) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("penguin-mail: {err:#}");
            std::process::ExitCode::FAILURE
        }
    }
}

/// The file the desktop asked this launch to open, and what it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedFile {
    pub kind: FileKind,
    pub path: std::path::PathBuf,
}

/// What a file handed to the app holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    Calendar,
    Mail,
}

/// The file the desktop asked this launch to open: the first argument
/// that is neither a flag nor a `mailto:` link, as a path or as the
/// `file://` URI Files passes for `%u`. A relative path is taken from
/// `here`, the folder the launch started in, since a copy already running
/// would read it from its own. The argument's bytes are kept as they are,
/// so a name that is not UTF-8 still opens.
fn named_file(args: &[OsString], here: &std::path::Path) -> Option<NamedFile> {
    let named = args.iter().skip(1).find(|a| {
        let a = a.to_string_lossy();
        !a.starts_with('-') && !a.starts_with("mailto:")
    })?;
    let path = match named.to_str().filter(|n| n.starts_with("file://")) {
        Some(uri) => gio::File::for_uri(uri).path()?,
        None => std::path::PathBuf::from(named),
    };
    let path = here.join(path);
    Some(NamedFile {
        kind: file_kind(&path),
        path,
    })
}

/// What `path` holds: `.ics` and `.eml` say so by name; otherwise a file
/// whose first bytes, after a byte-order mark and any white space, are
/// `BEGIN:VCALENDAR` in any case is a calendar, and anything else is
/// mail, since the desktop hands over only the types the entry names.
pub fn file_kind(path: &std::path::Path) -> FileKind {
    let extension = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase());
    match extension.as_deref() {
        Some("ics") => return FileKind::Calendar,
        Some("eml") => return FileKind::Mail,
        _ => {}
    }
    let mut head = [0u8; 512];
    let read = std::fs::File::open(path)
        .and_then(|mut file| std::io::Read::read(&mut file, &mut head))
        .unwrap_or(0);
    let head = &head[..read];
    let head = head.strip_prefix(b"\xef\xbb\xbf").unwrap_or(head);
    let start = head
        .iter()
        .position(|b| !b.is_ascii_whitespace())
        .unwrap_or(head.len());
    let calendar = head[start..]
        .get(..b"BEGIN:VCALENDAR".len())
        .is_some_and(|first| first.eq_ignore_ascii_case(b"BEGIN:VCALENDAR"));
    match calendar {
        true => FileKind::Calendar,
        false => FileKind::Mail,
    }
}

/// The address part of a `mailto:` URI, percent-decoded.
fn mailto_recipient(rest: &str) -> String {
    let address = rest.split('?').next().unwrap_or(rest);
    let bytes = address.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(hex) = address.get(i + 1..i + 3)
            && let Ok(byte) = u8::from_str_radix(hex, 16)
        {
            out.push(byte);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}


#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::path::{Path, PathBuf};

    use super::{FileKind, NamedFile, file_kind, mailto_recipient, named_file};

    fn args(list: &[&str]) -> Vec<OsString> {
        std::iter::once("penguin-mail")
            .chain(list.iter().copied())
            .map(OsString::from)
            .collect()
    }

    /// The folder the launch was typed in.
    const HERE: &str = "/home/ann/Downloads";

    fn file(list: &[&str]) -> Option<NamedFile> {
        named_file(&args(list), Path::new(HERE))
    }

    fn named(kind: FileKind, path: &str) -> Option<NamedFile> {
        Some(NamedFile {
            kind,
            path: PathBuf::from(path),
        })
    }

    #[test]
    fn files_hands_over_a_calendar_file_as_a_path_or_a_uri() {
        let path = named(FileKind::Calendar, "/tmp/my ticket.ics");
        assert_eq!(file(&["/tmp/my ticket.ics"]), path);
        assert_eq!(file(&["file:///tmp/my%20ticket.ics"]), path);
    }

    #[test]
    fn files_hands_over_a_mail_file_as_a_path_or_a_uri() {
        let path = named(FileKind::Mail, "/tmp/fwd.eml");
        assert_eq!(file(&["/tmp/fwd.eml"]), path);
        assert_eq!(file(&["file:///tmp/fwd.eml"]), path);
    }

    #[test]
    fn a_file_is_told_by_its_extension_then_by_its_first_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let ics = dir.path().join("a.ics");
        std::fs::write(&ics, "x").unwrap();
        let eml = dir.path().join("a.eml");
        std::fs::write(&eml, "x").unwrap();
        let cal = dir.path().join("ticket");
        std::fs::write(&cal, "\n\nBEGIN:VCALENDAR\n").unwrap();
        let mail = dir.path().join("message");
        std::fs::write(&mail, "From: a@example.com\n").unwrap();
        assert_eq!(file_kind(&ics), FileKind::Calendar);
        assert_eq!(file_kind(&eml), FileKind::Mail);
        assert_eq!(file_kind(&cal), FileKind::Calendar);
        assert_eq!(file_kind(&mail), FileKind::Mail);
        assert_eq!(file_kind(&dir.path().join("missing")), FileKind::Mail);
        // Outlook writes a byte-order mark first, and RFC 5545 names are
        // case-insensitive.
        let bom = dir.path().join("invite.ical");
        std::fs::write(&bom, b"\xef\xbb\xbfBEGIN:VCALENDAR\r\n").unwrap();
        assert_eq!(file_kind(&bom), FileKind::Calendar);
        let lower = dir.path().join("booking");
        std::fs::write(&lower, "begin:vcalendar\n").unwrap();
        assert_eq!(file_kind(&lower), FileKind::Calendar);
    }

    #[test]
    fn a_relative_calendar_file_is_found_from_where_the_launch_was_typed() {
        // The running copy opens the path from its own folder, so a bare
        // name would point at a file that is not there.
        assert_eq!(
            file(&["invite.ics"]),
            named(FileKind::Calendar, "/home/ann/Downloads/invite.ics")
        );
        assert_eq!(
            file(&["./trips/invite.ics"]),
            named(FileKind::Calendar, "/home/ann/Downloads/trips/invite.ics")
        );
    }

    #[test]
    fn a_calendar_file_whose_name_is_not_utf8_reaches_the_running_copy_unchanged() {
        use std::os::unix::ffi::OsStrExt;
        let name = std::ffi::OsStr::from_bytes(b"/tmp/f\xe9rias.ics");
        let mut list = args(&[]);
        list.push(name.to_os_string());
        let file = named_file(&list, Path::new(HERE)).expect("a calendar file");
        assert_eq!(file.kind, FileKind::Calendar);
        let path = file.path;
        assert_eq!(path.as_os_str(), name);
    }

    #[test]
    fn flags_and_mail_links_are_no_file() {
        assert_eq!(file(&[]), None);
        assert_eq!(file(&["--background", "--demo"]), None);
        assert_eq!(file(&["mailto:ann@example.com"]), None);
        assert_eq!(file(&["--compose", "mailto:ann@example.com"]), None);
    }

    #[test]
    fn mailto_uris_yield_their_address() {
        assert_eq!(mailto_recipient("ann@example.com"), "ann@example.com");
        assert_eq!(
            mailto_recipient("ann%40example.com?subject=Hi"),
            "ann@example.com"
        );
        assert_eq!(
            mailto_recipient("Ann%20Lee%20%3Cann@example.com%3E"),
            "Ann Lee <ann@example.com>"
        );
    }
}

// The same drive module on Linux, for the GPUI shell under Xvfb; see
// drive.rs. At the end so the list above keeps the line numbers the
// catalogues cite.
#[cfg(all(target_os = "linux", debug_assertions, feature = "gpui"))]
mod drive;
