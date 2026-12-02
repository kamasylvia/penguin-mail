//! The GPUI shell's mail window. Three panes: mailbox list, message
//! list, and reader. Commands run on GPUI background tasks and apply on
//! the UI thread; a late answer for a mailbox no longer on screen is
//! dropped. One feed task relists while the window is open.

#[cfg(target_os = "macos")]
use std::collections::HashMap;
use std::sync::Arc;

use gpui_kit::component::button::*;
use gpui_kit::component::label::Label;
#[cfg(not(target_os = "macos"))]
use gpui_kit::component::text::TextView;
use gpui_kit::*;
use gpui_kit::component::StyledExt;
#[cfg(target_os = "macos")]
use gpui_webview::WebView;

use mailrs_domain::translate::gettext;
use mailrs_domain::{Account, mail_accounts};
use mailrs_sync::mailbox::Standard;
use mailrs_sync::{Listing, Mailbox, Scope, View, now_millis};

use super::bridge::{Bridge, ReaderBody};

/// Mail, message list, and reader over one [`Bridge`].
pub struct MailShell {
    bridge: Arc<Bridge>,
    accounts: Vec<Account>,
    scope: Scope,
    mailboxes: Vec<Mailbox>,
    selected_mailbox: usize,
    listing: Listing,
    selected_thread: Option<usize>,
    bodies: Vec<ReaderBody>,
    /// Reader web views by message index, macOS only. Built lazily in
    /// `render`, which alone holds both the window and the app context;
    /// cleared whenever another thread's bodies arrive.
    #[cfg(target_os = "macos")]
    views: HashMap<usize, Entity<WebView>>,
    error: Option<String>,
    /// Counts listing loads, so a late answer does not clobber a newer
    /// mailbox's rows.
    ticket: u64,
    /// A listing load is on its way; change events during it set `dirty`
    /// instead of starting another, so answers cannot invalidate each
    /// other faster than they land.
    loading: bool,
    /// Mail changed while a load was on its way; the load chains another
    /// when it lands.
    dirty: bool,
}

impl MailShell {
    /// Opens over `bridge` and loads the unified inbox on a background
    /// task, with the feed following behind it.
    pub fn new(bridge: Arc<Bridge>, cx: &mut Context<Self>) -> Self {
        let mut shell = MailShell {
            bridge,
            accounts: Vec::new(),
            scope: Scope::default(),
            mailboxes: Vec::new(),
            selected_mailbox: 0,
            listing: Listing::default(),
            selected_thread: None,
            bodies: Vec::new(),
            #[cfg(target_os = "macos")]
            views: HashMap::new(),
            error: None,
            ticket: 0,
            loading: false,
            dirty: false,
        };
        // The shell is the main window under `--gpui`, so sync keeps the
        // window-open pace rather than the tray's.
        shell.bridge.set_window_open(true);
        shell.reload_all(cx);
        shell.follow_feed(cx);
        shell
    }

