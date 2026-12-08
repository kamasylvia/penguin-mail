# GPUI gaps after the 2026-12-08 sweep

What the GTK window still does that the GPUI shell does not. Made by reading
GTK's own tables — `app/src/ui/window/shortcuts.rs` (`MAIN_ACTIONS`,
`VIEW_ACTIONS`, `MESSAGE_ACTIONS`, `SHORTCUTS`) and the `app/src/ui/` modules —
and checking each against `app/src/gpui/`. `docs/gpui-parity.md` stays the
per-screen table; this file is the to-do list that falls out of it.

## 1. Actions GTK has that GPUI has no way to reach

| Action | GTK source | GPUI today |
| --- | --- | --- |
| Mute / Unmute (`Shift+M`) | `app/src/ui/window/shortcuts.rs`, sync's `MailAction::Mute` | Nothing: no menu item, no key. The sync call is already there. |
| Remind Me… (`remind-custom`) | `app/src/ui/window/reminders.rs`, `MailAction::Remind` | The Remind Me mailbox lists what is already scheduled, but nothing sets a reminder. `when::pick_time`'s dialog has no GPUI twin. |
| Keyboard Shortcuts dialog | `app/src/ui/window/shortcuts.rs` (`SHORTCUTS`) | None. |
| Preferences (`Cmd+,`) | `app/src/ui/preferences.rs`, `preferences/dialog.rs` | None. Settings are read from the same file GTK writes, so the values work, but nothing in GPUI changes them. |
| Add Account | `app/src/ui/add_account.rs`, `route_page.rs`, `own_project.rs`, `goa_page.rs`, `gmail_password_page.rs` | None. The demo's accounts come from the demo. |
| About / Donate | `app/src/ui/about.rs` | None. |
| Customize Toolbar | `app/src/ui/toolbar/customize.rs` | None; the toolbar is fixed. |
| Customize Mailboxes | `app/src/ui/window/customize_mailboxes.rs` | None; the sidebar is fixed. |
| Smart mailboxes: arrange, colour, name | `app/src/ui/window/arrange.rs` | None. |
| Save the sent message's new recipients to Contacts | `app/src/ui/window/save_contacts.rs` | None; the sent toast offers nothing. |
| Smart Trash consent (trash a Sent match from a smart mailbox) | `app/src/ui/window/smart_trash.rs` | None. |
| Always Load Images (per sender, from the reader) | `VIEW_ACTIONS::always-load-images` | Only the global preference is read; no per-sender offer. |
| Link preview bubble | `app/src/ui/link_preview.rs`, `link_preview.js` | `LinkTip` exists as a stub; nothing fetches or draws a preview. |
| In-flight rows and aftermath | `app/src/ui/window/in_flight.rs`, `aftermath.rs` | Actions show a toast when they finish; nothing marks a row as on its way. |

## 2. Present in GPUI but reachable only by mouse

GTK binds 33 window actions to keys; the GPUI shell binds eight
(`Cmd+N/R/F/O/Shift+O/S/Alt+U/W`) plus arrows, Page Up/Down and Escape.
Everything below works from a button or menu but has no key:

- Reading: `Cmd+1..9` (mailbox), `/` and `Cmd+Alt+F` (search), `Cmd+Shift+N`
  (check), `Cmd+A` (select all), `j`/`k` (next/previous conversation),
  `Cmd+=`/`Cmd+-`/`Cmd+0` (text size — AppKit's menu answers these today).
- Organizing: `Cmd+Shift+J` (junk), `Cmd+Shift+L` (flag), `Cmd+Shift+U`
  (read/unread), `Cmd+Alt+A` (archive), `Cmd+Alt+1..7` (flag colours),
  `Cmd+Alt+M` (label), `Cmd+Z` (undo), `Delete`/`#` (trash).
- Writing: `Cmd+R`/`r` (reply), `Cmd+Shift+R`/`a` (reply all),
  `Cmd+Shift+F`/`f` (forward), `Cmd+Shift+D` or `Cmd+Return` (send),
  `Cmd+Shift+A` (attach), `Cmd+Shift+P` (pictures), `Cmd+B/I/K`
  (bold/italic/code), `Cmd+S` (save draft in the composer).
- Windows: `Cmd+,` (preferences), `Cmd+?` (shortcuts), `Cmd+Shift+M`
  (toggle mailboxes), `Cmd+Q` (AppKit answers this one already).

The key table lives in one place in GTK (`SHORTCUTS`), so a port can copy the
names and keys rather than invent them.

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
