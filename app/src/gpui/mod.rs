//! The GPUI shell behind the `gpui` feature. It opens the same store
//! through the bridge and shows one window. GTK stays the default
//! until the parity tracker in `docs/gpui-parity.md` closes.

mod bridge;

/// One demo core at a time in tests: every core makes and sweeps a demo
/// folder, and two starting together can sweep each other's.
#[cfg(test)]
pub(crate) static DEMO_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
#[cfg(all(target_os = "macos", debug_assertions))]
mod drive;
mod find;
#[cfg(target_os = "macos")]
mod inline;
mod shell;

use std::sync::Arc;

use anyhow::Result;
use gpui_kit::AppContext;
use mailrs_domain::translate::gettext;

/// Opens the store and runs the GPUI shell to its windows closing.
///
/// # Errors
///
/// Returns what [`bridge::Bridge::open`] refused: a held store lock, a store
/// that cannot open or migrate, or a demo that cannot seed.
pub fn run(demo: bool) -> Result<()> {
    let bridge = Arc::new(bridge::Bridge::open(demo)?);
    // Without the kit's assets every icon draws blank, which leaves an
    // icon-only control (the reader's ⋯ menu) with nothing to hit.
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            // An app that never activates draws its first frames and then
            // no more: AppKit pauses the display link for inactive windows.
            cx.activate(true);
            let bridge = Arc::clone(&bridge);
            // The driver finds the window by this title; GTK names its own
            // the same way.
            let options = gpui_kit::WindowOptions {
                titlebar: Some(gpui_kit::TitlebarOptions {
                    title: Some(gettext("Penguin Mail").into()),
                    ..Default::default()
                }),
                ..Default::default()
            };
            if let Err(err) = gpui_kit::open_window(
                options,
                cx,
                move |_, cx| cx.new(move |cx| shell::MailShell::new(bridge, cx)),
            ) {
                tracing::error!("could not open the GPUI window: {err}");
            }
            #[cfg(all(target_os = "macos", debug_assertions))]
            drive::from_env(cx);
        });
    Ok(())
}
