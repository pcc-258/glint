//! macOS implementation.
//!
//! Everything here goes through the C APIs Apple has always exposed, which is why
//! Rust can drive them without an Objective-C bridge:
//!
//!   * **Accessibility** — `AXUIElement*` for tree reads and actions.
//!   * **Window list** — `CGWindowListCopyWindowInfo`.
//!   * **Capture** — ScreenCaptureKit reaches non-C-API territory (Objective-C
//!     classes), so this module uses `CGWindowListCreateImage`, which is deprecated
//!     in macOS 15 but still functional and needs no Objective-C. The Swift helper
//!     used ScreenCaptureKit; this is the one capability that differs, and the
//!     tradeoff is documented at the call site.
//!   * **Input** — `CGEventPostToPid`, the function that makes background
//!     delivery possible.
//!
//! The Swift implementation is the reference for behaviour; this mirrors it.

use crate::platform::{AccessChoice, AppIdentity, AppInfo, Capture, Element, MouseButton, Window};
use crate::protocol::Error;

use core_foundation::base::TCFType;

use core_graphics::event::{CGEvent, CGEventFlags, CGEventType, CGMouseButton};
use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};
use core_graphics::geometry::CGPoint;
use foreign_types::ForeignType;

use std::ffi::{c_char, c_void};

// ---- raw C surface -----------------------------------------------------------
//
// These symbols have no binding in the crates, so they are declared here. Every
// declaration is checked against Apple's headers; a wrong signature is undefined
// behaviour rather than a compile error, which is why they are kept minimal.

type CFTypeRef = *mut c_void;
type AXUIElementRef = *mut c_void;
type CFStringRef = *mut c_void;
type CFArrayRef = *mut c_void;
type CFAllocatorRef = *mut c_void;
type CFDictionaryRef = *mut c_void;
type AXError = i32;


const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
const AX_ERROR_SUCCESS: AXError = 0;

/// Attribute names the helper reads. Kept as one list so a typo cannot drift
/// between the tree walk and the action paths.
mod attrs {
    pub const WINDOWS: &str = "AXWindows";
    pub const CHILDREN: &str = "AXChildren";
    pub const ROLE: &str = "AXRole";
    pub const TITLE: &str = "AXTitle";
    pub const DESCRIPTION: &str = "AXDescription";
    pub const VALUE: &str = "AXValue";
    pub const POSITION: &str = "AXPosition";
    pub const SIZE: &str = "AXSize";
    pub const SUBROLE: &str = "AXSubrole";
    pub const ENHANCED_UI: &str = "AXEnhancedUserInterface";
    pub const MANUAL_ACCESSIBILITY: &str = "AXManualAccessibility";
    pub const ROLE_DESCRIPTION: &str = "AXRoleDescription";
    pub const SELECTED_TEXT: &str = "AXSelectedText";
    pub const ENABLED: &str = "AXEnabled";
    pub const FOCUSED: &str = "AXFocused";
}

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXUIElementCreateApplication(pid: i32) -> AXUIElementRef;
    fn AXUIElementCopyAttributeValue(
        element: AXUIElementRef,
        attribute: CFStringRef,
        value: *mut CFTypeRef,
    ) -> AXError;
    fn AXUIElementCopyActionNames(element: AXUIElementRef, names: *mut CFArrayRef) -> AXError;
    fn AXUIElementPerformAction(element: AXUIElementRef, action: CFStringRef) -> AXError;
    fn AXUIElementSetAttributeValue(
        element: AXUIElementRef,
        attribute: CFStringRef,
        value: CFTypeRef,
    ) -> AXError;
    fn AXUIElementSetMessagingTimeout(element: AXUIElementRef, seconds: f32) -> AXError;
    fn AXIsProcessTrusted() -> bool;
    fn AXValueGetValue(value: CFTypeRef, kind: u32, out: *mut c_void) -> bool;
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn AXIsProcessTrustedWithOptions(options: *const c_void) -> bool;
    fn CGEventSourceSecondsSinceLastEventType(state: i32, event_type: u32) -> f64;
    fn _AXUIElementGetWindow(element: AXUIElementRef, out: *mut u32) -> AXError;
    fn CGEventPostToPid(pid: i32, event: *mut c_void);
    fn CGEventSetLocation(event: *mut c_void, point: CGPoint);
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGMainDisplayID() -> u32;
    fn CGDisplayPixelsWide(display: u32) -> usize;
    

    fn CGImageGetWidth(image: *mut c_void) -> i32;
    fn CGImageGetHeight(image: *mut c_void) -> i32;
    fn CGGetActiveDisplayList(max: u32, displays: *mut u32, count: *mut u32) -> i32;
    fn CGDisplayBounds(display: u32) -> CGRectNull;
}

#[link(name = "Carbon", kind = "framework")]
extern "C" {
    // Carbon, not ApplicationServices: the symbol lives in HIToolbox.
    fn IsSecureEventInputEnabled() -> bool;
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGRequestScreenCaptureAccess() -> bool;
    fn CGSessionCopyCurrentDictionary() -> core_foundation::dictionary::CFDictionaryRef;
    
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFRetain(cf: *mut c_void) -> *mut c_void;
    fn CFDataCreateMutable(allocator: *mut c_void, capacity: isize) -> *mut c_void;
    fn CFDataGetLength(data: *mut c_void) -> isize;
    fn CFDataGetBytePtr(data: *mut c_void) -> *const u8;
    fn CFStringCreateWithCString(
        allocator: CFAllocatorRef,
        c_str: *const c_char,
        encoding: u32,
    ) -> CFStringRef;
    fn CFArrayGetCount(array: CFArrayRef) -> isize;
    fn CFArrayGetValueAtIndex(array: CFArrayRef, index: isize) -> *mut c_void;
    fn CFStringGetCString(
        string: CFStringRef,
        buffer: *mut c_char,
        size: isize,
        encoding: u32,
    ) -> bool;
    fn CFRelease(cf: *mut c_void);
    fn CFGetTypeID(cf: *mut c_void) -> usize;
    fn CFStringGetTypeID() -> usize;
    fn CFNumberGetTypeID() -> usize;
    fn CFNumberGetValue(number: *mut c_void, kind: u32, out: *mut c_void) -> bool;
    fn CFBooleanGetTypeID() -> usize;
    fn CFBooleanGetValue(boolean: *mut c_void) -> bool;
    fn CFDictionaryGetValueIfPresent(
        dict: CFDictionaryRef, key: *const c_void, value: *mut *const c_void,
    ) -> u8;
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    /// A sub-rectangle of an existing image, for the zoom tool.
    ///
    /// `rect` is passed **by value**: CoreGraphics' signature takes a `CGRect`
    /// struct, and on arm64 a four-double struct travels in the vector
    /// registers. Declaring a pointer here made the callee read garbage and
    /// return NULL for crops touching the top edge (y = 0) — the zoom tool
    /// silently failed on exactly the rectangles the schema's defaults produce.
    fn CGImageCreateWithImageInRect(image: *mut c_void, rect: CGRectNull) -> *mut c_void;
    fn CGWindowListCopyWindowInfo(option: u32, relative_to: u32) -> *mut c_void;
    fn CGWindowListCreateImage(
        bounds: *const c_void, option: u32, window_id: u32, image_option: u32,
    ) -> *mut c_void;
    fn CGDataProviderCreateWithData(
        info: *mut c_void, data: *const c_void, size: usize, release: *const c_void,
    ) -> *mut c_void;
    fn CGDataProviderRelease(provider: *mut c_void);
    fn CGColorSpaceCreateDeviceRGB() -> *mut c_void;
    fn CGImageCreate(
        width: usize, height: usize, bits_per_component: usize, bits_per_pixel: usize,
        bytes_per_row: usize, space: *mut c_void, bitmap_info: u32, provider: *mut c_void,
        decode: *mut c_void, should_interpolate: bool, intent: u32,
    ) -> *mut c_void;
}

#[link(name = "ImageIO", kind = "framework")]
extern "C" {
    fn CGImageDestinationCreateWithData(
        data: *mut c_void, kind: *mut c_void, count: usize,
    ) -> *mut c_void;
    fn CGImageDestinationAddImage(dest: *mut c_void, image: *mut c_void, props: *const c_void);
    fn CGImageDestinationFinalize(dest: *mut c_void) -> bool;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFDataAppendBytes(data: *mut c_void, bytes: *const u8, length: isize);
}

#[link(name = "ImageIO", kind = "framework")]
extern "C" {
    fn CGImageSourceCreateWithData(data: *mut c_void, options: *const c_void) -> *mut c_void;
    fn CGImageSourceCreateImageAtIndex(source: *mut c_void, index: usize,
        options: *const c_void) -> *mut c_void;
}

// AXValue types, from AXValue.h.
const K_AX_VALUE_CG_POINT: u32 = 1;
const K_AX_VALUE_CG_SIZE: u32 = 2;


// CGWindowList options, from CGWindow.h.
const K_CG_WINDOW_LIST_OPTION_ALL: u32 = 0;
const K_CG_WINDOW_LIST_EXCLUDE_DESKTOP_ELEMENTS: u32 = 1 << 4;
const K_CG_WINDOW_LIST_INCLUDING_WINDOW: u32 = 1 << 3;
const K_CG_WINDOW_IMAGE_BOUNDS_IGNORE_FRAMING: u32 = 1 << 0;
const K_CG_WINDOW_IMAGE_BEST_RESOLUTION: u32 = 1 << 3;

// ---- helpers -----------------------------------------------------------------

