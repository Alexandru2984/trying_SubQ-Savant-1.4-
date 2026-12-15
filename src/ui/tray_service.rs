//! Opt-in StatusNotifierItem tray service.
//!
//! The service runs on its own thread and only forwards menu actions through a
//! channel; it never touches hardware, the database or GPUI state directly.

use std::sync::mpsc::Sender;

use hardwarescope::tray::TrayAction;
use ksni::TrayMethods as _;

pub struct HardwareScopeTray {
    sender: Sender<TrayAction>,
    paused: bool,
}

impl ksni::Tray for HardwareScopeTray {
    fn id(&self) -> String {
        "hardwarescope".to_string()
    }

    fn title(&self) -> String {
        "HardwareScope".to_string()
    }

    fn icon_name(&self) -> String {
        "utilities-system-monitor".to_string()
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::*;
        vec![
            StandardItem {
                label: "Open HardwareScope".to_string(),
                activate: Box::new(|this: &mut Self| {
                    let _ = this.sender.send(TrayAction::Open);
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: if self.paused {
                    "Resume monitoring".to_string()
                } else {
                    "Pause monitoring".to_string()
                },
                activate: Box::new(|this: &mut Self| {
                    let action = if this.paused {
                        TrayAction::Resume
                    } else {
                        TrayAction::Pause
                    };
                    this.paused = !this.paused;
                    let _ = this.sender.send(action);
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Minimize to tray".to_string(),
                activate: Box::new(|this: &mut Self| {
                    let _ = this.sender.send(TrayAction::MinimizeToTray);
                }),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Exit".to_string(),
                activate: Box::new(|this: &mut Self| {
                    let _ = this.sender.send(TrayAction::Exit);
                }),
                ..Default::default()
            }
            .into(),
        ]
    }
}

/// Start the tray on a dedicated thread. Returns once the thread is created;
/// registration errors are reported on the app's status line by the caller's
/// channel when possible, and never crash the application.
pub fn start(sender: Sender<TrayAction>) -> Result<(), String> {
    std::thread::Builder::new()
        .name("hardwarescope-tray".to_string())
        .spawn(move || {
            let tray = HardwareScopeTray {
                sender: sender.clone(),
                paused: false,
            };
            match pollster::block_on(tray.spawn()) {
                Ok(_handle) => {
                    // Keep the handle (and thus the service) alive for the
                    // lifetime of the process.
                    loop {
                        std::thread::park();
                    }
                }
                Err(error) => {
                    // Never exit the application because the tray failed.
                    let _ = sender.send(TrayAction::Unavailable);
                    eprintln!("tray service unavailable: {error}");
                }
            }
        })
        .map(|_| ())
        .map_err(|error| error.to_string())
}
