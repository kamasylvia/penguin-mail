//! The GPUI shell's mail window. Three panes: mailbox list, message
//! list, and reader. Commands run on GPUI background tasks and apply on
//! the UI thread; a late answer for a mailbox no longer on screen is
//! dropped. One feed task relists while the window is open.

#[cfg(target_os = "macos")]
use std::collections::HashMap;
use std::sync::Arc;

use gpui_kit::component::button::*;
use gpui_kit::component::label::Label as UiLabel;
#[cfg(not(target_os = "macos"))]
use gpui_kit::component::text::TextView;
use gpui_kit::*;
use gpui_kit::component::StyledExt;
#[cfg(target_os = "macos")]
use gpui_webview::WebView;

use mailrs_domain::translate::gettext;
use mailrs_domain::{Account, FlagColor, Label, SmartMailbox};
use mailrs_sync::mailbox::Standard;
use mailrs_sync::{Counts, Listing, Mailbox, Scope, View, now_millis};

use super::bridge::{Bridge, ReaderBody};

/// Mail, message list, and reader over one [`Bridge`].
pub struct MailShell {
    bridge: Arc<Bridge>,
    /// The rows the sidebar shows, grouped under their headings. Rebuilt
    /// from accounts, labels, settings and counts, the way the GTK
    /// sidebar builds its rows from the same answers.
    sidebar: Vec<SidebarEntry>,
    /// Unread counts by mailbox, read with each sidebar build.
    counts: Counts,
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

/// One row or heading the sidebar shows.
#[derive(Debug, Clone, PartialEq, Eq)]
enum SidebarEntry {
    Heading(String),
    Row {
        mailbox: Mailbox,
        name: String,
        /// Nesting depth under an account heading, for label trees.
        depth: u32,
    },
}

/// One sidebar row with the count its badge shows, or a heading.
#[derive(Debug, Clone, PartialEq, Eq)]
enum SidebarRow {
    Heading(String),
    Row {
        mailbox: Mailbox,
        name: String,
        depth: u32,
        count: i64,
    },
}

/// The sidebar's rows and the counts their badges show, built together
/// so the counts can never belong to older rows.
struct BuiltSidebar {
    entries: Vec<SidebarEntry>,
    counts: Counts,
}

/// Builds the sidebar's rows from the same answers the GTK sidebar
/// reads: the shared layout places, Favorites from preferences, each
/// mail account's labels under its heading, and smart mailboxes from
/// preferences. Counts are reread over the finished rows.
async fn build_sidebar(bridge: &Bridge, accounts: &[Account]) -> anyhow::Result<BuiltSidebar> {
    use crate::ui::sidebar::sections;
    let settings = bridge.settings();
    let mail: Vec<&Account> = accounts
        .iter()
        .filter(|a| a.provider.serves_mail())
        .collect();
    let mut labeled: Vec<(Account, Vec<Label>, std::collections::HashMap<String, i64>)> =
        Vec::with_capacity(mail.len());
    // Positions from the store, overridden by the sidebar's own order,
    // the way the window merges them for each account.
    for account in &mail {
        let (labels, mut order) = bridge.account_labels(account.id).await?;
        let root = format!("account:{}", account.email.to_lowercase());
        if let Some(ids) = settings.sidebar.label_order.get(&root) {
            order = ids
                .iter()
                .enumerate()
                .map(|(position, id)| (id.clone(), position as i64))
                .collect();
        }
        labeled.push(((*account).clone(), labels, order));
    }
    let smart: Vec<SmartMailbox> = settings.smart_mailboxes.clone();
    let mut entries = Vec::new();
    let visible = |key: &str, by_default: bool| settings.sidebar.visible(key, by_default);
    if visible("section:favorites", true) {
        entries.push(SidebarEntry::Heading(sections::Section::Favorites.title()));
        if let Some(favorites) = &settings.sidebar.favorites {
            let choices =
                crate::ui::sidebar::mailbox_choices(&labeled_for(&labeled), &smart, &vips(&settings));
            for favorite in favorites {
                if favorite.key == "vips" && favorite.name.is_empty() {
                    push_vips(&mut entries, &vips(&settings));
                } else if let Some(choice) =
                    choices.iter().find(|choice| choice.key == favorite.key)
                {
                    let name = if favorite.name.is_empty() {
                        choice.name.clone()
                    } else {
                        favorite.name.clone()
                    };
                    entries.push(SidebarEntry::Row {
                        mailbox: choice.mailbox.clone(),
                        name,
                        depth: 0,
                    });
                    if favorite.key == "all:flagged" {
                        push_flag_colors(&mut entries);
                    }
                }
            }
        } else {
            for &place in sections::LAYOUT[0].1 {
                push_place(&mut entries, place, &vips(&settings));
            }
        }
    }
    if visible("section:mailboxes", true) {
        entries.push(SidebarEntry::Heading(sections::Section::Mailboxes.title()));
        let mut places: Vec<sections::Place> = [
            sections::Place::Unified(Standard::Inbox),
            sections::Place::Unified(Standard::Flagged),
            sections::Place::FollowUp,
        ]
        .into_iter()
        .chain(sections::LAYOUT[1].1.iter().copied())
        .collect();
        places.sort_by_key(|place| {
            settings.sidebar.mailboxes.iter().position(|key| key == &place.key())
        });
        for place in places {
            let by_default = !matches!(
                place,
                sections::Place::Unified(Standard::Inbox | Standard::Flagged)
                    | sections::Place::FollowUp
            );
            if visible(&place.key(), by_default) {
                push_place(&mut entries, place, &vips(&settings));
                if place == sections::Place::Unified(Standard::Flagged) {
                    push_flag_colors(&mut entries);
                }
            }
        }
    }
    if !smart.is_empty() && visible("section:smart", true) {
        entries.push(SidebarEntry::Heading(sections::Section::Smart.title()));
        for mailbox in &smart {
            if visible(&format!("smart:{}", mailbox.id), true) {
                entries.push(SidebarEntry::Row {
                    mailbox: Mailbox::Smart(mailbox.clone()),
                    name: mailbox.name.clone(),
                    depth: 0,
                });
            }
        }
    }
    if !mail.is_empty() && visible("section:accounts", true) {
        entries.push(SidebarEntry::Heading(sections::Section::Accounts.title()));
    }
    for (account, labels, order) in &labeled {
        let root = format!("account:{}", account.email.to_lowercase());
        if !visible(&root, true) {
            continue;
        }
        let shown = settings
            .account_names
            .get(&account.email)
            .cloned()
            .unwrap_or_else(|| account.email.clone());
        entries.push(SidebarEntry::Row {
            mailbox: Mailbox::Standard {
                account_id: account.id,
                which: Standard::Inbox,
            },
            name: shown,
            depth: 0,
        });
        push_account_mailboxes(&mut entries, account, &settings, &root);
        push_account_labels(&mut entries, account, labels, order, &settings, &root);
    }
    let sidebar: Vec<Mailbox> = entries
        .iter()
        .filter_map(|entry| match entry {
            SidebarEntry::Row { mailbox, .. } => Some(mailbox.clone()),
            SidebarEntry::Heading(_) => None,
        })
        .collect();
    let shown = sidebar.first().cloned().unwrap_or(Mailbox::Unified(Standard::Inbox));
    let view = View::default();
    let counts = bridge.counts(&sidebar, &shown, &view).await?;
    Ok(BuiltSidebar { entries, counts })
}

/// One VIP row plus a row per VIP, while there are any.
fn push_vips(entries: &mut Vec<SidebarEntry>, vips: &[(String, String)]) {
    if vips.is_empty() {
        return;
    }
    entries.push(SidebarEntry::Row {
        mailbox: Mailbox::Vips {
            emails: vips.iter().map(|(e, _)| e.clone()).collect(),
            name: gettext("VIPs"),
        },
        name: gettext("VIPs"),
        depth: 0,
    });
    for (email, name) in vips {
        entries.push(SidebarEntry::Row {
            mailbox: Mailbox::Vips {
                emails: vec![email.clone()],
                name: name.clone(),
            },
            name: name.clone(),
            depth: 1,
        });
    }
}

/// One row per flag colour in use, under Flagged.
fn push_flag_colors(entries: &mut Vec<SidebarEntry>) {
    for color in FlagColor::ALL {
        entries.push(SidebarEntry::Row {
            mailbox: Mailbox::Flag(color),
            name: color.name(),
            depth: 1,
        });
    }
}

/// The row, or run of rows, that one layout place stands for.
fn push_place(
    entries: &mut Vec<SidebarEntry>,
    place: crate::ui::sidebar::sections::Place,
    vips: &[(String, String)],
) {
    use crate::ui::sidebar::sections::Place;
    match place {
        Place::Unified(which) => entries.push(SidebarEntry::Row {
            mailbox: Mailbox::Unified(which),
            name: which.unified_name(),
            depth: 0,
        }),
        Place::Vips => push_vips(entries, vips),
        Place::FlagColors => push_flag_colors(entries),
        Place::Outbox => entries.push(SidebarEntry::Row {
            mailbox: Mailbox::Outbox,
            name: gettext("Outbox"),
            depth: 0,
        }),
        Place::Scheduled => entries.push(SidebarEntry::Row {
            mailbox: Mailbox::Scheduled,
            name: gettext("Send Later"),
            depth: 0,
        }),
        Place::Reminders => entries.push(SidebarEntry::Row {
            mailbox: Mailbox::Reminders,
            name: gettext("Remind Me"),
            depth: 0,
        }),
        Place::FollowUp => entries.push(SidebarEntry::Row {
            mailbox: Mailbox::FollowUp,
            name: gettext("Follow Up"),
            depth: 0,
        }),
        Place::Folder(folder) => entries.push(SidebarEntry::Row {
            mailbox: Mailbox::Folder {
                account_id: None,
                folder,
            },
            name: mailrs_sync::mailbox::folder_name(folder),
            depth: 0,
        }),
    }
}

/// An account's standard mailboxes and folders, in its own order.
fn push_account_mailboxes(
    entries: &mut Vec<SidebarEntry>,
    account: &Account,
    settings: &crate::settings::Settings,
    root: &str,
) {
    use mailrs_domain::Folder;
    let mut roots: Vec<(String, Mailbox, String)> = Standard::ALL
        .into_iter()
        .map(|which| {
            (
                format!("{root}:{}", which.key()),
                Mailbox::Standard {
                    account_id: account.id,
                    which,
                },
                which.name(),
            )
        })
        .chain(Folder::ALL.into_iter().map(|folder| {
            (
                format!("{root}:{folder:?}"),
                Mailbox::Folder {
                    account_id: Some(account.id),
                    folder,
                },
                mailrs_sync::mailbox::folder_name(folder),
            )
        }))
        .collect();
    if let Some(order) = settings.sidebar.account_roots.get(root) {
        roots.sort_by_key(|(key, _, _)| order.iter().position(|item| item == key));
    }
    for (key, mailbox, name) in roots {
        if settings.sidebar.visible(&key, true) {
            entries.push(SidebarEntry::Row {
                mailbox,
                name,
                depth: 1,
            });
        }
    }
}

/// An account's labels under its heading, as a tree, in the merged store
/// and sidebar order the caller built.
fn push_account_labels(
    entries: &mut Vec<SidebarEntry>,
    account: &Account,
    labels: &[Label],
    order: &std::collections::HashMap<String, i64>,
    settings: &crate::settings::Settings,
    root: &str,
) {
    use crate::ui::sidebar::tree::label_rows;
    for row in label_rows(labels, order) {
        if !settings
            .sidebar
            .visible(&format!("{root}:label:{}", row.label.id), true)
        {
            continue;
        }
        entries.push(SidebarEntry::Row {
            mailbox: Mailbox::Label {
                account_id: account.id,
                label_id: row.label.id.clone(),
                name: row.label.name.replace('/', " › "),
            },
            name: row.leaf.to_string(),
            depth: 1 + row.depth,
        });
    }
}

/// VIPs as address and name.
fn vips(settings: &crate::settings::Settings) -> Vec<(String, String)> {
    settings.vips.iter().map(|(e, n)| (e.clone(), n.clone())).collect()
}

/// Accounts with their labels, for the Favorites choices. Positions ride
/// alongside but `mailbox_choices` only reads accounts and labels.
fn labeled_for(
    labeled: &[(Account, Vec<Label>, std::collections::HashMap<String, i64>)],
) -> Vec<(Account, Vec<Label>)> {
    labeled
        .iter()
        .map(|(account, labels, _)| (account.clone(), labels.clone()))
        .collect()
}

impl MailShell {
    /// Opens over `bridge` and loads the unified inbox on a background
    /// task, with the feed following behind it.
    pub fn new(bridge: Arc<Bridge>, cx: &mut Context<Self>) -> Self {
        let mut shell = MailShell {
            bridge,
            sidebar: Vec::new(),
            counts: Counts::default(),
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

    /// Rebuilds the sidebar rows and rereads their counts, without moving
    /// the selection: a change event leaves the open mailbox alone.
    fn refresh_sidebar(&mut self, cx: &mut Context<Self>) {
        let bridge = Arc::clone(&self.bridge);
        let accounts = self.accounts.clone();
        cx.spawn(async move |this, cx| {
            let mailbox = build_sidebar(&bridge, &accounts).await;
            let _ = this.update(cx, |this, cx| {
                if let Ok(mailbox) = mailbox {
                    this.sidebar = mailbox.entries;
                    this.counts = mailbox.counts;
                    this.mailboxes = this
                        .sidebar
                        .iter()
                        .filter_map(|entry| match entry {
                            SidebarEntry::Row { mailbox, .. } => Some(mailbox.clone()),
                            SidebarEntry::Heading(_) => None,
                        })
                        .collect();
                    // The rows were rebuilt; the old index may point
                    // past the same mailbox, so keep the mailbox, not the
                    // number.
                    let showing = this.showing().cloned();
                    this.selected_mailbox = showing
                        .and_then(|mailbox| this.mailboxes.iter().position(|m| *m == mailbox))
                        .unwrap_or(0);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The mailbox on screen, if it still has a row.
    fn showing(&self) -> Option<&Mailbox> {
        self.mailboxes.get(self.selected_mailbox)
    }

    /// The sidebar's rows with each row's unread count. Rows whose
    /// mailbox asks for no unread badge, or whose count is zero, show
    /// no badge: the same rule `set_counts` draws by.
    fn sidebar_snapshot(&self) -> Vec<SidebarRow> {
        self.sidebar
            .iter()
            .map(|entry| match entry {
                SidebarEntry::Heading(name) => SidebarRow::Heading(name.clone()),
                SidebarEntry::Row {
                    mailbox,
                    name,
                    depth,
                } => {
                    let count = self.counts.mailboxes.get(mailbox).copied().unwrap_or(0);
                    let badge = count > 0
                        && (mailbox.counts_unread()
                            || matches!(
                                mailbox,
                                Mailbox::Scheduled
                                    | Mailbox::Outbox
                                    | Mailbox::Reminders
                                    | Mailbox::FollowUp
                                    | Mailbox::Flag(_)
                            )
                            || mailbox.standard() == Some(Standard::Drafts));
                    SidebarRow::Row {
                        mailbox: mailbox.clone(),
                        name: name.clone(),
                        depth: *depth,
                        count: if badge { count } else { 0 },
                    }
                }
            })
            .collect()
    }

    /// Opens the picked sidebar row: the same ticket bump a mailbox
    /// switch makes, so rows on their way belong to another mailbox.
    fn select_sidebar(&mut self, mailbox: Mailbox, cx: &mut Context<Self>) {
        if self.showing() == Some(&mailbox) {
            return;
        }
        if let Some(index) = self.mailboxes.iter().position(|m| *m == mailbox) {
            self.selected_mailbox = index;
            self.ticket += 1;
            self.request_listing(cx);
        }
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
            let mailbox = match build_sidebar(&bridge, &accounts).await {
                Ok(built) => built,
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
                this.accounts = accounts;
                this.sidebar = mailbox.entries;
                this.counts = mailbox.counts;
                this.mailboxes = this
                    .sidebar
                    .iter()
                    .filter_map(|entry| match entry {
                        SidebarEntry::Row { mailbox, .. } => Some(mailbox.clone()),
                        SidebarEntry::Heading(_) => None,
                    })
                    .collect();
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
                    this.refresh_sidebar(cx);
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
        UiLabel::new(self.0.clone())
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
            .child(UiLabel::new(gettext("Mailboxes")).id("mailboxes-heading"));
        for (position, entry) in self.sidebar_snapshot().into_iter().enumerate() {
            match entry {
                SidebarRow::Heading(name) => {
                    mailbox_pane = mailbox_pane.child(
                        UiLabel::new(name.clone()).id(format!("sidebar-heading-{position}")),
                    );
                }
                SidebarRow::Row {
                    mailbox,
                    name,
                    depth,
                    count,
                } => {
                    let selected = self.showing() == Some(&mailbox);
                    let mut button =
                        Button::new(format!("sidebar-row-{position}")).label(name);
                    if selected {
                        button = button.primary();
                    }
                    if depth > 0 {
                        button = button.ml(px(depth as f32 * 12.));
                    }
                    if count > 0 {
                        button = button.child(
                            gpui_kit::component::badge::Badge::new().count(count as usize),
                        );
                    }
                    let picked = mailbox.clone();
                    button = button.on_click(cx.listener(move |this, _, _, cx| {
                        this.select_sidebar(picked.clone(), cx);
                        cx.notify();
                    }));
                    mailbox_pane = mailbox_pane.child(button);
                }
            }
        }

        let mut message_pane = div()
            .v_flex()
            .w(px(340.))
            .p_2()
            .gap_1()
            .child(UiLabel::new(gettext("Messages")).id("messages-heading"));
        if self.listing.rows.is_empty() {
            message_pane = message_pane.child(
                UiLabel::new(self.listing.empty.title.as_str()).id("messages-empty"),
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
            .child(UiLabel::new(gettext("Reader")).id("reader-heading"));
        let flag = Button::new("flag-selected").label(gettext("Flag"));
        let flag = flag.on_click(cx.listener(move |this, _, _, cx| {
            this.flag_selected(cx);
            cx.notify();
        }));
        reader_pane = reader_pane.child(flag);
        if let Some(error) = &self.error {
            reader_pane =
                reader_pane.child(UiLabel::new(error.as_str()).id("reader-error"));
        }
        if self.bodies.is_empty() {
            let empty = match self.selected_thread {
                Some(_) => gettext("No Preview"),
                None => gettext("No thread selected"),
            };
            reader_pane = reader_pane.child(UiLabel::new(empty).id("reader-empty"));
        } else {
            let from_label = gettext("From");
            let subject_label = gettext("Subject");
            for (index, body) in self.bodies.iter().enumerate() {
                reader_pane = reader_pane
                    .child(
                        UiLabel::new(format!("{}: {}", from_label, body.from))
                            .id(format!("reader-from-{index}")),
                    )
                    .child(
                        UiLabel::new(format!("{}: {}", subject_label, body.subject))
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
                            UiLabel::new(body.text.as_str()).id(format!("reader-text-{index}")),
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
