//! Glint native helper.
//!
//! The platform-neutral half lives here: the JSON protocol, the tool dispatch
//! table, scope state, approval state, cursor themes, and the coordinate model.
//! Each platform supplies the same small set of primitives behind one trait.
//!
//! Why Rust: the same code has to drive macOS and Windows, and both expose C
//! APIs. Swift is only comfortable on one of them.

pub mod access;
pub mod cursor;
pub mod dispatch;
pub mod keys;
pub mod png;
pub mod params;
pub mod platform;
pub mod protocol;
pub mod render;
pub mod scope;
pub mod snapshots;
pub mod state;
pub mod transport;

#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(target_os = "macos")]
pub mod macos_keys;
#[cfg(target_os = "macos")]
pub mod capture_macos;
#[cfg(target_os = "macos")]
pub mod overlay_macos;

#[cfg(target_os = "windows")]
pub mod windows;
#[cfg(target_os = "windows")]
pub mod windows_keys;
#[cfg(target_os = "windows")]
pub mod overlay_windows;

/// Build the platform implementation for the current OS.
#[cfg(target_os = "macos")]
pub fn platform() -> std::sync::Arc<dyn platform::Platform + Send + Sync> {
    std::sync::Arc::new(macos::MacPlatform::new())
}

#[cfg(target_os = "windows")]
pub fn platform() -> std::sync::Arc<dyn platform::Platform + Send + Sync> {
    std::sync::Arc::new(windows::WindowsPlatform::new())
}