/// A CFString built from a static name, released by `Drop`.
struct AttrName(CFStringRef);

impl AttrName {
    fn new(name: &str) -> Self {
        let mut bytes = Vec::with_capacity(name.len() + 1);
        bytes.extend_from_slice(name.as_bytes());
        bytes.push(0);
        let ptr = unsafe {
            CFStringCreateWithCString(std::ptr::null_mut(), bytes.as_ptr() as *const c_char,
                K_CF_STRING_ENCODING_UTF8)
        };
        AttrName(ptr)
    }
}

impl Drop for AttrName {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CFRelease(self.0) };
        }
    }
}

/// Read one attribute as a raw CFTypeRef. Caller must know its own type.
fn copy_attribute(element: AXUIElementRef, attribute: &str) -> Option<CFTypeRef> {
    let name = AttrName::new(attribute);
    if name.0.is_null() {
        return None;
    }
    let mut value: CFTypeRef = std::ptr::null_mut();
    let status = unsafe { AXUIElementCopyAttributeValue(element, name.0, &mut value) };
    if status != AX_ERROR_SUCCESS || value.is_null() {
        return None;
    }
    Some(value)
}

/// Read one attribute as text. Returns empty when the attribute is absent or is
/// not a string, which is the common case for many nodes.
fn copy_string(element: AXUIElementRef, attribute: &str) -> String {
    let Some(value) = copy_attribute(element, attribute) else {
        return String::new();
    };
    let result = unsafe {
        if CFGetTypeID(value) != CFStringGetTypeID() {
            String::new()
        } else {
            let mut buffer = vec![0u8; 1024];
            let ok = CFStringGetCString(value, buffer.as_mut_ptr() as *mut c_char,
                buffer.len() as isize, K_CF_STRING_ENCODING_UTF8);
            if ok {
                let len = buffer.iter().position(|&b| b == 0).unwrap_or(0);
                String::from_utf8_lossy(&buffer[..len]).into_owned()
            } else {
                String::new()
            }
        }
    };
    unsafe { CFRelease(value) };
    result
}

fn copy_bool(element: AXUIElementRef, attribute: &str) -> Option<bool> {
    let value = copy_attribute(element, attribute)?;
    let result = unsafe {
        if CFGetTypeID(value) == CFBooleanGetTypeID() {
            Some(CFBooleanGetValue(value))
        } else {
            None
        }
    };
    unsafe { CFRelease(value) };
    result
}

/// Read a CGPoint or CGSize axis pair out of an AXValue.
fn copy_geometry(element: AXUIElementRef, attribute: &str, kind: u32) -> Option<(f64, f64)> {
    let value = copy_attribute(element, attribute)?;
    // A two-field out buffer covers both CGPoint and CGSize; they are laid out
    // identically, which is why one function serves both.
    let mut out = [0f64; 2];
    let ok = unsafe { AXValueGetValue(value, kind, out.as_mut_ptr() as *mut c_void) };
    unsafe { CFRelease(value) };
    if ok { Some((out[0], out[1])) } else { None }
}

fn copy_children(element: AXUIElementRef) -> Vec<AXUIElementRef> {
    let Some(value) = copy_attribute(element, attrs::CHILDREN) else {
        return Vec::new();
    };
    let mut result = Vec::new();
    unsafe {
        let count = CFArrayGetCount(value as CFArrayRef);
        for index in 0..count {
            let child = CFArrayGetValueAtIndex(value as CFArrayRef, index);
            if !child.is_null() {
                // The array owns its members; retaining keeps them alive after the
                // array is released below.
                retain(child);
                result.push(child);
            }
        }
        CFRelease(value);
    }
    result
}

fn copy_actions(element: AXUIElementRef) -> Vec<String> {
    let mut names: CFArrayRef = std::ptr::null_mut();
    let status = unsafe { AXUIElementCopyActionNames(element, &mut names) };
    if status != AX_ERROR_SUCCESS || names.is_null() {
        return Vec::new();
    }
    let mut result = Vec::new();
    unsafe {
        for index in 0..CFArrayGetCount(names) {
            let item = CFArrayGetValueAtIndex(names, index);
            if item.is_null() {
                continue;
            }
            if CFGetTypeID(item) == CFStringGetTypeID() {
                let mut buffer = vec![0u8; 256];
                if CFStringGetCString(item as CFStringRef, buffer.as_mut_ptr() as *mut c_char,
                    buffer.len() as isize, K_CF_STRING_ENCODING_UTF8)
                {
                    let len = buffer.iter().position(|&b| b == 0).unwrap_or(0);
                    result.push(String::from_utf8_lossy(&buffer[..len]).into_owned());
                }
            }
        }
        CFRelease(names);
    }
    result
}

fn retain(cf: *mut c_void) {
    unsafe { CFRetain(cf) };
}

// ---- window enumeration ------------------------------------------------------

/// Read one value out of a raw CFDictionary.
///
/// These dictionaries arrive from C as opaque pointers. They are *not*
/// `core_foundation::dictionary::CFDictionary`, which is a Rust wrapper with its own
/// layout; casting a raw pointer to that type and reading through it reads the
/// wrong bytes. Every access here therefore goes through the C functions.
fn dict_value(dict: CFDictionaryRef, key: &str) -> Option<CFTypeRef> {
    let cf_key = AttrName::new(key);
    if cf_key.0.is_null() || dict.is_null() {
        return None;
    }
    let mut value: *const c_void = std::ptr::null();
    let present = unsafe {
        CFDictionaryGetValueIfPresent(dict, cf_key.0, &mut value)
    };
    if present != 0 && !value.is_null() {
        Some(value as CFTypeRef)
    } else {
        None
    }
}

fn window_field_string(dict: CFDictionaryRef, key: &str) -> String {
    let Some(value) = dict_value(dict, key) else { return String::new() };
    unsafe {
        if CFGetTypeID(value) != CFStringGetTypeID() {
            return String::new();
        }
        let mut buffer = vec![0u8; 1024];
        if CFStringGetCString(value as CFStringRef, buffer.as_mut_ptr() as *mut c_char,
            buffer.len() as isize, K_CF_STRING_ENCODING_UTF8)
        {
            let len = buffer.iter().position(|byte| *byte == 0).unwrap_or(buffer.len());
            String::from_utf8_lossy(&buffer[..len]).into_owned()
        } else {
            String::new()
        }
    }
}

fn window_field_i64(dict: CFDictionaryRef, key: &str) -> i64 {
    let Some(value) = dict_value(dict, key) else { return -1 };
    unsafe {
        if CFGetTypeID(value) == CFBooleanGetTypeID() {
            return CFBooleanGetValue(value) as i64;
        }
        if CFGetTypeID(value) != CFNumberGetTypeID() {
            return -1;
        }
        let mut out: i64 = 0;
        // kCFNumberSInt64Type (4) reads straight into an i64, which is what every
        // CGWindow field we ask for is.
        let ok = CFNumberGetValue(value, K_CF_NUMBER_SINT64, &mut out as *mut i64 as *mut c_void);
        if ok { out } else { -1 }
    }
}

const K_CF_NUMBER_SINT64: u32 = 4;

/// Sentinel parent for the root of a tree walk.
const NO_PARENT: usize = usize::MAX;

/// A Core Graphics rectangle. Named `CGRectNull` for the value it usually carries
/// here, but it is the ordinary CGRect layout.
#[repr(C)]
#[derive(Clone, Copy)]
struct CGRectNull {
    x: f64, y: f64, width: f64, height: f64,
}

/// `CGRectNull`: infinite origin with zero size, the documented way to say "the
/// window's own bounds" to `CGWindowListCreateImage`. A plain zero rect instead
/// means "all screens", which silently returns the whole desktop.
const CG_RECT_NULL: CGRectNull = CGRectNull {
    x: f64::INFINITY,
    y: f64::INFINITY,
    width: 0.0,
    height: 0.0,
};

/// macOS platform backend.
pub struct MacPlatform {
    overlay: crate::overlay_macos::MacOverlay,
}

impl MacPlatform {
    pub fn new() -> Self {
        MacPlatform { overlay: crate::overlay_macos::MacOverlay::new() }
    }
}

impl Default for MacPlatform {
    fn default() -> Self { Self::new() }
}

// ---- window list -------------------------------------------------------------

/// Encode any CGImage or raw RGBA buffer as PNG.
///
/// Shared by window captures and by the overlay's glyph, so a glyph is never an
/// asset on disk: it is rendered and encoded on demand.
pub fn encode_rgba_png(width: u32, height: u32, pixels: &[u8]) -> Option<Vec<u8>> {
    unsafe {
        let bytes_per_row = (width * 4) as usize;
        let provider = CGDataProviderCreateWithData(
            std::ptr::null_mut(),
            pixels.as_ptr() as *mut c_void,
            pixels.len(),
            std::ptr::null(),
        );
        if provider.is_null() {
            return None;
        }
        // kCGImageAlphaLast (3) | kCGBitmapByteOrder32Big (0): the pixel order the
        // glyph rasterizer produces, straight alpha.
        let image = CGImageCreate(
            width as usize, height as usize, 8, 32, bytes_per_row,
            CGColorSpaceCreateDeviceRGB(),
            3, provider, std::ptr::null_mut(), false, 0,
        );
        CGDataProviderRelease(provider);
        if image.is_null() {
            return None;
        }
        let result = encode_image_to_png(image);
        CFRelease(image);
        result
    }
}