    fn reload_all(&mut self, cx: &mut Context<Self>) {
        self.error = None;
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| {
            let accounts = match bridge.accounts().await {
                Ok(accounts) => accounts,
                Err(err) => {
                    let _ = this.update(cx, |this, cx| {
                        this.error = Some(err.to_string());
                        cx.notify();
                    });
                    return;
                }
            };
            let _ = this.update(cx, |this, cx| {
                this.scope = Scope::of_mail_accounts(&accounts);
                let mail = mail_accounts(&accounts);
                let mut mailboxes = Vec::with_capacity(mail.len() + 1);
                mailboxes.push(Mailbox::Unified(Standard::Inbox));
                for account in &mail {
                    mailboxes.push(Mailbox::Standard {
                        account_id: account.id,
                        which: Standard::Inbox,
                    });
                }
                this.accounts = accounts;
                this.mailboxes = mailboxes;
                this.selected_mailbox = 0;
                // The mailboxes changed under any load on its way.
                this.ticket += 1;
                this.request_listing(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Relists the mailbox on screen whenever the engine says mail
    /// changed, and rebuilds the mailbox list when an account starts,
    /// until the window closes.
    fn follow_feed(&self, cx: &mut Context<Self>) {
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| loop {
            if bridge.next_event().await.is_err() {
                return;
            }
            let relist = this
                .update(cx, |this, cx| {
                    this.request_listing(cx);
                })
                .is_ok();
            if !relist {
                return;
            }
        })
        .detach();
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| loop {
            if bridge.next_started().await.is_err() {
                return;
            }
            let rebuild = this
                .update(cx, |this, cx| {
                    this.reload_all(cx);
                })
                .is_ok();
            if !rebuild {
                return;
            }
        })
        .detach();
    }

    fn select_mailbox(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.mailboxes.len() || index == self.selected_mailbox {
            return;
        }
        self.selected_mailbox = index;
        // The rows on their way belong to another mailbox.
        self.ticket += 1;
        self.request_listing(cx);
    }

    /// Starts a listing load unless one is on its way, in which case the
    /// load chains one when it lands.
    fn request_listing(&mut self, cx: &mut Context<Self>) {
        if self.loading {
            self.dirty = true;
        } else {
            self.load_listing(cx);
        }
    }

    fn load_listing(&mut self, cx: &mut Context<Self>) {
        let Some(mailbox) = self.mailboxes.get(self.selected_mailbox).cloned() else {
            self.listing = Listing::default();
            self.bodies.clear();
            #[cfg(target_os = "macos")]
            self.views.clear();
            return;
        };
        self.loading = true;
        let ticket = self.ticket;
        let (bridge, scope) = (Arc::clone(&self.bridge), self.scope.clone());
        cx.spawn(async move |this, cx| {
            let view = View {
                now: now_millis(),
                ..View::default()
            };
            let listing = bridge.list(&mailbox, &scope, &view).await;
            let _ = this.update(cx, |this, cx| {
                this.loading = false;
                if this.ticket == ticket {
                    match listing {
                        Ok(listing) => {
                            this.listing = listing;
                            this.bodies.clear();
                            #[cfg(target_os = "macos")]
                            this.views.clear();
                            if !this.listing.rows.is_empty() {
                                this.select_thread(0, cx);
                            } else {
                                cx.notify();
                            }
                        }
                        Err(err) => {
                            this.error = Some(err.to_string());
                            cx.notify();
                        }
                    }
                }
                if this.dirty {
                    this.dirty = false;
                    this.request_listing(cx);
                }
            });
        })
        .detach();
    }

    fn select_thread(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(row) = self.listing.rows.get(index) else {
            return;
        };
        let (account_id, thread_id) = (row.account_id, row.id.clone());
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| {
            let bodies = bridge.thread_bodies(account_id, &thread_id).await;
            let _ = this.update(cx, |this, cx| {
                match bodies {
                    Ok(bodies) => {
                        this.selected_thread = Some(index);
                        #[cfg(target_os = "macos")]
                        this.views.clear();
                        this.bodies = bodies;
                    }
                    Err(err) => {
                        this.error = Some(err.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
    /// Flags the selected thread, to prove a write round-trips. Phase 2
    /// grows real toolbar actions from this shape.
    fn flag_selected(&mut self, cx: &mut Context<Self>) {
        let Some(index) = self.selected_thread else {
            return;
        };
        let Some(row) = self.listing.rows.get(index) else {
            return;
        };
        let target = mailrs_domain::Target::thread(row.account_id, row.id.clone());
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| {
            let outcome = bridge
                .act(&[target], mailrs_sync::MailAction::Triage(mailrs_sync::TriageAction::Star))
                .await;
            let _ = this.update(cx, |this, cx| {
                match outcome {
                    Ok(_) => this.request_listing(cx),
                    Err(err) => {
                        this.error = Some(err.to_string());
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }
}

#[cfg(not(target_os = "macos"))]
/// The link preview bubble for the reader spike.
struct LinkTip(SharedString);

#[cfg(not(target_os = "macos"))]
impl Render for LinkTip {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        Label::new(self.0.clone())
    }
}

#[cfg(not(target_os = "macos"))]
/// Blocks every reader image for the spike, so remote pictures load
/// nowhere while the resolver shape is proven.
fn spike_block_images(uri: &SharedUri) -> ImageSource {
    let uri = uri.to_string();
    ImageSource::Custom(Arc::new(move |_, _| {
        Some(Err(ImageCacheError::Other(Arc::new(anyhow::anyhow!(
            "blocked in spike: {uri}"
        )))))
    }))
}
#[cfg(target_os = "macos")]
/// Rewrites remote pictures to `about:blank` for the reader spike, so
/// nothing loads off the computer. The read cleaner takes this over.
fn spike_gate_remote_images(html: &str) -> String {
    let mut gated = html.to_string();
    for quote in ['"', '\''] {
        let needle = format!("src={quote}http");
        let mut start = 0;
        while let Some(found) = gated[start..].find(&needle) {
            let url = start + found + 5;
            let end = gated[url..].find(quote).map_or(gated.len(), |i| url + i);
            eprintln!("spike: gated {}", &gated[url..end]);
            gated.replace_range(url..end, "about:blank");
            start = url + "about:blank".len();
        }
    }
    gated
}

impl Render for MailShell {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // macOS builds each message's web view once, here, where both the
        // window and the app context are at hand.
        #[cfg(target_os = "macos")]
        for (index, html) in self
            .bodies
            .iter()
            .enumerate()
            .filter_map(|(index, body)| body.html.clone().map(|html| (index, html)))
        {
            self.views.entry(index).or_insert_with(|| {
                let gated = spike_gate_remote_images(&html);
                let builder = wry::WebViewBuilder::new()
                    .with_html(gated)
                    .with_custom_protocol("cid".to_string(), |_, request| {
                        eprintln!("spike: cid {}", request.uri());
                        wry::http::Response::builder()
                            .status(404)
                            .body(std::borrow::Cow::Owned(Vec::new()))
                            .unwrap()
                    })
                    .with_navigation_handler(|url| {
                        eprintln!("spike: nav {url}");
                        url.starts_with("about:")
                    });
                cx.new(|cx| {
                    gpui_webview::WebView::build(builder, _window, cx)
                        .expect("the reader web view builds")
                })
            });
        }
        let mut mailbox_pane = div()
            .v_flex()
            .w(px(220.))
            .p_2()
            .gap_1()
            .child(Label::new(gettext("Mailboxes")).id("mailboxes-heading"));
        for (index, mailbox) in self.mailboxes.iter().enumerate() {
            let selected = index == self.selected_mailbox;
            let label = match mailbox {
                Mailbox::Standard { account_id, .. } => {
                    let email = self
                        .accounts
                        .iter()
                        .find(|a| a.id == *account_id)
                        .map_or("", |a| a.email.as_str());
                    format!("{} ({email})", mailbox.title())
                }
                _ => mailbox.title(),
            };
            let mut button = Button::new(format!("mailbox-{index}")).label(label);
            if selected {
                button = button.primary();
            }
            button = button.on_click(cx.listener(move |this, _, _, cx| {
                this.select_mailbox(index, cx);
                cx.notify();
            }));
            mailbox_pane = mailbox_pane.child(button);
        }

        let mut message_pane = div()
            .v_flex()
            .w(px(340.))
            .p_2()
            .gap_1()
            .child(Label::new(gettext("Messages")).id("messages-heading"));
        if self.listing.rows.is_empty() {
            message_pane = message_pane.child(
                Label::new(self.listing.empty.title.as_str()).id("messages-empty"),
            );
        } else {
            for (index, row) in self.listing.rows.iter().enumerate() {
                let selected = Some(index) == self.selected_thread;
                let mut button = Button::new(format!("thread-{index}"))
                    .label(format!("{}: {}", row.from, row.subject));
                if selected {
                    button = button.primary();
                }
                button = button.on_click(cx.listener(move |this, _, _, cx| {
                    this.select_thread(index, cx);
                    cx.notify();
                }));
                message_pane = message_pane.child(button);
            }
        }

        let mut reader_pane = div()
            .v_flex()
            .flex_1()
            .p_2()
            .gap_1()
            .child(Label::new(gettext("Reader")).id("reader-heading"));
        let flag = Button::new("flag-selected").label(gettext("Flag"));
        let flag = flag.on_click(cx.listener(move |this, _, _, cx| {
            this.flag_selected(cx);
            cx.notify();
        }));
        reader_pane = reader_pane.child(flag);
        if let Some(error) = &self.error {
            reader_pane =
                reader_pane.child(Label::new(error.as_str()).id("reader-error"));
        }
        if self.bodies.is_empty() {
            let empty = match self.selected_thread {
                Some(_) => gettext("No Preview"),
                None => gettext("No thread selected"),
            };
            reader_pane = reader_pane.child(Label::new(empty).id("reader-empty"));
        } else {
            let from_label = gettext("From");
            let subject_label = gettext("Subject");
            for (index, body) in self.bodies.iter().enumerate() {
                reader_pane = reader_pane
                    .child(
                        Label::new(format!("{}: {}", from_label, body.from))
                            .id(format!("reader-from-{index}")),
                    )
                    .child(
                        Label::new(format!("{}: {}", subject_label, body.subject))
                            .id(format!("reader-subject-{index}")),
                    );
                match &body.html {
                    #[cfg(target_os = "macos")]
                    Some(_) => {
                        let view = self.views.get(&index).expect("built above");
                        reader_pane = reader_pane.child(div().h(px(600.)).child(view.clone()));
                    }
                    #[cfg(not(target_os = "macos"))]
                    Some(html) => {
                        reader_pane = reader_pane.child(
                            TextView::html(format!("reader-body-{index}"), html.clone())
                                .image_source(spike_block_images)
                                .on_link_click(|url, _, _, _| eprintln!("spike: link {url}"))
                                .link_tooltip(|url, _, cx| cx.new(|_| LinkTip(url.clone())).into()),
                        );
                    }
                    None => {
                        reader_pane = reader_pane.child(
                            Label::new(body.text.as_str()).id(format!("reader-text-{index}")),
                        );
                    }
                }
            }
        }

        div()
            .h_flex()
            .size_full()
            .gap_2()
            .p_2()
            .child(mailbox_pane)
            .child(message_pane)
            .child(reader_pane)
    }
}
