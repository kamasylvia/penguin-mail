//! The bytes a draft or a send carries: a plain-text message with no
//! attachments. The app's composer builds richer mail for the person
//! writing it; an agent sends words, so this builder stays small and
//! strict. Every header field refuses line breaks, so tool input cannot
//! smuggle extra headers into the message.

use base64::Engine as _;

use crate::Error;

/// A message to save as a draft or to send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outgoing {
    pub from: String,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub bcc: Vec<String>,
    pub subject: String,
    pub text: String,
    pub in_reply_to: Option<String>,
    pub references: Option<String>,
}

/// Builds the message's bytes. `date` is the Date header as written and
/// `message_id` the id without angle brackets; both come from the server.
pub fn build(out: &Outgoing, date: &str, message_id: &str) -> Result<Vec<u8>, Error> {
    if out.to.is_empty() {
        return Err(Error::BadMessage(
            "a draft needs at least one recipient".to_string(),
        ));
    }
    for addr in [&out.from]
        .into_iter()
        .chain(&out.to)
        .chain(&out.cc)
        .chain(&out.bcc)
    {
        check_address(addr)?;
    }
    check_field("subject", &out.subject)?;
    check_field("date", date)?;
    check_field("message id", message_id)?;
    if let Some(reply) = &out.in_reply_to {
        check_message_ref("in-reply-to", reply)?;
    }
    if let Some(refs) = &out.references {
        check_field("references", refs)?;
    }
    let mut raw = String::new();
    raw.push_str(&format!("From: {}\r\n", out.from));
    raw.push_str(&format!("To: {}\r\n", out.to.join(", ")));
    if !out.cc.is_empty() {
        raw.push_str(&format!("Cc: {}\r\n", out.cc.join(", ")));
    }
    if !out.bcc.is_empty() {
        raw.push_str(&format!("Bcc: {}\r\n", out.bcc.join(", ")));
    }
    raw.push_str(&format!("Subject: {}\r\n", encode_subject(&out.subject)));
    raw.push_str(&format!("Date: {date}\r\n"));
    raw.push_str(&format!("Message-ID: <{message_id}>\r\n"));
    if let Some(reply) = &out.in_reply_to {
        raw.push_str(&format!("In-Reply-To: {reply}\r\n"));
    }
    if let Some(refs) = &out.references {
        raw.push_str(&format!("References: {refs}\r\n"));
    }
    raw.push_str("MIME-Version: 1.0\r\n");
    raw.push_str("Content-Type: text/plain; charset=utf-8\r\n");
    raw.push_str("Content-Transfer-Encoding: base64\r\n\r\n");
    for chunk in chunks(
        &base64::engine::general_purpose::STANDARD.encode(out.text.as_bytes()),
        76,
    ) {
        raw.push_str(chunk);
        raw.push_str("\r\n");
    }
    Ok(raw.into_bytes())
}

/// A bare address: one `@` with text around it, no display name, nothing
/// a header could hide behind.
fn check_address(addr: &str) -> Result<(), Error> {
    let ok = addr.is_ascii()
        && !addr.bytes().any(|b| {
            b.is_ascii_whitespace()
                || matches!(
                    b,
                    b'<' | b'>' | b'(' | b')' | b'[' | b']' | b';' | b':' | b',' | b'"'
                )
        })
        && addr.bytes().filter(|b| *b == b'@').count() == 1
        && !addr.starts_with('@')
        && !addr.ends_with('@');
    if ok {
        Ok(())
    } else {
        Err(Error::BadMessage(format!("{addr:?} is not a bare address")))
    }
}

fn check_field(name: &str, value: &str) -> Result<(), Error> {
    if value.bytes().any(|b| b == b'\r' || b == b'\n') {
        return Err(Error::BadMessage(format!("the {name} holds a line break")));
    }
    Ok(())
}

