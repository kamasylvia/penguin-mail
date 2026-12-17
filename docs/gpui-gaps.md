# GPUI gaps after the 2026-12-14 sweep

What the GTK window still does that the GPUI shell does not. Made by reading
GTK's own tables — `app/src/ui/window/shortcuts.rs` (`MAIN_ACTIONS`,
`VIEW_ACTIONS`, `MESSAGE_ACTIONS`, `SHORTCUTS`) and the `app/src/ui/` modules —
and checking each against `app/src/gpui/`. `docs/gpui-parity.md` stays the
per-screen table; this file is the to-do list that falls out of it.

## 1. Actions GTK has that GPUI has no way to reach

| Action | GTK source | GPUI today |
| --- | --- | --- |
| ~~Mute / Unmute (`Shift+M`)~~ | `app/src/ui/window/shortcuts.rs`, sync's `MailAction::Mute` | Done: the key runs the sync action, with GTK's toast. |
| ~~Remind Me… (`remind-custom`)~~ | `app/src/ui/window/reminders.rs`, `MailAction::Remind` | Done: GTK's presets, a month grid and a time picker of one's own, and Remind Me's Delete cancels. |
| ~~Keyboard Shortcuts dialog~~ | `app/src/ui/window/shortcuts.rs` (`SHORTCUTS`) | Done: Cmd+? lists what the window binds. |
| ~~Preferences~~ | `app/src/ui/preferences.rs`, `preferences/dialog.rs` | Done: More… Preferences… or Cmd+, opens GTK's desktop dialog with the searchable sidebar (Search preferences, breadcrumbs, No Results Found, Cmd+F, Back, page title on a phone) and the 450 sp layout, carrying Accounts, Signatures, Addresses, Servers, Reading, Writing, Notifications, Calendar, Appearance, Startup, Sync and Encryption (where gpg or gpgsm is installed). Search walks every page, expander and account child and opens the page and expander it names; the footer says both windows read the same file. Drive on the macOS demo visits the pages, Working Hours, the notification switch, search and the phone layout (`scripts/check-gpui-preferences.txt`). |
| Add Account | `app/src/ui/add_account.rs`, `route_page.rs`, `own_project.rs`, `goa_page.rs`, `gmail_password_page.rs` | Partial: the dialog opens at the pick page with GTK's tiles and the row that types a server's settings by hand, then discovers an address and signs in over IMAP or POP3, typed servers, Google/Microsoft browser (Google through GTK's route page), JMAP password/token with its browser offer and Use IMAP Instead, or a Gmail app password with GTK's three steps and failure words. The address step shows the provider list's advice card with its link and source line, and a domain one slip from a listed one offers GTK's did-you-mean row with the button that takes the correction (shown live while the field holds the typo, where GTK shows it on Continue). Missing: the pick page's Add a calendar without mail row, the full Server Settings form, Online Accounts, the own-project pages, calendar accounts, the Account Added page, the sign-in-again pages, the Gmail calendar and contacts consent after Add Account signs the mail in, and the dialog's crossfade. "Add Account's remaining pages" below gives each piece's phenomenon, code, blocker and fallback. |
| ~~About / Donate~~ | `app/src/ui/about.rs` | Done: More… opens it. |
| ~~Customize Toolbar~~ | `app/src/ui/toolbar/customize.rs` | Done: More… opens a dialog over GTK's slots in the header's order, with the tick, the drag handle, the arrows and Restore Defaults; the header draws the shared default of ten or the saved order, and the buttons GTK's list has no name for follow it. |
| ~~Customize Mailboxes~~ | `app/src/ui/window/customize_mailboxes.rs` | Done for the rows under Mailboxes: More… opens a dialog over them with the tick, the arrows and Restore Defaults, and the sidebar draws the saved order. Favorites and per-account folders follow. |
| Smart mailboxes | `app/src/ui/window/arrange.rs` | Partial: Smart Mailboxes… in More… lists the saved ones with Edit, ↑, ↓ and Delete, and a form writes a new or changed one (name, From contains, Subject contains, match every/any). GTK's account, label and count rows, its colour and its drag handle follow. |
| ~~Save the sent message's new recipients to Contacts~~ | `app/src/ui/window/save_contacts.rs` | Done: the shell asks after sending to someone new (bridge's `new_recipients`/`save_recipients`). |
| ~~Smart Trash consent (trash a Sent match from a smart mailbox)~~ | `app/src/ui/window/smart_trash.rs` | Done: trashing from a smart mailbox reads the sent matches first and asks GTK's question, with Don't Ask Again remembered on the mailbox. |
| ~~Always Load Images (per sender, from the reader)~~ | `VIEW_ACTIONS::always-load-images` | Done: a held-back message offers Load Images, and the answer (this sender or their domain) is recorded in the same store table GTK writes. |
| ~~Link preview bubble~~ | `app/src/ui/link_preview.rs`, `link_preview.js` | Done: on macOS the page watches its own pointer and keyboard focus and draws GTK's site, address and warning bubble; on Linux the shell draws the same bubble over the helper's picture for the link its click places report on hover or focus, under that link rather than in the page corner. Keyboard focus reports the link on both sides (macOS `focusin` in the hover script, same in GTK's `link_preview.js`; on Linux a press on a link focuses its click place and reports it, and a Tab drive from the search field reaches the reader's footer link in 24 presses, proven by drive `scripts/check-gpui-linux-helper-tab.txt`); long-press exists in neither, so it is not a gap. A click checks the words beside the link as well as its address (`app/src/link_safety.rs`, `app/src/gpui/shell.rs` `link_warning`); the macOS page sends the link's words over IPC (`DOOR_SCRIPT`, `LinkOpen`), Linux's helper sends its link text and the fallback `TextView` reads each anchor's words through `link_safety::anchor_texts`. A message or loose message with deceptive links shows GTK's `Possible phishing links` card, and a text-mode link card judges the anchor words for its address. |
| ~~Dragging a thread onto a sidebar mailbox~~ | `app/src/ui/thread_list.rs` (`DragSource`), `sidebar.rs` (`DropTarget`, `Holds`) | Done: a drag carries the picked threads and drops them on a standard mailbox, folder or label row, tinted under the pointer, holding on a folded account's name to open it. A label dragged from the sidebar onto another of its account's rows moves and nests there, with the zone the drop would land in marked on the row and GTK's words when it is refused. |
| ~~In-flight rows and aftermath~~ | `app/src/ui/window/in_flight.rs`, `aftermath.rs` | Done: rows an action takes out leave at once and stay out of refreshes until it ends, and an action that changed nothing leaves the list alone. A toast shows at the action's start with an Undo button of its own, which takes back the actions the toast speaks for, newest first, waiting when one is still on its way; it counts what changed when the action lands, and a remote folder prunes the changed rows instead of listing again. |

