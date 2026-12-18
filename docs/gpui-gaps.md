# GPUI gaps after the 2026-12-18 pass

What the GTK window still does that the GPUI shell cannot do, or does
more narrowly. `docs/gpui-parity.md` stays the per-screen table. This
file records what stays blocked after the non-parity sweep; the drives
for the closed pieces are `scripts/check-gpui-gaps-linux.sh` and the
`scripts/check-gpui-*.txt` scripts it runs.

## 1. Actions from GTK's tables

| Action | GTK source | GPUI today |
| --- | --- | --- |
| ~~Mute / Unmute (`Shift+M`)~~ | `app/src/ui/window/shortcuts.rs`, sync's `MailAction::Mute` | Done: the key runs the sync action, with GTK's toast. |
| ~~Remind Me… (`remind-custom`)~~ | `app/src/ui/window/reminders.rs`, `MailAction::Remind` | Done: GTK's presets, a month grid and a time picker of one's own, and Remind Me's Delete cancels. |
| ~~Keyboard Shortcuts dialog~~ | `app/src/ui/window/shortcuts.rs` (`SHORTCUTS`) | Done: Cmd+? lists what the window binds. |
| ~~Preferences~~ | `app/src/ui/preferences.rs`, `preferences/dialog.rs` | Done: More… Preferences… or Cmd+, opens GTK's desktop dialog with the searchable sidebar (Search preferences, breadcrumbs, No Results Found, Cmd+F, Back, page title on a phone) and the 450 sp layout, carrying Accounts, Signatures, Addresses, Servers, Reading, Writing, Notifications, Calendar, Appearance, Startup, Sync and Encryption (where gpg or gpgsm is installed). Search walks every page, expander and account child and opens the page and expander it names; the footer says both windows read the same file. Drive on the macOS demo visits the pages, Working Hours, the notification switch, search and the phone layout (`scripts/check-gpui-preferences.txt`). |
| ~~Add Account~~ | `app/src/ui/add_account.rs`, `route_page.rs`, `own_project.rs`, `goa_page.rs`, `gmail_password_page.rs` | Done: the pick page's tiles, by-hand row and Add a calendar without mail row; address discovery; found servers and JMAP sessions; Google/Microsoft browser and Gmail app-password sign-in; the Google route page with Online Accounts and the own-project walkthrough (six steps, key file picker, pasted key and failure pages); the full Server Settings form with protocol choice, user names, outgoing password, POP3 removal rows and Use These Settings; the calendar account page; the Account Added page with first-sync progress and Grant Access, Open Inbox and Add Another Account; sign-in-again pages prefilled for IMAP, Gmail app password and CalDAV; the consent page after Gmail sign-in; and the dialog crossfade. Drive: `scripts/check-gpui-add-account-*-linux.txt` and `scripts/check-gpui-add-account-linux.sh`. |
| ~~About / Donate~~ | `app/src/ui/about.rs` | Done: More… opens it. |
| ~~Customize Toolbar~~ | `app/src/ui/toolbar/customize.rs` | Done: More… opens a dialog over GTK's slots in the header's order, with the tick, the drag handle, the arrows and Restore Defaults; the header draws the shared default of ten or the saved order, and the buttons GTK's list has no name for follow it. |
| ~~Customize Mailboxes~~ | `app/src/ui/window/customize_mailboxes.rs` | Done: More… opens GTK's dialog with Mailboxes, Favorites and Accounts pages behind a row of tabs; ticks, arrows, drag places, names, Restore Defaults and Save write the same layout the sidebar reads. |
| ~~Smart mailboxes~~ | `app/src/ui/smart_editor.rs`, `app/src/ui/sidebar.rs` | Done: Smart Mailboxes… in More… lists the saved ones with Edit, ↑, ↓ and Delete (asking first), and the form writes name, account scope, match every/any, unread count with GTK's explanations, Delete Sent Messages Without Asking and conditions with field, value and In Mailbox choices grouped by account; the sidebar row's menu offers Edit…, Move Up, Move Down and Delete…. |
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

The rest of the sweep is closed; `scripts/check-gpui-gaps-linux.sh`
drives the Smart Mailboxes editor, the invitation card's guest popover
and actions, the From sender preview and suffix, several waiting Undo
Send drafts and the loose-message page. What stays is where the kit or
platform surface lacks what GTK's widget or WebKit view provides.

