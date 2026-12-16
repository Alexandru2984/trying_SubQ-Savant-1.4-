//! In-project accessibility assertion registry.
//!
//! GPUI's test platform does not expose the accesskit tree, so the controls we
//! mark accessible also record their role and label here during rendering.
//! Tests can then assert that every interactive control we build carries a
//! meaningful accessible name. This verifies our side of the contract; it does
//! not verify a screen reader's output.

use std::cell::RefCell;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessibleControl {
    pub selector: String,
    pub role: &'static str,
    pub label: String,
}

thread_local! {
    static CONTROLS: RefCell<Vec<AccessibleControl>> = const { RefCell::new(Vec::new()) };
}

/// Record one accessible control. Called from components while rendering.
pub fn record(selector: impl Into<String>, role: &'static str, label: impl Into<String>) {
    CONTROLS.with(|controls| {
        controls.borrow_mut().push(AccessibleControl {
            selector: selector.into(),
            role,
            label: label.into(),
        })
    });
}

/// Forget the previous frame.
pub fn clear() {
    CONTROLS.with(|controls| controls.borrow_mut().clear());
}

/// Controls recorded by the latest rendered frame on this thread.
pub fn snapshot() -> Vec<AccessibleControl> {
    CONTROLS.with(|controls| controls.borrow().clone())
}

#[cfg(test)]
pub fn find(selector: &str) -> Option<AccessibleControl> {
    snapshot()
        .into_iter()
        .find(|control| control.selector == selector)
}
