use gio::prelude::*;

use super::{Action, Actions};

// The delivery through a gio::Application, which only the removed GTK
// window had; GPUI posts through Headless below.
#[allow(dead_code)]
pub(super) struct Desktop(gio::Application);

#[allow(dead_code)]
impl Desktop {
    pub fn new(app: &gio::Application, _demo: bool) -> Self {
        Self(app.clone())
    }

    pub fn post(&self, id: &str, title: &str, subtitle: &str, body: &str, actions: Actions) {
        let notification = gio::Notification::new(title);
        // GIO has no subtitle field; keep the subject as plain text.
        let text = [subtitle, body]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        if !text.is_empty() {
            notification.set_body(Some(&text));
        }
        notification.set_icon(&gio::ThemedIcon::new(crate::APP_ID));
        if actions.open == Some(Action::OpenEvent) {
            notification.set_priority(gio::NotificationPriority::High);
        } else {
            notification.set_category(Some("email.arrived"));
        }
        if let Some(open) = actions.open {
            let (action, target) = open.destination(&actions.target);
            notification.set_default_action_and_target_value(
                &format!("app.{action}"),
                Some(&target.to_variant()),
            );
        }
        for button in actions.buttons {
            let (action, target) = button.destination(&actions.target);
            notification.add_button_with_target_value(
                &button.label(),
                &format!("app.{action}"),
                Some(&target.to_variant()),
            );
        }
        self.0.send_notification(Some(id), &notification);
    }

    pub fn withdraw(&self, id: &str) {
        self.0.withdraw_notification(id);
    }
}

/// What the GPUI shell posts through: no GTK application exists, so the
/// desktop's notification service is reached over D-Bus, and the action
/// signals it sends back travel to the shell on a channel. The notice
/// words and [`Actions`] are the same the macOS delivery takes; only the
/// transport differs.
#[cfg(feature = "gpui")]
pub(crate) struct Headless {
    jobs: async_channel::Sender<Job>,
}

#[cfg(feature = "gpui")]
enum Job {
    Post(Post),
    Withdraw(String),
    /// The shell is gone: close what is open and end the worker.
    Stop,
}

#[cfg(feature = "gpui")]
struct Post {
    id: String,
    title: String,
    subtitle: String,
    body: String,
    actions: Actions,
}

#[cfg(feature = "gpui")]
impl Headless {
    /// Posts through a worker of its own, since the service answers on
    /// D-Bus and the shell has no GLib main loop. The demo posts
    /// nothing, as the GTK window's delivery does not.
    pub(crate) fn new(demo: bool) -> (Self, async_channel::Receiver<(Actions, String)>) {
        let (clicked, clicks) = async_channel::unbounded();
        let (jobs, queue) = async_channel::unbounded();
        if demo {
            drop(queue);
        } else if let Err(err) = std::thread::Builder::new()
            .name("notifications".into())
            .spawn(move || deliver(queue, clicked))
        {
            tracing::warn!(error = %err, "could not start the notification delivery");
        }
        (Self { jobs }, clicks)
    }

    /// Nothing waits on the main thread here: the worker owns its own.
    pub(crate) fn take_retire(&mut self) -> Option<super::Retire> {
        None
    }

    pub(crate) fn post(&self, id: &str, title: &str, subtitle: &str, body: &str, actions: Actions) {
        let post = Post {
            id: id.to_string(),
            title: title.to_string(),
            subtitle: subtitle.to_string(),
            body: body.to_string(),
            actions,
        };
        let _ = self.jobs.try_send(Job::Post(post));
    }

    pub(crate) fn withdraw(&self, id: &str) {
        let _ = self.jobs.try_send(Job::Withdraw(id.to_string()));
    }
}

#[cfg(feature = "gpui")]
impl Drop for Headless {
    fn drop(&mut self) {
        let _ = self.jobs.try_send(Job::Stop);
    }
}

