//! Drives the GPUI shell from the scripts `crate::drive` reads, on
//! macOS debug builds. The steps run on the UI thread through the
//! foreground executor, so AppKit takes them as it would real input;
//! the steps only the GTK window answers are refused.

use gpui_kit::App;

use crate::drive::{Step, run_steps, script_from_env};

/// Starts the script `PENGUIN_MAIL_DRIVE` names, if it names one, once
/// the first window is up. Pauses wait on background timers; every step
/// itself runs on the UI thread.
pub fn from_env(cx: &mut App) {
    let Some((steps, shots)) = script_from_env() else {
        return;
    };
    // Both executors come back borrowed; the spawned steps outlive this
    // call, so they take cloned handles.
    let sleeps = cx.background_executor().clone();
    let foreground = cx.foreground_executor().clone();
    foreground
        .spawn(async move {
            run_steps(steps, shots, move |wait| sleeps.timer(wait), refuse).await;
        })
        .detach();
}

/// The steps only the GTK window answers have no GPUI shape yet.
async fn refuse(step: Step) {
    let name = match step {
        Step::Action(_) => "action",
        Step::CheckMenu => "check-menu",
        Step::CheckWeb(_) => "check-web",
        other => {
            eprintln!("drive: {other:?} is no GTK step");
            return;
        }
    };
    eprintln!("drive: {name} needs the GTK window");
}
