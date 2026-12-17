mod cache;
mod config;
mod fs_source;
mod theme;
mod transfer;
mod ui;
mod updater;
mod worker;

use gpui::{
    App, Bounds, KeyBinding, Menu, MenuItem, SystemMenuType, WindowBounds, WindowOptions,
    prelude::*, px, size,
};

use crate::config::AppConfig;
use crate::ui::app::{
    CheckForUpdatesAction, CloseWindowAction, CopyAction, CutAction, DeleteAction, FilterAction,
    HideApp, HideOtherApps, MinimizeWindowAction, NewFolderAction, PasteAction, QuitApp,
    RefreshAction, RenameAction, ResetScaleAction, RustyMtpApp, SelectAllAction,
    SyncSelectedAction, ToggleAppearanceAction, ToggleHiddenAction, ToggleSidebarAction,
    ToggleThemeAction, ToggleTransfersAction, TransferSelectedAction, ZoomInAction,
    ZoomOutAction,
};

fn main() {
    let start_mock = std::env::args().any(|arg| arg == "--mock");
    let device_only = std::env::args().any(|arg| arg == "--device-only");
    let cfg = AppConfig::load();
    let initial_size = size(px(cfg.window_width), px(cfg.window_height));

    gpui_platform::application().run(move |cx: &mut App| {
        cx.on_action(|_: &QuitApp, cx| cx.quit());
        cx.on_action(|_: &HideApp, cx| cx.hide());
        cx.on_action(|_: &HideOtherApps, cx| cx.hide_other_apps());

        cx.bind_keys([
            KeyBinding::new("cmd-q", QuitApp, None),
            KeyBinding::new("cmd-h", HideApp, None),
            KeyBinding::new("cmd-alt-h", HideOtherApps, None),
            KeyBinding::new("cmd-w", CloseWindowAction, None),
            KeyBinding::new("cmd-m", MinimizeWindowAction, None),
            KeyBinding::new("cmd-n", NewFolderAction, None),
            KeyBinding::new("f2", RenameAction, None),
            KeyBinding::new("cmd-backspace", DeleteAction, None),
            KeyBinding::new("f5", TransferSelectedAction, None),
            KeyBinding::new("cmd-shift-c", TransferSelectedAction, None),
            KeyBinding::new("cmd-shift-s", SyncSelectedAction, None),
            KeyBinding::new("cmd-r", RefreshAction, None),
            KeyBinding::new("cmd-f", FilterAction, None),
            KeyBinding::new("cmd-a", SelectAllAction, None),
            KeyBinding::new("cmd-c", CopyAction, None),
            KeyBinding::new("cmd-x", CutAction, None),
            KeyBinding::new("cmd-v", PasteAction, None),
            KeyBinding::new("cmd-.", ToggleHiddenAction, None),
            KeyBinding::new("cmd-b", ToggleSidebarAction, None),
            KeyBinding::new("cmd-alt-s", ToggleSidebarAction, None),
            KeyBinding::new("cmd-t", ToggleTransfersAction, None),
            KeyBinding::new("cmd-,", ToggleAppearanceAction, None),
            KeyBinding::new("cmd-shift-t", ToggleThemeAction, None),
            KeyBinding::new("cmd-=", ZoomInAction, None),
            KeyBinding::new("cmd-+", ZoomInAction, None),
            KeyBinding::new("cmd--", ZoomOutAction, None),
            KeyBinding::new("cmd-0", ResetScaleAction, None),
        ]);

        cx.set_menus(vec![
            Menu {
                name: "rustyMTP".into(),
                items: vec![
                    MenuItem::action("Settings…", ToggleAppearanceAction),
                    MenuItem::action("Check for Updates…", CheckForUpdatesAction),
                    MenuItem::action("Cycle Theme (Auto/Dark/Light)", ToggleThemeAction),
                    MenuItem::separator(),
                    MenuItem::os_submenu("Services", SystemMenuType::Services),
                    MenuItem::separator(),
                    MenuItem::action("Hide rustyMTP", HideApp),
                    MenuItem::action("Hide Others", HideOtherApps),
                    MenuItem::separator(),
                    MenuItem::action("Quit rustyMTP", QuitApp),
                ],
                disabled: false,
            },
            Menu {
                name: "File".into(),
                items: vec![
                    MenuItem::action("New Folder", NewFolderAction),
                    MenuItem::action("Rename", RenameAction),
                    MenuItem::action("Delete", DeleteAction),
                    MenuItem::separator(),
                    MenuItem::action("Transfer Selected", TransferSelectedAction),
                    MenuItem::action("Sync Folder (Skip Same Size)", SyncSelectedAction),
                    MenuItem::separator(),
                    MenuItem::action("Refresh", RefreshAction),
                    MenuItem::action("Close Window", CloseWindowAction),
                ],
                disabled: false,
            },
            Menu {
                name: "Edit".into(),
                items: vec![
                    MenuItem::action("Cut", CutAction),
                    MenuItem::action("Copy", CopyAction),
                    MenuItem::action("Paste", PasteAction),
                    MenuItem::separator(),
                    MenuItem::action("Select All", SelectAllAction),
                    MenuItem::action("Filter Current Pane", FilterAction),
                ],
                disabled: false,
            },
            Menu {
                name: "View".into(),
                items: vec![
                    MenuItem::action("Toggle Places Sidebar", ToggleSidebarAction),
                    MenuItem::action("Toggle Hidden Files", ToggleHiddenAction),
                    MenuItem::action("Toggle Transfer Queue", ToggleTransfersAction),
                    MenuItem::separator(),
                    MenuItem::action("Zoom In", ZoomInAction),
                    MenuItem::action("Zoom Out", ZoomOutAction),
                    MenuItem::action("Reset Scale", ResetScaleAction),
                ],
                disabled: false,
            },
            Menu {
                name: "Window".into(),
                items: vec![
                    MenuItem::action("Minimize", MinimizeWindowAction),
                    MenuItem::action("Close", CloseWindowAction),
                ],
                disabled: false,
            },
        ]);

        let bounds = Bounds::centered(None, initial_size, cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(gpui::TitlebarOptions {
                    title: Some("rustyMTP".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            move |window, cx| {
                let view = cx.new(|cx| RustyMtpApp::new(start_mock, device_only, window, cx));
                let focus = view.read(cx).focus_handle.clone();
                window.focus(&focus, cx);
                view
            },
        )
        .detach_and_log_err(cx);

        cx.activate(true);
    });
}
