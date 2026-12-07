//! Screen readers: a UI Automation provider for the dock. The window is a tool bar, each icon a
//! button with its name, state ("running, 2 notifications") and Invoke. Nodes hold only
//! (window, slot key) and read the live dock on every call, so nothing goes stale; a call that
//! arrives while `App` is busy fails softly and the reader asks again.

#![allow(non_upper_case_globals)] // Win32 constants matched in patterns

use windows::core::{implement, Error, Interface, Result};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Com::SAFEARRAY;
use windows::Win32::System::Ole::{SafeArrayCreateVector, SafeArrayPutElement};
use windows::Win32::System::Variant::{VARIANT, VT_I4};
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use super::{Dock, Slot};
use crate::app::App;

/// Posted to a dock window by Invoke / SetFocus: Box<String> slot key.
pub const WM_DOCK_INVOKE: u32 = super::WM_DOCK_DROP + 3;
pub const WM_DOCK_FOCUS: u32 = super::WM_DOCK_DROP + 4;

#[implement(IRawElementProviderSimple, IRawElementProviderFragment, IRawElementProviderFragmentRoot, IInvokeProvider)]
struct Node {
    hwnd: isize,
    /// "" = the dock itself.
    key: String,
}

fn node(hwnd: isize, key: &str) -> IRawElementProviderFragment {
    Node { hwnd, key: key.to_string() }.into()
}

fn none<T>() -> Result<T> {
    Err(Error::empty()) // S_OK with a null result: "no such element"
}

/// Run `f` on this node's dock window, if the app is free and the window still exists.
fn with_dock<R>(hwnd: isize, f: impl FnOnce(&Dock, Option<&str>) -> R) -> Option<R> {
    crate::with_app_pub(|a: &mut App| {
        let ds = a.dock.as_ref()?;
        let wi = ds.wins.iter().position(|d| d.hwnd.0 as isize == hwnd)?;
        let focus = ds.focus.as_ref().filter(|f| f.0 == wi).map(|f| f.1.as_str());
        Some(f(&ds.wins[wi], focus))
    })
    .flatten()
}

/// The slots a reader walks: icons, in order (separators and spacers are skipped).
fn items(d: &Dock) -> Vec<&Slot> {
    d.slots.iter().filter(|s| s.icon_like() && !s.leaving).collect()
}

impl Node_Impl {
    fn is_root(&self) -> bool {
        self.key.is_empty()
    }
}

impl IRawElementProviderSimple_Impl for Node_Impl {
    fn ProviderOptions(&self) -> Result<ProviderOptions> {
        Ok(ProviderOptions_ServerSideProvider | ProviderOptions_UseComThreading)
    }

    fn GetPatternProvider(&self, id: UIA_PATTERN_ID) -> Result<windows::core::IUnknown> {
        if id == UIA_InvokePatternId && !self.is_root() {
            let p: IInvokeProvider = Node { hwnd: self.hwnd, key: self.key.clone() }.into();
            return p.cast();
        }
        none()
    }

    fn GetPropertyValue(&self, id: UIA_PROPERTY_ID) -> Result<VARIANT> {
        if self.is_root() {
            return Ok(match id {
                UIA_NamePropertyId => VARIANT::from("Dock"),
                UIA_ControlTypePropertyId => VARIANT::from(UIA_ToolBarControlTypeId.0),
                UIA_AutomationIdPropertyId => VARIANT::from("PerchDock"),
                _ => VARIANT::default(),
            });
        }
        let key = self.key.as_str();
        let v = with_dock(self.hwnd, |d, focus| {
            let s = d.slots.iter().find(|s| s.key == key)?;
            Some(match id {
                UIA_NamePropertyId => VARIANT::from(s.name.as_str()),
                UIA_ControlTypePropertyId => VARIANT::from(UIA_ButtonControlTypeId.0),
                UIA_AutomationIdPropertyId => VARIANT::from(key),
                UIA_ItemStatusPropertyId => VARIANT::from(s.state().as_str()),
                UIA_HelpTextPropertyId => VARIANT::from("Enter opens; the menu key shows more"),
                UIA_IsKeyboardFocusablePropertyId | UIA_IsEnabledPropertyId => VARIANT::from(true),
                UIA_HasKeyboardFocusPropertyId => VARIANT::from(focus == Some(key)),
                _ => VARIANT::default(),
            })
        });
        Ok(v.flatten().unwrap_or_default())
    }

    fn HostRawElementProvider(&self) -> Result<IRawElementProviderSimple> {
        if self.is_root() {
            unsafe { UiaHostProviderFromHwnd(HWND(self.hwnd as *mut _)) }
        } else {
            none()
        }
    }
}

impl IRawElementProviderFragment_Impl for Node_Impl {
    fn Navigate(&self, dir: NavigateDirection) -> Result<IRawElementProviderFragment> {
        let key = self.key.clone();
        let root = self.is_root();
        let target = with_dock(self.hwnd, |d, _| {
            let v = items(d);
            let at = v.iter().position(|s| s.key == key);
            match (dir, root) {
                (NavigateDirection_Parent, false) => Some(String::new()),
                (NavigateDirection_FirstChild, true) => v.first().map(|s| s.key.clone()),
                (NavigateDirection_LastChild, true) => v.last().map(|s| s.key.clone()),
                (NavigateDirection_NextSibling, false) => at.and_then(|i| v.get(i + 1)).map(|s| s.key.clone()),
                (NavigateDirection_PreviousSibling, false) => at.and_then(|i| i.checked_sub(1)).and_then(|i| v.get(i)).map(|s| s.key.clone()),
                _ => None,
            }
        });
        match target.flatten() {
            Some(k) => Ok(node(self.hwnd, &k)),
            None => none(),
        }
    }

