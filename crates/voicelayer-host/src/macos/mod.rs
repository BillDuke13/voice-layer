//! macOS desktop host adapter (`AXUIElement`, multi-type `NSPasteboard`, `CGEvent`, `global-hotkey`).

use std::ffi::c_void;
use std::future::Future;
use std::pin::Pin;
use std::ptr;
use std::str::FromStr;
use std::time::Instant;

use core_graphics::event::{CGEvent, CGEventFlags, CGEventTapLocation};
use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};
use global_hotkey::hotkey::HotKey;
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_app_kit::{
    NSPasteboard, NSPasteboardItem, NSPasteboardTypeString, NSPasteboardWriting, NSWorkspace,
};
use objc2_foundation::{NSArray, NSData, NSString};
use tokio::sync::broadcast;
use tracing::{debug, warn};
use voicelayer_core::{
    FocusedAppContext, HostCapabilities, HotkeySettings, InjectTarget, InjectionMethod,
    InjectionPlan, InjectionReceipt, InjectionSettings,
};

use crate::clipboard::{
    restore_clipboard_if_unchanged, snapshot_clipboard, stage_transient_text, write_clipboard_text,
};
use crate::terminal::is_terminal_app;
use crate::{HostAdapter, HostError, HotkeyAction, HotkeyEvent};

// CoreFoundation / ApplicationServices / CoreGraphics minimal FFI for AXIsProcessTrusted,
// CGPreflightListenEventAccess & AXUIElement.
#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> bool;
    fn AXUIElementCreateSystemWide() -> *mut c_void;
    fn AXUIElementCopyAttributeValue(
        element: *const c_void,
        attribute: *const c_void,
        value: *mut *const c_void,
    ) -> i32;
    fn AXUIElementSetAttributeValue(
        element: *const c_void,
        attribute: *const c_void,
        value: *const c_void,
    ) -> i32;
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGPreflightListenEventAccess() -> bool;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(cf: *const c_void);
    fn CFGetTypeID(cf: *const c_void) -> usize;
    fn CFStringGetTypeID() -> usize;
    fn CFStringCreateWithBytes(
        alloc: *const c_void,
        bytes: *const u8,
        num_bytes: isize,
        encoding: u32,
        is_external: bool,
    ) -> *const c_void;
    fn CFStringGetLength(the_string: *const c_void) -> isize;
    fn CFStringGetMaximumSizeForEncoding(length: isize, encoding: u32) -> isize;
    fn CFStringGetCString(
        the_string: *const c_void,
        buffer: *mut u8,
        buffer_size: isize,
        encoding: u32,
    ) -> bool;
}

const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
const K_AX_ERROR_SUCCESS: i32 = 0;

/// RAII wrapper for CoreFoundation / AXUIElement owned references to prevent leaks or null releases.
struct CfOwned(*const c_void);

impl CfOwned {
    fn new(ptr: *const c_void) -> Option<Self> {
        if ptr.is_null() { None } else { Some(Self(ptr)) }
    }

    fn as_ptr(&self) -> *const c_void {
        self.0
    }
}

