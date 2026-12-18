//! Finds the translations shipped beside the executable in a macOS release.

use std::path::Path;

pub fn prepare() -> std::io::Result<()> {
    let exe = std::env::current_exe()?;
    let Some(contents) = exe.parent().and_then(Path::parent) else {
        return Ok(());
    };
    let locale = contents.join("Resources/share/locale");
    if locale.is_dir() {
        // Startup, before any worker can read the environment.
        unsafe {
            std::env::set_var("PENGUIN_MAIL_LOCALE_DIR", locale);
        }
    }
    Ok(())
}
