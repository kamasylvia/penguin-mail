//! The GPUI shell behind the `gpui` feature. It opens the same store
//! through the bridge and shows one read-only window. GTK stays the default
//! until the parity tracker in `docs/gpui-parity.md` closes.

mod bridge;
mod shell;

use std::sync::Arc;

use anyhow::Result;
use gpui_kit::AppContext;

/// Opens the store and runs the GPUI shell to its windows closing.
///
/// # Errors
///
/// Returns what [`bridge::Bridge::open`] refused: a held store lock, a store
/// that cannot open or migrate, or a demo that cannot seed.
pub fn run(demo: bool) -> Result<()> {
    let bridge = Arc::new(bridge::Bridge::open(demo)?);
    gpui_kit::application().run(move |cx| {
        gpui_kit::init(cx);
        let bridge = Arc::clone(&bridge);
        if let Err(err) = gpui_kit::open_window(
            gpui_kit::WindowOptions::default(),
            cx,
            move |_, cx| cx.new(move |cx| shell::MailShell::new(bridge, cx)),
        ) {
            tracing::error!("could not open the GPUI window: {err}");
        }
    });
    Ok(())
}
