//! Building the bytes a message goes out as, and the outbox row that
//! keeps them, shared by both windows.

use mailrs_domain::translate::{fill, gettext};
use mailrs_store::outbox::Queued;
use mailrs_sync::now_millis;

use crate::compose::{Built, Draft, build, build_protected, new_message_id, off_thread};
use crate::protection::{self, Addressees, Standard};

/// The bytes to send: the message as it was written, or what the
/// engine the draft names made of it when the writer asked to sign or
/// encrypt. Either engine may put a pinentry in front of them and
/// wait, so this runs off the UI thread and holds nothing up but this
/// message. GTK's composer and the GPUI bridge send through here.
pub(crate) async fn raw_for(
    core: &crate::core::Core,
    draft: &Draft,
    built: Option<Built>,
) -> Result<Vec<u8>, String> {
    let message_id = new_message_id(&draft.from.email);
    let date = now_millis() / 1000;
    let failed = |what: &str| {
        fill(
            &gettext("Could not build the message: {reason}"),
            &[("reason", what)],
        )
    };
    // Building base64-encodes every file, so it runs on a worker
    // thread; the copy shares the files' bytes.
    let (kept, id) = (draft.clone(), message_id.clone());
    let prepared = off_thread(move || prepared(&kept, built, date, &id))
        .await
        .and_then(|prepared| prepared);
    let part = match prepared.map_err(|err| failed(&err))? {
        Built::Message(raw) => return Ok(raw),
        Built::Body(part) => part,
    };
    let from = draft.from.email.clone();
    let addressees = Addressees::of(draft);
    let (sign, encrypt) = (draft.sign, draft.encrypt);
    if encrypt && draft.standard == Standard::Smime && addressees.has_blind_copy() {
        // The composer never offers this, but a draft that comes back
        // from the outbox was chosen before anyone checked.
        return Err(fill(
            &gettext("Not encrypted, so not sent: {reason}"),
            &[("reason", &protection::smime_names_everyone())],
        ));
    }
    let entity = match draft.standard {
        Standard::Pgp => {
            core.gpg(move |pgp| {
                if !encrypt {
                    return pgp.sign(&part, &from);
                }
                // The sender reads their own copy in Sent only if
                // gpg encrypts to them as well, which it can when
                // it holds a key of theirs.
                let own = pgp
                    .keys_for(std::slice::from_ref(&from))?
                    .iter()
                    .any(|held| held.key.is_some());
                // A signature goes inside the encryption, which
                // is the only place one on encrypted mail means
                // anything.
                pgp.encrypt(
                    &part,
                    &addressees.readers(own),
                    sign.then_some(from.as_str()),
                )
            })
            .await
        }
        Standard::Smime => {
            core.gpgsm(move |smime| {
                if !encrypt {
                    return smime.sign(&part, &from);
                }
                let own = smime
                    .certificates_for(std::slice::from_ref(&from))?
                    .iter()
                    .any(|held| held.certificate.is_some());
                smime.encrypt(
                    &part,
                    &addressees.certificates(own),
                    sign.then_some(from.as_str()),
                )
            })
            .await
        }
    };
    let entity = entity.map_err(|err| {
        let values = [("reason", err.to_string())];
        let values = [("reason", values[0].1.as_str())];
        match encrypt {
            true => fill(&gettext("Not encrypted, so not sent: {reason}"), &values),
            false => fill(&gettext("Not signed, so not sent: {reason}"), &values),
        }
    })?;
    let kept = draft.clone();
    off_thread(move || build_protected(&kept, date, &message_id, entity))
        .await
        .and_then(|built| built)
        .map_err(|err| failed(&err))
}

/// What the composer built of `draft`, or the same built here for a
/// message that arrived without one.
pub(crate) fn prepared(
    draft: &Draft,
    built: Option<Built>,
    date_secs: i64,
    message_id: &str,
) -> Result<Built, String> {
    match built {
        Some(built) => Ok(built),
        None => build(draft, date_secs, message_id),
    }
}

/// A message for the outbox: the bytes that go out, and the draft the
/// composer reopens if the person wants to change it before it does.
pub(crate) fn queued(draft: &Draft, raw: Vec<u8>, send_at: i64) -> Queued {
    let recipients = draft
        .to
        .iter()
        .chain(&draft.cc)
        .map(|a| a.display().to_string())
        .collect::<Vec<_>>()
        .join(", ");
    Queued {
        account_id: draft.account_id,
        draft_id: draft.draft_id.clone(),
        thread_id: draft.thread_id.clone(),
        subject: draft.subject.clone(),
        recipients,
        send_at,
        raw: Some(raw),
        composer: serde_json::to_string(draft).unwrap_or_default(),
        ..Queued::default()
    }
}
