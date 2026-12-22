//! macOS backend: Accessibility tree, screen capture, CGEvent input.
//!
//! Everything here is hand-written FFI to system frameworks so the crate
//! stays a single dependency-light binary. Calls are made from the MCP
//! server's single thread.

#![cfg(target_os = "macos")]
#![allow(non_snake_case)]

use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_double, c_int, c_long, c_void};
use std::process::Command;
use std::ptr;

use crate::protocol::{Label, WindowInfo};

type CFIndex = c_long;
type Boolean = u8;
type CFTypeRef = *const c_void;
type CFStringRef = *const c_void;
type CFArrayRef = *const c_void;
type CFAllocatorRef = *const c_void;
type AXUIElementRef = *const c_void;
type AXError = c_int;
type AXValueRef = *const c_void;

const UTF8: u32 = 0x0800_0100; // kCFStringEncodingUTF8
const MAX_NODES: usize = 1200;
const MAX_DEPTH: usize = 24;
const MAX_CHILDREN: usize = 80;

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct CGPoint {
    x: c_double,
    y: c_double,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct CGSize {
    width: c_double,
    height: c_double,
}

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXUIElementCreateApplication(pid: i32) -> AXUIElementRef;
    fn AXUIElementCopyAttributeValue(
        element: AXUIElementRef,
        attribute: CFStringRef,
        value: *mut CFTypeRef,
    ) -> AXError;
    fn AXUIElementPerformAction(element: AXUIElementRef, action: CFStringRef) -> AXError;
    fn AXUIElementSetAttributeValue(
        element: AXUIElementRef,
        attribute: CFStringRef,
        value: CFTypeRef,
    ) -> AXError;
    fn AXValueGetValue(value: AXValueRef, the_type: u32, value_ptr: *mut c_void) -> Boolean;
    fn AXValueGetTypeID() -> usize;
    fn AXIsProcessTrusted() -> Boolean;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFStringCreateWithCString(
        alloc: CFAllocatorRef,
        c_str: *const c_char,
        encoding: u32,
    ) -> CFStringRef;
    fn CFStringGetCString(
        s: CFStringRef,
        buffer: *mut c_char,
        buffer_size: CFIndex,
        encoding: u32,
    ) -> Boolean;
    fn CFStringGetLength(s: CFStringRef) -> CFIndex;
    fn CFArrayGetCount(a: CFArrayRef) -> CFIndex;
    fn CFArrayGetValueAtIndex(a: CFArrayRef, index: CFIndex) -> *const c_void;
    fn CFGetTypeID(obj: CFTypeRef) -> usize;
    fn CFStringGetTypeID() -> usize;
    fn CFArrayGetTypeID() -> usize;
    fn CFBooleanGetTypeID() -> usize;
    fn CFBooleanGetValue(b: CFTypeRef) -> Boolean;
    fn CFRetain(cf: CFTypeRef) -> CFTypeRef;
    fn CFRelease(cf: CFTypeRef);
    static kCFBooleanTrue: CFTypeRef;
    fn CFDictionaryGetValue(the_dict: CFTypeRef, key: *const c_void) -> *const c_void;
    fn CFDictionaryGetTypeID() -> usize;
    fn CFNumberGetValue(number: CFTypeRef, the_type: c_int, value_ptr: *mut c_void) -> Boolean;
    fn CFNumberGetTypeID() -> usize;
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGWindowListCopyWindowInfo(option: u32, relative_to_window: u32) -> CFArrayRef;
    static kCGWindowOwnerPID: CFStringRef;
    static kCGWindowLayer: CFStringRef;
    static kCGWindowBounds: CFStringRef;
    static kCGWindowIsOnscreen: CFStringRef;
    fn CGEventPostToPid(pid: i32, event: CFTypeRef);
    fn CGEventPost(tap: u32, event: CFTypeRef);
    fn CGEventCreateMouseEvent(
        source: CFTypeRef,
        mouse_type: u32,
        mouse_cursor_position: CGPoint,
        mouse_button: u32,
    ) -> CFTypeRef;
    fn CGEventCreateKeyboardEvent(source: CFTypeRef, key: u16, key_down: bool) -> CFTypeRef;
    fn CGEventKeyboardSetUnicodeString(event: CFTypeRef, length: usize, unicode_string: *const u16);
    fn CGEventSetFlags(event: CFTypeRef, flags: u64);
    fn CGEventCreateScrollWheelEvent(
        source: CFTypeRef,
        units: u32,
        wheel_count: u32,
        ...
    ) -> CFTypeRef;
}

