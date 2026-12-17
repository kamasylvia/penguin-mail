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
| Add Account | `app/src/ui/add_account.rs`, `route_page.rs`, `own_project.rs`, `goa_page.rs`, `gmail_password_page.rs` | Partial: the dialog opens at the pick page with GTK's tiles and the row that types a server's settings by hand, then discovers an address and signs in over IMAP or POP3, typed servers, Google/Microsoft browser (Google through GTK's route page), JMAP password/token with its browser offer and Use IMAP Instead, or a Gmail app password with GTK's three steps and failure words. The address step shows the provider list's advice card with its link and source line, and a domain one slip from a listed one offers GTK's did-you-mean row with the button that takes the correction (shown live while the field holds the typo, where GTK shows it on Continue). Missing: the pick page's calendar row, the full Server Settings form (protocol, per-server user names, outgoing password, POP3 removal), Online Accounts (the row names it, the page is missing), own project (the route row is there; the setup pages are missing), calendar accounts, the Account Added page with its first-sync progress, sign-in again, and the Gmail calendar and contacts consent. |
| ~~About / Donate~~ | `app/src/ui/about.rs` | Done: More… opens it. |
| ~~Customize Toolbar~~ | `app/src/ui/toolbar/customize.rs` | Done: More… opens a dialog over GTK's slots in the header's order, with the tick, the drag handle, the arrows and Restore Defaults; the header draws the shared default of ten or the saved order, and the buttons GTK's list has no name for follow it. |
| ~~Customize Mailboxes~~ | `app/src/ui/window/customize_mailboxes.rs` | Done for the rows under Mailboxes: More… opens a dialog over them with the tick, the arrows and Restore Defaults, and the sidebar draws the saved order. Favorites and per-account folders follow. |
| Smart mailboxes | `app/src/ui/window/arrange.rs` | Partial: Smart Mailboxes… in More… lists the saved ones with Edit, ↑, ↓ and Delete, and a form writes a new or changed one (name, From contains, Subject contains, match every/any). GTK's account, label and count rows, its colour and its drag handle follow. |
| ~~Save the sent message's new recipients to Contacts~~ | `app/src/ui/window/save_contacts.rs` | Done: the shell asks after sending to someone new (bridge's `new_recipients`/`save_recipients`). |
| ~~Smart Trash consent (trash a Sent match from a smart mailbox)~~ | `app/src/ui/window/smart_trash.rs` | Done: trashing from a smart mailbox reads the sent matches first and asks GTK's question, with Don't Ask Again remembered on the mailbox. |
| ~~Always Load Images (per sender, from the reader)~~ | `VIEW_ACTIONS::always-load-images` | Done: a held-back message offers Load Images, and the answer (this sender or their domain) is recorded in the same store table GTK writes. |
| Link preview bubble | `app/src/ui/link_preview.rs`, `link_preview.js` | Partial: on macOS the page watches its own pointer and keyboard focus and draws GTK's site, address and warning bubble; on Linux the kit HTML view shows the inspected site, address and warning. Keyboard focus already reports the link on both sides (macOS `focusin` in the hover script, same in GTK's `link_preview.js`); long-press exists in neither, so it is not a gap. Still missing: text-mode cards for links the checker does not inspect. |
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
- A loose message's find bar counts over its plain text and marks no
  match, since the window draws text rather than a page. Its Print…
  prints on macOS only, as the reader's Print… does.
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
  The input's spell checker (`gpui_kit::base::input::SpellChecker`,
  `gpui-base` 0.12 `src/input/base/spelling.rs`) receives the textarea's
  characters alone and not the body's line kinds (`app/src/gpui/body.rs`),
  so a quoted line, a code block and inline code are checked too where
  GTK checks prose alone (`app/src/ui/composer/spell.rs`).

## 4. Platform pieces with no GPUI surface

