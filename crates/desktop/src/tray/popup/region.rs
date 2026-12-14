//! GPUI's input region is a no-op on Windows. Clip the actual HWND so blank
//! space around the menu neither covers other apps nor intercepts their clicks.

use gpui_kit::{Bounds, Context, DevicePixels, Pixels, Task, Window};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows_sys::Win32::Foundation::{HWND, POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    ClientToScreen, CombineRgn, CreateRectRgn, DeleteObject, ERROR, HRGN, OffsetRgn, RGN_OR,
    SetWindowRgn,
};
use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowRect;

use super::{Panel, Placement, fallback};
use crate::{closing, lifecycle};

type Rect = Bounds<DevicePixels>;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Shape {
    root: Rect,
    child: Option<Rect>,
}

#[derive(Default)]
pub(super) struct Mask {
    last: Option<Shape>,
    pending: Option<Task<()>>,
}

impl Mask {
    pub(super) fn sync(
        &mut self,
        layout: Placement,
        child: Option<Bounds<Pixels>>,
        window: &Window,
        cx: &Context<'_, Panel>,
    ) {
        // Hidden windows can repaint on the default monitor before Windows
        // places them. Keep the first mask and its activation task until shown.
        let first = self.last.is_none();
        if !first && !window.is_window_active() {
            return;
        }
        let scale = if first {
            layout.scale
        } else {
            window.scale_factor()
        };
        let shape = Shape {
            root: layout.root.to_device_pixels(scale),
            // The list snaps its two edges independently at fractional DPI.
            child: child.map(|bounds| {
                Bounds::from_corners(
                    window.pixel_snap_point(bounds.origin),
                    window.pixel_snap_point(bounds.bottom_right()),
                )
                .to_device_pixels(scale)
            }),
        };
        if self.last == Some(shape) {
            return;
        }
        self.last = Some(shape);
        // SetWindowRgn can send synchronous window messages. Get the live handle
        // on the UI thread, then release the GPUI borrow before calling Windows.
        self.pending = Some(window.spawn(cx, async move |cx| {
            let Ok(handle) = cx.update(|window, _| hwnd(window)) else {
                return;
            };
            let applied = match handle {
                Some(hwnd) => shape.apply(hwnd),
                None if cfg!(test) => true, // GPUI's test window has no HWND.
                None => false,
            };
            if first || !applied {
                closing::may_have_closed(cx.update(|window, cx| {
                    if applied && !lifecycle::is_quitting(cx) {
                        window.activate_window();
                    } else {
                        window.remove_window();
                        if !lifecycle::is_quitting(cx) {
                            fallback(cx);
                        }
                    }
                }));
            }
        }));
    }
}

fn hwnd(window: &Window) -> Option<HWND> {
    let RawWindowHandle::Win32(raw) = HasWindowHandle::window_handle(window).ok()?.as_raw() else {
        return None;
    };
    Some(raw.hwnd.get() as HWND)
}

struct Region(HRGN);

impl Drop for Region {
    fn drop(&mut self) {
        // SAFETY: the region has not been transferred to Windows or selected into a DC.
        unsafe { DeleteObject(self.0) };
    }
}

impl Region {
    fn rectangle(left: i32, top: i32, right: i32, bottom: i32) -> Option<Self> {
        // SAFETY: these are local device coordinates, passed by value.
        let region = unsafe { CreateRectRgn(left, top, right, bottom) };
        if region.is_null() {
            None
        } else {
            Some(Self(region))
        }
    }
}

impl Shape {
    fn region(self) -> Option<Region> {
        let root = self.root;
        let result =
            Region::rectangle(root.left().0, root.top().0, root.right().0, root.bottom().0)?;
        if let Some(child) = self.child {
            // Include the narrow path across the gap, not the whole spare column.
            let flyout = Region::rectangle(
                child.left().min(root.right()).0,
                child.top().0,
                child.right().max(root.left()).0,
                child.bottom().0,
            )?;
            // SAFETY: both are live regions. CombineRgn permits using a source as destination.
            if unsafe { CombineRgn(result.0, result.0, flyout.0, RGN_OR) } == ERROR {
                return None;
            }
        }
        Some(result)
    }

    fn apply(self, window: HWND) -> bool {
        let Some(region) = self.region() else {
            return false;
        };
        let mut frame = RECT::default();
        let mut client = POINT::default();
        // SAFETY: the HWND was obtained from this live window on the same thread
        // without yielding. Both outputs are writable; we still own the region.
        let installed = unsafe {
            GetWindowRect(window, &raw mut frame) != 0
                && ClientToScreen(window, &raw mut client) != 0
                && OffsetRgn(region.0, client.x - frame.left, client.y - frame.top) != ERROR
                && SetWindowRgn(window, region.0, 1) != 0
        };
        if installed {
            // Windows now owns and frees this region when it is replaced or closed.
            std::mem::forget(region);
        }
        installed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{point, size};
    use windows_sys::Win32::Graphics::Gdi::PtInRegion;

    #[test]
    fn only_visible_panels_and_their_short_bridge_intercept_clicks() {
        let rect = |x, y, width, height| {
            Bounds::new(
                point(DevicePixels(x), DevicePixels(y)),
                size(DevicePixels(width), DevicePixels(height)),
            )
        };
        for (root, child, gap) in [(0, 335, 332), (275, 0, 272)] {
            for open in [false, true, false] {
                let region = Shape {
                    root: rect(root, 0, 330, 370),
                    child: open.then_some(rect(child, 180, 270, 54)),
                }
                .region()
                .unwrap();
                // SAFETY: the test owns the region throughout all point queries.
                let hit = |x, y| unsafe { PtInRegion(region.0, x, y) != 0 };
                assert!(hit(root + 20, 20));
                assert!(!hit(child + 20, 20));
                assert_eq!(hit(child + 20, 200), open);
                assert_eq!(hit(gap, 200), open);
                assert!(!hit(gap, 270));
            }
        }
    }
}
