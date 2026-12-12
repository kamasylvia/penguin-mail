//! The pictures an HTML body names by `cid:`, served to the GPUI web
//! view.
//!
//! The page asks for each by `mailrs-cid:<account>/<message>/0/<cid>`,
//! the same address the GTK reader's pages use, and this answers from a
//! small cache, fetching through sync what it lacks. The GPUI view never
//! keeps a version per body, so the address carries zero there.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use mailrs_domain::{AccountId, Attachment};

use super::bridge::Bridge;
use crate::open_thread::inline::{Address, SCHEME};

/// Inline pictures kept before the cache starts over.
const HELD_BYTES: usize = 48 * 1024 * 1024;

/// Largest picture the page shows, the same limit GTK's reader uses.
const INLINE_LIMIT: i64 = 5 * 1024 * 1024;

/// A picture by account, message and content id.
type Key = (AccountId, String, String);

/// One picture's type and bytes.
struct Held {
    mime: String,
    bytes: Arc<Vec<u8>>,
}

/// What the view knows of the pages it serves.
#[derive(Default)]
struct State {
    /// Where a content id lives: Gmail's handle, and the picture's type.
    known: HashMap<Key, (String, String)>,
    held: HashMap<Key, Held>,
    /// Bytes in `held`.
    bytes: usize,
}

/// The inline pictures the reader's web views ask for.
pub(super) struct Inline {
    bridge: Arc<Bridge>,
    state: Mutex<State>,
}

impl Inline {
    pub(super) fn new(bridge: Arc<Bridge>) -> Inline {
        Inline {
            bridge,
            state: Mutex::new(State::default()),
        }
    }

    /// Remembers which content ids one message carries, so a request for
    /// a picture knows the attachment to fetch.
    pub(super) fn remember(
        &self,
        account_id: AccountId,
        message_id: &str,
        attachments: &[Attachment],
    ) {
        let mut state = self.state.lock().expect("the inline cache");
        for attachment in attachments {
            if !inline_image(attachment) {
                continue;
            }
            let (Some(cid), Some(handle)) = (&attachment.content_id, &attachment.attachment_id)
            else {
                continue;
            };
            state.known.insert(
                (account_id, message_id.to_string(), cid.clone()),
                (handle.clone(), attachment.mime_type.clone()),
            );
        }
    }

    /// Remembers the pictures an engine cut out of a message. Their bytes
    /// came with the answer, since Gmail holds only the ciphertext, so a
    /// request for one is served from here and nothing is fetched.
    pub(super) fn remember_files(
        &self,
        account_id: AccountId,
        message_id: &str,
        attachments: &[Attachment],
        files: &[Vec<u8>],
    ) {
        let mut state = self.state.lock().expect("the inline cache");
        for (attachment, bytes) in attachments.iter().zip(files) {
            let Some(cid) = attachment.content_id.as_deref() else {
                continue;
            };
            if !attachment.mime_type.starts_with("image/")
                || attachment.size > INLINE_LIMIT
                || bytes.is_empty()
            {
                continue;
            }
            let key = (account_id, message_id.to_string(), cid.to_string());
            if state.held.contains_key(&key) {
                continue;
            }
            let bytes = Arc::new(bytes.clone());
            // The cache starts over rather than grow without bound, as the
            // fetched pictures make room the same way.
            if state.bytes + bytes.len() > HELD_BYTES {
                state.held.clear();
                state.bytes = 0;
            }
            state.bytes += bytes.len();
            state.held.insert(
                key,
                Held {
                    mime: attachment.mime_type.clone(),
                    bytes,
                },
            );
        }
    }

    /// One body's page, cleaned and with its `cid:` pictures pointed at
    /// this scheme. Cleaning is the same pass the GTK page runs.
    pub(super) fn page(&self, account_id: AccountId, message_id: &str, html: &str) -> String {
        // WKWebView loads a picture only from a URL it reads whole, so the
        // scheme comes with the doubled slash the GTK page leaves out.
        crate::sanitize::sanitize_html(html, Some(&page_prefix(account_id, message_id)))
            .replace("mailrs-cid:", "mailrs-cid://")
    }

