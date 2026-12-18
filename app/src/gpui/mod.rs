//! The GPUI shell, the app's default window. It opens the same store
//! through the bridge and shows one window.

mod body;
mod bridge;
mod calendar;
mod contacts;
mod editor;
mod month;

/// One demo core at a time in tests: every core makes and sweeps a demo
/// folder, and two starting together can sweep each other's.
#[cfg(test)]
pub(crate) static DEMO_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
#[cfg(all(any(target_os = "macos", target_os = "linux"), debug_assertions))]
mod drive;
mod find;
#[cfg(target_os = "linux")]
mod helper;
#[cfg(target_os = "macos")]
mod inline;
mod shell;

// The kit's icons, plus the icons the shell draws that the default bundle
// leaves out, so none of them logs a missing asset on every frame.
gpui_kit::assets::icon_assets!(
    OwnIcons,
    [
        Link, Archive, Lock, Mail, Pencil, Tag, Trash, Users, X,
        CircleQuestionMark, Clock, MapPin, Paperclip, FileSpreadsheet,
        FileImage, Video, Music, Reply, ReplyAll, Forward, OctagonAlert,
        AlarmClockOff, AlarmClock, MailOpen, FlagOff, Flag, Ban, Eye,
        Printer, ALargeSmall, Send, VolumeX, Mails, TriangleAlert,
        CalendarClock, FolderSearch,
    ]
);

/// What the shell's icons come from.
struct IconAssets;

impl gpui_kit::AssetSource for IconAssets {
    fn load(
        &self,
        path: &str,
    ) -> gpui_kit::Result<Option<std::borrow::Cow<'static, [u8]>>> {
        if let Some(bytes) = OwnIcons.load(path)? {
            return Ok(Some(bytes));
        }
        gpui_kit::assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> gpui_kit::Result<Vec<gpui_kit::SharedString>> {
        let mut paths = gpui_kit::assets::Assets.list(path)?;
        paths.extend(OwnIcons.list(path)?);
        paths.sort();
        paths.dedup();
        Ok(paths)
    }
}
use std::sync::Arc;

use anyhow::Result;
use gpui_kit::AppContext;
use mailrs_domain::translate::gettext;

#[cfg(any(target_os = "macos", test))]
/// The macOS menu bar. Edit reuses the kit input actions, so the
/// platform enables an item only while a text field holds focus and
/// the item's key equivalent is the binding the kit already made for
/// that action. Window is named as GPUI's macOS platform expects, so
/// it also becomes the application's Windows menu.
fn app_menus() -> Vec<gpui_kit::Menu> {
    use gpui_kit::component::input::{Copy, Cut, Paste, Redo, SelectAll, Undo};
    vec![
        gpui_kit::Menu::new("Penguin Mail").items([
            gpui_kit::MenuItem::action(gettext("About Penguin Mail"), shell::ShowAbout),
            gpui_kit::MenuItem::separator(),
            gpui_kit::MenuItem::action(gettext("Preferences…"), shell::OpenPreferences),
            gpui_kit::MenuItem::separator(),
            gpui_kit::MenuItem::action(gettext("Quit Penguin Mail"), shell::QuitApp),
        ]),
        gpui_kit::Menu::new(gettext("Edit")).items([
            gpui_kit::MenuItem::action(gettext("Undo"), Undo),
            gpui_kit::MenuItem::action(gettext("Redo"), Redo),
            gpui_kit::MenuItem::separator(),
            gpui_kit::MenuItem::action(gettext("Cut"), Cut),
            gpui_kit::MenuItem::action(gettext("Copy"), Copy),
            gpui_kit::MenuItem::action(gettext("Paste"), Paste),
            gpui_kit::MenuItem::action(gettext("Select All"), SelectAll),
        ]),
        gpui_kit::Menu::new(gettext("Window")).items([
            gpui_kit::MenuItem::action(gettext("Minimize"), shell::MinimizeWindow),
            gpui_kit::MenuItem::action(gettext("Zoom"), shell::ZoomWindow),
            gpui_kit::MenuItem::separator(),
            gpui_kit::MenuItem::action(gettext("Close Window"), shell::CloseWindow),
        ]),
        gpui_kit::Menu::new(gettext("Help")).items([
            gpui_kit::MenuItem::action(
                gettext("Keyboard Shortcuts"),
                shell::ShowKeyboardShortcuts,
            ),
        ]),
    ]
}