## 2. Keys

GTK binds 33 window actions to keys. The shell answers the same letters and
chords for all of them (`run_shortcut` in `app/src/gpui/shell.rs`, and the
dialog on Cmd+? lists them), and the composer answers GTK's writing keys too:
Cmd+Return or Cmd+Shift+D sends, Cmd+S saves the draft, Cmd+Shift+A attaches,
Cmd+Shift+P inserts a picture, and Cmd+B/I/E/K, Cmd+Shift+X and
Cmd+Shift+8/7/9 mark the body up, as GTK's own keys do.

Cmd+B puts the sidebar away and brings it back, as GTK's
`win.toggle-mailboxes` does; the pages that took its place (contacts, the
calendar) step aside with it. Every binding in GTK's table now has a twin.

## 3. Present but divergent

- A right click on a message body is the page's own menu, as GTK's WebKit
  view gives one: macOS builds a web view for every message and Linux draws
  the shell's own view, and neither opens the message's ⋯ menu, which GTK
  opens only from its button. The rows do take a right click: a thread row
  and a sidebar row each open their menu at the row pressed, as GTK's lists
  do.
- Tags and Labels list and tick over the account's own labels, both from the
  toolbar and from each message's submenu, and every tag wears the colour
  dot GTK's Tags popover gives it. The demo's Outlook account carries
  Family and Travel, which the toolbar's Tags button lists and ticks, while
  both of its empty-state sentences stay unreachable there.
- Undo Send holds one pending message; GTK holds several and waits for the
  longest.