    fn GetRuntimeId(&self) -> Result<*mut SAFEARRAY> {
        if self.is_root() {
            return Ok(std::ptr::null_mut()); // the host window supplies it
        }
        let id = (crate::app::path_key(&self.key) & 0x7fff_ffff) as i32;
        unsafe {
            let sa = SafeArrayCreateVector(VT_I4, 0, 2);
            for (i, v) in [UiaAppendRuntimeId as i32, id].iter().enumerate() {
                SafeArrayPutElement(sa, &(i as i32), v as *const i32 as *const _)?;
            }
            Ok(sa)
        }
    }

    fn BoundingRectangle(&self) -> Result<UiaRect> {
        let key = self.key.clone();
        let r = with_dock(self.hwnd, |d, _| {
            let rects: Vec<[f32; 4]> = (0..d.slots.len()).filter(|&i| if key.is_empty() { d.slots[i].icon_like() } else { d.slots[i].key == key }).map(|i| d.slot_screen(i)).collect();
            // The dock: the union of its icons.
            rects.into_iter().reduce(|a, b| {
                let (x0, y0) = (a[0].min(b[0]), a[1].min(b[1]));
                [x0, y0, (a[0] + a[2]).max(b[0] + b[2]) - x0, (a[1] + a[3]).max(b[1] + b[3]) - y0]
            })
        });
        let r = r.flatten().unwrap_or([0.0; 4]);
        Ok(UiaRect { left: r[0] as f64, top: r[1] as f64, width: r[2] as f64, height: r[3] as f64 })
    }

    fn GetEmbeddedFragmentRoots(&self) -> Result<*mut SAFEARRAY> {
        Ok(std::ptr::null_mut())
    }

    fn SetFocus(&self) -> Result<()> {
        if !self.is_root() {
            post(self.hwnd, WM_DOCK_FOCUS, self.key.clone());
        }
        Ok(())
    }

    fn FragmentRoot(&self) -> Result<IRawElementProviderFragmentRoot> {
        Ok(Node { hwnd: self.hwnd, key: String::new() }.into())
    }
}

impl IRawElementProviderFragmentRoot_Impl for Node_Impl {
    fn ElementProviderFromPoint(&self, x: f64, y: f64) -> Result<IRawElementProviderFragment> {
        let hit = with_dock(self.hwnd, |d, _| {
            (0..d.slots.len())
                .filter(|&i| d.slots[i].icon_like())
                .find(|&i| {
                    let r = d.slot_screen(i);
                    (x as f32) >= r[0] && (x as f32) < r[0] + r[2] && (y as f32) >= r[1] && (y as f32) < r[1] + r[3]
                })
                .map(|i| d.slots[i].key.clone())
        });
        Ok(node(self.hwnd, &hit.flatten().unwrap_or_default()))
    }

    fn GetFocus(&self) -> Result<IRawElementProviderFragment> {
        match with_dock(self.hwnd, |_, f| f.map(str::to_string)).flatten() {
            Some(k) => Ok(node(self.hwnd, &k)),
            None => none(),
        }
    }
}

impl IInvokeProvider_Impl for Node_Impl {
    fn Invoke(&self) -> Result<()> {
        // Async, as UIA expects: the click runs on the dock's own message.
        post(self.hwnd, WM_DOCK_INVOKE, self.key.clone());
        Ok(())
    }
}

fn post(hwnd: isize, msg: u32, key: String) {
    let p = Box::into_raw(Box::new(key));
    unsafe {
        if PostMessageW(Some(HWND(hwnd as *mut _)), msg, WPARAM(0), LPARAM(p as isize)).is_err() {
            drop(Box::from_raw(p));
        }
    }
}

/// WM_GETOBJECT on a dock window.
pub fn get_object(hwnd: HWND, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
    if lp.0 as i32 != UiaRootObjectId {
        return None;
    }
    let root: IRawElementProviderSimple = Node { hwnd: hwnd.0 as isize, key: String::new() }.into();
    Some(unsafe { UiaReturnRawElementProvider(hwnd, wp, lp, &root) })
}

fn listening() -> bool {
    unsafe { UiaClientsAreListening().as_bool() }
}

/// The row changed: readers re-read the children.
pub fn changed(a: &App) {
    if !listening() {
        return;
    }
    let Some(ds) = &a.dock else { return };
    for d in &ds.wins {
        let root: IRawElementProviderSimple = Node { hwnd: d.hwnd.0 as isize, key: String::new() }.into();
        unsafe {
            let _ = UiaRaiseStructureChangedEvent(&root, StructureChangeType_ChildrenInvalidated, std::ptr::null_mut(), 0);
        }
    }
}

/// Keyboard focus moved to slot `key`: readers announce it.
pub fn focus_changed(a: &App, wi: usize, key: &str) {
    if !listening() {
        return;
    }
    let Some(d) = a.dock.as_ref().and_then(|ds| ds.wins.get(wi)) else { return };
    let n: IRawElementProviderSimple = Node { hwnd: d.hwnd.0 as isize, key: key.to_string() }.into();
    unsafe {
        let _ = UiaRaiseAutomationEvent(&n, UIA_AutomationFocusChangedEventId);
    }
}