fn encode_image_to_png(image: *mut c_void) -> Option<Vec<u8>> {
    unsafe {
        let data = CFDataCreateMutable(std::ptr::null_mut(), 0);
        if data.is_null() {
            return None;
        }
        let kind = png_type();
        let destination = CGImageDestinationCreateWithData(data, kind, 1);
        if destination.is_null() {
            CFRelease(data);
            return None;
        }
        CGImageDestinationAddImage(destination, image, std::ptr::null());
        let finalised = CGImageDestinationFinalize(destination);
        CFRelease(destination);
        if !finalised {
            CFRelease(data);
            return None;
        }
        let length = CFDataGetLength(data) as usize;
        let bytes = CFDataGetBytePtr(data);
        let result = std::slice::from_raw_parts(bytes, length).to_vec();
        CFRelease(data);
        Some(result)
    }
}

pub fn enumerate_windows(pid: Option<i32>, on_screen_only: bool) -> Vec<Window> {
    let mut result = Vec::new();
    unsafe {
        let list = CGWindowListCopyWindowInfo(
            K_CG_WINDOW_LIST_OPTION_ALL | K_CG_WINDOW_LIST_EXCLUDE_DESKTOP_ELEMENTS,
            0,
        );
        if list.is_null() {
            return result;
        }
        let dicts = list as CFArrayRef;
        let count = CFArrayGetCount(dicts);
        for index in 0..count {
            let item = CFArrayGetValueAtIndex(dicts, index);
            if item.is_null() {
                continue;
            }
            let dict = item;

            let owner_pid = window_field_i64(dict, "kCGWindowOwnerPID") as i32;
            if let Some(wanted) = pid {
                if owner_pid != wanted { continue; }
            }
            let layer = window_field_i64(dict, "kCGWindowLayer");
            if layer != 0 { continue; }

            // Bounds are a nested dictionary of X/Y/Width/Height numbers.
            let bounds = dict_value(dict, "kCGWindowBounds");
            let (mut x, mut y, mut w, mut h) = (0f64, 0f64, 0f64, 0f64);
            if let Some(bounds) = bounds {
                let bounds_dict = bounds;
                let read = |key: &str| -> f64 {
                    let Some(value) = dict_value(bounds_dict, key) else { return 0.0 };
                    // kCFNumberDoubleType (13): the bounds dictionary stores its
                    // four numbers as doubles.
                    let mut out: f64 = 0.0;
                    CFNumberGetValue(value, 13, &mut out as *mut f64 as *mut c_void);
                    out
                };
                x = read("X"); y = read("Y"); w = read("Width"); h = read("Height");
            }
            if w < 2.0 || h < 2.0 { continue; }

            let on_screen = window_field_i64(dict, "kCGWindowIsOnscreen") != 0;
            if on_screen_only && !on_screen { continue; }

            result.push(Window {
                window_id: window_field_i64(dict, "kCGWindowNumber"),
                pid: owner_pid,
                owner: window_field_string(dict, "kCGWindowOwnerName"),
                title: window_field_string(dict, "kCGWindowName"),
                x, y, width: w, height: h, on_screen,
            });
        }
        CFRelease(list);
    }
    result
}

// ---- accessibility -----------------------------------------------------------

/// Resolve an AX window element for a CGWindowID.
///
/// Matching is by geometry: `_AXUIElementGetWindow` is a private API and not worth
/// depending on, so a window whose bounds agree within two points is accepted.
/// The application element for a pid, retained for the caller.
fn app_element(pid: i32) -> AXUIElementRef {
    unsafe {
        let element = AXUIElementCreateApplication(pid);
        if !element.is_null() {
            AXUIElementSetMessagingTimeout(element, 2.0);
        }
        element
    }
}

/// Find the AX element for one CGWindowID.
///
/// `_AXUIElementGetWindow` is the authoritative mapping and is tried first: matching
/// by frame geometry is a guess, and two windows can share an origin (stacked
/// sheets) or be resized between the window-list read and the tree walk. Geometry
/// remains as a fallback because the private call does not exist on every macOS
/// version this supports.
fn ax_window_for(pid: i32, window_id: i64) -> Option<AXUIElementRef> {
    let app = app_element(pid);
    if app.is_null() {
        return None;
    }
    let windows = copy_attribute(app, attrs::WINDOWS);
    unsafe { CFRelease(app) };
    let windows = windows?;

    let mut found = None;
    unsafe {
        let count = CFArrayGetCount(windows as CFArrayRef);
        for index in 0..count {
            let candidate = CFArrayGetValueAtIndex(windows as CFArrayRef, index);
            if candidate.is_null() { continue; }

            let mut cg_id: u32 = 0;
            if _AXUIElementGetWindow(candidate, &mut cg_id) == AX_ERROR_SUCCESS
                && cg_id as i64 == window_id
            {
                retain(candidate);
                found = Some(candidate);
                break;
            }
        }

        if found.is_none() {
            if let Some(target) = enumerate_windows(Some(pid), false)
                .into_iter()
                .find(|w| w.window_id == window_id)
            {
                for index in 0..count {
                    let candidate = CFArrayGetValueAtIndex(windows as CFArrayRef, index);
                    if candidate.is_null() { continue; }
                    let Some((wx, wy)) =
                        copy_geometry(candidate, attrs::POSITION, K_AX_VALUE_CG_POINT)
                    else { continue };
                    let Some((ww, wh)) =
                        copy_geometry(candidate, attrs::SIZE, K_AX_VALUE_CG_SIZE)
                    else { continue };
                    // Position and size both have to agree: two windows can share
                    // an origin, but not an origin *and* a size.
                    if (wx - target.x).abs() < 2.0
                        && (wy - target.y).abs() < 2.0
                        && (ww - target.width).abs() < 2.0
                        && (wh - target.height).abs() < 2.0
                    {
                        retain(candidate);
                        found = Some(candidate);
                        break;
                    }
                }
            }
        }
        CFRelease(windows);
    }
    found
}

/// Enable the two opt-in flags that make Electron, Catalyst and some Java apps
/// expose a tree at all.
///
/// Without this, those apps report an empty `AXWindows` array, and the model is told
/// `ax_window_unresolved` while the window is plainly on screen. The flags are set
/// on the application element and are invisible to the user.
fn enable_enhanced_accessibility(pid: i32) {
    let app = app_element(pid);
    if app.is_null() {
        return;
    }
    for name in [attrs::ENHANCED_UI, attrs::MANUAL_ACCESSIBILITY] {
        let attribute = AttrName::new(name);
        if attribute.0.is_null() {
            continue;
        }
        unsafe { AXUIElementSetAttributeValue(app, attribute.0, kcf_boolean_true()) };
    }
    unsafe { CFRelease(app) };
}




/// Effective backing scale for a window, i.e. screenshot pixels per point.
///
/// A window entirely on a Retina display reports 2; a mirrored or secondary
/// non-Retina display reports 1. This decides how pixel coordinates map to points.
pub fn window_scale(window: &Window) -> f64 {
    // The authoritative answer is the pixel-to-point ratio of the display the window
    // is actually on, taken from Core Graphics so this works from any thread.
    // A Retina display reports 2 in that ratio and everything else 1.
    let mut scale = 0.0;
    unsafe {
        let mut displays = vec![0u32; 16];
        let mut count: u32 = 0;
        CGGetActiveDisplayList(16, displays.as_mut_ptr(), &mut count);
        let center_x = window.mid_x();
        let center_y = window.mid_y();
        for display in displays.iter().take(count as usize) {
            let bounds = CGDisplayBounds(*display);
            let contains = window.window_id == 0
                || (center_x >= bounds.x
                    && center_x <= bounds.x + bounds.width
                    && center_y >= bounds.y
                    && center_y <= bounds.y + bounds.height);
            if !contains {
                continue;
            }
            let width_px = CGDisplayPixelsWide(*display) as f64;
            if bounds.width > 0.0 && width_px > 0.0 {
                scale = width_px / bounds.width;
                break;
            }
        }
        if scale <= 0.0 {
            let display = CGMainDisplayID();
            let width_px = CGDisplayPixelsWide(display) as f64;
            let bounds = CGDisplayBounds(display);
            scale = if bounds.width > 0.0 && width_px > 0.0 {
                width_px / bounds.width
            } else {
                2.0
            };
        }
    }
    scale.clamp(1.0, 4.0).into_scale(window)
}

/// Clamp and normalise the scale; separated so the guard above stays readable.
trait IntoScale {
    fn into_scale(self, window: &Window) -> f64;
}

impl IntoScale for f64 {
    fn into_scale(self, window: &Window) -> f64 {
        let _ = window;
        if self.is_finite() && self > 0.5 { self } else { 2.0 }
    }
}

// ---- accessibility -----------------------------------------------------------

