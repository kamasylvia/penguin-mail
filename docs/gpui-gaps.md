# GPUI gaps after the 2026-12-08 sweep

What the GTK window still does that the GPUI shell does not. Made by reading
GTK's own tables — `app/src/ui/window/shortcuts.rs` (`MAIN_ACTIONS`,
`VIEW_ACTIONS`, `MESSAGE_ACTIONS`, `SHORTCUTS`) and the `app/src/ui/` modules —
and checking each against `app/src/gpui/`. `docs/gpui-parity.md` stays the
per-screen table; this file is the to-do list that falls out of it.

## 1. Actions GTK has that GPUI has no way to reach

| Action | GTK source | GPUI today |
| --- | --- | --- |
| ~~Mute / Unmute (`Shift+M`)~~ | `app/src/ui/window/shortcuts.rs`, sync's `MailAction::Mute` | Done: the key runs the sync action, with GTK's toast. |
| Remind Me… (`remind-custom`) | `app/src/ui/window/reminders.rs`, `MailAction::Remind` | The toolbar offers GTK's presets and archives until then; Remind Me's Delete cancels. The calendar-and-spinner "Choose a Time…" dialog is still missing. |
| ~~Keyboard Shortcuts dialog~~ | `app/src/ui/window/shortcuts.rs` (`SHORTCUTS`) | Done: Cmd+? lists what the window binds. |
| ~~Preferences (`Cmd+,`)~~ | `app/src/ui/preferences.rs`, `preferences/dialog.rs` | Done for the reading switches and four menus; the accounts pages are not. |
| Add Account | `app/src/ui/add_account.rs`, `route_page.rs`, `own_project.rs`, `goa_page.rs`, `gmail_password_page.rs` | None. The demo's accounts come from the demo. |
| ~~About / Donate~~ | `app/src/ui/about.rs` | Done: More… opens it. |
| Customize Toolbar | `app/src/ui/toolbar/customize.rs` | None; the toolbar is fixed. |
| Customize Mailboxes | `app/src/ui/window/customize_mailboxes.rs` | None; the sidebar is fixed. |
| Smart mailboxes: arrange, colour, name | `app/src/ui/window/arrange.rs` | None. |
| ~~Save the sent message's new recipients to Contacts~~ | `app/src/ui/window/save_contacts.rs` | Done: the shell asks after sending to someone new (bridge's `new_recipients`/`save_recipients`). |
| Smart Trash consent (trash a Sent match from a smart mailbox) | `app/src/ui/window/smart_trash.rs` | None. |
| ~~Always Load Images (per sender, from the reader)~~ | `VIEW_ACTIONS::always-load-images` | Done: a held-back message offers Load Images, and the answer (this sender or their domain) is recorded in the same store table GTK writes. |
| Link preview bubble | `app/src/ui/link_preview.rs`, `link_preview.js` | `LinkTip` exists as a stub; nothing fetches or draws a preview. |
| In-flight rows and aftermath | `app/src/ui/window/in_flight.rs`, `aftermath.rs` | Actions show a toast when they finish; nothing marks a row as on its way. |

## 2. Keys

GTK binds 33 window actions to keys. The shell answers the same letters and
chords for all of them (`run_shortcut` in `app/src/gpui/shell.rs`, and the
dialog on Cmd+? lists them), and the composer answers GTK's writing keys too:
Cmd+Return or Cmd+Shift+D sends, Cmd+S saves the draft, Cmd+Shift+A attaches,
Cmd+Shift+P inserts a picture, and Cmd+B/I/K mark the body up.

One GTK binding has no GPUI twin because the thing it drives does not exist
here: Cmd+Shift+M hides the sidebar, and the shell's sidebar never collapses.

## 3. Present but divergent

- Right-click on a message does not open the ⋯ menu: macOS delivers
  right-clicks to the web view, and GPUI never sees them (noted in the parity
  doc).
- Tags carry no colour dot (the account that keeps tags has none in the demo,
  so this is unverified rather than known-broken).
- A rule that waits on a server that was away is queued in GTK; GPUI writes
  immediately and reports the failure.
- Undo Send holds one pending message; GTK holds several and waits for the
  longest.

## 4. Platform pieces with no GPUI surface

Tray icon, notifications, dock badge, autostart, update checks, OpenPGP and
S/MIME key import, and the permission prompts that GTK's permission.rs raises.
All are marked `missing` in the parity doc; none has a GPUI entry point.

## Suggested order

1. Keyboard shortcuts — the behaviours exist; this is a table plus a key
   handler, and it is the difference between "can be driven" and "must be
   clicked".
2. Mute and Remind Me — two sync actions already implemented below the shell.
3. Preferences — one dialog that reads and writes the settings file both
   shells share; largest of the three, and the one that unblocks the rest of
   section 1.
4. Everything else as it comes up.
