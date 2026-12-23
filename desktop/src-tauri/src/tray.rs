//! Windows system tray icon and context menu.
//!
//! Closing the main window hides it instead of exiting (see `gui::close_action`),
//! so the tray icon is how the window is restored — left click or the "Show
//! FutureOS" menu item — and the context menu's "Quit FutureOS" is the explicit
//! exit path (guarded by the same running-work confirmation as ⌘Q on macOS).
//! Labels follow the window's resolved UI language (see `native_dialog`).

use std::sync::{Mutex, PoisonError};

use tauri::menu::{MenuBuilder, MenuItem, MenuItemBuilder};
use tauri::tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use tauri::{App, AppHandle, Runtime, Wry};

/// Id of the tray icon in Tauri's tray registry.
pub const TRAY_ID: &str = "futureos-tray";
/// Menu item id for "Show FutureOS" → restore the main window.
pub const MENU_SHOW: &str = "tray-show";
/// Menu item id for "Quit FutureOS" → the guarded quit.
pub const MENU_QUIT: &str = "tray-quit";

const APP_NAME: &str = "FutureOS";

/// The tray menu items, kept so a language change can retitle the open menu
/// without rebuilding the tray icon.
#[derive(Clone)]
struct TrayMenuItems {
    show: MenuItem<Wry>,
    quit: MenuItem<Wry>,
}

static MENU_ITEMS: Mutex<Option<TrayMenuItems>> = Mutex::new(None);

/// What one tray menu item id does, split from the menu callback so the routing
/// table is testable without a live tray.
#[derive(Debug, PartialEq, Eq)]
pub enum TrayAction {
    Show,
    Quit,
    Unknown,
}

/// Route a tray menu item id; ids from elsewhere (e.g. the macOS app menu) are
/// ignored rather than misread.
pub fn tray_action(id: &str) -> TrayAction {
    match id {
        MENU_SHOW => TrayAction::Show,
        MENU_QUIT => TrayAction::Quit,
        _ => TrayAction::Unknown,
    }
}

/// Run one tray menu action against the app.
fn handle_menu_action<R: Runtime>(app: &AppHandle<R>, id: &str) {
    match tray_action(id) {
        TrayAction::Show => crate::gui::activate_main_window(app),
        TrayAction::Quit => crate::gui::request_user_quit(app),
        TrayAction::Unknown => {}
    }
}

/// A left click (release) or left double-click on the tray icon restores the main
/// window. Right click is left to the context menu; the left-click menu is
/// disabled in [`create`] so a restore click never opens the menu.
fn handle_tray_icon_event<R: Runtime>(tray: &TrayIcon<R>, event: TrayIconEvent) {
    if is_restore_event(&event) {
        crate::gui::activate_main_window(tray.app_handle());
    }
}

fn is_restore_event(event: &TrayIconEvent) -> bool {
    match event {
        TrayIconEvent::Click {
            button,
            button_state,
            ..
        } => restores_window_on_click(*button, *button_state),
        TrayIconEvent::DoubleClick { button, .. } => *button == MouseButton::Left,
        _ => false,
    }
}

/// The Windows tray-icon button state `Up` is the release (`WM_LBUTTONUP`); the
/// restore happens on left release so a press alone does not double-fire.
fn restores_window_on_click(button: MouseButton, button_state: MouseButtonState) -> bool {
    button == MouseButton::Left && button_state == MouseButtonState::Up
}

/// Retitle the tray menu for the language the window is now showing.
///
/// The tray is created before the webview loads, so its first labels are
/// English until the window registers a language through `set_ui_language`.
pub fn sync_language(locale: crate::native_dialog::Locale) {
    let items = {
        let guard = MENU_ITEMS.lock().unwrap_or_else(PoisonError::into_inner);
        guard.clone()
    };
    let Some(items) = items else {
        return;
    };
    let labels = crate::native_dialog::tray_labels(locale);
    if let Err(error) = items.show.set_text(&labels.show) {
        tracing::warn!(event = "tray", error = %error, "tray show item could not be retitled");
    }
    if let Err(error) = items.quit.set_text(&labels.quit) {
        tracing::warn!(event = "tray", error = %error, "tray quit item could not be retitled");
    }
}

/// Create the FutureOS tray icon and its context menu on the running app.
///
/// Tauri's resource table owns the returned icon (its `register` clones it into
/// the table), so dropping the handle does not remove the tray icon.
pub fn create(app: &App<Wry>) -> tauri::Result<()> {
    let labels = crate::native_dialog::tray_labels(crate::native_dialog::locale());
    let show = MenuItemBuilder::with_id(MENU_SHOW, &labels.show).build(app)?;
    let quit = MenuItemBuilder::with_id(MENU_QUIT, &labels.quit).build(app)?;
    let menu = MenuBuilder::new(app)
        .item(&show)
        .separator()
        .item(&quit)
        .build()?;

    let mut builder = TrayIconBuilder::with_id(TRAY_ID)
        .menu(&menu)
        .tooltip(APP_NAME)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| handle_menu_action(app, event.id().as_ref()))
        .on_tray_icon_event(handle_tray_icon_event);
    if let Some(icon) = app.default_window_icon().cloned() {
        builder = builder.icon(icon);
    }
    builder.build(app)?;
    *MENU_ITEMS.lock().unwrap_or_else(PoisonError::into_inner) = Some(TrayMenuItems { show, quit });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_menu_items_route_to_show_and_quit_only() {
        assert_eq!(
            tray_action(MENU_SHOW),
            TrayAction::Show,
            "\"Show FutureOS\" must restore the main window"
        );
        assert_eq!(
            tray_action(MENU_QUIT),
            TrayAction::Quit,
            "\"Quit FutureOS\" must run the guarded quit"
        );
        assert_eq!(
            tray_action("about"),
            TrayAction::Unknown,
            "an unrelated menu id must be ignored"
        );
    }

    #[test]
    fn a_left_click_release_restores_the_window_and_other_clicks_do_not() {
        assert!(
            restores_window_on_click(MouseButton::Left, MouseButtonState::Up),
            "releasing the left button on the tray icon must restore the main window"
        );
        assert!(
            !restores_window_on_click(MouseButton::Left, MouseButtonState::Down),
            "pressing the left button must not restore the window yet"
        );
        assert!(
            !restores_window_on_click(MouseButton::Right, MouseButtonState::Up),
            "the right button opens the context menu, not the window"
        );
        assert!(
            !restores_window_on_click(MouseButton::Middle, MouseButtonState::Up),
            "the middle button must be ignored"
        );
    }
}
