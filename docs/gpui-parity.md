# GPUI parity tracker

Which screens the GPUI shell covers and which still need GTK. Status values: `missing`, `spike` (shell with one write proof), `partial`, `parity`. A screen reaches `parity` when it lists, acts, and reads the same as GTK, with the same translated words and accessible names.

The port order follows the issue: mailbox, message, and reader first, then composer, then calendars and contacts, then preferences. The assistant screens stay out. Issue #2 removed the built-in AI module, so no assistant screen is ported.

## Mailbox, message, reader

| Screen | GTK source | Status | Notes |
| --- | --- | --- | --- |
| Mailbox sidebar | `app/src/ui/sidebar.rs`, `app/src/ui/window/spaces.rs`, `app/src/ui/window/customize_mailboxes.rs` | spike | Spike shows Favorites, Mailboxes, Smart Mailboxes and per-account sections from the same layout and settings, with label trees, flag colours, VIP rows, smart mailboxes and unread badges reread with each feed event. Reorder, hide, customize dialog, and smart-mailbox editing follow. An account's Inbox row folds its folders and labels away with ▾ and back with ▸. |
| Thread list | `app/src/ui/thread_list.rs`, `app/src/ui/thread_row.rs`, `app/src/ui/window/listing.rs`, `app/src/ui/list_feed.rs` | spike | Spike lists the unified inbox through the shared list feed: a virtual list that draws only the rows on screen and asks for the next page as the end nears, splicing, pruning, stored search, unread/flagged/attachment filters, the category bar, and the header's mailbox title with its unread line, with multi-select, the reader following the first selected thread by key, and pull to check behind the reading preference. Server search lands after the stored rows and takes their place, and a newer query stops it. Rows read like GTK's: unread, flagged and attachment marks, the sender and relative time, a bold subject while unread, and the snippet below. Up and Down move the selection, scroll it into view and open the thread. |
| Reader | `app/src/ui/conversation.rs`, `app/src/open_thread.rs`, `app/src/ui/link_preview.rs` | spike | Each message is a page: an HTML body as it arrived, cleaned the way GTK cleans it, and a plain body through GTK's text renderer, so links and quoted lines read the same in both. A reply's quote folds behind •••, a click on the header folds the message, and each page reports its height so a thread scrolls as one column. Links leave for the desktop without navigating the page. The link hover card waits for pointer movement the web view does not forward yet, and replies open in the first composer dialog. |
| Text size | `app/src/settings.rs`, `app/src/ui/window/shortcuts.rs` | spike | Text Size on the reader toolbar offers GTK's four levels, ticked on the one in force, and saves the choice where GTK reads it. Message lines and plain bodies scale in place; an HTML body scales through its web view's zoom. Shortcuts and the rest of the window's text size follow. |
| Print | `app/src/ui/conversation.rs`, `app/src/ui/window/shortcuts.rs` | spike | Print… opens the desktop's print panel for the newest message of the open thread, through the web view that draws it. GTK prints the whole conversation as one page; a page built from every message in the thread follows. |
| Inline pictures | `app/src/open_thread/inline.rs`, `app/src/sanitize.rs`, `app/src/render.rs` | spike | A body's `cid:` pictures come with the web view's page over the app's own scheme, the same addresses GTK serves, from a small cache filled through sync. Other platforms show no inline picture until their reader lands. |
| Attachments | `app/src/render.rs`, `app/src/ui/window.rs` | spike | Each message names the files it carries and their sizes below the body, in GTK's words. Save As… fetches one through the account and asks where to put it; Save All… fetches every attachment of a message into a folder the person picks, naming clashes aside; clicking a name opens it, a picture in a window of its own with Save As… and Open in Another Program, anything else in the desktop's program. Loose `.eml` messages follow. |
| Message details | `app/src/render.rs` | spike | Details beside each message opens GTK's table: the sender and recipients, a delivery address the To line does not name, the date, the sending and signing domains, and whether the message crossed the network in the clear. Rows the headers leave empty stay out. |
| Message menu | `app/src/ui/window/message_menu.rs` | spike | Each message carries a ⋯ menu with Archive, Move to Trash, Mark as Read/Unread, Flag/Unflag, Flag Color with its seven colours and Clear Flag, Copy Address and Copy Mail ID, grouped and worded as GTK, plus Delete Forever behind GTK's erase question in the Trash. Labels open as a submenu over the account's labels, ticked where the thread carries them, filing the one message. Tags open the same way where the account keeps them, though without GTK's colour dot. Export… writes the message as the `.eml` file other mail programs read, through the desktop's save dialog. The menu opens from its button, not yet from a right click. |
| Toolbar and More | `app/src/ui/toolbar.rs`, `app/src/ui/toolbar/customize.rs`, `app/src/ui/window/press.rs`, `app/src/ui/window/reach.rs` | partial | The reply capsule answers the open thread's newest message: Reply, Reply All and Forward open the composer with its draft. Header buttons act on the selection: Archive, Move to Trash, Junk/Not Junk, Labels/Move to Folder with its picker and New dialog, Mark as Read/Unread, Flag/Unflag, and Undo with GTK's toast words. Cmd+R checks for mail, Cmd+F finds in the conversation and Escape closes the bar. AppKit's own menu answers the zoom keys first, so a text size change goes through the Text Size menu until the shell registers key bindings. Below 900 points the toolbar keeps Archive, Move to Trash, Undo, Find and Text Size; the secondary buttons wait behind each message's ⋯ menu, as GTK's phone-width header leaves them out. Replies, the saved layout and the customize dialog follow. |
| Invitation strip | `app/src/ui/invitation.rs`, `app/src/ui/window/invitation.rs` | spike | Each message with a calendar part shows its event's title and when with Yes, Maybe and No in the card's order, and answers through the bridge with GTK's toast words. Notes, series scope, busy strips, and the calendar doors follow. |
| Unsubscribe | `app/src/ui/unsubscribe.rs`, `app/src/ui/window/outbox.rs` | spike | The reader shows GTK's mailing-list strip over a thread with a way out, and its button opens GTK's question naming what the way does. One click goes at once, a request mail leaves from the address the list writes to, and a page opens in the browser. The page-reading run and multi-list questions follow. |
| Translation | `app/src/translation.rs`, `app/src/ui/translation.rs`, `app/src/ui/window/translation.rs` | missing | Per-message translation. Depends on AI-module decision in #2. |
| Protection cards | `app/src/protection.rs`, `app/src/ui/window/pgp.rs`, `app/src/ui/pgp.rs` | spike | Each message carries the engines' verdict above its body in the engines' own words, asked newest first and remembered while the keyring holds still. Decrypted bodies stay with the engines' run; the shell shows the card, not the opened text. |
| Detached conversation | `app/src/ui/window/detached.rs` | spike | Cmd+O opens the open conversation in a window of its own, titled with its subject, holding the reader, the reply capsule, filing, marks, Print and Text Size; Labels stay with the main window, which owns the list the picker works on. A double click on a row opens it the same way. Cmd+W closes it. Message Source (the toolbar's button or Cmd+Alt+U) shows the newest message's bytes, headers and all, in a monospace window of its own. Loose `.eml` messages follow. |
| Loose message | `app/src/ui/eml_file.rs`, `app/src/ui/file_window.rs` | spike | Cmd+Shift+O or the sidebar's Open Mail File… reads an `.eml` through GTK's own checks (64 MB ceiling, at least one mail header) and opens it as a message of its own: headers, plain or converted body, and the files it names. A file the desktop hands the launch also opens beside the shell. Each file it names saves through the desktop's dialog, its bytes kept with the message because nothing serves them later. Reply, Reply All and Forward build the draft from the file's own bytes with the account the settings prefer and open the composer in the main window, which owns it. |
| Link safety | `app/src/link_safety.rs`, `app/src/ui/link_preview.rs` | spike | A link whose address hides another site, carries a username, or holds direction-changing characters asks before the desktop opens it, showing the true address and GTK's reason. A hover card over a link needs the web view to see the pointer moving, which gpui-webview does not forward yet; the click-time question carries the same check. |
| Mark as read | `app/src/open_thread/run.rs`, `app/src/ui/window/thread.rs` | spike | Opening a thread marks it read after the wait the preferences ask for, through the same actions the GTK window runs, and a thread left before the wait keeps its marks. Badge counts follow the sidebar's own build. |
| Find in message | `app/src/ui/find.rs` | spike | The bar counts over From, Subject and plain text in GTK's words, with Previous and Next wrapping at the ends. macOS marks the matches in each web view through a script and scrolls the current one into view; other platforms count without a highlight until the Linux reader lands. |
| Window chrome | `app/src/ui/window.rs`, `app/src/ui/narrow_header.rs`, `app/src/ui/window/column_width.rs`, `app/src/ui/window/categories.rs`, `app/src/ui/window/storage.rs` | partial | Below 900 points the window shows one screen at a time, the list first with the reader behind Back and Escape; below 640 the sidebar steps aside too. The dividers between the mailbox column and the message column drag, inside GTK's bounds, and a focused divider steps with the arrows or goes to the bounds with Home and End, as GTK's dividers do; the width is saved where GTK reads it; the titlebar's unread line follows. |
| Undo and toasts | `app/src/ui/window/in_flight.rs`, `app/src/ui/window/aftermath.rs`, `app/src/ui/copied.rs`, `app/src/ui/window/undo_send.rs` | spike | An Undo button reverses the last recorded action with GTK's toast words, and the Undo Send delay has its own countdown pill in the reader. In-flight rows, aftermath pruning and joined toasts follow. A toast clears itself after a few seconds, and a newer one keeps its own time. |

## Composer

| Screen | GTK source | Status | Notes |
| --- | --- | --- | --- |
| Composer window | `app/src/ui/composer/mod.rs`, `app/src/ui/composer/editor.rs`, `app/src/ui/composer/body_view.rs` | spike | New Message (Cmd+N or the list header's button) starts a blank message from the account the settings prefer. Reply, Reply All and Forward from a message's ⋯ menu open a dialog with To, Subject and body, signed the way a new composer is signed, and send through the outbox in GTK's words. Save Draft files the message in the account's Drafts folder through the same protection path GTK uses, replacing the draft it was opened from, and closes the dialog with GTK's toast. Send passes GTK's gate: a message that promises a file it does not carry gets GTK's question with the sentence quoted, Add Attachment or Send Anyway. The Undo Send delay holds the draft before the outbox sees it, with GTK's countdown pill and Undo Send opening the composer again with the draft as written. Templates drops a saved reply in, its placeholders filled the way GTK fills them, taking the template's subject when the message has none. The style buttons (bold, italic, code, bulleted, numbered, quote) write the Markdown that becomes GTK's styles on the way out, over the selection or the lines it touches. Spell check and inline pictures wait on the owner's call: gpui's editor has the spelling hook, but the dictionaries are not Send and macOS installs none, and inline pictures need a paste model the plain body does not have. A styled body inside the editor and Cc/Bcc fields follow. Text editing richness is the main GPUI risk. |
| Recipients | `app/src/ui/composer/recipients.rs`, `app/src/ui/autocomplete.rs` | spike | To is one comma-separated field checked with GTK's words; a Reply All's Cc rides along unseen. Cc and Bcc wait behind GTK's two buttons under To, open with the draft's own addresses on a Reply All, and send as fields of their own. Typing a recipient asks the address book through GTK's own matching, the sending account's people first, and a row of names under To fills the field; GTK's floating popover and its arrow keys follow. |
| Pictures and files | `app/src/ui/composer/pictures.rs`, `app/src/ui/composer/files.rs`, `app/src/ui/composer/clipboard.rs` | spike | Attach Files… adds picked files to the draft, named and sized under the body, each removable with ✕; their bytes ride in the draft through Send and Save Draft. The type comes from a small extension map, not gio. Inline pictures, size limits and the missing-file question follow. A forward already carries the original's files, without a preview. |
| Send gate | `app/src/compose.rs`, `app/src/ui/composer/work.rs`, `app/src/ui/composer/saving.rs` | spike | Send validates recipients, signs and encrypts through the person's engines, and retries a waiting outbox row before saying it waits. Draft save, Undo Send, and the missing-file question follow. |
| Spell check | `app/src/ui/composer/spell.rs` | missing | Dictionaries and underline. |
| Templates | `app/src/templates.rs` | missing | Saved replies. |
| Signatures | `app/src/ui/sender_prefs/signature.rs`, `app/src/ui/sender_prefs.rs` | missing | Per-sender HTML and text signatures. |

## Calendars and contacts

| Screen | GTK source | Status | Notes |
| --- | --- | --- | --- |
| Calendar views | `app/src/ui/calendar/` | missing | Month, agenda, time grid, sidebar, popovers. Largest block after mail. |
| Event editor | `app/src/ui/calendar/editor.rs`, `app/src/ui/calendar/draft.rs` | missing | Create and edit with guests and reminders. |
| Calendar files | `app/src/ui/ics_file.rs` | missing | Open `.ics` to add events. |
| Contacts | `app/src/contacts.rs`, `app/src/ui/contact_card.rs`, `app/src/ui/contacts_prefs.rs` | missing | Cards, address books, save from mail. |
| Manage folders | `app/src/ui/manage_folders.rs` | missing | IMAP subscriptions. |
| Rules | `app/src/ui/rules.rs` | missing | Server and local rules. |
| Automatic reply | `app/src/ui/vacation.rs` | missing | First and last day. |
| Hide My Email | `app/src/ui/hide_my_email.rs`, `app/src/ui/window/hide_my_email.rs` | missing | Plus addresses and their rules. |
| Blocked senders | `app/src/ui/window/triage.rs` | missing | Block and categorize sender. |

## Preferences and setup

| Screen | GTK source | Status | Notes |
| --- | --- | --- | --- |
| Preferences | `app/src/ui/preferences.rs`, `app/src/ui/preferences/dialog.rs` | missing | All pages below. |
| Accounts | `app/src/ui/preferences/accounts.rs`, `app/src/ui/preferences/shared_mailbox.rs`, `app/src/ui/preferences/google_route.rs` | missing | Add, remove, routes, shared mailboxes. |
| Reading and sending | `app/src/settings.rs`, `app/src/ui/window/translation.rs` | missing | Threading, categories, Follow Up, Undo Send delay. |
| Shortcuts | `app/src/ui/window/shortcuts.rs` | missing | Keyboard Shortcuts dialog. Same table drives keys and dialog. |
| Welcome | `app/src/ui/welcome.rs` | missing | First-run window. |
| Add account | `app/src/ui/add_account.rs`, `app/src/ui/route_page.rs`, `app/src/ui/own_project.rs`, `app/src/ui/goa_page.rs`, `app/src/ui/gmail_password_page.rs` | missing | Routes, own project, Online Accounts, app passwords. |
| Permissions | `app/src/ui/permission.rs`, `app/src/permission.rs` | missing | Grant Access prompts. |

## Platform

| Screen | GTK source | Status | Notes |
| --- | --- | --- | --- |
| Tray icon | `app/src/tray.rs`, `app/src/app/tray_feed.rs` | missing | Unread counts, menus. |
| Dock badge | `app/src/app/dock_badge.rs` | missing | macOS badge and Linux launcher entry. |
| Notifications | `app/src/notify.rs`, `app/src/app/notifications.rs` | missing | New mail, invitations, reminders. |
| Autostart | `app/src/autostart.rs` | missing | Login items. |
| Updates | `app/src/update.rs`, `app/src/app/updates.rs` | missing | Release checks and install. |
| Key import | `app/src/ui/key_import.rs` | missing | OpenPGP and S/MIME file import. |
| Confirm and disclosure | `app/src/ui/confirm.rs`, `app/src/ui/disclosure.rs`, `app/src/ui/post_band.rs` | missing | Shared dialogs and banners. |

## Out of scope

The assistant panel, AI providers, skills, MCP preferences, web search preferences, and AI translation helpers stay out. Issue #2 removed them and tracks the MCP server that replaces them. The GPUI shell never ports them.