/// A retained AX element, owned by the observation cache. Dropping releases it.
pub struct AxElement {
    pub ptr: *const c_void,
    pub role: String,
    pub title: String,
    pub description: String,
    pub identifier: String,
    pub enabled: bool,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Drop for AxElement {
    fn drop(&mut self) {
        unsafe { CFRelease(self.ptr) };
    }
}

impl AxElement {
    pub fn to_label(&self, index: usize) -> Label {
        Label {
            index,
            role: self.role.clone(),
            title: self.title.clone(),
            description: if self.description.is_empty() {
                None
            } else {
                Some(self.description.clone())
            },
            identifier: if self.identifier.is_empty() {
                None
            } else {
                Some(self.identifier.clone())
            },
            x: self.x,
            y: self.y,
            w: self.w,
            h: self.h,
            enabled: self.enabled,
        }
    }

    pub fn center(&self) -> (f64, f64) {
        (self.x + self.w / 2.0, self.y + self.h / 2.0)
    }
}

pub struct AppTree {
    pub elements: Vec<AxElement>,
    pub ax_text: String,
    pub window: WindowInfo,
}

unsafe fn cfstr(s: &str) -> CFStringRef {
    let c = CString::new(s).unwrap_or_default();
    CFStringCreateWithCString(ptr::null(), c.as_ptr(), UTF8)
}

unsafe fn copy_attr(el: AXUIElementRef, attr: &str) -> Option<CFTypeRef> {
    let a = cfstr(attr);
    let mut v: CFTypeRef = ptr::null();
    let err = AXUIElementCopyAttributeValue(el, a, &mut v);
    CFRelease(a);
    if err == 0 && !v.is_null() {
        Some(v)
    } else {
        None
    }
}

unsafe fn cf_to_string(v: CFTypeRef) -> Option<String> {
    if CFGetTypeID(v) != CFStringGetTypeID() {
        return None;
    }
    let len = CFStringGetLength(v as CFStringRef) as usize;
    let mut buf = vec![0u8; len * 4 + 1];
    let ok = CFStringGetCString(
        v as CFStringRef,
        buf.as_mut_ptr() as *mut c_char,
        buf.len() as CFIndex,
        UTF8,
    );
    if ok == 0 {
        return None;
    }
    Some(
        CStr::from_ptr(buf.as_ptr() as *const c_char)
            .to_string_lossy()
            .into_owned(),
    )
}

unsafe fn get_string(el: AXUIElementRef, attr: &str) -> String {
    match copy_attr(el, attr) {
        Some(v) => {
            let s = cf_to_string(v).unwrap_or_default();
            CFRelease(v);
            s
        }
        None => String::new(),
    }
}

unsafe fn get_bool(el: AXUIElementRef, attr: &str) -> Option<bool> {
    let v = copy_attr(el, attr)?;
    let out = if CFGetTypeID(v) == CFBooleanGetTypeID() {
        Some(CFBooleanGetValue(v) != 0)
    } else {
        None
    };
    CFRelease(v);
    out
}

unsafe fn get_ax_point(el: AXUIElementRef, attr: &str, value_type: u32) -> Option<(f64, f64)> {
    let v = copy_attr(el, attr)?;
    let mut out = (0.0, 0.0);
    let ok = if CFGetTypeID(v) == AXValueGetTypeID() {
        if value_type == 1 {
            let mut p = CGPoint::default();
            let ok = AXValueGetValue(v as AXValueRef, 1, &mut p as *mut _ as *mut c_void);
            out = (p.x, p.y);
            ok
        } else {
            let mut s = CGSize::default();
            let ok = AXValueGetValue(v as AXValueRef, 2, &mut s as *mut _ as *mut c_void);
            out = (s.width, s.height);
            ok
        }
    } else {
        0
    };
    CFRelease(v);
    if ok != 0 {
        Some(out)
    } else {
        None
    }
}

/// Ask AppKit / Chromium / Electron to expose the accessibility tree.
/// Best effort; older apps simply ignore the attributes.
unsafe fn enable_accessibility(pid: i32) {
    let app = AXUIElementCreateApplication(pid);
    if app.is_null() {
        return;
    }
    for attr in ["AXEnhancedUserInterface", "AXManualAccessibility"] {
        let a = cfstr(attr);
        let _ = AXUIElementSetAttributeValue(app, a, kCFBooleanTrue);
        CFRelease(a);
    }
    CFRelease(app);
}

unsafe fn walk(
    el: AXUIElementRef,
    depth: usize,
    labels: &mut Vec<Label>,
    raw: &mut Vec<AxElement>,
    text: &mut String,
) {
    if labels.len() >= MAX_NODES {
        return;
    }
    let role = get_string(el, "AXRole");
    let title = get_string(el, "AXTitle");
    let description = get_string(el, "AXDescription");
    let identifier = get_string(el, "AXIdentifier");
    let enabled = get_bool(el, "AXEnabled").unwrap_or(true);
    let (x, y) = get_ax_point(el, "AXPosition", 1).unwrap_or((0.0, 0.0));
    let (w, h) = get_ax_point(el, "AXSize", 2).unwrap_or((0.0, 0.0));

    let index = labels.len();
    let display = if !title.is_empty() {
        title.clone()
    } else if !description.is_empty() {
        description.clone()
    } else {
        identifier.clone()
    };
    text.push_str(&format!(
        "{index} {role} {display:?} ({x:.0},{y:.0},{w:.0},{h:.0}){}\n",
        if enabled { "" } else { " disabled" }
    ));
    labels.push(Label {
        index,
        role: role.clone(),
        title: title.clone(),
        description: if description.is_empty() {
            None
        } else {
            Some(description.clone())
        },
        identifier: if identifier.is_empty() {
            None
        } else {
            Some(identifier.clone())
        },
        x,
        y,
        w,
        h,
        enabled,
    });
    raw.push(AxElement {
        ptr: CFRetain(el),
        role,
        title,
        description,
        identifier,
        enabled,
        x,
        y,
        w,
        h,
    });

    if depth >= MAX_DEPTH || labels.len() >= MAX_NODES {
        return;
    }
    if let Some(children) = copy_attr(el, "AXChildren") {
        if CFGetTypeID(children) == CFArrayGetTypeID() {
            let n = CFArrayGetCount(children as CFArrayRef);
            for k in 0..n.min(MAX_CHILDREN as CFIndex) {
                let child = CFArrayGetValueAtIndex(children as CFArrayRef, k);
                if child.is_null() {
                    continue;
                }
                walk(child as AXUIElementRef, depth + 1, labels, raw, text);
                if labels.len() >= MAX_NODES {
                    break;
                }
            }
        }
        CFRelease(children);
    }
}

fn build_tree_once(pid: i32) -> Result<AppTree, String> {
    unsafe {
        enable_accessibility(pid);
        let app = AXUIElementCreateApplication(pid);
        if app.is_null() {
            return Err("could not create AX application element".into());
        }
        let mut labels: Vec<Label> = Vec::new();
        let mut raw: Vec<AxElement> = Vec::new();
        let mut text = String::new();
        let mut window = WindowInfo::default();

        if let Some(windows) = copy_attr(app, "AXWindows") {
            if CFGetTypeID(windows) == CFArrayGetTypeID() {
                let n = CFArrayGetCount(windows as CFArrayRef);
                if n > 0 {
                    let first = CFArrayGetValueAtIndex(windows as CFArrayRef, 0) as AXUIElementRef;
                    window.title = get_string(first, "AXTitle");
                    if let Some((x, y)) = get_ax_point(first, "AXPosition", 1) {
                        window.x = x;
                        window.y = y;
                    }
                    if let Some((w, h)) = get_ax_point(first, "AXSize", 2) {
                        window.w = w;
                        window.h = h;
                    }
                    walk(first, 0, &mut labels, &mut raw, &mut text);
                }
            }
            CFRelease(windows);
        }
        CFRelease(app);

        if labels.is_empty() {
            return Err(
                "empty accessibility tree (grant Accessibility permission in System Settings)"
                    .into(),
            );
        }
        Ok(AppTree {
            elements: raw,
            ax_text: text,
            window,
        })
    }
}

/// Walk the app's windows and build the indexed accessibility tree.
///
/// For browsers (`wait_web = true`), Chromium builds the web accessibility
/// tree asynchronously after `AXEnhancedUserInterface` is set (up to a couple
/// of seconds), so poll until an `AXWebArea` appears (max 2.5 s).
pub fn build_tree(pid: i32, wait_web: bool) -> Result<AppTree, String> {
    let first = build_tree_once(pid)?;
    if !wait_web || first.ax_text.contains("AXWebArea") {
        return Ok(first);
    }
    let mut best = first;
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(2500);
    while std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(120));
        if let Ok(tree) = build_tree_once(pid) {
            if tree.ax_text.contains("AXWebArea") {
                return Ok(tree);
            }
            best = tree;
        }
    }
    Ok(best)
}

