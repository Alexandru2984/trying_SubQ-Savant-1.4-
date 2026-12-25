//! Opt-in StatusNotifierItem tray service.
//!
//! The service runs on its own thread and only forwards menu actions through a
//! channel; it never touches hardware, the database or GPUI state directly.

use std::sync::mpsc::Sender;

use hardwarescope::config::Language;
use hardwarescope::i18n::t;
use hardwarescope::tray::TrayAction;
use ksni::blocking::TrayMethods as _;

pub struct HardwareScopeTray {
    sender: Sender<TrayAction>,
    paused: bool,
    /// Language at the time the tray was started.
    language: Language,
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
                label: t(self.language, "tray.menu.open").to_string(),
                activate: Box::new(|this: &mut Self| {
                    let _ = this.sender.send(TrayAction::Open);
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: if self.paused {
                    t(self.language, "tray.menu.resume").to_string()
                } else {
                    t(self.language, "tray.menu.pause").to_string()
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
                label: t(self.language, "tray.menu.minimize").to_string(),
                activate: Box::new(|this: &mut Self| {
                    let _ = this.sender.send(TrayAction::MinimizeToTray);
                }),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: t(self.language, "tray.menu.exit").to_string(),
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
pub fn start(sender: Sender<TrayAction>, language: Language) -> Result<(), String> {
    std::thread::Builder::new()
        .name("hardwarescope-tray".to_string())
        .spawn(move || {
            let tray = HardwareScopeTray {
                sender: sender.clone(),
                paused: false,
                language,
            };
            match tray.spawn() {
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

#[cfg(test)]
mod tests {
    use super::*;
    use ksni::Tray as _;
    use std::sync::mpsc::channel;

    fn standard_items(
        tray: &HardwareScopeTray,
    ) -> Vec<ksni::menu::StandardItem<HardwareScopeTray>> {
        tray.menu()
            .into_iter()
            .filter_map(|item| match item {
                ksni::MenuItem::Standard(item) => Some(item),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn menu_callbacks_emit_the_expected_actions() {
        let (sender, receiver) = channel();
        let mut tray = HardwareScopeTray {
            sender,
            paused: false,
            language: Language::Romanian,
        };
        for item in standard_items(&tray) {
            (item.activate)(&mut tray);
        }
        let actions: Vec<TrayAction> = receiver.try_iter().collect();
        assert_eq!(
            actions,
            vec![
                TrayAction::Open,
                TrayAction::Pause,
                TrayAction::MinimizeToTray,
                TrayAction::Exit
            ]
        );
        assert!(tray.paused, "the pause callback updates the menu state");

        // The next menu offers Resume and its callback emits that action.
        let items = standard_items(&tray);
        (items[1].activate)(&mut tray);
        assert_eq!(
            receiver.try_iter().collect::<Vec<_>>(),
            vec![TrayAction::Resume]
        );
        assert!(!tray.paused);
    }
}