/// Walk a window's accessibility tree into a dense element list.
pub fn read_tree(pid: i32, window_id: i64, max_elements: usize,
                 max_depth: usize) -> Result<Vec<Element>, Error> {
    // Every attribute read is a synchronous round trip to the target's own
    // accessibility server. Without a timeout, one unresponsive app hangs the walk
    // forever — and the caller has no way to tell that from a slow tree.
    let app = app_element(pid);
    if !app.is_null() {
        unsafe { AXUIElementSetMessagingTimeout(app, 2.0) };
        unsafe { CFRelease(app) };
    }
    enable_enhanced_accessibility(pid);
    let Some(root) = ax_window_for(pid, window_id) else {
        // An unresolvable window is a valid empty answer, not a failure: the caller
        // reports `ax_window_unresolved` and the model re-reads or uses pixels.
        return Ok(Vec::new());
    };

    let mut elements = Vec::new();
    // `NO_PARENT` is the sentinel for the root: a usize cannot be -1, and giving
    // the root a parent of 0 would make the root its own ancestor and indent it.
    let mut stack: Vec<(usize, usize, *mut c_void)> = vec![(0, NO_PARENT, root)];

    while let Some((depth, parent_index, node)) = stack.pop() {
        if elements.len() >= max_elements { break; }
        if depth > max_depth {
            unsafe { CFRelease(node) };
            continue;
        }

        let role = copy_string(node, attrs::ROLE);
        let subrole = copy_string(node, attrs::SUBROLE);
        let role_description = copy_string(node, attrs::ROLE_DESCRIPTION);
        let label = copy_string(node, attrs::TITLE);
        let description = copy_string(node, attrs::DESCRIPTION);
        let value = copy_string(node, attrs::VALUE);
        let actions = copy_actions(node);
        let enabled = copy_bool(node, attrs::ENABLED).unwrap_or(true);
        let focused = copy_bool(node, attrs::FOCUSED).unwrap_or(false);
        let (x, y) = copy_geometry(node, attrs::POSITION, K_AX_VALUE_CG_POINT)
            .unwrap_or((0.0, 0.0));
        let (width, height) = copy_geometry(node, attrs::SIZE, K_AX_VALUE_CG_SIZE)
            .unwrap_or((0.0, 0.0));

        let display = if !label.is_empty() { label.clone() }
            else if !description.is_empty() { description.clone() }
            else { value.clone() };

        // A node is worth reporting when it can be acted on, has a name, or is the
        // root. Everything else is structural and would only add noise.
        let interesting = !actions.is_empty()
            || !display.is_empty()
            || role.contains("Button")
            || role.contains("Text")
            || depth == 0;

        let index = elements.len();
        if interesting {
            elements.push(Element {
                index,
                role: role.clone(),
                subrole,
                role_description,
                label: display,
                value,
                actions,
                x, y, width, height,
                enabled,
                focused,
                depth,
                parent_index: if parent_index == NO_PARENT { -1 } else { parent_index as i64 },
            });
        }

        // Children are pushed in reverse so they pop in visual order.
        let mut children = copy_children(node);
        children.reverse();
        let child_parent = if interesting { index } else { parent_index };
        for child in children {
            stack.push((depth + 1, child_parent, child));
        }

        unsafe { CFRelease(node) };
    }

    Ok(elements)
}

/// Invoke an accessibility action on a node reached by walking the tree to `index`.
///
/// The walk is repeated rather than cached: AX elements go stale when their window
/// is rebuilt, and a stale element acts on a different control than the model chose.
pub fn perform_action(pid: i32, window_id: i64, index: usize, action: &str)
                      -> Result<(), Error> {
    let node = resolve_node(pid, window_id, index)
        .ok_or_else(|| Error::not_found(format!(
            "element index {index} is not reachable in window {window_id}")))?;

    let name = AttrName::new(action);
    let status = unsafe { AXUIElementPerformAction(node, name.0) };
    unsafe { CFRelease(node) };
    if status == AX_ERROR_SUCCESS {
        Ok(())
    } else {
        Err(Error::operation(format!("AX action \"{action}\" failed with AXError {status}")))
    }
}

pub fn set_value(pid: i32, window_id: i64, index: usize, value: &str) -> Result<(), Error> {
    let node = resolve_node(pid, window_id, index)
        .ok_or_else(|| Error::not_found(format!("element index {index} is not reachable")))?;

    let attr = AttrName::new(attrs::VALUE);
    let text = core_foundation::string::CFString::new(value);
    let status = unsafe {
        AXUIElementSetAttributeValue(node, attr.0, text.as_concrete_TypeRef() as *mut c_void)
    };
    unsafe { CFRelease(node) };
    if status == AX_ERROR_SUCCESS {
        Ok(())
    } else {
        Err(Error::operation(format!("setting AXValue failed with AXError {status}")))
    }
}

/// Re-walk to the nth reported element. Mirrors `read_tree`'s ordering exactly, which
/// is what makes an index stable for the life of one snapshot.
fn resolve_node(pid: i32, window_id: i64, want: usize) -> Option<*mut c_void> {
    let root = ax_window_for(pid, window_id)?;
    let mut stack: Vec<(usize, usize, *mut c_void)> = vec![(0, NO_PARENT, root)];
    let mut reported = 0usize;
    let mut result = None;

    while let Some((depth, _parent, node)) = stack.pop() {
        if depth > 64 {
            unsafe { CFRelease(node) };
            continue;
        }
        let role = copy_string(node, attrs::ROLE);
        let label = copy_string(node, attrs::TITLE);
        let description = copy_string(node, attrs::DESCRIPTION);
        let value = copy_string(node, attrs::VALUE);
        let actions = copy_actions(node);
        let display = if !label.is_empty() { label }
            else if !description.is_empty() { description }
            else { value };
        let interesting = !actions.is_empty() || !display.is_empty()
            || role.contains("Button") || role.contains("Text") || depth == 0;

        if interesting {
            if reported == want {
                result = Some(node);
                break;
            }
            reported += 1;
        }

        let mut children = copy_children(node);
        children.reverse();
        for child in children {
            stack.push((depth + 1, 0, child));
        }
        unsafe { CFRelease(node) };
    }

    // Anything left on the stack was never visited; release it.
    for (_, _, node) in stack {
        unsafe { CFRelease(node) };
    }
    result
}

// ---- capture -----------------------------------------------------------------

/// Minimum PNG bytes, enough for a header check without a decoder dependency.
pub fn capture_window(window: &Window, max_dimension: Option<u32>) -> Result<Capture, Error> {
    unsafe {
        let image = CGWindowListCreateImage(
            &CG_RECT_NULL as *const CGRectNull as *const _,
            K_CG_WINDOW_LIST_INCLUDING_WINDOW,
            window.window_id as u32,
            K_CG_WINDOW_IMAGE_BOUNDS_IGNORE_FRAMING | K_CG_WINDOW_IMAGE_BEST_RESOLUTION,
        );
        if image.is_null() {
            return Err(Error::permission(
                "window capture returned no image; Screen Recording permission is required",
            ));
        }
        let width = CGImageGetWidth(image) as u32;
        let height = CGImageGetHeight(image) as u32;
        let png = encode_png(image, max_dimension)?;
        CFRelease(image);

        let scale = window_scale(window);
        Ok(Capture {
            png,
            pixel_width: width,
            pixel_height: height,
            scale,
        })
    }
}

/// Encode a CGImage as PNG through ImageIO.
pub fn encode_cgimage_png(image: *mut c_void, max_dimension: Option<u32>) -> Result<Vec<u8>, Error> {
    encode_png(image, max_dimension)
}

fn encode_png(image: *mut c_void, max_dimension: Option<u32>) -> Result<Vec<u8>, Error> {
    unsafe {
        let data = CFDataCreateMutable(std::ptr::null_mut(), 0);
        if data.is_null() {
            return Err(Error::operation("could not allocate image data"));
        }
        let dest = CGImageDestinationCreateWithData(data, png_type(), 1);
        if dest.is_null() {
            CFRelease(data);
            return Err(Error::operation("could not create a PNG encoder"));
        }
        // A max_dimension cap is applied by the caller resampling the PNG afterwards;
        // ImageIO's own thumbnail options are not exposed through this C path.
        let _ = max_dimension;
        CGImageDestinationAddImage(dest, image, std::ptr::null());
        let ok = CGImageDestinationFinalize(dest);
        CFRelease(dest);
        if !ok {
            CFRelease(data);
            return Err(Error::operation("PNG encoding failed"));
        }
        let bytes = CFDataGetLength(data);
        let ptr = CFDataGetBytePtr(data);
        let mut out = Vec::with_capacity(bytes as usize);
        std::ptr::copy_nonoverlapping(ptr, out.as_mut_ptr(), bytes as usize);
        out.set_len(bytes as usize);
        CFRelease(data);
        Ok(out)
    }
}

/// Decode a PNG back into a CGImage, for region cropping.
fn decode_png(png: &[u8]) -> Result<*mut c_void, Error> {
    unsafe {
        let data = CFDataCreateMutable(std::ptr::null_mut(), 0);
        if data.is_null() {
            return Err(Error::operation("could not allocate image data"));
        }
        // The bytes are copied into the CFData so the source buffer can be freed
        // immediately; a pointer into a Rust Vec would not outlive the call.
        for byte in png {
            CFDataAppendBytes(data, byte as *const u8, 1);
        }
        let image = CGImageSourceCreateImageAtIndex(
            CGImageSourceCreateWithData(data, std::ptr::null()), 0, std::ptr::null());
        CFRelease(data);
        if image.is_null() {
            return Err(Error::operation("captured PNG could not be decoded"));
        }
        Ok(image)
    }
}

fn png_type() -> *mut c_void {
    // kUTTypePNG from CoreServices; hardcoded to avoid a MobileCoreServices link.
    unsafe {
        CFStringCreateWithCString(std::ptr::null_mut(),
            b"public.png\0".as_ptr() as *const std::ffi::c_char, K_CF_STRING_ENCODING_UTF8)
    }
}

// ---- input -------------------------------------------------------------------

/// Create a CGEvent source for synthesized events.
fn event_source() -> Option<CGEventSource> {
    CGEventSource::new(CGEventSourceStateID::HIDSystemState).ok()
}

fn mouse_type_for(button: MouseButton) -> CGEventType {
    match button {
        MouseButton::Left => CGEventType::LeftMouseDown,
        MouseButton::Right => CGEventType::RightMouseDown,
        MouseButton::Middle => CGEventType::OtherMouseDown,
    }
}