- A loose message's body is drawn as text rather than a page, so its
  Find bar marks matches in that text (GTK's yellow, the current match in
  GTK's orange) rather than in a web view's page. Its Print… prints on
  both platforms, on Linux through the reader helper.
- The composer's From row folds GTK's sender preview line and Masked
  chip into the button, which names the address the message goes from;
  the `+suffix or .suffix` entry sits beside it.
- An invitation's Add to Calendar goes on the account's own writable
  calendar, which is where GTK's picker starts, but GTK lists every
  calendar the file's events could go on and a tick on each of its events
  to leave one out. The card's calendar pill sits in the answer row, which
  wraps it under the answers in a narrow pane, where GTK spreads the
  answers and the doors to the row's two ends. The card also leaves out
  GTK's line above it saying a meeting moved, changed or was canceled, and
  reads the calendar's copy once when the message opens where GTK reads it
  again when the copy lands. Its guest list opens under the meta line
  rather than in a popover.
- The composer shows a rich body now, as GTK's Formatting mode does: its
  words carry their styles and the Markdown is read back out of them, as
  GTK reads its own tags, and Turn Markdown into Formatting, Write in
  Markdown and Clear Formatting sit in the bar's paragraph menu in GTK's
  order and words. Two of GTK's looks cannot be drawn, because the kit's
  input element shapes a run of text with a color, a weight, a style, an
  underline, a strikethrough and a background and nothing else
  (`HighlightStyle`, `gpui-base` 0.12 `src/input/base/element.rs`;
  `FontSpan::font` takes the weight and the style alone): a heading is
  heavy rather than large, and code and a code block are tinted runs rather
  than monospace. The left margin GTK gives lists, quotes and code is a
  line's layout, which an input state cannot set per line, so those lines
  start at the margin and the bullet or number carries the list. A picture
  shows its alt words where GTK draws the picture, and a clipboard HTML
  flavour is still unread, since GPUI hands over the text.

## 4. Platform pieces with no GPUI surface

No partial row remains: Calendar views reached parity on 2026-12-17.
Permission prompts have a twin now, as the Permissions row says.
Notifications now have a surface on
both platforms, and the Linux tray has one in GPUI. One limit belongs to
the desktop: a Linux notification service that sends no `ActionInvoked`
leaves the notice a plain banner, and its body click opens the conversation
only where the service delivers the `default` action.

## The reader's web view on Linux

The reader still cannot take the web view macOS uses in-process:
`gpui-webview` 1.0's Linux backend is wry on WebKitGTK 4.1, which runs
on GTK 3, while this binary links GTK 4 and WebKitGTK 6 for the GTK
window. With both stacks loaded, the GTK init the web view runs aborts
the process on its first reader frame: `GTK 2/3 symbols detected.
Using GTK 2/3 and GTK 4 in the same process is not supported`.

So Linux got the helper the spike pointed at. `reader-helper/` is a
crate of its own, which is what keeps its link line honest: one binary
naming GTK 3 and WebKitGTK 4.1 only (read `ldd` on it), its own window
and view, one page at a time. The shell spawns it beside the app
(`PENGUIN_MAIL_READER_HELPER` overrides the path), sends one JSON line
per render on stdin — the page `message_page` built, the body's `cid:`
pictures fetched through sync, the column width, the text-size zoom,
and the find query and place — and reads one JSON line back: a PNG of
the whole page shot over a transparent ground, its pixel size, the
page's links with their places and words, and the find mark count.
The helper answers `mailrs-cid:` from the map it was sent, runs the
same quote-fold script the macOS page runs, marks the find matches,
measures every element's bottom edge the way the shell's own pages
report height, resizes to it, and snapshots. The shell draws the
picture at the column's width and the height that width gives its
pixels, lays the links over it as click places (same safety check,
same `mailrs:` doors), and keeps the kit text view underneath until
the picture lands — or for good when no helper binary sits beside
the app. A helper that dies is started again and the render asked
once more; a second failure leaves that body on the text view.

Proven, all under Xvfb in the `pm-linux` container: the crate's probe
test (`reader-helper/tests/probe.rs`, in the gate) renders a page
with a `cid:` picture, a link and a find query, and asserts the
picture's height, the marks and the link's place; the drive
`scripts/check-gpui-linux-helper.txt` opens the demo's Harbour City
Arts thread and shows its `cid:` poster banner over the body with
the strip leaving the poster out; a manual Xvfb session drove the
real window through Ctrl+F and counted the marks' pixels in the
rendered body. The zoom semantics the helper relies on (layout
width is the column width divided by the zoom, the snapshot stands
as many device pixels tall as the layout holds times the zoom) were
measured, not assumed.

Since then the same probe also renders the receipt card's links
and prints a page to a PDF file, and manual Xvfb sessions proved
the card on screen, the full find query typing, hover and focus
bubbles, drag-copy off the clipboard, and the print dialog; each
is recorded below with the limit that stays.

The receipt card, the link bubble, selectable text and helper
printing are closed since that sweep:

- The read receipt card rides in the helper's page (`message_page`'s
  receipt half runs on Linux too, and the render key carries the
  card state). Proven headlessly by the probe's card-links render
  and by drive on the demo's Seed order thread, card and both
  answers visible over its picture.
