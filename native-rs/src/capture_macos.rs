//! Window capture through ScreenCaptureKit.
//!
//! `CGWindowListCreateImage` is deprecated in macOS 15 and, on current systems,
//! returns a composited desktop image rather than the target window: the
//! per-window variant is gone. ScreenCaptureKit is the supported replacement, and it
//! is also strictly better for this product — it captures the window's own pixels
//! regardless of occlusion, and never includes an overlay window from another
//! process (which is why the agent's pointer never appears in a screenshot the
//! model reads back).
//!
//! ScreenCaptureKit is asynchronous: the shareable-content list and the image both
//! arrive through completion handlers. Each call here blocks a worker thread until
//! its handler fires, which is correct because the request that asked is already
//! waiting.

use crate::platform::Capture;
use crate::protocol::Error;
use crate::macos;

use objc2::rc::Retained;
use objc2::AllocAnyThread;


use objc2_core_graphics::CGImage;
use objc2_core_foundation::CFRetained;
use objc2_foundation::NSError;
use objc2_screen_capture_kit::{
    SCContentFilter, SCScreenshotManager, SCShareableContent, SCStreamConfiguration, SCWindow,
};

/// How long to wait for ScreenCaptureKit before giving up.
///
/// A capture that never arrives is worse than a failed one: the host would sit on
/// it until its own timeout, and the user would see a hung tool. Three seconds is
/// generous for a window on a local machine.
const CAPTURE_DEADLINE: std::time::Duration = std::time::Duration::from_secs(3);

/// Fetch the shareable-content list, blocking until it arrives.
fn shareable_content() -> Result<Retained<SCShareableContent>, Error> {
    let (sender, receiver) = std::sync::mpsc::channel::<Result<Retained<SCShareableContent>, String>>();
    // `excludeDesktopWindows: false, onScreenWindowsOnly: false` matches the Swift
    // helper: an off-screen window is still capturable, and the model may well be
    // operating one it minimized deliberately.
    unsafe {
        SCShareableContent::getShareableContentExcludingDesktopWindows_onScreenWindowsOnly_completionHandler(
            false,
            false,
            &block2::RcBlock::new(move |content: *mut SCShareableContent, error: *mut NSError| {
                if !error.is_null() {
                    let message = (*error).localizedDescription().to_string();
                    let _ = sender.send(Err(message));
                } else if content.is_null() {
                    let _ = sender.send(Err("no shareable content".to_string()));
                } else {
                    // The handler is called with a +0 reference, so it is retained
                    // before the block returns, which is what keeps the content
                    // alive for the recv side.
                    let retained = Retained::retain(content).expect("content");
                    let _ = sender.send(Ok(retained));
                }
            }),
        );
    }
    match receiver.recv_timeout(CAPTURE_DEADLINE) {
        Ok(Ok(content)) => Ok(content),
        Ok(Err(message)) => {
            // ScreenCaptureKit reports a missing TCC grant as SCError -3801.
            if message.contains("3801") || message.to_lowercase().contains("denied") {
                Err(Error::permission(
                    "Screen Recording permission is required to read window contents; \
                     call request_permissions",
                ))
            } else {
                Err(Error::operation(format!("could not list capturable content: {message}")))
            }
        }
        Err(_) => Err(Error::operation(
            "ScreenCaptureKit did not answer within 3s; the screen may be locked",
        )),
    }
}

/// Find the SCWindow for a CGWindowID.
fn find_shareable_window(content: &SCShareableContent, window_id: i64)
    -> Option<Retained<SCWindow>> {
    let windows = unsafe { content.windows() };
    let count = windows.count();
    for index in 0..count {
        let window = windows.objectAtIndex(index);
        if unsafe { window.windowID() } as i64 == window_id {
            return Some(window);
        }
    }
    None
}