fn mouse_up_type_for(button: MouseButton) -> CGEventType {
    match button {
        MouseButton::Left => CGEventType::LeftMouseUp,
        MouseButton::Right => CGEventType::RightMouseUp,
        MouseButton::Middle => CGEventType::OtherMouseUp,
    }
}

fn mouse_button_for(button: MouseButton) -> CGMouseButton {
    match button {
        MouseButton::Left => CGMouseButton::Left,
        MouseButton::Right => CGMouseButton::Right,
        MouseButton::Middle => CGMouseButton::Center,
    }
}

/// Post one event to a specific process.
///
/// This is the function the whole project rests on: it queues the event in the
/// target's own event stream, so the physical pointer does not move and the
/// foreground window does not change.
fn post_to_pid(pid: i32, event: &CGEvent) {
    unsafe { CGEventPostToPid(pid, event as *const CGEvent as *mut c_void) };
}

pub fn mouse_move(pid: i32, x: f64, y: f64) -> Result<(), Error> {
    let Some(source) = event_source() else {
        return Err(Error::operation("could not create an event source"));
    };
    let event = CGEvent::new_mouse_event(source, CGEventType::MouseMoved,
        CGPoint::new(x, y), CGMouseButton::Left)
        .map_err(|_| Error::operation("could not create a mouse-move event"))?;
    post_to_pid(pid, &event);
    Ok(())
}

pub fn click(pid: i32, x: f64, y: f64, button: MouseButton, count: u8) -> Result<(), Error> {
    click_flags(pid, x, y, button, count, CGEventFlags::empty())
}

/// The click primitive, with modifier flags carried on every event so a
/// cmd-click and a shift-click reach the target as such.
fn click_flags(pid: i32, x: f64, y: f64, button: MouseButton, count: u8,
               flags: CGEventFlags) -> Result<(), Error> {
    let Some(source) = event_source() else {
        return Err(Error::operation("could not create an event source"));
    };
    for press in 1..=count.max(1) {
        let down = CGEvent::new_mouse_event(source.clone(), mouse_type_for(button),
            CGPoint::new(x, y), mouse_button_for(button))
            .map_err(|_| Error::operation("could not create a mouse-down event"))?;
        down.set_integer_value_field(
            core_graphics::event::EventField::MOUSE_EVENT_CLICK_STATE, press as i64);
        down.set_flags(flags);
        post_to_pid(pid, &down);
        std::thread::sleep(std::time::Duration::from_millis(12));

        let up = CGEvent::new_mouse_event(source.clone(), mouse_up_type_for(button),
            CGPoint::new(x, y), mouse_button_for(button))
            .map_err(|_| Error::operation("could not create a mouse-up event"))?;
        up.set_integer_value_field(
            core_graphics::event::EventField::MOUSE_EVENT_CLICK_STATE, press as i64);
        up.set_flags(flags);
        post_to_pid(pid, &up);
        std::thread::sleep(std::time::Duration::from_millis(45));
    }
    Ok(())
}

pub fn scroll(pid: i32, x: f64, y: f64, dx: i32, dy: i32) -> Result<(), Error> {
    let Some(source) = event_source() else {
        return Err(Error::operation("could not create an event source"));
    };
    // wheel1 is vertical, wheel2 horizontal; the crate takes pixels when asked for
    // CGScrollEventUnit::Pixel, which is what "pixel" scrolling means here.
    let event = CGEvent::new_scroll_event(
        source,
        core_graphics::event::ScrollEventUnit::PIXEL,
        2,
        dy,
        dx,
        0,
    )
        .map_err(|_| Error::operation("could not create a scroll event"))?;
    // `core-graphics` has no setter for an event's location, so the C symbol is
    // used directly: a scroll posted to a pid still needs to say where it
    // happened, or the target may ignore it.
    unsafe { CGEventSetLocation(event.as_ptr() as *mut c_void, CGPoint::new(x, y)) };
    post_to_pid(pid, &event);
    Ok(())
}

pub fn press_key(pid: i32, chord: &str) -> Result<(), Error> {
    let Some(parsed) = crate::keys::parse_chord(chord) else {
        return Err(Error::invalid(format!("unknown key chord \"{chord}\"")));
    };
    let Some(key_code) = crate::macos_keys::resolve(&parsed) else {
        return Err(Error::invalid(format!("no key code for chord \"{chord}\"")));
    };
    let flags = crate::macos_keys::chord_flags(parsed.modifiers);
    let modifier_keys = crate::macos_keys::modifier_key_codes(parsed.modifiers);
    let Some(source) = event_source() else {
        return Err(Error::operation("could not create an event source"));
    };

    // Modifier keys are posted explicitly so a target that reads key state sees
    // them, then the key itself, then the releases in reverse order.
    for (flag, code) in modifier_keys.iter().copied() {
        if let Ok(event) = CGEvent::new_keyboard_event(source.clone(), code, true) {
            event.set_flags(flag);
            post_to_pid(pid, &event);
            std::thread::sleep(std::time::Duration::from_millis(6));
        }
    }
    if let Ok(event) = CGEvent::new_keyboard_event(source.clone(), key_code, true) {
        event.set_flags(flags);
        post_to_pid(pid, &event);
        std::thread::sleep(std::time::Duration::from_millis(6));
    }
    if let Ok(event) = CGEvent::new_keyboard_event(source.clone(), key_code, false) {
        event.set_flags(flags);
        post_to_pid(pid, &event);
        std::thread::sleep(std::time::Duration::from_millis(6));
    }
    for (flag, code) in modifier_keys.iter().copied().rev() {
        if let Ok(event) = CGEvent::new_keyboard_event(source.clone(), code, false) {
            event.set_flags(flag);
            post_to_pid(pid, &event);
            std::thread::sleep(std::time::Duration::from_millis(6));
        }
    }
    Ok(())
}

pub fn type_text(pid: i32, text: &str, interval_ms: u64) -> Result<usize, Error> {
    let Some(source) = event_source() else {
        return Err(Error::operation("could not create an event source"));
    };
    let mut sent = 0;
    for character in text.chars() {
        let Ok(down) = CGEvent::new_keyboard_event(source.clone(), 0, true) else {
            continue;
        };
        // Unicode payload rather than a key code: layout and modifiers become
        // irrelevant, so any character works.
        down.set_string_from_utf16_unchecked(&[character as u16]);
        let Ok(up) = CGEvent::new_keyboard_event(source.clone(), 0, false) else {
            continue;
        };
        up.set_string_from_utf16_unchecked(&[character as u16]);
        post_to_pid(pid, &down);
        std::thread::sleep(std::time::Duration::from_millis(interval_ms));
        post_to_pid(pid, &up);
        if interval_ms > 0 {
            std::thread::sleep(std::time::Duration::from_millis(interval_ms));
        }
        sent += 1;
    }
    Ok(sent)
}

/// Accessibility trust, without prompting.
pub fn accessibility_trusted() -> bool {
    unsafe { AXIsProcessTrusted() }
}

/// Screen Recording state, read without prompting.
pub fn screen_recording_granted() -> bool {
    unsafe { CGPreflightScreenCaptureAccess() }
}

/// Whether the screen is locked. A locked session reports no windows and refuses
/// input, which is why the host treats it as "skip" rather than "failure".
pub fn session_locked() -> bool {
    use core_foundation::base::TCFType;
    use core_foundation::dictionary::CFDictionary;
    use core_foundation::string::CFString;
    unsafe {
        let session = CGSessionCopyCurrentDictionary();
        if session.is_null() {
            return false;
        }
        let dict = CFDictionary::<CFString, *mut c_void>::wrap_under_create_rule(session);
        let key = CFString::new("CGSSessionScreenIsLocked");
        let mut value: *const c_void = std::ptr::null();
        let present = core_foundation_sys::dictionary::CFDictionaryGetValueIfPresent(
            dict.as_concrete_TypeRef(),
            key.as_concrete_TypeRef() as *const c_void,
            &mut value,
        );
        if present == 0 || value.is_null() {
            return false;
        }
        // The value is a CFBoolean; CFBooleanGetValue is the only read that is
        // safe on it.
        CFBooleanGetValue(value as *mut c_void)
    }
}

/// Screenshot pixels per point for one display, by Core Graphics id.
///
/// The same ratio `window_scale` computes for windows on that display, so a
/// display screenshot and a window screenshot agree on what a pixel means.
pub fn display_scale(display_id: u32) -> Option<f64> {
    unsafe {
        let mut displays = vec![0u32; 16];
        let mut actual: u32 = 0;
        CGGetActiveDisplayList(16, displays.as_mut_ptr(), &mut actual);
        for display in displays.iter().take(actual as usize) {
            if *display != display_id {
                continue;
            }
            let bounds = CGDisplayBounds(*display);
            let width_px = CGDisplayPixelsWide(*display) as f64;
            if bounds.width > 0.0 && width_px > 0.0 {
                return Some((width_px / bounds.width).clamp(1.0, 4.0));
            }
        }
        None
    }
}

