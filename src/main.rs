//! Goviaty: Govee lights that follow the screen.
//!
//! One program, two processes: the background one (this file, `engine`) sits in
//! the tray and does the work. The settings window (`window`) is started when
//! needed, so it uses nothing while it is closed.
#![windows_subsystem = "windows"]

mod capture;
mod config;
mod engine;
mod home_assistant;
mod lights;
mod link;
mod system;
mod window;

use engine::Engine;
use std::sync::Arc;
use tray_icon::{
    Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent,
    menu::{CheckMenuItem, Menu, MenuEvent, MenuItem},
};
use windows::Win32::UI::WindowsAndMessaging::{DispatchMessageW, GetMessageW, MSG, SetTimer, TranslateMessage};

fn main() {
    let argument = std::env::args().nth(1).unwrap_or_default();
    if argument == "--window" {
        return window::run();
    }
    match link::listen() {
        Ok(socket) => {
            if argument != "--background" {
                open_window();
            }
            run_background(socket);
        }
        // Already running: just show the window.
        Err(_) => open_window(),
    }
}

fn open_window() {
    if window::bring_to_front() {
        return;
    }
    if let Ok(program) = std::env::current_exe() {
        let _ = std::process::Command::new(program).arg("--window").spawn();
    }
}

fn run_background(socket: std::net::UdpSocket) {
    system::watch_display();
    if system::starts_with_windows() {
        system::start_with_windows(true);
    }
    let engine = Arc::new(Engine::start(config::Config::load()));
    let server = Arc::downgrade(&engine);
    std::thread::spawn(move || link::serve(socket, server));

    let settings = MenuItem::new("Open Goviaty", true, None);
    let follow = CheckMenuItem::new("Follow the screen", true, engine.config().on, None);
    let quit = MenuItem::new("Quit", true, None);
    let menu = Menu::with_items(&[&settings, &follow, &quit]);
    let icon = Icon::from_resource(1, None);
    let (Ok(menu), Ok(icon)) = (menu, icon) else { return };
    let tray = TrayIconBuilder::new().with_tooltip("Goviaty").with_icon(icon).with_menu(Box::new(menu)).with_menu_on_left_click(false).build();

    unsafe {
        // Once a second: show in the menu what was switched in the window.
        SetTimer(None, 0, 1000, None);
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
            while let Ok(event) = TrayIconEvent::receiver().try_recv() {
                if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event {
                    open_window();
                }
            }
            while let Ok(event) = MenuEvent::receiver().try_recv() {
                if event.id == *settings.id() {
                    open_window();
                } else if event.id == *follow.id() {
                    let mut config = engine.config();
                    if !config.is_set_up() {
                        open_window();
                    } else {
                        config.on = !config.on;
                        let _ = config.save();
                        engine.set_config(config);
                    }
                } else if event.id == *quit.id() {
                    drop(tray);
                    // Dropping the engine lets go of the lights.
                    return;
                }
            }
            let on = engine.config().on;
            if follow.is_checked() != on {
                follow.set_checked(on);
            }
        }
    }
}