/// The delivery's thread. One pool waits on every notice, so a mail
/// burst costs no thread per notice; the job channel adds and withdraws
/// them, and the map remembers which notices are still open so a
/// withdrawn one is closed and a replaced one cannot be.
#[cfg(feature = "gpui")]
fn deliver(jobs: async_channel::Receiver<Job>, clicks: async_channel::Sender<(Actions, String)>) {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::rc::Rc;

    use futures::task::LocalSpawnExt as _;

    let mut pool = futures::executor::LocalPool::new();
    let spawner = pool.spawner();
    let open: Rc<RefCell<HashMap<String, async_channel::Sender<()>>>> = Rc::default();
    let watch = spawner.clone();
    let listening = Rc::clone(&open);
    spawner
        .spawn_local(async move {
            while let Ok(job) = jobs.recv().await {
                match job {
                    Job::Post(post) => {
                        let (close, closed) = async_channel::bounded(1);
                        listening.borrow_mut().insert(post.id.clone(), close);
                        let _ = watch.spawn_local(show(
                            post,
                            closed,
                            Rc::clone(&listening),
                            clicks.clone(),
                        ));
                    }
                    Job::Withdraw(id) => {
                        if let Some(close) = listening.borrow_mut().remove(&id) {
                            let _ = close.try_send(());
                        }
                    }
                    Job::Stop => {
                        for (_, close) in listening.borrow_mut().drain() {
                            let _ = close.try_send(());
                        }
                        break;
                    }
                }
            }
        })
        .expect("the notification delivery starts");
    pool.run();
}

/// Shows one notice and waits for the person to answer it, whichever of
/// an action or a withdrawal comes first.
#[cfg(feature = "gpui")]
async fn show(
    post: Post,
    closed: async_channel::Receiver<()>,
    open: std::rc::Rc<
        std::cell::RefCell<std::collections::HashMap<String, async_channel::Sender<()>>>,
    >,
    clicks: async_channel::Sender<(Actions, String)>,
) {
    use notify_rust::NotificationResponse;

    let notice = outbound(&post);
    let mut notification = notify_rust::Notification::new();
    notification
        .appname("Penguin Mail")
        .summary(&notice.summary)
        .icon(crate::APP_ID)
        .hint(notify_rust::Hint::DesktopEntry(crate::APP_ID.into()));
    if !notice.body.is_empty() {
        notification.body(&notice.body);
    }
    for (id, label) in &notice.actions {
        notification.action(id, label);
    }
    if let Some(category) = &notice.category {
        notification.hint(notify_rust::Hint::Category(category.clone()));
    }
    if let Some(urgency) = notice.urgency {
        notification.hint(notify_rust::Hint::Urgency(urgency));
    }
    let handle = match notification.show_async().await {
        Ok(handle) => handle,
        Err(err) => {
            tracing::warn!(error = %err, "could not show a notification");
            open.borrow_mut().remove(&post.id);
            return;
        }
    };
    let actions = post.actions;
    let clicked = clicks.clone();
    let wait = handle.wait_for_action_async(move |response| {
        let key = match response {
            NotificationResponse::Default => "default",
            NotificationResponse::Action(action) => action.as_str(),
            // A dismissal, a timeout, or a server-side close asks for
            // nothing; there is no click to carry out.
            NotificationResponse::Closed(_) | NotificationResponse::Reply(_) => return,
        };
        let _ = clicked.try_send((actions, key.to_string()));
    });
    let close = async {
        let _ = closed.recv().await;
        handle.close_async().await;
    };
    futures::pin_mut!(wait, close);
    futures::future::select(wait, close).await;
    open.borrow_mut().remove(&post.id);
}

/// What the desktop's notification service is asked to show, kept apart
/// from notify-rust's builder so the tests can read it. The words come
/// from the same notices the GTK window posts.
#[cfg(feature = "gpui")]
#[derive(Debug, PartialEq)]
struct Outbound {
    summary: String,
    body: String,
    /// `email.arrived`, as GTK classifies new mail; reminders carry none.
    category: Option<String>,
    /// XDG has no priority field; GTK's High becomes Critical urgency.
    urgency: Option<notify_rust::Urgency>,
    /// Identifier and label, the default action first. GTK leaves the
    /// body click's label empty; XDG requires one, and the service draws
    /// `default` as the body click rather than a button.
    actions: Vec<(String, String)>,
}

