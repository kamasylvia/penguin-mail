//! Shared punctuation, shortcut and add-account rules that have no widget.

/// Whether Add Account offers Microsoft: in a build with its client, and
/// in the demo, which signs in nowhere and shows every tile.
pub fn signs_in_to_microsoft(core: &crate::core::Core) -> bool {
    core.demo || core.built_with_sign_in(mailrs_sync::sign_in::Browser::Microsoft, false)
}