The remaining partial rows are Calendar views and Event editor; their gaps
follow below. Permission prompts have a twin now, as the Permissions row
says. Notifications now have a surface on
both platforms, and the Linux tray has one in GPUI. One limit belongs to
the desktop: a Linux notification service that sends no `ActionInvoked`
leaves the notice a plain banner, and its body click opens the conversation
only where the service delivers the `default` action.

## Calendar views and Event editor left partial

Each item states what the shell is missing, where the code sits, why it
stops here, and what the shell does today.

### Calendar views

- **Symptom.** GTK moves or resizes events by dragging in Month, the all-day
  row and the timed grid, creates an event by dragging across empty time or
  pressing N, opens the editor on double-click or Enter, and nudges a
  focused event with the arrow keys before asking a confirmation that
  covers series scope and guest updates.
- **Code.** GPUI `calendar_view` (`app/src/gpui/shell.rs:20617`),
  `open_calendar_day` (`:16045`), `open_event_form` (`:16167`); GTK
  `move_event` (`app/src/ui/calendar/mod.rs:1314`), `month.rs`,
  `time_grid.rs`, `agenda.rs`.
- **Blocker.** No drag-and-drop layer or slot hit-testing for GPUI's
  month and time grids; an optimistic move that holds its card until the
  write lands, springs back on failure, and queues an Undo toast is new
  state in each grid.
- **Fallback.** A day number starts a new event on that day, a cell's +N
  opens the day grid, and New Event opens the form; moves and resizes are
  not offered.

- **Symptom.** GTK searches events from a header search bar, navigates
  beside a mini month, and steps between periods by swipe, scroll or key;
  the shell has Today, previous, next and the view switch only.
- **Code.** GPUI `step_calendar`, `set_calendar_kind` and `calendar_view`
  (`app/src/gpui/shell.rs:16084`, `:16061`, `:20617`); GTK `search`
  (`app/src/ui/calendar/mod.rs:1924`) and `sidebar.rs`.
- **Blocker.** The bridge has no event-search query matching GTK's
  `run.search`; the kit has no carousel or mini-month widget, and the
  pointer/keyboard period gestures need grid-level routing.
- **Fallback.** Previous/next/Today and the Month, Week, Day and Agenda
  switch navigate the sixty-day window; events are found by browsing.

- **Symptom.** GTK's sidebar carries Waiting for your answer with Open
  mail, Add Calendar/Subscribe/Holidays, per-calendar name, colour,
  delete, unsubscribe and hidden-calendar sheets, and per-account
  Connect/Grant Access/Sign In Again and Options.
- **Code.** GPUI `calendar_sidebar` (`app/src/gpui/shell.rs:20511`),
  `toggle_calendar_shown` (`:20588`), `set_calendar_shown` in
  `app/src/gpui/bridge.rs:2207`; GTK `app/src/ui/calendar/sidebar.rs`.
- **Blocker.** Most of these actions have no bridge call (adding,
  renaming, recolouring, deleting or unsubscribing a calendar, holiday
  calendars, account reconnect, invitation mail lookup); the waiting list
  also needs the invitation search.
- **Fallback.** The sidebar lists each account's calendars with colour,
  hides and shows them on a click, and offers Mailboxes and Open Calendar
  File….

- **Symptom.** GTK offers a ten-second Undo toast when a move, quick
  create or delete changes a calendar; the shell writes immediately and
  reports failures, without a holdable undo.
- **Code.** GPUI `start_write` and `write_pending`
  (`app/src/gpui/shell.rs:18279`, `:18312`); GTK `offer_undo`
  (`app/src/ui/calendar/mod.rs:2175`).
- **Blocker.** `EventChange` accepts `Undo::Skip` in the bridge, and the
  shell has no queue that holds a write until the toast closes or queues
  it on dismissal.
- **Fallback.** Writes go through at once; the same details card or form
  must be used again to change or remove the event.

### Event editor

- **Symptom.** GTK's When rows are date buttons with a calendar popover and
  time drop-downs, its Time zone row searches, a guest entry completes
  addresses from Contacts, and its Custom Repeat fields open on a page of
  their own.
