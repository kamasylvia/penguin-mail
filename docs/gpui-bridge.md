# GPUI bridge

How the GPUI frontend talks to the sync core while GTK still ships. The core crates stay untouched. GTK and GPUI coexist behind the `gpui` cargo feature until parity removes GTK.

## Where the seam sits

The app already separates core from window. Mail actions live in `sync`. Listing lives in `Mailboxes`. The store lives in `Db`. The GTK window never touches Gmail or SQLite directly. It holds `Rc<Core>`, which owns a tokio runtime, the store, and arcs to the engine, the lists, and the actions.

GPUI is a second adapter behind the same seam. It reuses the same `Send + Sync` parts and never duplicates sync, listing, or storage. The seam holds when both frontends read through one narrow bridge. New work stays in `sync` or the store. Window code stays thin on both sides.

## What each side owns

GTK owns the GTK main loop and `Rc<Core>`. GPUI owns its UI thread and GPUI entities. Both share one set of core handles:

- `Db`, cloneable and `Send + Sync`. Reads run on pooled read connections in `spawn_blocking`. Writes run on the single writer thread.
- `RunningEngine`, behind `Arc`. Mail actions look the current engine up per call, so a settings change that replaces the engine never leaves a stale handle.
- `Mailboxes`, `MailActions`, `AccountSettings`, `ContactBook`, `Invitations`, `Outbox`, `Calendar`, and the rules engine, each behind `Arc`.
- The change feed: `async_channel::Receiver<ChangeEvent>` and `Receiver<AccountId>` for started accounts.
- The tokio runtime that runs the engine and every `Db` future.

`Core::open` builds all of these today and returns `Rc<Core>` for GTK. The GPUI shell builds the same set without GTK and holds the `Send + Sync` subset in its bridge. No GTK type crosses the seam.

## Commands

A command is one async call a window makes and awaits. The bridge exposes the same calls both windows need. Read-only first. Writes follow the same shape through `MailActions` and `AccountSettings`, so the assistant, the GTK window, and the GPUI window cannot drift apart.

Read commands:

1. `accounts` lists mail accounts from the store.
2. `list` returns one `Listing` page for a `Mailbox`, `Scope`, and `View`.
3. `thread_messages` returns a thread's stored `MessageMeta` rows, oldest first.
4. `peek_body` returns a cached `MessageBody` without recording a read.

Write commands, later:

1. `act` runs one `MailAction` over targets through `MailActions` and returns its `Outcome`.
2. `undo` reverses one recorded action.
3. `settings` changes one account setting through `AccountSettings`.
4. `send` queues and sends through `Outbox`.

Each command takes plain data and returns plain data. No window type, no GTK type, and no GPUI type crosses. Errors arrive as `anyhow::Error` with context at the boundary. Fallible store and sync errors keep their source for callers that inspect them.

## Feed

The feed carries what changed while a window is open. The engine publishes `ChangeEvent` per burst of changes. The bridge forwards each event to the open GPUI window. The window then relists, splices rows, or refreshes counts, the same way the GTK listing run does.

One background task per window owns the receiver. It awaits the next event off the UI thread and hands it to the UI thread through the GPUI context update. No polling. The tray and the Dock badge keep their own pace from kept answers, as today.

## Threading model

Three kinds of threads exist. Each does one job.

- The UI thread draws and handles input. GTK uses the GTK main loop. GPUI uses its UI thread and entities. Neither blocks. Neither runs store or network calls inline.
- The tokio runtime runs the engine and every `Db` future. It has two workers with `WORKER_STACK`, as today. `Db::read` and `Db::write` need this runtime, since they use `spawn_blocking` and oneshot channels.
- The store threads run SQLite. One writer thread owns the write connection. Reader pool threads run reads.

A GPUI command crosses from the UI thread to the runtime and back:

1. The UI entity spawns a background task with `cx.background_spawn`.
2. The background task calls `runtime.block_on` with the core future. Background threads are never tokio workers, so `block_on` never nests.
3. The background task returns plain data. The UI thread applies it in `cx.update`.

The feed follows the same path in reverse. The background listener blocks on the channel, then updates the UI thread with the event.

Two rules hold everywhere:

1. Never call `block_on` from a tokio worker. Commands always enter from GPUI threads.
2. Never hold a UI handle across an await that outlives the screen. A late answer for a mailbox no longer on screen is dropped, as the GTK list feed does.

## Coexistence

The `gpui` cargo feature gates all GPUI code. A plain build carries no GPUI dependency and behaves as today. A build with `--features gpui` adds the shell and the `--gpui` flag. Without the flag it still opens GTK. With the flag it opens the GPUI shell instead.

Both frontends open the same store through the same lock. Only one copy syncs a store at a time. The demo uses a throwaway store either way.

Strings a person reads go through `mailrs_domain::translate` on both sides, so both read the same catalogues. Accessibility names follow the same wording on both sides. GPUI exposes them through AccessKit roles. The GTK naming helpers stay GTK-only.

## What the spike shows

The spike opens one window with three panes: mailbox list, message list, and reader. It opens the demo store, lists mail accounts, lists the unified inbox, and shows a thread's messages with cached bodies. All reads. No actions, no composer, no calendar, no preferences. The next screens follow the order in `docs/gpui-parity.md`.
