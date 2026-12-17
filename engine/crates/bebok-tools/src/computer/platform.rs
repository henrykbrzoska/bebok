//! Platform specifics of the computer-use tool.

pub use imp::unavailable_reason;

#[cfg(windows)]
mod imp {
    /// `Some(reason)` when this host has no interactive desktop to drive.
    pub fn unavailable_reason() -> Option<String> {
        None
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
mod imp {
    /// `Some(reason)` when this host has no interactive desktop to drive.
    pub fn unavailable_reason() -> Option<String> {
        let has = |k: &str| std::env::var_os(k).is_some_and(|v| !v.is_empty());
        if has("DISPLAY") || has("WAYLAND_DISPLAY") {
            None
        } else {
            Some("no graphical session (neither DISPLAY nor WAYLAND_DISPLAY is set)".into())
        }
    }
}

#[cfg(target_os = "macos")]
mod imp {
    /// `Some(reason)` when this host has no interactive desktop to drive.
    /// macOS needs the Screen Recording and Accessibility permissions; a
    /// missing one surfaces as a capture / input error instead.
    pub fn unavailable_reason() -> Option<String> {
        None
    }
}

#[cfg(not(any(windows, unix)))]
mod imp {
    pub fn unavailable_reason() -> Option<String> {
        Some("computer use is not supported on this platform".into())
    }
}
