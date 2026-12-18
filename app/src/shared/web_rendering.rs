//! Renderer switches both the GTK frontend and the GPUI helper read at
//! startup.

use std::sync::atomic::{AtomicBool, Ordering};

/// Whether pages draw on the CPU; see [`draw_without_gpu`].
static WITHOUT_GPU: AtomicBool = AtomicBool::new(false);

/// Makes every page from here on draw on the CPU: no accelerated
/// compositing, Skia rasterizing in software, and frames handed over in
/// shared memory rather than DMA-BUF buffers. For a graphics driver that
/// leaves pages blank, as some hybrid laptops and virtual machines do.
/// `main` calls this before GTK starts, so the engine's processes inherit
/// the variables.
pub fn draw_without_gpu() {
    // SAFETY: called from `main` before any other thread exists, as the
    // language is bound.
    unsafe {
        std::env::set_var("WEBKIT_DISABLE_COMPOSITING_MODE", "1");
        std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1");
        std::env::set_var("WEBKIT_SKIA_ENABLE_CPU_RENDERING", "1");
    }
    WITHOUT_GPU.store(true, Ordering::Relaxed);
}

#[cfg(all(target_os = "linux", feature = "gtk"))]
pub(crate) fn apply_rendering(settings: &webkit::Settings) {
    if WITHOUT_GPU.load(Ordering::Relaxed) {
        settings.set_hardware_acceleration_policy(webkit::HardwareAccelerationPolicy::Never);
    }
}