pub fn ax_trusted() -> bool {
    unsafe { AXIsProcessTrusted() != 0 }
}

pub fn screen_capture_allowed() -> bool {
    unsafe { CGPreflightScreenCaptureAccess() }
}

fn run_capture(args: &[&str]) -> Option<String> {
    Command::new(args[0])
        .args(&args[1..])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
}

/// Parse the `ASN:0x0-...-"Name":` entries printed by `lsappinfo find`.
fn parse_asns(out: &str) -> Vec<String> {
    let mut asns = Vec::new();
    let mut rest = out;
    while let Some(start) = rest.find("ASN:") {
        let tail = &rest[start..];
        let Some(end) = tail.find('"') else { break };
        let asn = tail[..end].trim();
        if !asn.is_empty() {
            asns.push(asn.to_string());
        }
        rest = &tail[end + 1..];
    }
    asns
}

fn pid_of_asn(asn: &str) -> Option<i32> {
    let info = run_capture(&["lsappinfo", "info", "-only", "pid", asn])?;
    info.split('=')
        .nth(1)?
        .trim()
        .trim_matches('"')
        .parse::<i32>()
        .ok()
}

unsafe fn cg_number(v: *const c_void) -> Option<f64> {
    if v.is_null() || CFGetTypeID(v) != CFNumberGetTypeID() {
        return None;
    }
    let mut out: f64 = 0.0;
    // kCFNumberDoubleType
    if CFNumberGetValue(v, 13, &mut out as *mut f64 as *mut c_void) != 0 {
        Some(out)
    } else {
        None
    }
}

