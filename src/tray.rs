//! Tray menu and action model, independent of the D-Bus adapter.
//!
//! The StatusNotifierItem service is opt-in; this model defines the entries it
//! exposes and how actions change application-level state. Nothing here starts
//! a background process or touches desktop settings.

/// Action requested from the tray.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    Open,
    Pause,
    Resume,
    MinimizeToTray,
    Exit,
    /// The tray service could not register; the application keeps running.
    Unavailable,
}

/// One menu entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrayEntry {
    pub action: TrayAction,
    pub label_key: &'static str,
    pub enabled: bool,
}

/// Effect of one tray action, independent of GPUI window calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayEffect {
    /// Set monitoring paused to this value.
    SetPaused(bool),
    /// Bring the application windows forward.
    Activate,
    /// Explicitly minimize to the tray.
    Minimize,
    Quit,
    /// The tray service failed; the application keeps running.
    None,
}

/// Map an action (and current monitoring state) to its effect.
pub fn effect(action: TrayAction, paused: bool) -> TrayEffect {
    match action {
        TrayAction::Open => TrayEffect::Activate,
        TrayAction::Pause => TrayEffect::SetPaused(true),
        TrayAction::Resume => TrayEffect::SetPaused(false),
        TrayAction::MinimizeToTray => TrayEffect::Minimize,
        TrayAction::Exit => TrayEffect::Quit,
        TrayAction::Unavailable => TrayEffect::None,
    }
    .with_current(action, paused)
}

impl TrayEffect {
    /// Pause/Resume are idempotent with respect to the current state.
    fn with_current(self, action: TrayAction, paused: bool) -> Self {
        match (action, paused) {
            (TrayAction::Pause, true) | (TrayAction::Resume, false) => TrayEffect::None,
            _ => self,
        }
    }
}

/// Observed state used to build the menu.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TrayModel {
    pub paused: bool,
    pub minimize_to_tray: bool,
}

impl TrayModel {
    pub fn new() -> Self {
        Self::default()
    }

    /// Ordered entries: Open, Pause/Resume, Minimize to tray, Exit.
    pub fn entries(&self) -> Vec<TrayEntry> {
        vec![
            TrayEntry {
                action: TrayAction::Open,
                label_key: "tray.open",
                enabled: true,
            },
            if self.paused {
                TrayEntry {
                    action: TrayAction::Resume,
                    label_key: "tray.resume",
                    enabled: true,
                }
            } else {
                TrayEntry {
                    action: TrayAction::Pause,
                    label_key: "tray.pause",
                    enabled: true,
                }
            },
            TrayEntry {
                action: TrayAction::MinimizeToTray,
                label_key: if self.minimize_to_tray {
                    "tray.minimized"
                } else {
                    "tray.minimize"
                },
                // Explicit, one-way opt-in for this window session.
                enabled: !self.minimize_to_tray,
            },
            TrayEntry {
                action: TrayAction::Exit,
                label_key: "tray.exit",
                enabled: true,
            },
        ]
    }

    /// Update local state for actions the model owns.
    pub fn apply(&mut self, action: TrayAction) {
        match action {
            TrayAction::Pause => self.paused = true,
            TrayAction::Resume => self.paused = false,
            TrayAction::MinimizeToTray => self.minimize_to_tray = true,
            TrayAction::Open | TrayAction::Exit | TrayAction::Unavailable => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_reflects_monitoring_state() {
        let mut model = TrayModel::new();
        let entries = model.entries();
        assert_eq!(entries.len(), 4);
        assert_eq!(entries[0].action, TrayAction::Open);
        assert_eq!(entries[1].action, TrayAction::Pause);
        assert_eq!(entries[3].action, TrayAction::Exit);
        assert!(entries.iter().all(|entry| entry.enabled));

        model.apply(TrayAction::Pause);
        assert!(model.paused);
        assert_eq!(model.entries()[1].action, TrayAction::Resume);
        assert_eq!(model.entries()[1].label_key, "tray.resume");
        model.apply(TrayAction::Resume);
        assert!(!model.paused);
        assert_eq!(model.entries()[1].action, TrayAction::Pause);
    }

    #[test]
    fn action_effects_are_explicit_and_idempotent() {
        assert_eq!(effect(TrayAction::Open, false), TrayEffect::Activate);
        assert_eq!(
            effect(TrayAction::Pause, false),
            TrayEffect::SetPaused(true)
        );
        assert_eq!(
            effect(TrayAction::Resume, true),
            TrayEffect::SetPaused(false)
        );
        assert_eq!(effect(TrayAction::Pause, true), TrayEffect::None);
        assert_eq!(effect(TrayAction::Resume, false), TrayEffect::None);
        assert_eq!(
            effect(TrayAction::MinimizeToTray, false),
            TrayEffect::Minimize
        );
        assert_eq!(effect(TrayAction::Exit, false), TrayEffect::Quit);
        assert_eq!(effect(TrayAction::Unavailable, false), TrayEffect::None);
    }

    #[test]
    fn minimize_to_tray_is_explicit_and_one_way() {
        let mut model = TrayModel::new();
        assert!(!model.minimize_to_tray);
        let entry = model
            .entries()
            .into_iter()
            .find(|entry| entry.action == TrayAction::MinimizeToTray)
            .unwrap();
        assert!(entry.enabled);
        model.apply(TrayAction::MinimizeToTray);
        assert!(model.minimize_to_tray);
        let entry = model
            .entries()
            .into_iter()
            .find(|entry| entry.action == TrayAction::MinimizeToTray)
            .unwrap();
        assert!(!entry.enabled, "already minimized");
        // Opening or exiting does not silently re-enable it.
        model.apply(TrayAction::Open);
        model.apply(TrayAction::Exit);
        assert!(model.minimize_to_tray);
    }
}
