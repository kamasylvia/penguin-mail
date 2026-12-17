//! The shell's side of the reader-helper process.
//!
//! One helper process serves the window (and any detached shell beside
//! it): it is started on first use, kept for the process's life, and
//! spoken to one render at a time, which the helper serializes anyway.
//! A render runs on a worker thread this module's caller provides: the
//! `cid:` pictures are fetched through the bridge here, where sync
//! lives, and the page, pictures, width, zoom and find
//! state go over the pipe. A helper that dies mid-render is started
//! again and the render asked once more; a second failure hands the
//! error back and the reader keeps its in-process fallback for that
//! message.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use mailrs_domain::AccountId;
use mailrs_reader_helper::{CidPicture, Client, Find, LinkRect, Request};

use super::bridge::Bridge;

/// One picture a body draws by `cid:`: its content id, the attachment
/// handle the bridge fetches it by, and its type.
pub(super) struct DrawnPicture {
    pub cid: String,
    pub handle: String,
    pub mime: String,
}

/// One rendered page, as the helper answered it.
pub(super) struct Rendered {
    pub png: Vec<u8>,
    pub width_px: u32,
    pub height_px: u32,
    pub css_width: f32,
    pub links: Vec<LinkRect>,
}

/// The helper process and the lock that serializes it.
pub(super) struct Session {
    program: PathBuf,
    client: Mutex<Option<Client>>,
}

impl Session {
    /// The process-wide helper, found on first ask. `None` when no
    /// helper binary sits beside the app (a build that did not build
    /// it), which the reader answers with its own fallback.
    pub(super) fn shared() -> Option<Arc<Session>> {
        static SESSION: std::sync::LazyLock<Option<Arc<Session>>> =
            std::sync::LazyLock::new(|| {
                let program = Client::locate()?;
                Some(Arc::new(Session {
                    program,
                    client: Mutex::new(None),
                }))
            });
        SESSION.clone()
    }

    /// The live client in `slot`, started now if there is none or it
    /// has ended.
    fn client<'a>(&self, slot: &'a mut Option<Client>) -> Result<&'a mut Client, String> {
        if slot.as_mut().is_some_and(|client| !client.alive()) {
            *slot = None;
        }
        if slot.is_none() {
            *slot = Some(
                Client::spawn(&self.program)
                    .map_err(|e| format!("starting the reader helper: {e}"))?,
            );
        }
        Ok(slot.as_mut().expect("just started"))
    }

    /// Renders one page. Blocks the calling thread on the fetch and
    /// the pipe; the shell calls this off its own thread.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn render(
        &self,
        bridge: &Bridge,
        account: Option<AccountId>,
        message_id: &str,
        drawn: &[DrawnPicture],
        page: String,
        width: f32,
        zoom: f32,
        find: Option<(String, usize)>,
    ) -> Result<Rendered, String> {
        let mut cid: HashMap<String, CidPicture> = HashMap::new();
        if let Some(account_id) = account {
            for picture in drawn {
                let fetched = futures::executor::block_on(bridge.picture(
                    account_id,
                    message_id,
                    &picture.handle,
                ));
                let Ok(bytes) = fetched else {
                    continue;
                };
                let entry = CidPicture {
                    mime: picture.mime.clone(),
                    data: mailrs_reader_helper::encode(&bytes),
                };
                // The page names the id as the mail carried it; the
                // header's angle brackets are the one spelling variant
                // worth answering too.
                cid.insert(picture.cid.clone(), entry.clone());
                cid.insert(picture.cid.trim_matches(['<', '>']).to_string(), entry);
            }
        }
        let request = Request {
            id: 0,
            op: "render".to_string(),
            html: page,
            width,
            zoom,
            cid,
            find: find.map(|(query, index)| Find { query, index }),
        };
        let mut slot = self.client.lock().expect("helper client");
        // One retry on a fresh process: a helper that died answering
        // (or before it was asked) costs one render, not the reader's
        // web view for the rest of the window's life.
        let mut last_err = String::new();
        for _ in 0..2 {
            let client = self.client(&mut slot)?;
            match client.render(&mut request.clone()) {
                Ok(response) if response.ok => {
                    let png = mailrs_reader_helper::decode(&response.png)
                        .map_err(|e| format!("the reader helper's picture: {e}"))?;
                    return Ok(Rendered {
                        png,
                        width_px: response.width_px,
                        height_px: response.height_px,
                        css_width: response.css_width,
                        links: response.links,
                    });
                }
                Ok(response) => {
                    return Err(response
                        .error
                        .unwrap_or_else(|| "the reader helper refused".to_string()));
                }
                Err(err) => {
                    last_err = err;
                    *slot = None;
                }
            }
        }
        Err(last_err)
    }
}