/// One entry per active display: id, bounds in top-left global points, and
/// the display's own pixel scale. The id can be passed to `screenshot`'s
/// `display_id` to capture that whole screen, and to `snapshot`/`actions`'
/// optional `display_id`? No: actions always name a window. Display-level
/// addressing is only for screenshots.
pub fn display_list() -> Vec<serde_json::Value> {
    unsafe {
        let mut displays = vec![0u32; 16];
        let mut actual: u32 = 0;
        CGGetActiveDisplayList(16, displays.as_mut_ptr(), &mut actual);
        let main = CGMainDisplayID();
        displays
            .iter()
            .take(actual as usize)
            .map(|display| {
                let bounds = CGDisplayBounds(*display);
                let width_px = CGDisplayPixelsWide(*display) as f64;
                let scale = if bounds.width > 0.0 && width_px > 0.0 {
                    width_px / bounds.width
                } else {
                    1.0
                };
                serde_json::json!({
                    "display_id": *display,
                    "main": *display == main,
                    "bounds": {
                        "x": bounds.x, "y": bounds.y,
                        "width": bounds.width, "height": bounds.height,
                    },
                    "scale": scale.clamp(1.0, 4.0),
                })
            })
            .collect()
    }
}

/// The union of every display, in top-left global points.
pub fn screens_union() -> serde_json::Value {
    unsafe {
        // One call with a fixed cap: asking twice is the documented pattern, but
        // the count-only form returns nothing on some configurations, so the
        // array is passed straight in and `actual` says how much was used.
        let mut displays = vec![0u32; 16];
        let mut actual: u32 = 0;
        CGGetActiveDisplayList(16, displays.as_mut_ptr(), &mut actual);
        // The anchor is the display whose AppKit origin is (0,0), i.e. the primary
        // one. Using the union of all screens would shift every coordinate on a
        // multi-display setup.
        let mut min_x = f64::MAX;
        let mut min_y = f64::MAX;
        let mut max_x = f64::MIN;
        let mut max_y = f64::MIN;
        for display in displays.iter().take(actual as usize) {
            let bounds = CGDisplayBounds(*display);
            min_x = min_x.min(bounds.x);
            min_y = min_y.min(bounds.y);
            max_x = max_x.max(bounds.x + bounds.width);
            max_y = max_y.max(bounds.y + bounds.height);
        }
        if min_x == f64::MAX {
            min_x = 0.0; min_y = 0.0; max_x = 0.0; max_y = 0.0;
        }
        let scale = window_scale(&Window {
            window_id: 0, pid: 0, owner: String::new(), title: String::new(),
            x: 0.0, y: 0.0, width: 0.0, height: 0.0, on_screen: true,
        });
        serde_json::json!({
            "x": min_x, "y": min_y,
            "width": max_x - min_x, "height": max_y - min_y,
            "backing_scale": scale,
        })
    }
}

// ---- additional platform surface ---------------------------------------------

/// Look a window up by its CGWindowID.
pub fn find_window_by_id(window_id: i64) -> Option<Window> {
    enumerate_windows(None, false)
        .into_iter()
        .find(|window| window.window_id == window_id)
}

/// Click with modifier flags held for the duration of the gesture.
pub fn click_with_modifiers(pid: i32, x: f64, y: f64, button: MouseButton, count: u8,
                            modifiers: &[String]) -> Result<(), Error> {
    let flags = flags_from_names(modifiers);
    click_flags(pid, x, y, button, count, flags)
}

/// Drag from one global point to another over `duration_ms`.
///
/// Intermediate points matter: a target that only listens for `mouseDragged` (a
/// slider, a text selection) ignores a jump from start to end.
pub fn drag(pid: i32, from: (f64, f64), to: (f64, f64), duration_ms: u64,
            modifiers: &[String]) -> Result<(), Error> {
    let Some(source) = event_source() else {
        return Err(Error::operation("could not create an event source"));
    };
    let flags = flags_from_names(modifiers);
    let steps = ((duration_ms as f64) / 16.0).ceil().max(1.0) as u64;

    let down = CGEvent::new_mouse_event(source.clone(), CGEventType::LeftMouseDown,
        CGPoint::new(from.0, from.1), CGMouseButton::Left)
        .map_err(|_| Error::operation("could not create a mouse-down event"))?;
    down.set_flags(flags);
    post_to_pid(pid, &down);

    for step in 1..=steps {
        let t = step as f64 / steps as f64;
        let x = from.0 + (to.0 - from.0) * t;
        let y = from.1 + (to.1 - from.1) * t;
        if let Ok(moved) = CGEvent::new_mouse_event(source.clone(), CGEventType::LeftMouseDragged,
            CGPoint::new(x, y), CGMouseButton::Left)
        {
            moved.set_flags(flags);
            post_to_pid(pid, &moved);
        }
        std::thread::sleep(std::time::Duration::from_millis(16));
    }

    let up = CGEvent::new_mouse_event(source, CGEventType::LeftMouseUp,
        CGPoint::new(to.0, to.1), CGMouseButton::Left)
        .map_err(|_| Error::operation("could not create a mouse-up event"))?;
    up.set_flags(flags);
    post_to_pid(pid, &up);
    Ok(())
}

/// Translate protocol modifier names into CGEventFlags.
fn flags_from_names(names: &[String]) -> CGEventFlags {
    let mut flags = CGEventFlags::empty();
    for name in names {
        match name.to_ascii_lowercase().as_str() {
            "cmd" | "command" | "meta" | "super" => flags.insert(CGEventFlags::CGEventFlagCommand),
            "shift" => flags.insert(CGEventFlags::CGEventFlagShift),
            "alt" | "option" | "opt" => flags.insert(CGEventFlags::CGEventFlagAlternate),
            "ctrl" | "control" => flags.insert(CGEventFlags::CGEventFlagControl),
            "fn" | "function" => flags.insert(CGEventFlags::CGEventFlagSecondaryFn),
            _ => {}
        }
    }
    flags
}

/// Press or release one modifier key, for the hold_key tool.
/// Hold or release one key, for the hold_key tool.
///
/// A bare modifier name (`"shift"`) is what this is mostly used for, and it is not a
/// chord: `parse_chord` rejects it, because pressing and releasing shift means nothing.
/// A full chord holds its modifier set and then the key itself.
pub fn hold_key(pid: i32, chord: &str, down: bool) -> Result<(), Error> {
    let Some(source) = event_source() else {
        return Err(Error::operation("could not create an event source"));
    };

    if let Some(modifiers) = crate::keys::parse_modifier_hold(chord) {
        for (flag, code) in crate::macos_keys::modifier_key_codes(modifiers) {
            if let Ok(event) = CGEvent::new_keyboard_event(source.clone(), code, down) {
                event.set_flags(flag);
                post_to_pid(pid, &event);
            }
        }
        return Ok(());
    }

    let Some(parsed) = crate::keys::parse_chord(chord) else {
        return Err(Error::invalid(format!("unknown key \"{chord}\"")));
    };
    let flags = crate::macos_keys::chord_flags(parsed.modifiers);
    for (flag, code) in crate::macos_keys::modifier_key_codes(parsed.modifiers) {
        if let Ok(event) = CGEvent::new_keyboard_event(source.clone(), code, down) {
            event.set_flags(flag);
            post_to_pid(pid, &event);
        }
    }
    let code = crate::macos_keys::resolve(&parsed)
        .ok_or_else(|| Error::invalid(format!("no key code for \"{chord}\"")))?;
    if let Ok(event) = CGEvent::new_keyboard_event(source, code, down) {
        event.set_flags(flags);
        post_to_pid(pid, &event);
    }
    Ok(())
}

/// Write text into a specific element through the accessibility API.
///
/// Returns `false` when the API refuses, which the caller turns into synthesized
/// key events rather than a failure: some apps accept only one of the two paths.
/// Ask the element to scroll itself into view (`AXScrollToVisible`).
///
/// An element can be in the accessibility tree while sitting outside its scroll
/// container. Clicking its stored frame would then miss it. The action is cheap
/// and the platform ignores it for elements that are already visible.
pub fn scroll_to_visible(pid: i32, window_id: i64, index: usize) -> Result<bool, Error> {
    let Some(node) = resolve_node(pid, window_id, index) else {
        return Ok(false);
    };
    let name = AttrName::new("AXScrollToVisible");
    let status = unsafe { AXUIElementPerformAction(node, name.0) };
    unsafe { CFRelease(node) };
    Ok(status == AX_ERROR_SUCCESS)
}

pub fn insert_text(pid: i32, window_id: i64, index: usize, text: &str) -> Result<bool, Error> {
    let Some(node) = resolve_node(pid, window_id, index) else {
        return Err(Error::not_found(format!(
            "element index {index} is not reachable in window {window_id}"
        )));
    };
    unsafe { AXUIElementSetMessagingTimeout(node, 2.0) };

    let focused = copy_bool(node, attrs::FOCUSED).unwrap_or(false);
    let string = core_foundation::string::CFString::new(text);
    let mut wrote = false;

    // kAXSelectedText inserts *at* the caret, which is what typing means; kAXValue
    // replaces the whole field, which would delete what the user already typed.
    if focused {
        let attribute = AttrName::new(attrs::SELECTED_TEXT);
        let status = unsafe {
            AXUIElementSetAttributeValue(node, attribute.0,
                string.as_concrete_TypeRef() as *mut c_void)
        };
        wrote = status == AX_ERROR_SUCCESS;
    }
    if !wrote {
        let focus_attribute = AttrName::new(attrs::FOCUSED);
        unsafe {
            AXUIElementSetAttributeValue(node, focus_attribute.0,
                kcf_boolean_true())
        };
        std::thread::sleep(std::time::Duration::from_millis(40));
        let attribute = AttrName::new(attrs::SELECTED_TEXT);
        let status = unsafe {
            AXUIElementSetAttributeValue(node, attribute.0,
                string.as_concrete_TypeRef() as *mut c_void)
        };
        wrote = status == AX_ERROR_SUCCESS;
    }
    unsafe { CFRelease(node) };
    Ok(wrote)
}