/// Pick the candidate pid that owns the frontmost visible app window.
/// The window list is ordered front to back; layer 0 is the normal window
/// layer. Tiny helper windows do not count as a usable window.
fn frontmost_window_pid(candidates: &[i32]) -> Option<i32> {
    if candidates.is_empty() {
        return None;
    }
    unsafe {
        // The on-screen-only option hides every app window while the session
        // is locked, so list all windows and check kCGWindowIsOnscreen.
        let list = CGWindowListCopyWindowInfo(0, 0);
        if list.is_null() {
            return None;
        }
        let n = CFArrayGetCount(list);
        let mut picked = None;
        for i in 0..n {
            let dict = CFArrayGetValueAtIndex(list, i);
            if dict.is_null() || CFGetTypeID(dict) != CFDictionaryGetTypeID() {
                continue;
            }
            let onscreen = CFDictionaryGetValue(dict, kCGWindowIsOnscreen);
            if onscreen.is_null()
                || CFGetTypeID(onscreen) != CFBooleanGetTypeID()
                || CFBooleanGetValue(onscreen) == 0
            {
                continue;
            }
            if cg_number(CFDictionaryGetValue(dict, kCGWindowLayer)) != Some(0.0) {
                continue;
            }
            let Some(pid) = cg_number(CFDictionaryGetValue(dict, kCGWindowOwnerPID)) else {
                continue;
            };
            let pid = pid as i32;
            if !candidates.contains(&pid) {
                continue;
            }
            let bounds = CFDictionaryGetValue(dict, kCGWindowBounds);
            if bounds.is_null() || CFGetTypeID(bounds) != CFDictionaryGetTypeID() {
                continue;
            }
            let width_key = cfstr("Width");
            let height_key = cfstr("Height");
            let width = cg_number(CFDictionaryGetValue(bounds, width_key)).unwrap_or(0.0);
            let height = cg_number(CFDictionaryGetValue(bounds, height_key)).unwrap_or(0.0);
            CFRelease(width_key);
            CFRelease(height_key);
            if width < 200.0 || height < 150.0 {
                continue;
            }
            picked = Some(pid);
            break;
        }
        CFRelease(list);
        picked
    }
}