- The link bubble and focus reports: the click places report
  hover, a press focuses a place, and the shell draws GTK's bubble
  (site, real address, warning) under the reported link. Proven by
  drive (hover over the Harbour City footer link, and the bubble
  still standing after the pointer left, which is the focus
  report). A synthetic Tab drive from the search field reaches
  that footer link in 24 presses and draws its bubble too
  (`scripts/check-gpui-linux-helper-tab.txt`; a physical keyboard
  pass was not run). The bubble follows its link instead of GTK's
  page corner, because the picture has no viewport of its own.
- Selecting text: the helper reports the page's words with their
  places and the exact separators before them, a drag over the
  picture highlights every line piece it touches and Ctrl+C copies
  them (proven by drive: drag-copy under Xvfb read the words back
  off the clipboard). The copy now keeps the body's own spaces,
  tabs, line breaks and paragraph gaps instead of joining words
  with single spaces (shell unit test and `reader-helper` probe),
  and the picture's body words are labelled lines inside its
  Document node in the accessibility tree (proven under AT-SPI:
  with `org.a11y.Status.IsEnabled` set, the demo's Harbour City
  sentence appeared as a `label`; `scripts/a11y-names.sh` stayed
  at 0 unnamed controls).
- Print: the helper loads the same print page and runs a
  `WebKitPrintOperation` dialog over its own window (proven by
  drive: the GTK print dialog opens from Ctrl+P in the demo; and
  headlessly by the probe's print to a PDF file). A loose message
  prints through the helper as well.
- Find-bar typing: the cause was the shell, not XTest. The
  window's key handler stopped the event for letters it binds
  (`e` archived) before the focused entry inserted them, so bound
  letters acted on the thread while unbound ones typed through
  (measured: "poster" kept "pot" and archived on `e`, in the entry
  and in the list search alike, real or synthetic keys). The entry
  now keeps its keys first; the same drive then types the whole
  word and archives nothing. A physical keyboard still wants a
  human pass over the bar, as with any Xvfb-only proof.
- Drive clicks on toolbar ghost buttons do land (proven by drive
  at the button's measured centre, which opened Find). The misses
  before were coordinates: estimates read off another platform's
  shot sit a button or two off, and the toolbar resizes per thread
  (Categorize Sender appears where the account offers it). Linux
  drive scripts that click must take their points from a Linux
  shot of the same thread, by OCR or accessibility bounds.
- Packaging: every build line now builds the helper
  (`-p mailrs-reader-helper` in the deb, rpm, Arch, AppImage,
  Flatpak, Nix and snap recipes, with `scripts/ci-deps.sh`
  carrying the GTK 3 and WebKitGTK 4.1 development packages on
  apt, dnf and pacman), `stage.sh` stages it, the .deb's
  `dpkg-shlibdeps` reads it, the rpm and Arch lists require its
  libraries, and the AppImage collector gathers them. Flatpak
  needed no new module: GNOME 51's runtime ships
  `libwebkit2gtk-4.1` and its SDK the 4.1 pkg-config and headers
  (verified by installing both in the gate container), and
  `cargo-sources.json` is regenerated. On 2026-12-17 the rpm and
  Arch packages were built end to end in x86_64 Fedora 43 and Arch
  containers on this Mac's Docker: `scripts/package-rpm.sh 1.0.12`
  produced `penguin-mail-1.0.12-1.x86_64.rpm` and `scripts/package-arch.sh 1.0.12`
  produced `penguin-mail-1.0.12-1-x86_64.pkg.tar.zst`; both installed
  with their package managers, reported `--version`, carry
  `/usr/bin/penguin-mail-reader-helper` linked to WebKitGTK 4.1 and GTK 3,
  and passed `scripts/smoke-start.sh` (15 seconds on Xvfb). Two
  limits stay:
  - Flatpak: the full build was run with GNOME 51 / freedesktop
    25.08 and stopped before compiling. `sdk-extensions:
    org.freedesktop.Sdk.Extension.rust-stable` in
    `packaging/flatpak/io.github.c9dev.penguin-mail.yml` resolves
    to rustc 1.98.0 while `Cargo.toml` sets `rust-version = "1.100"`,
    so `cargo --offline build ... -p mailrs-reader-helper` fails
    with "rustc 1.98.0 is not supported ... requires rustc 1.100".
    Fallback: wait for Flathub to update the rust-stable extension
    to 1.100, or add a pinned Rust 1.100 source module and
    regenerate `cargo-sources.json`, which changes the Flathub
    recipe.
  - Snap strict confinement: WebKitGTK 4.1's sandbox process could
    not be run here: the machine and containers have no
    snapd/snapcraft (CI builds the snap in an LXD container), and
    `snap/snapcraft.yaml` starts the plain GTK app, so no helper is
    spawned today. Fallback: install the built snap on a snapd
    machine, launch the GPUI shell (`--gpui`), check whether the
    helper and WebKit's bwrap sandbox start under the strict
    profile, and add the plugs/layout it needs.

## Suggested order

The first three are done: the key table, Mute and Remind Me. This knife
also closed the did-you-mean row, the address advice card, the Google
route page and the Gmail app-password step (drive: `scripts/check-gpui-add-routes.txt`,
`scripts/check-gpui-add-suggest.txt`). What is left, largest first:

1. Add Account's remaining pages: the list with phenomenon, code, blocker
   and fallback is in "Add Account's remaining pages" below. The largest
   pieces are the pick page's calendar row, the full Server Settings form
   and Online Accounts; the own-project pages, calendar accounts, Account
   Added, sign-in again and the consent offer after Gmail sign-in follow.
2. Customize Mailboxes' Favorites and per-account rows and smart mailboxes'
   arrange and colour pages.
3. An in-process web view would retire the Linux reader's helper,
   but needs the GTK 4 split the abort above describes. The
   helper's picture limits are closed; the packaging limits that
   stay are listed above (Flatpak's SDK Rust version and snap
   strict-confinement's WebKit sandbox check).

## Add Account's remaining pages

Each piece still missing from `Add Account` stays a spike in
`docs/gpui-parity.md`. The table names what a person sees, the code that
has no twin, why it is blocked, and the fallback.

| Missing piece | What a person sees | Code | Why it is blocked | Fallback |
| --- | --- | --- | --- | --- |
| Add a calendar without mail | The pick page has no calendar row, so a CalDAV-only account cannot start there. | The pick page and `AddStep` in `app/src/gpui/shell.rs`; the calendar page in `app/src/ui/add_account.rs` (`Opening::Calendar`); `app/src/gpui/bridge.rs` has no passthrough to `Core::sign_in_calendar` (`app/src/core.rs:1191`) or `Core::sign_in_calendar_again` (`app/src/core.rs:1231`). | No bridge method, calendar step or CalDAV form (server URL, user name, password) exists in the shell. | Add the account in the GTK window. |
| Full Server Settings | Server Settings asks for incoming and outgoing host and port, TLS or STARTTLS and one password; GTK's protocol choice, per-server user names, outgoing password, POP3 removal rows and Use These Settings are absent. | `AddManual` and `sign_in_manual` in `app/src/gpui/shell.rs:2502`, `:7339`; the GTK page in `app/src/ui/add_account.rs`; `Bridge::sign_in_imap` (`app/src/gpui/bridge.rs:665`) already accepts the full `add_account::Attempt`. | The form and `AddStep::Manual` carry one host pair, one user name and one password, so POP3, separate incoming and outgoing names or a separate outgoing password cannot be built into the attempt. | Use discovery, or the GTK window for POP3 or separate server credentials. |
| Online Accounts | Choosing Online Accounts on the route page says "Online Accounts is not in this window yet; use an app password instead." | `chose_route` (`app/src/gpui/shell.rs:7140`, `Route::Goa`); GTK `GoaPage` in `app/src/ui/goa_page.rs` and the `link_goa` flow in `app/src/core.rs`; no GOA call in `app/src/gpui/bridge.rs`. | The GOA page states, account picker, wait states and D-Bus flow have no bridge passthrough or GPUI page. | Use an app password as the route line says, or the GTK window. |
| Own Google project | With no saved project, choosing it says "Setting up your own Google project is not in this window yet."; with one, it goes straight to the built-in browser sign-in. GTK's six setup pages and key-file picker are absent. | `chose_route` (`app/src/gpui/shell.rs:7140`); GTK `OwnProject` and `pages` in `app/src/ui/own_project.rs:121`, `:170`; no own-project call in `app/src/gpui/bridge.rs`. | The bridge exposes only the built-in browser sign-in; no calls exist for an own project's client id, secret, key file or connection test, and no GPUI pages show them. | Use the browser sign-in with the build's client, or the GTK window for an own project. |
| Calendar account page | A CalDAV account cannot be added or signed in again in the shell: no page asks for the server, user name and password. | `AddStep` (`app/src/gpui/shell.rs:2354`); GTK calendar page in `app/src/ui/add_account.rs` (`Opening::Calendar`, `Opening::Again` for CalDav); no calendar passthrough in `app/src/gpui/bridge.rs`. | No bridge method and no calendar form; Add Account's other paths start from mail discovery. | Use the GTK window to add or re-sign-in a calendar account; its calendars and Grant Access are visible in the shell. |
| Account Added page | After sign-in the dialog closes at once; GTK keeps Account Added with Inbox, Sent and Archive first-sync progress and Grant Access, Open Inbox and Add Another Account. | Sign-in completion in `app/src/gpui/shell.rs` sets `self.add_account = None` (`sign_in_in_browser`, `sign_in_manual`, `sign_in_jmap_in_browser`, `sign_in_app_password`); GTK `Done::Added` and `Done::BrowserAdded` in `app/src/ui/add_account.rs:101`. | The bridge's sign-in calls return `Account` only and expose no first-sync progress; the shell closes and calls `reload_all` instead. | The account appears in the sidebar after reload; Preferences' Connect or Grant Access connects calendar and contacts later, and More… Add Account… adds another. |
| Sign-in-again page | Sign In Again opens the generic Add Account flow at its browser or address step with an empty address, rather than GTK's prefilled page for the account (password page for IMAP, app-password page for Gmail, calendar page for CalDAV). | `sign_in_again_account` in `app/src/gpui/shell.rs:31063` chooses `Opening::Browser` or `Opening::Address`; GTK `Opening::Again(Account)` in `app/src/ui/add_account.rs:60`. | The shell's `Opening` has no account-aware again state, its address and browser steps cannot be prefilled from the existing account, and CalDAV has no page. | Type the account's address in the opened Add Account step; use the GTK window for CalDAV or a prefilled page. |
| Consent after Gmail Add Account | After Add Account signs a Gmail account in, the dialog closes; GTK offers its calendar and contacts consent page first. | Gmail sign-in completion in `app/src/gpui/shell.rs`; GTK `Flow::Consent` and `Opening::Consent` in `app/src/ui/add_account.rs:60`, `:134`; GPUI already has `consent_form` and `start_calendar_consent` (`app/src/gpui/shell.rs:5293`) and `Bridge::connect_calendar` (`app/src/gpui/bridge.rs:600`). | The sign-in completion path never calls `start_calendar_consent`; that dialog is wired only from Preferences' Connect and the calendar sidebar's Grant Access. | Preferences' Servers tab Connect row, or the calendar sidebar's Grant Access, opens the same consent dialog. |
| Dialog crossfade | Add Account pages replace one another without GTK's navigation crossfade. | `AddStep` rendering in `app/src/gpui/shell.rs`; GTK's `adw::NavigationView` in `app/src/ui/add_account.rs`. | The GPUI `AlertDialog` hosts one description element and has no animated navigation stack; the shell swaps steps by state. | None needed: the page still changes, only the transition is missing. |
