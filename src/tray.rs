//! Tray actions and their effects, independent of the D-Bus adapter.
//!
//! The StatusNotifierItem service is opt-in. Nothing here starts a background
//! process or touches desktop settings.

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

#[cfg(test)]
mod tests {
    use super::*;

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
}
