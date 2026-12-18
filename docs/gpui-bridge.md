# GPUI bridge

How the GPUI frontend talks to the sync core. The core crates stay untouched. GPUI is the default window; the GTK frontend is behind the optional `gtk` feature and is reached with `--gtk` until it is removed.

## Where the seam sits

The app already separates core from window. Mail actions live in `sync`. Listing lives in `Mailboxes`. The store lives in `Db`. The GTK window never touches Gmail or SQLite directly. It holds `Rc<Core>`, which owns a tokio runtime, the store, and arcs to the engine, the lists, and the actions.

GPUI is a second adapter behind the same seam. It reuses the same `Send + Sync` parts and never duplicates sync, listing, or storage. The seam holds when both frontends read through one narrow bridge. New work stays in `sync` or the store. Window code stays thin on both sides.

## What each side owns

GTK owns the GTK main loop and GPUI owns its UI thread and entities. Both hold the same `Arc<Core>`, which is `Send + Sync`, and share one set of core handles:

- `Db`, cloneable and `Send + Sync`. Reads run on pooled read connections in `spawn_blocking`. Writes run on the single writer thread.
- `RunningEngine`, behind `Arc`. Mail actions look the current engine up per call, so a settings change that replaces the engine never leaves a stale handle.
- `Mailboxes`, `MailActions`, `AccountSettings`, `ContactBook`, `Invitations`, `Outbox`, `Calendar`, and the rules engine, each behind `Arc`. The bridge re-exposes each handle, so GPUI reads `bridge.outbox()` the way GTK reads `core.outbox()`.
- Secrets stay inside `Core`: every sign-in keeps them and starts syncing, so the shell never holds a token. PGP and S/MIME presence reads through `has_gpg` and `has_gpgsm`; their runs take closures and stay behind `core()`, with what they opened handed back to the window the way GTK's protection run hands it to the thread.
- The change feed: `async_channel::Receiver<ChangeEvent>` and `Receiver<AccountId>` for started accounts.
- The tokio runtime that runs the engine and every `Db` future.

`Core::open` builds all of these once and returns `Arc<Core>` for either window. `Bridge` wraps that same core with GPUI-shaped commands. No GTK type crosses the seam.

## Commands

A command is one async call a window makes and awaits. The bridge exposes the same calls both windows need, through `Core::call` onto the shared runtime, so the GTK window and the GPUI window cannot drift apart.

Read commands:

1. `accounts` lists mail accounts from the store.
2. `list` returns one `Listing` page for a `Mailbox`, `Scope`, and `View`.
3. `thread_messages` returns a thread's stored `MessageMeta` rows, oldest first.
4. `peek_body` returns a cached `MessageBody` without recording a read.

Write commands:

1. `act` runs one `MailAction` over targets through `MailActions` and returns its `Outcome`.
2. `undo` and `undo_this` reverse a recorded action through the shared undo stack.

Settings changes and sends run through the shared `AccountSettings` and `Waiting` handles on `Core::call`, the same calls the GTK dialogs and outbox rows make, so there is no separate command shape to drift.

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

1. The UI entity spawns a task with `cx.spawn`, which runs on GPUI's
   background threads.
2. The task awaits the `Bridge` command, which enters the core runtime
   through `Core::call`. Background threads are never tokio workers, so
   the runtime's `spawn` never nests.
3. The task hands plain data to the UI thread with `this.update(cx, …)`.

The feed follows the same path in reverse. The background listener
awaits the channel, then updates the UI thread with the event.

Two rules hold everywhere:

1. Never `block_on` from a tokio worker. Commands always enter from GPUI
   threads through `Core::call`.
2. Never hold a UI handle across an await that outlives the screen. A late answer for a mailbox no longer on screen is dropped, as the GTK list feed does.

## Coexistence

The `gpui` cargo feature is in the default feature set, so a plain build opens the GPUI window and does not compile the GTK frontend. The old `--gpui` flag is still accepted as a no-op for scripts. The GTK window is behind the optional `gtk` feature: build with `--features gtk` and pass `--gtk`; without the feature `--gtk` reports that the GTK window was not built. A build with `--no-default-features --features gtk` is GTK-only. The `gtk-4-20` and `adwaita-1-8` features still select the newer GTK and libadwaita paths on Ubuntu 26.04; Debian 13 turns them off while `packaging-debian` keeps the GTK frontend in the package.