/// A CFBoolean true, for setting AXFocused.
fn kcf_boolean_true() -> CFTypeRef {
    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        static kCFBooleanTrue: *const c_void;
    }
    unsafe { kCFBooleanTrue as CFTypeRef }
}

/// What a user would recognize an application by.
pub fn identity(pid: i32) -> AppIdentity {
    let app = running_application_info(pid);
    match app {
        Some((bundle_id, name)) => {
            let mine = bundle_id == bundle_id_self();
            AppIdentity {
                pid,
                approvable: !mine && !bundle_id.is_empty(),
                bundle_id,
                name,
            }
        }
        None => AppIdentity {
            pid,
            bundle_id: String::new(),
            name: format!("pid {pid}"),
            approvable: false,
        },
    }
}

/// Raise a window and, failing that, bring its app forward.
/// (bundle id, localized name) for a running process.
fn running_application_info(pid: i32) -> Option<(String, String)> {
    use objc2_app_kit::NSRunningApplication;
    // NSRunningApplication is the only supported way to ask, and it is also what
    // makes an app "approvable": a pid with no running application has no identity
    // a human could consent to.
    NSRunningApplication::runningApplicationWithProcessIdentifier(pid)
        .map(|app| {
            let bundle_id = app.bundleIdentifier()
                .map(|id| id.to_string())
                .unwrap_or_default();
            let name = app.localizedName()
                .map(|name| name.to_string())
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| if bundle_id.is_empty() {
                    format!("pid {pid}")
                } else {
                    bundle_id.clone()
                });
            (bundle_id, name)
        })
}

/// The helper's own bundle id, so approving itself is refused.
fn bundle_id_self() -> String {
    use objc2_foundation::NSBundle;
    NSBundle::mainBundle()
        .bundleIdentifier()
        .map(|id| id.to_string())
        .unwrap_or_else(|| "com.local.dsh.computer-use".to_string())
}

/// The helper's bundle path, reported so a user can see which build is running.
pub fn bundle_id() -> String {
    bundle_id_self()
}

pub fn helper_path() -> String {
    use objc2_foundation::NSBundle;
    NSBundle::mainBundle().bundlePath().to_string()
}

/// All running applications a human could approve.
pub fn running_apps() -> Vec<AppInfo> {
    let workspace = objc2_app_kit::NSWorkspace::sharedWorkspace();
    let frontmost_pid = workspace
        .frontmostApplication()
        .map(|app| app.processIdentifier());
    let all = workspace.runningApplications();
    let mut result = Vec::new();
    for app in all.iter() {
        let bundle_id = app.bundleIdentifier().map(|id| id.to_string()).unwrap_or_default();
        if bundle_id.is_empty() {
            continue;
        }
        let name = app.localizedName().map(|name| name.to_string()).unwrap_or_else(|| bundle_id.clone());
        let pid = app.processIdentifier();
        result.push(AppInfo {
            bundle_id,
            name,
            path: String::new(),
            running: true,
            pid: Some(pid),
            frontmost: frontmost_pid == Some(pid),
        });
    }
    result.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    result
}

/// The installed applications, from the standard application directories.
pub fn installed_apps() -> Vec<AppInfo> {
    // `/System/Library/CoreServices` is where the system's own apps live: Finder,
    // Dock, SystemUIServer. Without it, a launch of "Finder" - the most obvious
    // app anyone would name - reported that no such application exists.
    let roots = [
        "/Applications".to_string(),
        "/Applications/Utilities".to_string(),
        "/System/Applications".to_string(),
        "/System/Applications/Utilities".to_string(),
        "/System/Library/CoreServices".to_string(),
        format!("{}/Applications", home_dir()),
    ];
    let mut result = Vec::new();
    for root in roots {
        let Ok(entries) = std::fs::read_dir(&root) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().map(|ext| ext != "app").unwrap_or(true) {
                continue;
            }
            let name = path.file_stem()
                .map(|stem| stem.to_string_lossy().to_string())
                .unwrap_or_default();
            let bundle_id = read_bundle_id(&path);
            if bundle_id.is_empty() {
                continue;
            }
            result.push(AppInfo {
                bundle_id,
                name,
                path: path.display().to_string(),
                running: false,
                pid: None,
                frontmost: false,
            });
        }
    }
    result.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    result
}

/// Read `CFBundleIdentifier` out of an app bundle's Info.plist.
fn read_bundle_id(path: &std::path::Path) -> String {
    let plist = path.join("Contents/Info.plist");
    let Ok(text) = std::fs::read(&plist) else { return String::new() };
    // The plist is either XML or binary. The XML form is what third-party apps
    // ship; for the binary form the bundle id is still present as a literal
    // string, so a targeted scan finds it without a plist parser.
    if let Ok(text) = std::str::from_utf8(&text) {
        if let Some(after) = text.split("<key>CFBundleIdentifier</key>").nth(1) {
            if let Some(start) = after.find("<string>") {
                if let Some(end) = after.find("</string>") {
                    return after[start + 8..end].trim().to_string();
                }
            }
        }
    }
    String::new()
}

fn home_dir() -> String {
    std::env::var("HOME").unwrap_or_else(|_| "/".to_string())
}

/// Where Glint keeps its state: access.json, cursor.json, the socket.
pub fn support_dir() -> std::path::PathBuf {
    std::path::PathBuf::from(home_dir())
        .join("Library/Application Support")
        .join("DSH Computer Use")
}