#[cfg(feature = "gpui")]
fn outbound(post: &Post) -> Outbound {
    use mailrs_domain::translate::gettext;

    // The service has no subtitle field; keep the subject as plain text,
    // as the GTK window's Linux delivery joins it.
    let body = [post.subtitle.as_str(), post.body.as_str()]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    let reminder = post.actions.open == Some(Action::OpenEvent);
    let mut actions = Vec::with_capacity(post.actions.buttons.len() + 1);
    if post.actions.open.is_some() {
        actions.push(("default".to_string(), gettext("Open")));
    }
    actions.extend(
        post.actions
            .buttons
            .iter()
            .enumerate()
            .map(|(index, action)| (index.to_string(), action.label())),
    );
    Outbound {
        summary: post.title.clone(),
        body,
        category: (!reminder).then(|| "email.arrived".to_string()),
        urgency: reminder.then_some(notify_rust::Urgency::Critical),
        actions,
    }
}

#[cfg(all(test, feature = "gpui"))]
mod tests {
    use super::*;
    use crate::notify::Button;
    use mailrs_domain::translate::gettext;

    fn post(open: Option<Action>, buttons: Vec<Action>, subtitle: &str, body: &str) -> Post {
        Post {
            id: "token".into(),
            title: "New mail".into(),
            subtitle: subtitle.into(),
            body: body.into(),
            actions: Actions {
                open,
                target: "token".into(),
                buttons,
            },
        }
    }

    #[test]
    fn mail_keeps_gtks_words_and_classification() {
        let notice = outbound(&post(
            Some(Action::OpenMail),
            vec![Action::Mail(Button::MarkRead)],
            "Ada",
            "About the bridge",
        ));
        assert_eq!(notice.summary, "New mail");
        assert_eq!(notice.body, "Ada\nAbout the bridge");
        assert_eq!(notice.category.as_deref(), Some("email.arrived"));
        assert_eq!(notice.urgency, None);
        assert_eq!(
            notice.actions,
            vec![
                ("default".into(), gettext("Open")),
                ("0".into(), gettext("Mark as Read")),
            ]
        );
    }

    #[test]
    fn a_reminder_is_critical_and_offers_its_buttons() {
        let notice = outbound(&post(
            Some(Action::OpenEvent),
            vec![Action::Join, Action::Snooze],
            "",
            "Standup starts in 10 minutes",
        ));
        assert_eq!(notice.body, "Standup starts in 10 minutes");
        assert_eq!(notice.category, None);
        assert_eq!(notice.urgency, Some(notify_rust::Urgency::Critical));
        assert_eq!(
            notice.actions,
            vec![
                ("default".into(), gettext("Open")),
                (
                    "0".into(),
                    crate::event_reminders::notice::Button::Join.label()
                ),
                (
                    "1".into(),
                    crate::event_reminders::notice::Button::Snooze.label()
                ),
            ]
        );
    }

    #[test]
    fn a_summary_body_keeps_the_subject_and_joins_nothing() {
        let notice = outbound(&post(None, Vec::new(), "", "3 new messages"));
        assert_eq!(notice.body, "3 new messages");
        assert_eq!(notice.category.as_deref(), Some("email.arrived"));
        assert!(notice.actions.is_empty());
    }