The shared helpers live in `app/src/shared/`: `app/src/ui/` and `app/src/app.rs` are behind the `gtk` feature. `crate::ui` resolves to the GTK modules when the `gtk` feature is on and to a thin facade over `shared` otherwise; `crate::app` resolves to `shared/app` in the default build.

Both frontends open the same store through the same lock. Only one copy syncs a store at a time. The demo uses a throwaway store either way.

Strings a person reads go through `mailrs_domain::translate` on both sides, so both read the same catalogues. Accessibility names follow the same wording on both sides. GPUI exposes them through AccessKit roles. The GTK naming helpers stay GTK-only.

## What the shell shows

One window with three panes: mailbox list, message list, and reader. It opens the store through the shared `Core`, lists mail accounts, lists the unified inbox with the change feed relisting it, and shows a thread's messages with cached bodies: every message is a web view on macOS, an HTML body as it arrived and a plain body through the GTK reader's own text renderer; on Linux a helper process (`reader-helper/`, GTK 3 and WebKitGTK 4.1 only) paints the same page and the shell draws its picture, with the kit's styled text standing in until the picture lands.

The reader's toolbar acts on the selection (Archive, trash, junk, labels, read, flag, undo) and holds the reading tools: Find, Text Size over GTK's four levels, and Print. Each message carries a ⋯ menu with GTK's filing, marks and copies, a Details table from the header and the body's provenance, its invitation strip, and the names of its files. Opening a thread marks it read after the preference's wait. A reply's quoted history folds behind •••. The list shows each row as GTK does, with the unread, flagged and attachment marks, the sender and relative time, and the snippet.

## The pages and the window

A web view cannot call the shell, so two channels and two scripts carry what a page needs:

- A `cid:` picture is addressed at `mailrs-cid://<account>/<message>/0/<content id>`, the GTK reader's scheme with the doubled slash WKWebView needs. An asynchronous custom protocol answers from a byte-limited cache, fetching through `Bridge::picture` what it lacks. Pages are cleaned with `crate::sanitize::sanitize_html`, the pass GTK runs.
- Each page reports its own height over the web view's IPC, and the reader gives it that height, so a thread stands in one scrolling column. The same script folds the quoted history and reports a link under the pointer (a hover card needs pointer movement the web view does not receive yet).
- A link that leaves for the desktop goes through a channel back to the window, where `link_safety` decides whether the address must be shown before the desktop opens it. `mailrs:` links stay inside the reader.

On Linux the same page goes to the helper instead (see "The reader's web view on Linux" in `docs/gpui-gaps.md` for why, and for what a picture cannot do). The exchange is one JSON line each way on the helper's stdio: the page, its `cid:` pictures fetched through the bridge, the column width, the zoom and the find state in; the picture, its size, its links and its mark count out. The shell draws the picture at the measured height and lays the links over it as click places, so the checks and doors above run unchanged.

The reading text size lives in the same `settings.toml` GTK reads, through `Bridge::text_size` and `Bridge::set_text_size`, so both frontends open at the size the person chose.

The first composer is in place: `Bridge::reply_draft` answers or forwards one message with GTK's sender choice, attribution, folded quote and signature, and a forward carries the original's files. `Bridge::send_draft` builds the message through the same builder GTK's composer uses, engines and all, and queues it through the outbox, answering Sent or Waiting as the GTK composer does; `Bridge::wait_for_sent` retries a waiting row before the window says it waits. The window shows To, Subject and body in a dialog from the message's ⋯ menu, validated in GTK's words. Rich body, Cc/Bcc fields, and draft save follow.

No calendar, no preferences. The next screens follow the order in `docs/gpui-parity.md`.

## Driving the shell under Xvfb on Linux

`scripts/drive-gpui-linux.sh steps.txt [shots]` runs the same drive scripts as macOS (`app/src/drive.rs`) against a debug GPUI build inside Xvfb, so no window reaches the display a person is using. Input goes through xdotool's XTest events into the X server; shots are saved with ImageMagick's `import`. The Linux driver focuses the window before each step and adds its origin to the script's content coordinates. There is no OS titlebar on Linux, so coordinates read straight off a shot. `cmd` in a script is the platform shortcut key, which is control on Linux, as GPUI's `secondary` reads it.

Measured in the pm-linux container on 2026-12-17:

