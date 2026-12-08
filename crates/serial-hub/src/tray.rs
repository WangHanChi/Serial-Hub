//! Tray icon (spec §8, Windows and macOS): show window, the state of each board, quit.
//! Linux has no tray; closing the window asks the user instead (D3).

use std::sync::Arc;

use crossbeam_channel::{Receiver, Sender};
use hub_core::hub::Hub;
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

/// What the user did in the tray.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    Show,
    Quit,
}

pub struct Tray {
    _icon: TrayIcon,
    menu: Menu,
    /// Board states (menu items that cannot be clicked), inserted after `BOARDS_AT`.
    boards: Vec<(MenuItem, String)>,
    actions: Receiver<TrayAction>,
}

/// Where board states start in the menu: after "Show window" and a separator.
const BOARDS_AT: usize = 2;

impl Tray {
    /// Creates the tray icon; `wake` wakes the event loop on events. Call it on the main thread
    /// after the event loop has started.
    pub fn new(wake: impl Fn() + Send + Sync + 'static) -> anyhow::Result<Self> {
        let show = MenuItem::new("Show window", true, None);
        let quit = MenuItem::new("Quit Serial Hub", true, None);
        let menu = Menu::new();
        menu.append_items(&[
            &show,
            &PredefinedMenuItem::separator(),
            &PredefinedMenuItem::separator(),
            &quit,
        ])?;

        let (tx, actions) = crossbeam_channel::unbounded();
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(wake);
        let send = {
            let wake = wake.clone();
            move |tx: &Sender<TrayAction>, a| {
                let _ = tx.send(a);
                wake();
            }
        };
        let ids = (show.id().clone(), quit.id().clone());
        let (tx2, send2) = (tx.clone(), send.clone());
        MenuEvent::set_event_handler(Some(Arc::new(move |e: MenuEvent| {
            let a = if e.id == ids.0 {
                TrayAction::Show
            } else if e.id == ids.1 {
                TrayAction::Quit
            } else {
                return;
            };
            send2(&tx2, a);
        })));
        // Left click brings the window back; right click opens the menu
        TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = e
            {
                send(&tx, TrayAction::Show);
            }
        }));

        let builder = TrayIconBuilder::new()
            .with_menu(Box::new(menu.clone()))
            .with_menu_on_left_click(false)
            .with_tooltip("Serial Hub");
        // The macOS menu bar uses a template icon the system tints for light/dark; Windows uses
        // the colored icon
        #[cfg(target_os = "macos")]
        let builder = {
            const SIZE: u32 = 36;
            let rgba = crate::icon::rgba(SIZE, crate::icon::Style::Template);
            builder.with_icon_templated(tray_icon::Icon::from_rgba(rgba, SIZE, SIZE)?)
        };
        #[cfg(not(target_os = "macos"))]
        let builder = {
            const SIZE: u32 = 32;
            let rgba = crate::icon::rgba(SIZE, crate::icon::Style::App);
            builder.with_icon(tray_icon::Icon::from_rgba(rgba, SIZE, SIZE)?)
        };
        let tray = builder.build()?;
        Ok(Self { _icon: tray, menu, boards: Vec::new(), actions })
    }

    /// Takes what the user did in the tray.
    pub fn actions(&self) -> Vec<TrayAction> {
        self.actions.try_iter().collect()
    }

    /// Brings the menu in line with the current state (updating only what changed).
    pub fn refresh(&mut self, hub: &Hub) {
        let want: Vec<String> = hub
            .boards()
            .iter()
            .map(|b| {
                let st = b.state();
                let text = match &st {
                    hub_core::board::PortState::Open { .. } => "connected".to_string(),
                    other => other.label(),
                };
                format!("{}: {text}", b.name())
            })
            .collect();
        let want = if want.is_empty() { vec!["No boards yet".to_string()] } else { want };
        if want.len() != self.boards.len() {
            for (item, _) in self.boards.drain(..) {
                let _ = self.menu.remove(&item);
            }
            for (i, text) in want.iter().enumerate() {
                let item = MenuItem::new(text, false, None);
                let _ = self.menu.insert(&item, BOARDS_AT + i);
                self.boards.push((item, text.clone()));
            }
        } else {
            for ((item, shown), text) in self.boards.iter_mut().zip(&want) {
                if shown != text {
                    item.set_text(text);
                    *shown = text.clone();
                }
            }
        }
    }
}