/// pid of the app that is frontmost right now (`lsappinfo front`).
fn frontmost_app_pid() -> Option<i32> {
    let front = run_capture(&["lsappinfo", "front"])?;
    let asn = front.trim();
    if !asn.starts_with("ASN:") {
        return None;
    }
    pid_of_asn(asn)
}

/// Resolve an app (bundle id, name, or pid) to a pid.
///
/// One app can run several instances with the same bundle id (Chrome with an
/// extra `--user-data-dir` profile, for example). `lsappinfo find` returns
/// every ASN; prefer the frontmost app when it is one of them, otherwise the
/// instance that owns the frontmost visible window.
pub fn resolve_pid(app: &str) -> Option<i32> {
    let app = app.trim();
    if app.is_empty() {
        return None;
    }
    if let Ok(pid) = app.parse::<i32>() {
        return Some(pid);
    }
    if let Some(out) = run_capture(&["lsappinfo", "find", &format!("bundleID={app}")]) {
        let pids: Vec<i32> = parse_asns(&out)
            .iter()
            .filter_map(|asn| pid_of_asn(asn))
            .collect();
        if pids.len() > 1 {
            if let Some(front) = frontmost_app_pid() {
                if pids.contains(&front) {
                    return Some(front);
                }
            }
            return frontmost_window_pid(&pids).or_else(|| pids.first().copied());
        }
        if let Some(pid) = pids.first() {
            return Some(*pid);
        }
    }
    // Fall back to a name lookup over `lsappinfo list`.
    let list = run_capture(&["lsappinfo", "list"])?;
    let needle = app.to_ascii_lowercase();
    let mut hit = false;
    for line in list.lines() {
        if !hit {
            if let Some(pos) = line.find(") \"") {
                let rest = &line[pos + 3..];
                if let Some(end) = rest.find('"') {
                    let name = &rest[..end];
                    if name.to_ascii_lowercase() == needle {
                        hit = true;
                    }
                }
            }
        } else if let Some(pos) = line.find("pid = ") {
            let rest = &line[pos + 6..];
            let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(pid) = digits.parse::<i32>() {
                return Some(pid);
            }
            hit = false;
        }
    }
    None
}

pub fn capture_screen_png() -> Result<Vec<u8>, String> {
    let path = std::env::temp_dir().join(format!("smallskydive-{}.png", std::process::id()));
    let status = Command::new("/usr/sbin/screencapture")
        .args(["-x", "-t", "png", path.to_str().unwrap_or("")])
        .status()
        .map_err(|e| format!("screencapture failed: {e}"))?;
    if !status.success() {
        return Err("screencapture exited with an error".into());
    }
    let data = std::fs::read(&path).map_err(|e| format!("read screenshot: {e}"))?;
    let _ = std::fs::remove_file(&path);
    if data.is_empty() {
        return Err("screencapture returned no data (Screen Recording permission?)".into());
    }
    Ok(data)
}