- Click, right-click, double-click, drag, hover, scroll (wheel buttons), key chords and type all land. `scripts/check-gpui-compose.txt` runs unchanged, rich body, Markdown source and back. The Linux-tuned `scripts/check-gpui-calendar-linux.txt` passes `scripts/check-gpui-calendar.sh` for month, week, day and agenda.
- The checked-in macOS calendar script does not transfer: its header coordinates no longer land on the buttons, so every shot stays on the mail view. Coordinates are layout- and font-specific, and each platform needs its own where the layout differs. On Linux the shell falls back to DejaVu Sans when the system UI font is missing, which shifts text widths.
- Steps with no Linux shape say so and do nothing: `check-dock` and `dump-views`. `action`, `check-menu` and `check-web` are refused in the GPUI shell on both platforms, as before. `touch-scroll` sends wheel clicks, since XTest has no touchpad phases.
- The reader on Linux now draws through the helper (see "The reader's web view on Linux" in `docs/gpui-gaps.md`): `scripts/check-gpui-linux-helper.txt` opens the demo's `cid:` poster thread by keys, which land. Clicks on the reader toolbar's ghost buttons did not land through this in-app driver in the same container (an external `xdotool` click at the same coordinates opened the Find bar), so no checked-in script asserts a toolbar click yet; find marks are proven by the helper's own probe test and a manual Xvfb session instead.

A run is one build plus the script's own waits; the calendar check took about 45 seconds uncontended, most of it the script's waits. The macOS drive stays as it was.

## The kit driver

GPUI Kit 1.0 adds `gpui_kit::driver`: an in-process driver for a running app's real windows. Our `driver` cargo feature forwards to it (`driver = ["gpui-kit/driver"]`); the default build already has `gpui`. No app code changes were needed: every window already opens through `gpui_kit::open_window`, which is what the driver registers. The driver starts only in a debug build with `GPUI_KIT_DRIVER` set (`stdin` or `socket:<path>`), reads one command per line, and replies one JSON line per command after the frame the command caused has drawn.

Measured in the pm-linux container under Xvfb on 2026-12-17, against the demo with the GPUI shell and `driver` feature on:

- `windows`, `find`, `click` by label, `type` and `key` all answer ok. `click label:"New Message"` opened the composer; clicking `label:"To"` focused the field and `type driver@example.com` left that value in it, which a following `find label:"To"` reported back. Typing right after the composer opens, before anything is focused, types into nothing: the driver sends the keys and no field holds them.
- `screenshot` fails on Linux on both backends: `render_to_image not implemented for this platform`. Neither `gpui_platform_linux` 0.3.0 nor `gpui-fast-linux` 0.1.23 overrides the platform window's default, which bails. Recording captures the same way, so it is out on Linux too. The kit docs put the working capture on macOS (Metal); this run did not test it there, because a Mac window is exactly what the container runs keep off the person's screen. Until capture works on Linux, shots still come from ImageMagick's `import` over the Xvfb surface, as `scripts/drive-gpui-linux.sh` does today.
- The `windows` reply's title came back empty on Linux although the window carries its titlebar title, so scripts should target the first window or its id, not its title.

On macOS, starting the driver sets the activation policy to Prohibited (the kit's `driver/activation.rs`), so the shell's `cx.activate(true)` at startup neither raises the window nor takes keyboard focus while a script runs; `GPUI_KIT_DRIVER_FOREGROUND=1` restores it. That is the kit's documented behavior, not something this Linux run could show: the background mode is macOS-only, and no window was opened on the Mac for this check.

Against the coordinate scripts in `scripts/check-gpui-*.txt` and `app/src/drive.rs`, the driver changes how a step names its target:
- A step names a selector (`label:`, `role:`, `id:`, `within=`, `nth=`) and the driver clicks its center; coordinates remain a fallback target. Replies carry bounds, labels and values, so a script can read state back instead of inferring it from a shot.
- Each input command replies only after its frame has drawn, so the long `wait` steps that let a click land mostly go away. Demo seeding still needs its time before the first window answers usefully.
- What the driver cannot reach stays with the old scripts: WebView content (the macOS reader is outside it), native menus (`check-menu`), input method composition, and the Dock badge check (`check-dock`). System event translation is also outside it, since events enter GPUI already translated.
- The driver needs a debug build with the feature on; the shipped build never starts it. Screenshots, where capture works, render at the window's scale factor.

Keep both: coordinate scripts for shots and the platform steps, the driver for label-driven input and state readback where it works.