    /// The whole Linux path over a bus of the test's own: the service
    /// receives the notice, its button's click comes back, and a
    /// withdrawal closes it. No desktop or notification daemon needed.
    #[test]
    fn a_private_service_answers_actions_and_withdrawal() {
        const CHILD: &str = "PENGUIN_MAIL_TEST_PRIVATE_NOTIFY_BUS";
        const NAME: &str =
            "app::notifications::linux::tests::a_private_service_answers_actions_and_withdrawal";
        if std::env::var_os(CHILD).is_none() {
            let output = std::process::Command::new("dbus-run-session")
                .arg("--")
                .arg(std::env::current_exe().unwrap())
                .args(["--exact", NAME, "--nocapture"])
                .env(CHILD, "1")
                .output()
                .expect("dbus-run-session runs");
            assert!(
                output.status.success(),
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }
        tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(over_a_private_bus());
    }

    struct Posted {
        id: u32,
        app_name: String,
        icon: String,
        summary: String,
        body: String,
        actions: Vec<String>,
        category: Option<String>,
        urgency: Option<u8>,
    }

    struct Service {
        next: std::sync::atomic::AtomicU32,
        posts: tokio::sync::mpsc::UnboundedSender<Posted>,
        closes: tokio::sync::mpsc::UnboundedSender<u32>,
    }

    #[zbus::interface(name = "org.freedesktop.Notifications")]
    impl Service {
        #[allow(clippy::too_many_arguments)]
        fn notify(
            &self,
            app_name: &str,
            _replaces_id: u32,
            app_icon: &str,
            summary: &str,
            body: &str,
            actions: Vec<String>,
            hints: std::collections::HashMap<String, zbus::OwnedVariant>,
            _expire_timeout: i32,
        ) -> u32 {
            let text = |key: &str| {
                hints
                    .get(key)
                    .and_then(|value| <&str>::try_from(value).ok())
                    .map(str::to_string)
            };
            let id = self.next.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let _ = self.posts.send(Posted {
                id,
                app_name: app_name.to_string(),
                icon: app_icon.to_string(),
                summary: summary.to_string(),
                body: body.to_string(),
                actions,
                category: text("category"),
                urgency: hints
                    .get("urgency")
                    .and_then(|value| u8::try_from(value).ok()),
            });
            id
        }

        fn close_notification(&self, id: u32) {
            let _ = self.closes.send(id);
        }

        fn get_capabilities(&self) -> Vec<String> {
            vec!["actions".into(), "body".into()]
        }

        fn get_server_information(&self) -> (String, String, String, String) {
            ("test".into(), "test".into(), "1".into(), "1.2".into())
        }
    }

    async fn over_a_private_bus() {
        use std::time::Duration;

        let (posts, mut posted) = tokio::sync::mpsc::unbounded_channel();
        let (closes, mut closed) = tokio::sync::mpsc::unbounded_channel();
        let bus = zbus::connection::Builder::session()
            .name("org.freedesktop.Notifications")
            .serve_at(
                "/org/freedesktop/Notifications",
                Service {
                    next: std::sync::atomic::AtomicU32::new(1),
                    posts,
                    closes,
                },
            )
            .build()
            .await
            .expect("the private bus takes the service");

        let (delivery, clicks) = Headless::new(false);
        delivery.post(
            "token",
            "New mail",
            "Ada",
            "About the bridge",
            Actions {
                open: Some(Action::OpenMail),
                target: "token".into(),
                buttons: vec![Action::Mail(Button::MarkRead)],
            },
        );
        let first = tokio::time::timeout(Duration::from_secs(5), posted.recv())
            .await
            .expect("the service hears the notice")
            .expect("the notice arrives");
        assert_eq!(first.app_name, "Penguin Mail");
        assert_eq!(first.icon, crate::APP_ID);
        assert_eq!(first.summary, "New mail");
        assert_eq!(first.body, "Ada\nAbout the bridge");
        let mark_read = Button::MarkRead.label();
        assert_eq!(
            first.actions,
            vec!["default", "Open", "0", mark_read.as_str()]
        );
        assert_eq!(first.category.as_deref(), Some("email.arrived"));
        assert_eq!(first.urgency, None);

        // The wait registers its D-Bus match rule after the service
        // answers the post, so the action is repeated until it lands.
        let clicked = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                bus.emit_signal(
                    None::<&str>,
                    "/org/freedesktop/Notifications",
                    "org.freedesktop.Notifications",
                    "ActionInvoked",
                    &(first.id, "0"),
                )
                .await
                .expect("the signal leaves the service");
                if let Ok(click) = clicks.try_recv() {
                    break click;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("the click comes back");
        assert_eq!(clicked.1, "0");
        assert_eq!(clicked.0.target, "token");

        delivery.post(
            "second",
            "Standup",
            "",
            "Starts in 10 minutes",
            Actions {
                open: Some(Action::OpenEvent),
                target: "event".into(),
                buttons: vec![Action::Join, Action::Snooze],
            },
        );
        let second = tokio::time::timeout(Duration::from_secs(5), posted.recv())
            .await
            .expect("the service hears the second notice")
            .expect("the second notice arrives");
        let join = crate::event_reminders::notice::Button::Join.label();
        let snooze = crate::event_reminders::notice::Button::Snooze.label();
        assert_eq!(second.category, None);
        assert_eq!(second.urgency, Some(2));
        assert_eq!(
            second.actions,
            vec!["default", "Open", "0", join.as_str(), "1", snooze.as_str()]
        );
        delivery.withdraw("second");
        let shut = tokio::time::timeout(Duration::from_secs(5), closed.recv())
            .await
            .expect("the service hears the withdrawal")
            .expect("the withdrawal arrives");
        assert_eq!(shut, second.id);
    }
}