    /// Answers one request from a page. A picture it has not met is
    /// fetched here, which is why the view registers an asynchronous
    /// handler: the request thread waits while the bytes come, and the
    /// page draws the picture in place.
    pub(super) fn serve(&self, uri: &str) -> wry::http::Response<Vec<u8>> {
        let Some(address) = address_of(uri) else {
            return not_found();
        };
        let key = (
            address.account_id,
            address.message_id.clone(),
            address.cid.clone(),
        );
        if let Some(held) = self.state.lock().expect("the inline cache").held.get(&key) {
            return picture(&held.mime, &held.bytes);
        }
        let known = self
            .state
            .lock()
            .expect("the inline cache")
            .known
            .get(&key)
            .cloned();
        let Some((handle, mime)) = known else {
            return not_found();
        };
        let fetched = futures::executor::block_on(self.bridge.picture(
            address.account_id,
            &address.message_id,
            &handle,
        ));
        let Ok(bytes) = fetched else {
            return not_found();
        };
        let bytes = Arc::new(bytes);
        let mut state = self.state.lock().expect("the inline cache");
        if state.bytes + bytes.len() > HELD_BYTES {
            state.held.clear();
            state.bytes = 0;
        }
        state.bytes += bytes.len();
        state
            .held
            .insert(key, Held { mime: mime.clone(), bytes: Arc::clone(&bytes) });
        picture(&mime, &bytes)
    }
}

/// The start of the address of every picture one message names. The GPUI
/// view keeps no version per body, so the version slot reads zero.
fn page_prefix(account_id: AccountId, message_id: &str) -> String {
    format!("{SCHEME}:{account_id}/{message_id}/0/")
}

/// Whether an attachment is a picture the page may draw in place.
fn inline_image(attachment: &Attachment) -> bool {
    attachment.mime_type.starts_with("image/")
        && attachment.size <= INLINE_LIMIT
        && attachment.content_id.is_some()
        && attachment.attachment_id.is_some()
}

/// Reads either spelling of the address: the page's own, and the one a
/// platform may normalize it to by doubling the slash after the scheme.
fn address_of(uri: &str) -> Option<Address> {
    Address::parse(uri).or_else(|| Address::parse(&uri.replacen("://", ":", 1)))
}

fn picture(mime: &str, bytes: &Arc<Vec<u8>>) -> wry::http::Response<Vec<u8>> {
    wry::http::Response::builder()
        .status(200)
        .header("Content-Type", mime)
        .body((**bytes).clone())
        .expect("an inline picture response")
}

