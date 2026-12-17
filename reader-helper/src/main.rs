//! The helper binary: one GTK 3 window holding one WebKitGTK 4.1 view,
//! answering render requests from stdin, one line of JSON at a time.
//!
//! Requests are handled in order on the GTK thread. A render loads the
//! page, runs the find marks when the shell asked for them, measures
//! the page, resizes the view to the measured height, snapshots the
//! whole view to a PNG and answers with the picture, its pixel size,
//! the page's links and their places. The window is never decorated
//! and, under the Xvfb the shell drives it on, never seen by a person.

#[cfg(target_os = "linux")]
mod render;

fn main() {
    #[cfg(target_os = "linux")]
    render::main();
    #[cfg(not(target_os = "linux"))]
    {
        eprintln!("penguin-mail-reader-helper only runs on Linux");
        std::process::exit(2);
    }
}