/// Faster JPEG screen capture (about 0.16–0.21 s vs ~0.3 s for PNG) used by
/// the frame stream and the vision loops.
pub fn capture_screen_jpg() -> Result<Vec<u8>, String> {
    let path = std::env::temp_dir().join(format!("smallskydive-{}.jpg", std::process::id()));
    let status = Command::new("/usr/sbin/screencapture")
        .args(["-x", "-t", "jpg", path.to_str().unwrap_or("")])
        .status()
        .map_err(|e| format!("screencapture failed: {e}"))?;
    if !status.success() {
        return Err("screencapture exited with an error".into());
    }
    let data = std::fs::read(&path).map_err(|e| format!("read screenshot: {e}"))?;
    let _ = std::fs::remove_file(&path);
    if data.is_empty() {
        return Err("screencapture returned no data (Screen Recording permission?)".into());
    }
    Ok(data)
}

pub fn perform_press(ptr: *const c_void) -> bool {
    unsafe {
        let a = cfstr("AXPress");
        let err = AXUIElementPerformAction(ptr as AXUIElementRef, a);
        CFRelease(a);
        err == 0
    }
}

pub fn activate(pid: i32) {
    let script = format!(
        "tell application \"System Events\" to set frontmost of (first process whose unix id is {pid}) to true"
    );
    let _ = Command::new("osascript").args(["-e", &script]).output();
}

fn post_event(event: CFTypeRef, pid: i32, hid: bool) {
    unsafe {
        if hid {
            CGEventPost(0, event); // kCGHIDEventTap
        } else {
            CGEventPostToPid(pid, event);
        }
    }
}

pub fn click_at(pid: i32, x: f64, y: f64, right: bool, double: bool, hid: bool) {
    unsafe {
        let p = CGPoint { x, y };
        // best-effort pointer move when driving the real HID event stream
        if hid {
            let mv = CGEventCreateMouseEvent(ptr::null(), 5, p, 0);
            if !mv.is_null() {
                CGEventPost(0, mv);
                CFRelease(mv);
            }
        }
        let (down_type, up_type, button) = if right {
            (3u32, 4u32, 1u32)
        } else {
            (1u32, 2u32, 0u32)
        };
        let count = if double { 2 } else { 1 };
        for _ in 0..count {
            let down = CGEventCreateMouseEvent(ptr::null(), down_type, p, button);
            let up = CGEventCreateMouseEvent(ptr::null(), up_type, p, button);
            if !down.is_null() && !up.is_null() {
                post_event(down, pid, hid);
                post_event(up, pid, hid);
            }
            if !down.is_null() {
                CFRelease(down);
            }
            if !up.is_null() {
                CFRelease(up);
            }
        }
    }
}

pub fn type_text(pid: i32, text: &str, hid: bool) {
    let units: Vec<u16> = text.encode_utf16().collect();
    if units.is_empty() {
        return;
    }
    unsafe {
        let down = CGEventCreateKeyboardEvent(ptr::null(), 0, true);
        let up = CGEventCreateKeyboardEvent(ptr::null(), 0, false);
        if !down.is_null() {
            CGEventKeyboardSetUnicodeString(down, units.len(), units.as_ptr());
            post_event(down, pid, hid);
            CFRelease(down);
        }
        if !up.is_null() {
            CGEventKeyboardSetUnicodeString(up, units.len(), units.as_ptr());
            post_event(up, pid, hid);
            CFRelease(up);
        }
    }
}

