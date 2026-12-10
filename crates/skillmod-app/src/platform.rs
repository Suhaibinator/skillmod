//! Small platform queries GPUI 0.2.2 doesn't expose.

/// The system's Reduce motion setting (macOS: System Settings ▸
/// Accessibility ▸ Display ▸ Reduce motion). Read each time a pane motion
/// starts, so changing the setting applies at once. Elsewhere: false.
#[cfg(target_os = "macos")]
pub fn reduce_motion() -> bool {
    use objc2::msg_send;
    use objc2::runtime::{AnyClass, AnyObject, Bool};
    // SAFETY: `+[NSWorkspace sharedWorkspace]` and
    // `-[NSWorkspace accessibilityDisplayShouldReduceMotion]` (macOS 10.12+)
    // take no arguments, return a non-owned object and a BOOL, and are safe
    // to call from any thread.
    // Looked up by name, so a process without AppKit loaded reads false
    // instead of failing.
    let Some(class) = AnyClass::get(c"NSWorkspace") else {
        return false;
    };
    unsafe {
        let workspace: *mut AnyObject = msg_send![class, sharedWorkspace];
        match workspace.as_ref() {
            Some(w) => {
                let reduce: Bool = msg_send![w, accessibilityDisplayShouldReduceMotion];
                reduce.as_bool()
            }
            None => false,
        }
    }
}

/// See the macOS version.
#[cfg(not(target_os = "macos"))]
pub fn reduce_motion() -> bool {
    false
}

#[cfg(test)]
mod tests {
    #[test]
    fn reduce_motion_can_be_read() {
        // Whatever the machine's setting, reading it never fails.
        let _ = super::reduce_motion();
    }
}