/// Launch or focus an application, without stealing focus unless asked.
///
/// `/usr/bin/open` is used rather than `NSWorkspace`: the workspace call needs a
/// completion block, and `open -g` expresses "do not bring it to the front" as a
/// flag instead of as a configuration object. It also keeps the launch out of this
/// process, exactly as launchd would do it.
pub fn launch_app(identifier: &str, activate: bool) -> Result<AppIdentity, Error> {
    let path = if identifier.starts_with('/') {
        let candidate = std::path::PathBuf::from(identifier);
        if candidate.exists() {
            Some(candidate)
        } else {
            None
        }
    } else {
        // A bundle id, an app name, or a unique substring of a name.
        let apps = installed_apps();
        let needle = identifier.to_lowercase();
        apps.iter()
            .find(|app| {
                app.bundle_id.to_lowercase() == needle
                    || app.name.to_lowercase() == needle
                    || app.name.to_lowercase().contains(&needle)
            })
            .map(|app| std::path::PathBuf::from(&app.path))
    };
    let Some(path) = path else {
        return Err(Error::not_found(format!("application \"{identifier}\" was not found")));
    };

    let mut command = std::process::Command::new("/usr/bin/open");
    if !activate {
        // -g: do not bring the app to the front. A launch that steals focus would
        // break the same promise the pointer makes.
        command.arg("-g");
    }
    command.arg("-a").arg(&path);
    let output = command.output()
        .map_err(|error| Error::operation(format!("could not run open: {error}")))?;
    if !output.status.success() {
        return Err(Error::operation(format!(
            "could not launch {}: {}",
            path.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }

    // `open` returns before the app has a window, so the pid is looked up by
    // waiting for the bundle to appear among running applications.
    let bundle_id = read_bundle_id(&path);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        if let Some(app) = running_apps().into_iter().find(|app| {
            app.bundle_id == bundle_id || app.path == path.display().to_string()
        }) {
            if let Some(pid) = app.pid {
                std::thread::sleep(std::time::Duration::from_millis(350));
                return Ok(identity(pid));
            }
        }
        if std::time::Instant::now() > deadline {
            return Err(Error::operation(format!(
                "{} was launched but never appeared among running applications",
                path.display()
            )));
        }
        std::thread::sleep(std::time::Duration::from_millis(120));
    }
}

/// Bring an application forward, as a user would by clicking its Dock icon.
/// Bring an application forward, on explicit request only.
///
/// This is the one tool in the product that genuinely changes the foreground app, and
/// it exists because some targets ignore posted events until they are active. Every
/// other tool must leave focus alone, so this is deliberately reachable only by name:
/// `glint_activate` is something the model asks for, never something an action does as
/// a side effect.
pub fn activate_app(pid: i32) -> Result<String, Error> {
    use objc2_app_kit::{NSApplicationActivationOptions, NSRunningApplication};
    let Some(app) = NSRunningApplication::runningApplicationWithProcessIdentifier(pid) else {
        return Err(Error::not_found(format!("no running application with pid {pid}")));
    };
    let name = app.localizedName().map(|name| name.to_string()).unwrap_or_default();
    let activated = app.activateWithOptions(NSApplicationActivationOptions::ActivateAllWindows);
    if !activated {
        return Err(Error::operation(format!("{name} refused to be activated")));
    }
    Ok(name)
}

/// Prompt for Accessibility, which is the only way macOS shows that dialog.
pub fn request_accessibility() -> bool {
    use core_foundation::dictionary::CFDictionary;
    let key = core_foundation::string::CFString::new("AXTrustedCheckOptionPrompt");
    let dictionary = CFDictionary::from_CFType_pairs(&[(
        key.as_CFType(),
        core_foundation::boolean::CFBoolean::true_value().as_CFType(),
    )]);
    unsafe { AXIsProcessTrustedWithOptions(dictionary.as_concrete_TypeRef() as *const c_void) }
}

/// Prompt for Screen Recording.
pub fn request_screen_recording() -> bool {
    unsafe { CGRequestScreenCaptureAccess() }
}

/// Open the exact System Settings pane, so a user whose switch is off does not have
/// to hunt for it.
pub fn open_privacy_pane(pane: &str) {
    use objc2_app_kit::NSWorkspace;
    use objc2_foundation::{NSString, NSURL};
    let url = format!("x-apple.systempreferences:com.apple.preference.security?Privacy_{pane}");
    if let Some(target) = NSURL::URLWithString(&NSString::from_str(&url)) {
        NSWorkspace::sharedWorkspace().openURL(&target);
    }
}

pub fn raise_window(window_id: i64) -> Result<bool, Error> {
    let Some(window) = find_window_by_id(window_id) else {
        return Err(Error::not_found(format!("window {window_id} is gone")));
    };
    let Some(element) = ax_window_for(window.pid, window_id) else {
        return Err(Error::not_found(format!(
            "accessibility window for {window_id} is not resolvable"
        )));
    };
    let action = AttrName::new("AXRaise");
    let status = unsafe { AXUIElementPerformAction(element, action.0) };
    unsafe { CFRelease(element) };
    Ok(status == AX_ERROR_SUCCESS)
}


impl crate::platform::Platform for MacPlatform {
    fn overlay(&self) -> &(dyn crate::platform::Overlay + Sync) {
        &self.overlay
    }

    fn name(&self) -> &'static str { "macos" }

    fn mark_ui_ready(&self) {
        self.overlay.mark_ready();
    }

    fn ui_ready(&self) -> bool {
        self.overlay.is_ready()
    }

    /// Seconds since the last *physical* input event.
    ///
    /// The combined-session clock is the right one: `CGEventPostToPid` does not
    /// disturb it (measured: it stayed at ~866s across repeated posts), while the
    /// HID clock is reset by posted events and would report constant activity from
    /// the helper's own actions. The point is to notice a human, not ourselves.
    fn seconds_since_user_input(&self) -> Option<f64> {
        unsafe {
            let seconds = CGEventSourceSecondsSinceLastEventType(
                /* kCGEventSourceStateCombinedSessionState */ 0,
                /* kCGAnyInputEventType */ 0xFFFF_FFFF,
            );
            if seconds.is_finite() && seconds >= 0.0 {
                Some(seconds)
            } else {
                None
            }
        }
    }

    /// True while the system reports secure keyboard input.
    ///
    /// That flag is set when a password field has focus. Text or keys injected now
    /// would go straight into a credential field, which is exactly where an agent
    /// must not type. The tools refuse rather than trying.
    fn secure_input_active(&self) -> bool {
        unsafe { IsSecureEventInputEnabled() }
    }

    /// `CGEventPostToPid` delivers into the target process's own event stream, so
    /// the pointer never moves and focus never changes.
    fn supports_background_input(&self) -> bool { true }

    fn input_delivery_name(&self) -> &'static str { "CGEventPostToPid" }

    fn list_windows(&self, pid: Option<i32>, on_screen_only: bool)
        -> Result<Vec<Window>, Error> {
        Ok(enumerate_windows(pid, on_screen_only))
    }

    fn find_window(&self, window_id: i64) -> Result<Option<Window>, Error> {
        Ok(find_window_by_id(window_id))
    }

    fn capture_window(&self, window_id: i64, max_dimension: Option<u32>)
        -> Result<Capture, Error> {
        // ScreenCaptureKit, not CGWindowListCreateImage: the per-window form of the
        // latter is gone on current systems and returns the composited desktop.
        crate::capture_macos::capture_window(window_id, max_dimension)
    }

    fn capture_display(&self, display_id: u32, max_dimension: Option<u32>)
        -> Result<Capture, Error> {
        crate::capture_macos::capture_display(display_id, max_dimension)
    }

    fn crop_region(&self, window_id: i64, x1: f64, y1: f64, x2: f64, y2: f64, padding: f64)
        -> Result<Capture, Error> {
        // Capture the whole window, then crop: ScreenCaptureKit has no
        // region-of-window capture, and cropping the full-resolution image is both
        // simpler and higher quality than capturing a region at a guessed size.
        let full = crate::capture_macos::capture_window(window_id, None)?;
        let image = decode_png(&full.png)?;
        unsafe {
            let width = CGImageGetWidth(image) as f64;
            let height = CGImageGetHeight(image) as f64;
            let left = (x1.min(x2) - padding).max(0.0);
            let top = (y1.min(y2) - padding).max(0.0);
            let right = (x1.max(x2) + padding).min(width);
            let bottom = (y1.max(y2) + padding).min(height);
            let rect = CGRectNull {
                x: left, y: top,
                width: (right - left).max(1.0),
                height: (bottom - top).max(1.0),
            };
            let cropped = CGImageCreateWithImageInRect(image, rect);
            CFRelease(image);
            if cropped.is_null() {
                return Err(Error::operation("could not crop the requested region"));
            }
            let png = encode_png(cropped, None)?;
            let (pixel_width, pixel_height) = (rect.width as u32, rect.height as u32);
            CFRelease(cropped);
            Ok(Capture { png, pixel_width, pixel_height, scale: full.scale })
        }
    }

    fn screens_union(&self) -> serde_json::Value { screens_union() }

    fn window_scale(&self, window: &Window) -> f64 { window_scale(window) }

    fn list_displays(&self) -> Vec<serde_json::Value> { display_list() }

    fn accessibility(&self, window_id: i64, max_elements: usize, max_depth: usize)
        -> Result<Vec<Element>, Error> {
        let Some(window) = find_window_by_id(window_id) else {
            return Ok(Vec::new());
        };
        read_tree(window.pid, window_id, max_elements, max_depth)
    }

    fn perform_action(&self, window_id: i64, element_index: usize, action: &str)
        -> Result<(), Error> {
        let Some(window) = find_window_by_id(window_id) else {
            return Err(Error::not_found(format!("window {window_id} is gone")));
        };
        perform_action(window.pid, window_id, element_index, action)
    }

    fn set_value(&self, window_id: i64, element_index: usize, value: &str)
        -> Result<(), Error> {
        let Some(window) = find_window_by_id(window_id) else {
            return Err(Error::not_found(format!("window {window_id} is gone")));
        };
        set_value(window.pid, window_id, element_index, value)
    }

    fn insert_text(&self, window_id: i64, element_index: usize, text: &str)
        -> Result<bool, Error> {
        let Some(window) = find_window_by_id(window_id) else {
            return Err(Error::not_found(format!("window {window_id} is gone")));
        };
        insert_text(window.pid, window_id, element_index, text)
    }

    fn scroll_to_visible(&self, window_id: i64, element_index: usize) -> Result<bool, Error> {
        let Some(window) = find_window_by_id(window_id) else {
            return Err(Error::not_found(format!("window {window_id} is gone")));
        };
        scroll_to_visible(window.pid, window_id, element_index)
    }

    fn move_pointer(&self, pid: i32, x: f64, y: f64) -> Result<(), Error> {
        mouse_move(pid, x, y)
    }

    fn click(&self, pid: i32, x: f64, y: f64, button: MouseButton, count: u8, modifiers: &[String])
        -> Result<(), Error> {
        click_with_modifiers(pid, x, y, button, count, modifiers)
    }

    fn drag(&self, pid: i32, from: (f64, f64), to: (f64, f64), duration_ms: u64, modifiers: &[String])
        -> Result<(), Error> {
        drag(pid, from, to, duration_ms, modifiers)
    }

    fn scroll(&self, pid: i32, x: f64, y: f64, dx: i32, dy: i32, modifiers: &[String])
        -> Result<(), Error> {
        let _ = modifiers;
        scroll(pid, x, y, dx, dy)
    }

    fn press_key(&self, pid: i32, chord: &str, repeats: u8) -> Result<(), Error> {
        for _ in 0..repeats.max(1) {
            press_key(pid, chord)?;
        }
        Ok(())
    }

    fn hold_key(&self, pid: i32, chord: &str, down: bool) -> Result<(), Error> {
        hold_key(pid, chord, down)
    }

    fn type_text(&self, pid: i32, text: &str, interval_ms: u64) -> Result<usize, Error> {
        type_text(pid, text, interval_ms)
    }

    fn identify(&self, pid: i32) -> AppIdentity {
        identity(pid)
    }

    fn running_apps(&self) -> Vec<AppInfo> { running_apps() }

    fn installed_apps(&self) -> Vec<AppInfo> { installed_apps() }

    fn launch(&self, identifier: &str, activate: bool) -> Result<AppIdentity, Error> {
        launch_app(identifier, activate)
    }

    fn activate(&self, pid: i32) -> Result<String, Error> { activate_app(pid) }

    fn raise_window(&self, window_id: i64) -> Result<bool, Error> { raise_window(window_id) }

    fn accessibility_trusted(&self) -> bool { accessibility_trusted() }

    fn screen_recording_granted(&self) -> bool { screen_recording_granted() }

    fn request_accessibility(&self) -> bool { request_accessibility() }

    fn request_screen_recording(&self) -> bool { request_screen_recording() }

    fn open_privacy_pane(&self, pane: &str) { open_privacy_pane(pane) }

    fn session_locked(&self) -> bool { session_locked() }

    fn helper_path(&self) -> String { helper_path() }

    fn bundle_id(&self) -> String { bundle_id() }

    fn ask_access(&self, identity: &AppIdentity, reason: &str) -> AccessChoice {
        self.overlay.ask_access(identity, reason)
    }

    fn validate_image(&self, path: &str) -> Result<(), Error> {
        self.overlay.validate_image(path)
    }

    fn pick_image_file(&self) -> Option<String> {
        self.overlay.pick_image_file()
    }

    fn support_dir(&self) -> std::path::PathBuf { support_dir() }
}