fn not_found() -> wry::http::Response<Vec<u8>> {
    wry::http::Response::builder()
        .status(404)
        .body(Vec::new())
        .expect("a missing picture response")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn attached(handle: Option<&str>, cid: Option<&str>, mime: &str, size: i64) -> Attachment {
        Attachment {
            part_id: "1.2".into(),
            filename: "logo.png".into(),
            mime_type: mime.into(),
            size,
            attachment_id: handle.map(str::to_string),
            content_id: cid.map(str::to_string),
        }
    }

    #[::core::prelude::v1::test]
    fn only_pictures_the_page_may_draw_count() {
        assert!(inline_image(&attached(Some("h"), Some("logo"), "image/png", 100)));
        assert!(!inline_image(&attached(None, Some("logo"), "image/png", 100)));
        assert!(!inline_image(&attached(Some("h"), None, "image/png", 100)));
        assert!(!inline_image(&attached(Some("h"), Some("logo"), "application/pdf", 100)));
        assert!(!inline_image(&attached(
            Some("h"),
            Some("big"),
            "image/png",
            INLINE_LIMIT + 1
        )));
    }

    #[::core::prelude::v1::test]
    fn the_address_reads_with_or_without_the_doubled_slash() {
        for uri in [
            "mailrs-cid:1/m1/0/logo.png@x",
            "mailrs-cid://1/m1/0/logo.png@x",
        ] {
            let address = address_of(uri).expect(uri);
            assert_eq!(address.account_id, 1);
            assert_eq!(address.message_id, "m1");
            assert_eq!(address.version, 0);
            assert_eq!(address.cid, "logo.png@x");
        }
        assert!(address_of("https://example.com/logo.png").is_none());
    }

    #[::core::prelude::v1::test]
    fn the_demo_poster_is_served_by_its_cid_address() {
        use super::super::bridge::Bridge;

        let _demo = super::super::DEMO_TEST_LOCK
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let bridge = Arc::new(Bridge::open(true).expect("the demo opens"));
        let accounts = futures::executor::block_on(bridge.accounts()).expect("accounts");
        let account = accounts
            .iter()
            .find(|account| account.email == "dana.reyes@example.com")
            .expect("the demo's first account")
            .id;
        // The thread's bodies carry the same handles the reader sees, so
        // the picture is fetched the way the page fetches it.
        let bodies = futures::executor::block_on(bridge.thread_bodies(account, "t-arts"))
            .expect("the thread's bodies");
        let body = bodies.first().expect("the poster message");
        assert!(body.html.as_deref().is_some_and(|html| html.contains("cid:")), "the sample draws a picture");
        let cid = body
            .drawn
            .iter()
            .find_map(|attachment| attachment.content_id.clone())
            .expect("the picture's content id");
        let inline = Inline::new(Arc::clone(&bridge));
        inline.remember(account, &body.id, &body.drawn);
        let uri = format!("mailrs-cid:{account}/{}/0/{cid}", body.id);
        let response = inline.serve(&uri);
        assert_eq!(response.status(), 200);
        assert_eq!(response.headers()["Content-Type"], "image/png");
        assert!(response.body().starts_with(b"\x89PNG"), "{}", response.body().len());
        // The second ask comes from the cache, so the demo is not called
        // again and the page keeps its picture.
        assert_eq!(inline.serve(&uri).status(), 200);
    }

    /// An opened message's pictures come with the body the engine cut out,
    /// so the page is served them without an account to ask, which for an
    /// encrypted message holds only the ciphertext.
    #[::core::prelude::v1::test]
    fn an_opened_picture_is_served_from_the_bytes_that_came_with_it() {
        use super::super::bridge::Bridge;

        let _demo = super::super::DEMO_TEST_LOCK
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let bridge = Arc::new(Bridge::open(true).expect("the demo opens"));
        let inline = Inline::new(Arc::clone(&bridge));
        // No account carries id 7, and nothing may be fetched for it.
        let file = attached(None, Some("poster@example"), "image/png", 8);
        let bytes = b"\x89PNG\r\n\x1a\n".to_vec();
        inline.remember_files(
            7,
            "m1",
            std::slice::from_ref(&file),
            std::slice::from_ref(&bytes),
        );
        let response = inline.serve("mailrs-cid:7/m1/0/poster@example");
        assert_eq!(response.status(), 200);
        assert_eq!(response.headers()["Content-Type"], "image/png");
        assert_eq!(response.body(), &bytes);
    }

    #[::core::prelude::v1::test]
    fn a_page_points_its_pictures_at_account_and_message() {
        let prefix = page_prefix(2, "m9");
        assert_eq!(prefix, "mailrs-cid:2/m9/0/");
        let page = crate::sanitize::sanitize_html(
            r#"<p>x</p><img src="cid:logo@x"><img src="https://example.com/a.png">"#,
            Some(&prefix),
        );
        assert!(page.contains(r#"src="mailrs-cid:2/m9/0/logo@x""#), "{page}");
        assert!(page.contains("https://example.com/a.png"), "{page}");
    }
}