/// Opens the store and runs the GPUI shell to its windows closing.
///
/// # Errors
///
/// Returns what [`bridge::Bridge::open`] refused: a held store lock, a store
/// that cannot open or migrate, or a demo that cannot seed.
pub fn run(
    demo: bool,
    background: bool,
    compose: Option<String>,
    mail_file: Option<std::path::PathBuf>,
    calendar_file: Option<std::path::PathBuf>,
) -> Result<()> {
    let bridge = Arc::new(bridge::Bridge::open(demo)?);
    // Without the kit's assets every icon draws blank, which leaves an
    // icon-only control (the reader's ⋯ menu) with nothing to hit.
    gpui_kit::application()
        .with_assets(IconAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            cx.bind_keys([
                gpui_kit::KeyBinding::new(
                    "tab",
                    shell::CalendarFocusNext,
                    Some("Calendar"),
                ),
                gpui_kit::KeyBinding::new(
                    "shift-tab",
                    shell::CalendarFocusPrev,
                    Some("Calendar"),
                ),
            ]);
            // The menu bar exists only where the platform shows one.
            // Its key equivalents come from these bindings (and the
            // kit's input bindings, made by `init` above), so the
            // bindings go in before the menus are set. Close Window
            // carries no binding on purpose: Cmd+W keeps the shell's
            // rule that it closes only a detached window, while the
            // menu item still closes whichever window is active.
            #[cfg(target_os = "macos")]
            {
                cx.bind_keys([
                    gpui_kit::KeyBinding::new("cmd-,", shell::OpenPreferences, None),
                    gpui_kit::KeyBinding::new("cmd-q", shell::QuitApp, None),
                    gpui_kit::KeyBinding::new("cmd-m", shell::MinimizeWindow, None),
                ]);
                cx.on_action(|_: &shell::QuitApp, cx| cx.quit());
                cx.on_action(|_: &shell::MinimizeWindow, cx| {
                    if let Some(window) = cx.active_window() {
                        let _ = window.update(cx, |_, window, _| window.minimize_window());
                    }
                });
                cx.on_action(|_: &shell::ZoomWindow, cx| {
                    if let Some(window) = cx.active_window() {
                        let _ = window.update(cx, |_, window, _| window.zoom_window());
                    }
                });
                cx.on_action(|_: &shell::CloseWindow, cx| {
                    if let Some(window) = cx.active_window() {
                        let _ = window.update(cx, |_, window, _| window.remove_window());
                    }
                });
                cx.set_menus(app_menus());
            }
            let settings = bridge.settings();
            crate::locale_time::set_week_start_setting(settings.week_start);
            crate::clock_format::set_preference(settings.calendar_clock);
            // Follow the saved Style setting, or the desktop's appearance
            // when it follows the system, the way GTK's Adwaita does: the
            // shell's own chrome and the reader's pages agree on light or
            // dark, instead of a light window around dark mail.
            let system = match cx.window_appearance() {
                gpui_kit::WindowAppearance::Dark | gpui_kit::WindowAppearance::VibrantDark => {
                    gpui_kit::component::theme::ThemeMode::Dark
                }
                _ => gpui_kit::component::theme::ThemeMode::Light,
            };
            let mode = match settings.color_scheme {
                crate::settings::ColorScheme::Light => {
                    gpui_kit::component::theme::ThemeMode::Light
                }
                crate::settings::ColorScheme::Dark => {
                    gpui_kit::component::theme::ThemeMode::Dark
                }
                crate::settings::ColorScheme::System => system,
            };
            gpui_kit::component::theme::Theme::change(mode, None, cx);
            // An app that never activates draws its first frames and then
            // no more: AppKit pauses the display link for inactive windows.
            if !background {
                cx.activate(true);
            }
            // The driver finds the window by this title; GTK names its own
            // the same way, and says when the window is the demo.
            let title = if bridge.demo() {
                gettext("Penguin Mail (Demo)")
            } else {
                gettext("Penguin Mail")
            };
            let options = gpui_kit::WindowOptions {
                titlebar: Some(gpui_kit::TitlebarOptions {
                    title: Some(title.into()),
                    ..Default::default()
                }),
                focus: !background,
                show: !background,
                ..Default::default()
            };
            let opened = gpui_kit::open_window(
                options,
                cx,
                {
                    let bridge = Arc::clone(&bridge);
                    move |_, cx| {
                        cx.new(move |cx| {
                            let mut shell = shell::MailShell::new(bridge, cx);
                            if background {
                                shell.start_hidden(cx);
                            }
                            shell
                        })
                    }
                },
            );
            // The window opens as a task now, so what follows it waits
            // for that task: a command-line composer, a calendar file
            // handed over by the desktop, and a mail file the window
            // beside it.
            let bridge = Arc::clone(&bridge);
            cx.spawn(async move |cx| {
                let (_window, shell_entity) = match opened.await {
                    Ok(opened) => opened,
                    Err(err) => {
                        tracing::error!("could not open the GPUI window: {err}");
                        return;
                    }
                };
                if let Some(to) = compose {
                    shell_entity.update(cx, |shell, cx| {
                        shell.compose_from_cli(to, cx);
                    });
                }
                if let Some(path) = &calendar_file {
                    let path = path.clone();
                    shell_entity.update(cx, |shell, cx| {
                        shell.open_calendar_path(path, cx);
                    });
                }
                if let Some(path) = &mail_file
                    && let Ok(bytes) = crate::ui::eml_file::read_message(path)
                {
                    let fallback = path
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned());
                    let path = path.clone();
                    if let Err(err) = cx.update(|cx| {
                        shell::open_loose_window(
                            &bytes,
                            fallback,
                            Arc::clone(&bridge),
                            Some(shell_entity.downgrade()),
                            path,
                            cx,
                        )
                    }) {
                        tracing::error!(error = %err, "could not open the mail file");
                    }
                }
            })
            .detach();
            #[cfg(all(
                any(target_os = "macos", target_os = "linux"),
                debug_assertions
            ))]
            drive::from_env(cx);
        });
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::any::TypeId;

    fn action_ids(menu: &gpui_kit::Menu) -> Vec<TypeId> {
        menu.items
            .iter()
            .filter_map(|item| match item {
                gpui_kit::MenuItem::Action { action, .. } => {
                    Some(action.as_ref().as_any().type_id())
                }
                _ => None,
            })
            .collect()
    }

    /// The menu bar carries the actions the shell answers: About,
    /// Preferences and Quit on the app menu, the kit input actions on
    /// Edit, the window trio, and Keyboard Shortcuts under Help.
    #[test]
    fn app_menus_carry_the_shell_actions() {
        use gpui_kit::component::input::{Copy, Cut, Paste, Redo, SelectAll, Undo};

        let menus = super::app_menus();
        assert_eq!(menus.len(), 4);
        assert_eq!(menus[0].name.as_ref(), "Penguin Mail");
        assert_eq!(
            action_ids(&menus[0]),
            [
                TypeId::of::<super::shell::ShowAbout>(),
                TypeId::of::<super::shell::OpenPreferences>(),
                TypeId::of::<super::shell::QuitApp>(),
            ]
        );
        assert_eq!(
            action_ids(&menus[1]),
            [
                TypeId::of::<Undo>(),
                TypeId::of::<Redo>(),
                TypeId::of::<Cut>(),
                TypeId::of::<Copy>(),
                TypeId::of::<Paste>(),
                TypeId::of::<SelectAll>(),
            ]
        );
        assert_eq!(
            action_ids(&menus[2]),
            [
                TypeId::of::<super::shell::MinimizeWindow>(),
                TypeId::of::<super::shell::ZoomWindow>(),
                TypeId::of::<super::shell::CloseWindow>(),
            ]
        );
        assert_eq!(
            action_ids(&menus[3]),
            [TypeId::of::<super::shell::ShowKeyboardShortcuts>()]
        );
    }
}
