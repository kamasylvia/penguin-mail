//! The content blocker on macOS, for the GTK window's web views and the
//! hidden unsubscribe page alike. A `WKContentRuleList` compiled from
//! WebKit's blocker JSON.

use std::cell::Cell;
use std::path::Path;
use std::rc::Rc;

use block2::RcBlock;
use objc2::{MainThreadMarker, Message};
use objc2_foundation::{NSError, NSURL, NSString};
use objc2_web_kit::{WKContentRuleList, WKContentRuleListStore};

#[derive(Clone)]
pub struct Filter(pub(crate) objc2::rc::Retained<WKContentRuleList>);

/// Compiles `rules`, WebKit's content blocker JSON, into a filter kept in
/// `dir` under `id`.
pub async fn compile_filter(dir: &Path, id: &str, rules: &'static str) -> Result<Filter, String> {
    let (tell, hear) = futures::channel::oneshot::channel();
    let tell = Cell::new(Some(tell));
    let done = RcBlock::new(move |list: *mut WKContentRuleList, error: *mut NSError| {
        let answer = match (unsafe { list.as_ref() }, unsafe { error.as_ref() }) {
            (Some(list), _) => Ok(Filter(list.retain())),
            (None, Some(error)) => Err(error.localizedDescription().to_string()),
            (None, None) => Err("WebKit compiled no rules".to_string()),
        };
        if let Some(tell) = tell.take() {
            let _ = tell.send(answer);
        }
    });
    let url = NSURL::fileURLWithPath(&NSString::from_str(&dir.to_string_lossy()));
    let main_thread = || MainThreadMarker::new().expect("web views live on the GTK thread");
    let Some(store) = (unsafe { WKContentRuleListStore::storeWithURL(Some(&url), main_thread()) })
    else {
        return Err("WebKit keeps no rule lists there".to_string());
    };
    unsafe {
        store.compileContentRuleListForIdentifier_encodedContentRuleList_completionHandler(
            Some(&NSString::from_str(id)),
            Some(&NSString::from_str(rules)),
            Some(&done),
        );
    }
    hear.await
        .unwrap_or_else(|_| Err("WebKit never answered".to_string()))
}