/// Capture one window at its native pixel size, optionally capped by long edge.
pub fn capture_window(window_id: i64, max_dimension: Option<u32>) -> Result<Capture, Error> {
    let content = shareable_content()?;
    let window = find_shareable_window(&content, window_id).ok_or_else(|| {
        Error::not_found(format!(
            "window {window_id} is not capturable; it may have closed since the window list \
             was read"
        ))
    })?;

    let scale = macos::find_window_by_id(window_id)
        .map(|window| macos::window_scale(&window))
        .unwrap_or(2.0);

    unsafe {
        let filter = SCContentFilter::initWithDesktopIndependentWindow(
            SCContentFilter::alloc(),
            &window,
        );
        let configuration = SCStreamConfiguration::new();
        let frame = window.frame();
        let mut width = (frame.size.width * scale).round() as u32;
        let mut height = (frame.size.height * scale).round() as u32;

        if let Some(cap) = max_dimension {
            if cap > 0 {
                let long_edge = width.max(height);
                if long_edge > cap {
                    let ratio = cap as f64 / long_edge as f64;
                    width = ((width as f64 * ratio).round() as u32).max(1);
                    height = ((height as f64 * ratio).round() as u32).max(1);
                }
            }
        }
        configuration.setWidth(width.max(1) as usize);
        configuration.setHeight(height.max(1) as usize);
        // The agent's own pointer is a separate window in this process, so
        // ScreenCaptureKit would never include it anyway; disabling the *system*
        // cursor keeps the user's real pointer out of the shot too.
        configuration.setShowsCursor(false);

        let (sender, receiver) = std::sync::mpsc::channel::<Result<CFRetained<CGImage>, String>>();
        SCScreenshotManager::captureImageWithFilter_configuration_completionHandler(
            &filter,
            &configuration,
            Some(&block2::RcBlock::new(move |image: *mut CGImage, error: *mut NSError| {
                if !error.is_null() {
                    let message = (*error).localizedDescription().to_string();
                    let _ = sender.send(Err(message));
                } else if image.is_null() {
                    let _ = sender.send(Err("no image".to_string()));
                } else {
                    // CGImage is a Core Foundation object, so it is retained with
                    // CFRetain rather than the Objective-C retain.
                    let retained = CFRetained::retain(std::ptr::NonNull::new_unchecked(image));
                    let _ = sender.send(Ok(retained));
                }
            })),
        );
        match receiver.recv_timeout(CAPTURE_DEADLINE) {
            Ok(Ok(image)) => {
                let pixel_width = CGImage::width(Some(&*image)) as u32;
                let pixel_height = CGImage::height(Some(&*image)) as u32;
                let png = macos::encode_cgimage_png(CFRetained::as_ptr(&image).as_ptr() as *mut core::ffi::c_void, None)?;
                Ok(Capture { png, pixel_width, pixel_height, scale })
            }
            Ok(Err(message)) => {
                if message.contains("3801") || message.to_lowercase().contains("denied") {
                    Err(Error::permission(
                        "Screen Recording permission is required to read window contents",
                    ))
                } else {
                    Err(Error::operation(format!("window capture failed: {message}")))
                }
            }
            Err(_) => Err(Error::operation(
                "window capture did not finish within 3s; the screen may be locked",
            )),
        }
    }
}

/// Capture one display, for the full-screen screenshot tool.
pub fn capture_display(display_id: u32, max_dimension: Option<u32>) -> Result<Capture, Error> {
    let content = shareable_content()?;
    let displays = unsafe { content.displays() };
    let count = displays.count();
    let mut target = None;
    for index in 0..count {
        let display = displays.objectAtIndex(index);
        if unsafe { display.displayID() } == display_id {
            target = Some(display);
            break;
        }
    }
    let Some(display) = target else {
        return Err(Error::not_found(format!("no display with id {display_id}")));
    };

    unsafe {
        // `excludingWindows` with an empty list is "the whole display": desktop,
        // dock and every window on it. The `includingWindows` form with an empty
        // list is rejected by ScreenCaptureKit ("failed to start stream") on
        // current macOS — a filter that includes no windows captures nothing.
        let filter = SCContentFilter::initWithDisplay_excludingWindows(
            SCContentFilter::alloc(),
            &display,
            &objc2_foundation::NSArray::new(),
        );
        let configuration = SCStreamConfiguration::new();
        // The display's own scale from Core Graphics, not `filter.pointPixelScale()`:
        // the filter's number disagrees with `window_scale` and the window list on
        // current macOS (it can report 2 for a 1x display), which would make a
        // display screenshot and a window screenshot disagree on pixel coordinates.
        // CG is the same source `window_scale` reads, so the two always agree.
        let scale = macos::display_scale(display_id)
            .unwrap_or_else(|| {
                let fallback = filter.pointPixelScale() as f64;
                if fallback > 0.0 { fallback } else { 1.0 }
            });
        let frame = display.frame();
        let mut width = (frame.size.width * scale).round() as u32;
        let mut height = (frame.size.height * scale).round() as u32;
        if let Some(cap) = max_dimension {
            if cap > 0 {
                let long_edge = width.max(height);
                if long_edge > cap {
                    let ratio = cap as f64 / long_edge as f64;
                    width = ((width as f64 * ratio).round() as u32).max(1);
                    height = ((height as f64 * ratio).round() as u32).max(1);
                }
            }
        }
        configuration.setWidth(width.max(1) as usize);
        configuration.setHeight(height.max(1) as usize);
        configuration.setShowsCursor(false);

        let (sender, receiver) = std::sync::mpsc::channel::<Result<CFRetained<CGImage>, String>>();
        SCScreenshotManager::captureImageWithFilter_configuration_completionHandler(
            &filter,
            &configuration,
            Some(&block2::RcBlock::new(move |image: *mut CGImage, error: *mut NSError| {
                if !error.is_null() {
                    let message = (*error).localizedDescription().to_string();
                    let _ = sender.send(Err(message));
                } else if image.is_null() {
                    let _ = sender.send(Err("no image".to_string()));
                } else {
                    // CGImage is a Core Foundation object, so it is retained with
                    // CFRetain rather than the Objective-C retain.
                    let retained = CFRetained::retain(std::ptr::NonNull::new_unchecked(image));
                    let _ = sender.send(Ok(retained));
                }
            })),
        );
        match receiver.recv_timeout(CAPTURE_DEADLINE) {
            Ok(Ok(image)) => {
                let png = macos::encode_cgimage_png(CFRetained::as_ptr(&image).as_ptr() as *mut core::ffi::c_void, None)?;
                Ok(Capture {
                    png,
                    pixel_width: CGImage::width(Some(&*image)) as u32,
                    pixel_height: CGImage::height(Some(&*image)) as u32,
                    scale,
                })
            }
            Ok(Err(message)) => Err(Error::operation(format!("display capture failed: {message}"))),
            Err(_) => Err(Error::operation("display capture timed out")),
        }
    }
}