/// A single `<id@host>` reference, as In-Reply-To carries it.
fn check_message_ref(name: &str, value: &str) -> Result<(), Error> {
    check_field(name, value)?;
    let ok = value.is_ascii()
        && value.starts_with('<')
        && value.ends_with('>')
        && value.len() > 2
        && !value.bytes().any(|b| b.is_ascii_whitespace());
    if ok {
        Ok(())
    } else {
        Err(Error::BadMessage(format!(
            "{value:?} is not a <message id>"
        )))
    }
}

/// The subject as written, encoded per RFC 2047 when it leaves ASCII.
/// Each word carries 60 base64 characters, a multiple of four, so every
/// word decodes on its own.
fn encode_subject(subject: &str) -> String {
    if subject.is_ascii() {
        return subject.to_string();
    }
    let encoded = base64::engine::general_purpose::STANDARD.encode(subject.as_bytes());
    chunks(&encoded, 60)
        .iter()
        .map(|word| format!("=?utf-8?b?{word}?="))
        .collect::<Vec<_>>()
        .join("\r\n ")
}

fn chunks(s: &str, width: usize) -> Vec<&str> {
    let bytes = s.as_bytes();
    (0..bytes.len())
        .step_by(width)
        .map(|at| &s[at..bytes.len().min(at + width)])
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn outgoing() -> Outgoing {
        Outgoing {
            from: "me@example.com".to_string(),
            to: vec!["you@example.com".to_string()],
            cc: vec![],
            bcc: vec![],
            subject: "Hi".to_string(),
            text: "Hello.".to_string(),
            in_reply_to: None,
            references: None,
        }
    }

    #[test]
    fn ascii_draft_bytes() {
        let raw = build(
            &outgoing(),
            "Mon, 30 Nov 2026 12:00:00 +0000",
            "1@example.com",
        )
        .unwrap();
        let text = String::from_utf8(raw).unwrap();
        assert!(text.starts_with(
            "From: me@example.com\r\nTo: you@example.com\r\nSubject: Hi\r\n\
             Date: Mon, 30 Nov 2026 12:00:00 +0000\r\nMessage-ID: <1@example.com>\r\n"
        ));
        assert!(text.contains("Content-Transfer-Encoding: base64\r\n\r\n"));
        assert!(text.ends_with(&format!(
            "{}\r\n",
            base64::engine::general_purpose::STANDARD.encode("Hello.")
        )));
    }

    #[test]
    fn non_ascii_subject_encodes_and_decodes() {
        let mut out = outgoing();
        out.subject = "Grüße aus München, mit Umlauten und mehr Text für zwei Wörter".to_string();
        let raw = build(&out, "Mon, 30 Nov 2026 12:00:00 +0000", "2@example.com").unwrap();
        let text = String::from_utf8(raw).unwrap();
        let mut joined = String::new();
        for line in text.lines() {
            let word = line.trim_start();
            let word = word.strip_prefix("Subject: ").unwrap_or(word);
            if let Some(encoded) = word
                .strip_prefix("=?utf-8?b?")
                .and_then(|w| w.strip_suffix("?="))
            {
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(encoded)
                    .unwrap();
                joined.push_str(&String::from_utf8(bytes).unwrap());
            }
        }
        assert_eq!(joined, out.subject);
    }

    #[test]
    fn bad_input_fails() {
        let mut out = outgoing();
        out.to = vec![];
        assert!(build(&out, "date", "1@x").is_err());
        let mut out = outgoing();
        out.to = vec!["Evil <you@example.com>".to_string()];
        assert!(build(&out, "date", "1@x").is_err());
        let mut out = outgoing();
        out.subject = "Hi\r\nBcc: evil@example.com".to_string();
        assert!(build(&out, "date", "1@x").is_err());
        let mut out = outgoing();
        out.in_reply_to = Some("not-a-ref".to_string());
        assert!(build(&out, "date", "1@x").is_err());
    }
}