- **Code.** GPUI `build_event_fields`, `event_editor_dialog` and
  `open_event_custom` (`app/src/gpui/shell.rs:16733`, `:16877`, `:16382`);
  GTK `when_group` (`app/src/ui/calendar/editor.rs:665`), `repeat_group`,
  `open_custom_page` (`:900`, `:970`), `guests_group_widget` (`:1330`) and
  `more_group` (`:1955`).
- **Blocker.** The shell draws When as text fields that read `YYYY-MM-DD` and
  `HH:MM`; the kit has no date picker with a calendar popover or a time
  drop-down. The time zone dropdown lists the zones without GTK's search, the
  guests field has no Contacts suggestion popup (the shell's recipient
  completion is wired to the composer fields only), and Custom Repeat opens
  inline under Repeats rather than as a navigation page.
- **Fallback.** The editor edits the same draft and writes the same event:
  Type with the primary-calendar rule, Meetings Decline and message, place,
  Notes, calendar picker, attachments with Share and Grant Access, every
  reminder method and the calendar's inherited default, custom repeats
  (interval, weekday, stop date or count), time zone, Show as busy, Private,
  colour, Google Meet, the organizer's read-only note, and the limited fields
  a guest's copy keeps. Existing guests keep their names, organizer flag and
  answers; typed addresses are validated before Save.

## The reader's web view on Linux

The reader cannot move to the web view macOS uses yet. `gpui-webview`
0.12's Linux backend is wry on WebKitGTK 4.1, which runs on GTK 3, while
this binary links GTK 4 and WebKitGTK 6 for the GTK window. With both
stacks loaded, the GTK init the web view runs aborts the process on its
first reader frame: `GTK 2/3 symbols detected. Using GTK 2/3 and GTK 4
in the same process is not supported`. A WebView on its own renders and
measures a page under Xvfb, reporting its height over IPC and serving a
custom `cid:` scheme, so the library is not the problem; the linking is.
Unblocking it needs a GPUI shell that does not link GTK 4 / WebKitGTK 6
(its own binary or crate, or a helper process owning the GTK 3 views),
which also decides whether the GTK window keeps its WebKitGTK 6. Until
then the Linux reader stays on the kit's `TextView`, and fold, measured
heights, `cid:` pictures, find highlighting and the read receipt card
stay macOS-only.

## Suggested order

The first three are done: the key table, Mute and Remind Me. This knife
also closed the did-you-mean row, the address advice card, the Google
route page and the Gmail app-password step (drive: `scripts/check-gpui-add-routes.txt`,
`scripts/check-gpui-add-suggest.txt`). What is left, largest first:

1. Add Account's remaining pages: the pick page's calendar row (a
   CalDAV-only account; `Core::sign_in_calendar` exists but the GPUI
   bridge has no passthrough and no calendar step UI), the full Server
   Settings form (protocol switch, per-server user names, outgoing
   password, POP3 removal; the shell types host, port, TLS/STARTTLS
   and one password only), Online Accounts (the route row names it;
   the `GoaPage` states and `link_goa` flow have no GPUI twin), own
   project (the route row falls back to the browser sign-in; the six
   setup pages in `own_project.rs` have no GPUI twin), calendar
   accounts, the Account Added page with its first-sync progress, the
   sign-in-again entries (no expired-credential banner opens Add
   Account in the shell), and the Gmail calendar and contacts consent.
2. Calendar views' and the event editor's remaining surfaces:
   drag/resize/quick create and nudges, event search, the mini month and
   calendar/account options, and the editor's type/place/notes/
   attachments/custom repeat/reminder and guest states.
3. Customize Mailboxes' Favorites and per-account rows and smart mailboxes'
   arrange and colour pages.
4. Link safety's text-mode cards for links the checker does not
   inspect. (Keyboard focus already reports the link on both sides;
   long-press exists in neither.)
5. Split the GPUI shell from GTK 4 so the Linux reader can take the web
   view; the GTK 3/4 abort is written up above.