fn key_code(name: &str) -> Option<u16> {
    let lower = name.to_ascii_lowercase();
    let table: &[(&str, u16)] = &[
        ("return", 36),
        ("enter", 36),
        ("tab", 48),
        ("space", 49),
        ("escape", 53),
        ("esc", 53),
        ("delete", 51),
        ("backspace", 51),
        ("forwarddelete", 117),
        ("left", 123),
        ("right", 124),
        ("down", 125),
        ("up", 126),
        ("home", 115),
        ("end", 119),
        ("pageup", 116),
        ("pagedown", 121),
        ("a", 0),
        ("s", 1),
        ("d", 2),
        ("f", 3),
        ("h", 4),
        ("g", 5),
        ("z", 6),
        ("x", 7),
        ("c", 8),
        ("v", 9),
        ("b", 11),
        ("q", 12),
        ("w", 13),
        ("e", 14),
        ("r", 15),
        ("y", 16),
        ("t", 17),
        ("1", 18),
        ("2", 19),
        ("3", 20),
        ("4", 21),
        ("6", 22),
        ("5", 23),
        ("9", 25),
        ("7", 26),
        ("8", 28),
        ("0", 29),
        ("o", 31),
        ("u", 32),
        ("i", 34),
        ("p", 35),
        ("l", 37),
        ("j", 38),
        ("k", 40),
        ("n", 45),
        ("m", 46),
    ];
    table.iter().find(|(n, _)| *n == lower).map(|(_, c)| *c)
}

pub fn press_key(pid: i32, combo: &str, hid: bool) {
    let mut flags: u64 = 0;
    let mut key: Option<u16> = None;
    for part in combo.split('+') {
        match part.trim().to_ascii_lowercase().as_str() {
            "cmd" | "command" | "meta" | "super" | "⌘" => flags |= 1 << 20, // kCGEventFlagMaskCommand
            "shift" | "⇧" => flags |= 1 << 17,
            "alt" | "option" | "opt" | "⌥" => flags |= 1 << 19,
            "ctrl" | "control" | "⌃" => flags |= 1 << 18,
            other => {
                if let Some(c) = key_code(other) {
                    key = Some(c);
                }
            }
        }
    }
    let Some(code) = key else { return };
    unsafe {
        let down = CGEventCreateKeyboardEvent(ptr::null(), code, true);
        let up = CGEventCreateKeyboardEvent(ptr::null(), code, false);
        if !down.is_null() {
            CGEventSetFlags(down, flags);
            post_event(down, pid, hid);
            CFRelease(down);
        }
        if !up.is_null() {
            CGEventSetFlags(up, flags);
            post_event(up, pid, hid);
            CFRelease(up);
        }
    }
}

pub fn scroll(pid: i32, direction: &str, pages: f64, hid: bool) {
    let sign = match direction {
        "down" => -1.0,
        "up" => 1.0,
        "left" => -1.0,
        "right" => 1.0,
        _ => -1.0,
    };
    let lines = ((pages * 10.0).round() as i32) * sign as i32;
    let (a, b) = if direction == "left" || direction == "right" {
        (lines, 0i32)
    } else {
        (0i32, lines)
    };
    unsafe {
        let ev = CGEventCreateScrollWheelEvent(ptr::null(), 1, 2, a, b);
        if !ev.is_null() {
            post_event(ev, pid, hid);
            CFRelease(ev);
        }
    }
}

pub fn open_url(url: &str) -> bool {
    Command::new("open")
        .arg(url)
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

pub fn open_app(app: &str) -> bool {
    Command::new("open")
        .args(["-a", app])
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct CGRect {
    origin: CGPoint,
    size: CGSize,
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGMainDisplayID() -> u32;
    fn CGDisplayBounds(display: u32) -> CGRect;
}

/// Size of the main display in points (used to map normalized 0-1000 vision
/// coordinates back to global screen coordinates).
pub fn main_display_points() -> (f64, f64) {
    unsafe {
        let id = CGMainDisplayID();
        let b = CGDisplayBounds(id);
        (b.size.width, b.size.height)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_asns_handles_multiple_instances() {
        let out = "ASN:0x0-0x7aa8aa1-\"Google_Chrome\": ASN:0x0-0x7bf4bed-\"Google_Chrome\":";
        assert_eq!(
            parse_asns(out),
            vec![
                "ASN:0x0-0x7aa8aa1-".to_string(),
                "ASN:0x0-0x7bf4bed-".to_string()
            ]
        );
        assert!(parse_asns("").is_empty());
    }
}