- **Composer rich text.** Headings are heavier rather than larger, code
  and code blocks are tinted runs rather than monospace, list, quote and
  code lines start at the left edge without GTK's hanging indent, and a
  pasted HTML flavour arrives as its plain words. Pictures are drawn:
  each is an inline token over the attachment bytes
  (`Body::inline_tokens`, `Compose::pictures`), with its alt words as
  the fallback while decoding or when the attachment is gone. Code:
  `Body::decorations` and `inline_tokens` (`app/src/gpui/body.rs`), the
  `Textarea::new` token renderer and `compose_tokens`
  (`app/src/gpui/shell.rs`). Blocked by kit 1.0: `HighlightStyle` carries
  color, weight, style, underline, strikethrough, background and fade
  only, with no size or family (`gpui-0.3.0/src/style.rs`, consumed by
  `gpui-base-1.0.0` input shaping); a textarea input lays every line with
  one margin and cannot set a hanging indent; GPUI's `ClipboardItem`
  (`gpui-0.3.0/src/platform.rs`) carries plain strings and the app's own
  metadata, with no HTML flavour. Fallback: heavy headings, tinted code,
  typed bullet and number markers, plain text paste.
- **macOS menu bar, two narrow spots.** The bar itself is in:
  `app_menus` in `app/src/gpui/mod.rs` installs it through
  `cx.set_menus` on macOS only, with About, Preferences…, Quit,
  Edit (the kit input actions, enabled only while a text field
  holds focus), Minimize, Zoom, Close Window and Keyboard
  Shortcuts under Help. Close Window carries no Cmd+W equivalent
  on purpose: Cmd+W keeps the shell rule that it closes only a
  detached window, and the menu item still closes whichever
  window is active. About, Preferences… and Keyboard Shortcuts
  stay greyed out while a loose-message window (a mail file
  opened beside the app) is in front, because their handlers sit
  on the main shell's root and that window is a different view;
  Quit, the Window items and Edit work in every window.

## 4. Platform pieces with no GPUI surface

No partial row remains: Calendar views reached parity on 2026-12-17.
Permission prompts have a twin now, as the Permissions row says.
Notifications now have a surface on both platforms, and the Linux tray
has one in GPUI. One limit belongs to the desktop: a Linux notification
service that sends no `ActionInvoked` leaves the notice a plain banner,
and its body click opens the conversation only where the service
delivers the `default` action. The Linux notification worker
(`app/src/app/notifications/linux.rs`) can only act on the signals the
desktop service sends; the notification itself is posted through
`org.freedesktop.Notifications`.

### Linux reader selected words

A right click over words selected in a message body does nothing on
Linux, where GTK's WebKit view keeps its own Copy menu; on macOS the
WebKit view does. Code: the right-button handler in `linux_reader_body`
(`app/src/gpui/shell.rs`) returns while the shell's selection has
length, because that selection is the shell's overlay over the helper's
picture rather than a selection in a web view. Why blocked: the Linux
reader is the helper process's PNG and word boxes (`reader-helper/`),
so there is no in-process WebKit view to raise its menu, and a
self-drawn item would only cover Copy, not WebKit's link, image and
accessibility items. Fallback: Ctrl+C copies the selected words.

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
  renders and prints through the helper as well: `LooseView` sends its
  page and `cid:` map through `Session::render_cid`/`print_cid`
  (`app/src/gpui/helper.rs`), so a file opened from disk shows its page
  and Find marks it; `scripts/check-gpui-loose-find-linux.txt` runs
  under `scripts/check-gpui-gaps-linux.sh`.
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
    `snap/snapcraft.yaml` builds the default GPUI app now; no helper
    could start in the sandbox here. Fallback: install the built snap on a
    snapd machine, launch the default GPUI shell,
    check whether the helper and WebKit's bwrap sandbox start under the strict
    profile, and add the plugs/layout it needs.

## Suggested order

The action table is empty and the non-parity sweep is closed. The
remaining items are the blocked limits above:

1. Composer rich text: heading size and code family need a kit input
   style beyond `HighlightStyle`; hanging indent needs per-line layout
   in the textarea; pasted HTML needs a clipboard flavour beyond
   `ClipboardItem`'s strings.
2. Linux reader selected words: a WebKit context menu needs an
   in-process view; the helper can only copy the selection.
3. An in-process Linux web view would retire the helper, but needs the
   GTK 4 split the abort above describes. The helper's picture limits
   are closed; the packaging limits that stay are listed above
   (Flatpak's SDK Rust version and snap strict-confinement's WebKit
   sandbox check).