impl Drop for CfOwned {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` is a non-null owned CFTypeRef created or copied by CoreFoundation/AX.
            unsafe { CFRelease(self.0) };
        }
    }
}

/// Check whether macOS Accessibility (`AXIsProcessTrusted`) is granted to this process.
pub fn is_accessibility_trusted() -> bool {
    // SAFETY: AXIsProcessTrusted has no preconditions and takes no pointers.
    unsafe { AXIsProcessTrusted() }
}

/// Check whether macOS Input Monitoring (`CGPreflightListenEventAccess`) is granted.
pub fn is_input_monitoring_granted() -> bool {
    // SAFETY: CGPreflightListenEventAccess has no preconditions and takes no pointers.
    unsafe { CGPreflightListenEventAccess() }
}

/// Snapshot all pasteboard items and every UTI representation before pasting.
pub fn snapshot_pasteboard_items() -> Result<Vec<Vec<(String, Vec<u8>)>>, HostError> {
    let pb = NSPasteboard::generalPasteboard();
    let Some(items) = pb.pasteboardItems() else {
        return Ok(Vec::new());
    };
    let mut saved = Vec::new();
    for item in items.iter() {
        let mut reprs = Vec::new();
        for pb_type in item.types().iter() {
            if let Some(data) = item.dataForType(&pb_type) {
                reprs.push((pb_type.to_string(), data.to_vec()));
            }
        }
        if !reprs.is_empty() {
            saved.push(reprs);
        }
    }
    Ok(saved)
}

/// Write transient text onto `NSPasteboard` tagged so clipboard history managers ignore it.
pub fn write_transient_pasteboard(text: &str) -> Result<(), HostError> {
    let pb = NSPasteboard::generalPasteboard();
    pb.clearContents();
    let item = NSPasteboardItem::new();
    let ns_text = NSString::from_str(text);
    // SAFETY: NSPasteboardTypeString is a valid static NSPasteboardType.
    let string_type = unsafe { NSPasteboardTypeString };
    item.setString_forType(&ns_text, string_type);

    // Mark transient + auto-generated so Raycast / Paste / Maccy skip recording temporary paste.
    let transient = NSString::from_str("org.nspasteboard.TransientType");
    let autogen = NSString::from_str("org.nspasteboard.AutoGeneratedType");
    let empty_data = NSData::new();
    item.setData_forType(&empty_data, &transient);
    item.setData_forType(&empty_data, &autogen);

    let writing: Retained<ProtocolObject<dyn NSPasteboardWriting>> =
        ProtocolObject::from_retained(item);
    let objects = NSArray::from_retained_slice(&[writing]);
    if !pb.writeObjects(&objects) {
        return Err(HostError::MacOs(
            "NSPasteboard::writeObjects returned false for transient paste".to_owned(),
        ));
    }
    Ok(())
}

/// Restore a full multi-type `NSPasteboard` snapshot captured by [`snapshot_pasteboard_items`].
pub fn restore_pasteboard_items(snapshot: &[Vec<(String, Vec<u8>)>]) -> Result<(), HostError> {
    let pb = NSPasteboard::generalPasteboard();
    pb.clearContents();
    let mut items: Vec<Retained<ProtocolObject<dyn NSPasteboardWriting>>> =
        Vec::with_capacity(snapshot.len());
    for entry in snapshot {
        let item = NSPasteboardItem::new();
        for (uti, bytes) in entry {
            let ns_type = NSString::from_str(uti);
            let ns_data = NSData::with_bytes(bytes);
            item.setData_forType(&ns_data, &ns_type);
        }
        items.push(ProtocolObject::from_retained(item));
    }
    if !items.is_empty() {
        let arr = NSArray::from_retained_slice(&items);
        if !pb.writeObjects(&arr) {
            return Err(HostError::MacOs(
                "NSPasteboard::writeObjects returned false during clipboard restore".to_owned(),
            ));
        }
    }
    Ok(())
}

fn dispatch_cmd_v() -> Result<(), HostError> {
    let source = CGEventSource::new(CGEventSourceStateID::HIDSystemState)
        .map_err(|()| HostError::MacOs("CGEventSource creation failed".to_owned()))?;
    // macOS virtual keycode 9 = 'v'
    let key_down = CGEvent::new_keyboard_event(source.clone(), 9, true)
        .map_err(|()| HostError::MacOs("CGEvent key_down creation failed".to_owned()))?;
    key_down.set_flags(CGEventFlags::CGEventFlagCommand);
    let key_up = CGEvent::new_keyboard_event(source, 9, false)
        .map_err(|()| HostError::MacOs("CGEvent key_up creation failed".to_owned()))?;
    key_up.set_flags(CGEventFlags::CGEventFlagCommand);

    key_down.post(CGEventTapLocation::HID);
    std::thread::sleep(std::time::Duration::from_millis(10));
    key_up.post(CGEventTapLocation::HID);
    Ok(())
}

fn make_cf_string(s: &str) -> Option<CfOwned> {
    let ptr = unsafe {
        CFStringCreateWithBytes(
            ptr::null(),
            s.as_ptr(),
            s.len() as isize,
            K_CF_STRING_ENCODING_UTF8,
            false,
        )
    };
    CfOwned::new(ptr)
}

fn cf_string_to_rust(cf: *const c_void) -> Option<String> {
    if cf.is_null() {
        return None;
    }
    unsafe {
        if CFGetTypeID(cf) != CFStringGetTypeID() {
            return None;
        }
        let len = CFStringGetLength(cf);
        let max = CFStringGetMaximumSizeForEncoding(len, K_CF_STRING_ENCODING_UTF8) + 1;
        if max <= 1 {
            return None;
        }
        let mut buf = vec![0u8; max as usize];
        if CFStringGetCString(cf, buf.as_mut_ptr(), max, K_CF_STRING_ENCODING_UTF8) {
            let nul = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
            String::from_utf8(buf[..nul].to_vec()).ok()
        } else {
            None
        }
    }
}

fn frontmost_app_metadata() -> (Option<String>, Option<String>) {
    let workspace = NSWorkspace::sharedWorkspace();
    let Some(app) = workspace.frontmostApplication() else {
        return (None, None);
    };
    let app_id = app.bundleIdentifier().map(|s| s.to_string());
    let app_name = app.localizedName().map(|s| s.to_string());
    (app_id, app_name)
}

fn read_ax_focused_context() -> FocusedAppContext {
    let (app_id, app_name) = frontmost_app_metadata();
    let is_terminal = is_terminal_app(app_id.as_deref(), app_name.as_deref(), None);

    if !is_accessibility_trusted() {
        return FocusedAppContext {
            app_id,
            app_name,
            window_title: None,
            is_terminal,
            editable: false,
            selected_text: None,
        };
    }

    let Some(sys) = CfOwned::new(unsafe { AXUIElementCreateSystemWide() } as *const c_void) else {
        return FocusedAppContext {
            app_id,
            app_name,
            window_title: None,
            is_terminal,
            editable: false,
            selected_text: None,
        };
    };

    let Some(attr_focused) = make_cf_string("AXFocusedUIElement") else {
        return FocusedAppContext {
            app_id,
            app_name,
            window_title: None,
            is_terminal,
            editable: false,
            selected_text: None,
        };
    };

    let mut focused_ptr: *const c_void = ptr::null();
    let rc = unsafe {
        AXUIElementCopyAttributeValue(sys.as_ptr(), attr_focused.as_ptr(), &mut focused_ptr)
    };
    let Some(focused_el) = (rc == K_AX_ERROR_SUCCESS)
        .then(|| CfOwned::new(focused_ptr))
        .flatten()
    else {
        return FocusedAppContext {
            app_id,
            app_name,
            window_title: None,
            is_terminal,
            editable: false,
            selected_text: None,
        };
    };

    let selected_text = make_cf_string("AXSelectedText").and_then(|attr_sel| {
        let mut sel_ptr: *const c_void = ptr::null();
        let rc = unsafe {
            AXUIElementCopyAttributeValue(focused_el.as_ptr(), attr_sel.as_ptr(), &mut sel_ptr)
        };
        let owned = (rc == K_AX_ERROR_SUCCESS)
            .then(|| CfOwned::new(sel_ptr))
            .flatten()?;
        cf_string_to_rust(owned.as_ptr()).filter(|v| !v.is_empty())
    });

    let role = make_cf_string("AXRole").and_then(|attr_role| {
        let mut role_ptr: *const c_void = ptr::null();
        let rc = unsafe {
            AXUIElementCopyAttributeValue(focused_el.as_ptr(), attr_role.as_ptr(), &mut role_ptr)
        };
        let owned = (rc == K_AX_ERROR_SUCCESS)
            .then(|| CfOwned::new(role_ptr))
            .flatten()?;
        cf_string_to_rust(owned.as_ptr())
    });

    let editable = role
        .as_deref()
        .is_some_and(|r| r == "AXTextField" || r == "AXTextArea" || r == "AXComboBox");
    FocusedAppContext {
        app_id,
        app_name,
        window_title: None,
        is_terminal,
        editable,
        selected_text,
    }
}

fn try_ax_direct_insert(text: &str) -> Result<(), HostError> {
    if !is_accessibility_trusted() {
        return Err(HostError::MacOs(
            "Accessibility permission not granted".to_owned(),
        ));
    }
    let sys = CfOwned::new(unsafe { AXUIElementCreateSystemWide() } as *const c_void)
        .ok_or_else(|| HostError::MacOs("AXUIElementCreateSystemWide returned null".to_owned()))?;
    let attr_focused = make_cf_string("AXFocusedUIElement")
        .ok_or_else(|| HostError::MacOs("failed to allocate CFString".to_owned()))?;
    let mut focused_ptr: *const c_void = ptr::null();
    let rc = unsafe {
        AXUIElementCopyAttributeValue(sys.as_ptr(), attr_focused.as_ptr(), &mut focused_ptr)
    };
    let focused_el = (rc == K_AX_ERROR_SUCCESS)
        .then(|| CfOwned::new(focused_ptr))
        .flatten()
        .ok_or_else(|| HostError::MacOs("no focused AXUIElement".to_owned()))?;

    let attr_sel = make_cf_string("AXSelectedText")
        .ok_or_else(|| HostError::MacOs("failed to allocate CFString".to_owned()))?;
    let cf_text = make_cf_string(text)
        .ok_or_else(|| HostError::MacOs("failed to allocate CFString for payload".to_owned()))?;
    let set_rc = unsafe {
        AXUIElementSetAttributeValue(focused_el.as_ptr(), attr_sel.as_ptr(), cf_text.as_ptr())
    };

    if set_rc == K_AX_ERROR_SUCCESS {
        Ok(())
    } else {
        Err(HostError::MacOs(format!(
            "AXSelectedText set returned error code {set_rc}"
        )))
    }
}

/// Register macOS global hotkeys synchronously on the caller's thread (must be the macOS main
/// thread when running under AppKit/Tauri) and spawn a background receiver task forwarding events
/// to `tx`. Keep the returned [`GlobalHotKeyManager`] alive for the lifetime of the app.
pub fn spawn_macos_hotkeys(
    settings: HotkeySettings,
    tx: broadcast::Sender<HotkeyEvent>,
) -> (
    Option<GlobalHotKeyManager>,
    Option<std::thread::JoinHandle<()>>,
) {
    let manager = match GlobalHotKeyManager::new() {
        Ok(mgr) => mgr,
        Err(err) => {
            warn!(error = %err, "macOS GlobalHotKeyManager unavailable (requires active main-thread event loop)");
            return (None, None);
        }
    };

    let mut toggle_id = None;
    let mut ptt_id = None;
    let mut qa_id = None;
    let mut paste_id = None;

    let specs = [
        ("toggle", settings.toggle_dictation.as_str()),
        ("ptt", settings.push_to_talk.as_str()),
        ("quick_action", settings.quick_action.as_str()),
        ("paste_last", settings.paste_last.as_str()),
    ];

    let mut registered_count: usize = 0;
    for (name, accel) in specs {
        if accel.trim().is_empty() {
            continue;
        }
        match HotKey::from_str(accel) {
            Ok(hk) => match manager.register(hk) {
                Ok(()) => {
                    let id = hk.id();
                    registered_count += 1;
                    match name {
                        "toggle" => toggle_id = Some(id),
                        "ptt" => ptt_id = Some(id),
                        "quick_action" => qa_id = Some(id),
                        "paste_last" => paste_id = Some(id),
                        _ => {}
                    }
                    debug!(name, accel, id, "registered macOS global hotkey");
                }
                Err(err) => {
                    warn!(name, accel, error = %err, "failed to register macOS global hotkey");
                }
            },
            Err(err) => {
                warn!(name, accel, error = %err, "failed to parse macOS global hotkey");
            }
        }
    }

    if registered_count == 0 {
        return (Some(manager), None);
    }

    let handle = std::thread::Builder::new()
        .name("voicelayer-macos-hotkeys".to_owned())
        .spawn(move || {
            let receiver = GlobalHotKeyEvent::receiver();
            while let Ok(event) = receiver.recv() {
                let action = if Some(event.id()) == toggle_id
                    && event.state() == HotKeyState::Pressed
                {
                    Some(HotkeyAction::ToggleDictation)
                } else if Some(event.id()) == ptt_id {
                    match event.state() {
                        HotKeyState::Pressed => Some(HotkeyAction::PushToTalkPress),
                        HotKeyState::Released => Some(HotkeyAction::PushToTalkRelease),
                    }
                } else if Some(event.id()) == qa_id && event.state() == HotKeyState::Pressed {
                    Some(HotkeyAction::QuickAction)
                } else if Some(event.id()) == paste_id && event.state() == HotKeyState::Pressed {
                    Some(HotkeyAction::PasteLast)
                } else {
                    None
                };

                if let Some(action) = action
                    && tx.send(HotkeyEvent { action }).is_err()
                {
                    break;
                }
            }
        })
        .ok();

    (Some(manager), handle)
}

/// macOS desktop host adapter.
#[derive(Default)]
pub struct MacosHostAdapter;

impl MacosHostAdapter {
    pub fn new() -> Self {
        Self
    }
}

impl HostAdapter for MacosHostAdapter {
    fn capabilities<'a>(&'a self) -> Pin<Box<dyn Future<Output = HostCapabilities> + Send + 'a>> {
        Box::pin(async move {
            let ax = is_accessibility_trusted();
            let input_monitoring = is_input_monitoring_granted();
            let mut notes = Vec::new();
            if !ax {
                notes.push(
                    "Grant Accessibility permission in System Settings -> Privacy & Security -> Accessibility for direct insertion and Cmd+V paste.".to_owned(),
                );
            }
            if !input_monitoring {
                notes.push(
                    "Grant Input Monitoring permission in System Settings -> Privacy & Security -> Input Monitoring for global shortcuts.".to_owned(),
                );
            }
            HostCapabilities {
                platform: "macos".to_owned(),
                session_type: "aqua".to_owned(),
                atspi_available: false,
                portal_global_shortcuts: false,
                portal_remote_desktop: false,
                macos_accessibility_granted: ax,
                macos_input_monitoring_granted: input_monitoring,
                clipboard_available: true,
                preferred_injection: if ax {
                    "macos_ax_direct".to_owned()
                } else {
                    "clipboard_only".to_owned()
                },
                notes,
            }
        })
    }

    fn focused_context<'a>(
        &'a self,
    ) -> Pin<Box<dyn Future<Output = Result<FocusedAppContext, HostError>> + Send + 'a>> {
        Box::pin(async move {
            tokio::task::spawn_blocking(read_ax_focused_context)
                .await
                .map_err(|e| HostError::MacOs(e.to_string()))
        })
    }

    fn inject_gui<'a>(
        &'a self,
        plan: &'a InjectionPlan,
        settings: &'a InjectionSettings,
    ) -> Pin<Box<dyn Future<Output = Result<InjectionReceipt, HostError>> + Send + 'a>> {
        Box::pin(async move {
            let started = Instant::now();
            if plan.target == InjectTarget::ClipboardOnly {
                write_clipboard_text(&plan.payload).await?;
                return Ok(InjectionReceipt {
                    delivered: true,
                    method: InjectionMethod::ClipboardOnly,
                    target: InjectTarget::ClipboardOnly,
                    chars_injected: plan.payload.chars().count(),
                    clipboard_restored: false,
                    elapsed_ms: started.elapsed().as_millis() as u64,
                    focused_app: None,
                    detail: Some("copied text to macOS pasteboard".to_owned()),
                });
            }

            if matches!(
                plan.target,
                InjectTarget::Auto | InjectTarget::GuiAccessible
            ) {
                let text = plan.payload.clone();
                if tokio::task::spawn_blocking(move || try_ax_direct_insert(&text))
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .is_some()
                {
                    return Ok(InjectionReceipt {
                        delivered: true,
                        method: InjectionMethod::MacosAxDirect,
                        target: plan.target.clone(),
                        chars_injected: plan.payload.chars().count(),
                        clipboard_restored: false,
                        elapsed_ms: started.elapsed().as_millis() as u64,
                        focused_app: None,
                        detail: Some("inserted via macOS AXSelectedText".to_owned()),
                    });
                }
            }

            let should_restore = plan.restore_clipboard && settings.restore_clipboard;
            let snapshot = if should_restore {
                Some(snapshot_clipboard().await)
            } else {
                None
            };
            stage_transient_text(&plan.payload).await?;

            let pasted = tokio::task::spawn_blocking(dispatch_cmd_v)
                .await
                .ok()
                .and_then(Result::ok)
                .is_some();

            if !pasted {
                return Ok(InjectionReceipt {
                    delivered: true,
                    method: InjectionMethod::ClipboardOnly,
                    target: plan.target.clone(),
                    chars_injected: plan.payload.chars().count(),
                    clipboard_restored: false,
                    elapsed_ms: started.elapsed().as_millis() as u64,
                    focused_app: None,
                    detail: Some("CGEvent paste unavailable; text placed on clipboard".to_owned()),
                });
            }

            let restored = if let Some(snap) = snapshot {
                restore_clipboard_if_unchanged(snap, &plan.payload, settings.restore_delay_ms).await
            } else {
                false
            };

            Ok(InjectionReceipt {
                delivered: true,
                method: InjectionMethod::MacosPasteboardCgEvent,
                target: plan.target.clone(),
                chars_injected: plan.payload.chars().count(),
                clipboard_restored: restored,
                elapsed_ms: started.elapsed().as_millis() as u64,
                focused_app: None,
                detail: None,
            })
        })
    }
}
