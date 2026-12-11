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
| ~~Remind Me… (`remind-custom`)~~ | `app/src/ui/window/reminders.rs`, `MailAction::Remind` | Done: GTK's presets, a month grid and a time picker of one's own, and Remind Me's Delete cancels. |
| ~~Keyboard Shortcuts dialog~~ | `app/src/ui/window/shortcuts.rs` (`SHORTCUTS`) | Done: Cmd+? lists what the window binds. |
| ~~Preferences (`Cmd+,`)~~ | `app/src/ui/preferences.rs`, `preferences/dialog.rs` | Done for the reading switches and four menus; the accounts pages are not. |
| Add Account | `app/src/ui/add_account.rs`, `route_page.rs`, `own_project.rs`, `goa_page.rs`, `gmail_password_page.rs` | Spike: the dialog discovers an address and signs in over IMAP, typed servers, Google/Microsoft browser, or JMAP password/token with its browser offer and Use IMAP Instead. Routes, own project, Online Accounts and app passwords follow. |
| ~~About / Donate~~ | `app/src/ui/about.rs` | Done: More… opens it. |
| ~~Customize Toolbar~~ | `app/src/ui/toolbar/customize.rs` | Done: More… opens a dialog over GTK's slots in the header's order, with the tick, the drag handle, the arrows and Restore Defaults; the header draws the shared default of ten or the saved order, and the buttons GTK's list has no name for follow it. |
| ~~Customize Mailboxes~~ | `app/src/ui/window/customize_mailboxes.rs` | Done for the rows under Mailboxes: More… opens a dialog over them with the tick, the arrows and Restore Defaults, and the sidebar draws the saved order. Favorites and per-account folders follow. |
| Smart mailboxes | `app/src/ui/window/arrange.rs` | Partial: Smart Mailboxes… in More… lists the saved ones with Edit, ↑, ↓ and Delete, and a form writes a new or changed one (name, From contains, Subject contains, match every/any). GTK's account, label and count rows, its colour and its drag handle follow. |
| ~~Save the sent message's new recipients to Contacts~~ | `app/src/ui/window/save_contacts.rs` | Done: the shell asks after sending to someone new (bridge's `new_recipients`/`save_recipients`). |
| ~~Smart Trash consent (trash a Sent match from a smart mailbox)~~ | `app/src/ui/window/smart_trash.rs` | Done: trashing from a smart mailbox reads the sent matches first and asks GTK's question, with Don't Ask Again remembered on the mailbox. |
| ~~Always Load Images (per sender, from the reader)~~ | `VIEW_ACTIONS::always-load-images` | Done: a held-back message offers Load Images, and the answer (this sender or their domain) is recorded in the same store table GTK writes. |
| Link preview bubble | `app/src/ui/link_preview.rs`, `link_preview.js` | `LinkTip` exists as a stub; nothing fetches or draws a preview. |
| In-flight rows and aftermath | `app/src/ui/window/in_flight.rs`, `aftermath.rs` | Rows an action takes out leave at once and stay out of refreshes until it ends; toasts still land on finish, and undo-during-flight, joined toasts and aftermath pruning follow. |

## 2. Keys

GTK binds 33 window actions to keys. The shell answers the same letters and
chords for all of them (`run_shortcut` in `app/src/gpui/shell.rs`, and the
dialog on Cmd+? lists them), and the composer answers GTK's writing keys too:
Cmd+Return or Cmd+Shift+D sends, Cmd+S saves the draft, Cmd+Shift+A attaches,
Cmd+Shift+P inserts a picture, and Cmd+B/I/K mark the body up.

Cmd+B puts the sidebar away and brings it back, as GTK's
`win.toggle-mailboxes` does; the pages that took its place (contacts, the
calendar) step aside with it. Every binding in GTK's table now has a twin.

## 3. Present but divergent

- Right-click on a message does not open the ⋯ menu: macOS delivers
  right-clicks to the web view, and GPUI never sees them (noted in the parity
  doc).
- Tags draw their colour dot through GTK's own colour, like Labels; the
  demo's Outlook account carries Family and Travel, which the toolbar's Tags
  button lists and ticks, while both of its empty-state sentences stay
  unreachable there.
- A rule that waits on a server that was away is queued in GTK; GPUI writes
  immediately and reports the failure.
- Undo Send holds one pending message; GTK holds several and waits for the
  longest.
- Remove Account asks one line in the Preferences panel and removes at
  once; GTK first calls back the Send Later mail waiting on the account's
  server and, when some will not come back, asks again before removing.
- The experimental window's Startup page installs and restarts, but the
  window's More menu and the Linux tray menu have no update entries; the
  tray never says a release is waiting.

## 4. Platform pieces with no GPUI surface

OpenPGP and S/MIME key import, the accounts pages behind Preferences, and
the permission prompts that GTK's permission.rs raises. The parity doc marks
each `partial` or `missing`. Notifications now have a surface on both
platforms, and the Linux tray has one in GPUI. One limit belongs to the
desktop: a Linux notification service that sends no `ActionInvoked` leaves
the notice a plain banner, and its body click opens the conversation only
where the service delivers the `default` action.

## Suggested order

The first three are done: the key table, Mute and Remind Me, and
Preferences. What is left, largest first:

1. The accounts pages behind Preferences (Add Account, identity, servers).
2. Customize Mailboxes' Favorites and per-account rows and smart mailboxes'
   arrange and colour pages.
3. Link previews: `LinkTip` is still a stub.
4. In-flight rows, continued: toasts land on finish instead of at once, and
   undo-during-flight, joined toasts and aftermath pruning are still GTK-only.
