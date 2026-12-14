//! Tray geometry in display coordinates, then in the popup's local coordinates.

use super::{
    Bounds, DIVIDER, Entry, HEIGHT, INSET, Pixels, Section, VISIBLE_CHOICES, point, px, size,
};

const FLYOUT: f32 = 216.;
const GAP: f32 = 4.;
const PADDING: f32 = 2. * (INSET + 1.);

#[derive(Clone, Copy)]
pub(super) struct Placement {
    pub(super) window: Bounds<Pixels>,
    pub(super) root: Bounds<Pixels>,
    #[cfg(windows)]
    pub(super) scale: f32,
}

impl Placement {
    pub(super) fn left(self) -> bool {
        self.root.left() > px(0.)
    }

    pub(super) fn flyout(self, section: Section, list: Pixels) -> Bounds<Pixels> {
        let x = if self.left() {
            px(0.)
        } else {
            self.root.right() + px(GAP)
        };
        let height = list + px(PADDING);
        let y = row_top(Some(section)).min(self.window.size.height - height);
        Bounds::new(point(x, y), size(px(FLYOUT), height))
    }
}

// Both panels have identical insets: align the first choice with its opener.
fn row_top(section: Option<Section>) -> Pixels {
    let mut y = px(0.);
    for entry in Entry::ALL {
        if entry.starts_group() {
            y += px(DIVIDER);
        }
        if matches!(entry, Entry::Submenu(s) if Some(s) == section) {
            break;
        }
        y += px(HEIGHT);
    }
    y
}

pub(super) fn center(icon: tray_icon::Rect) -> tray_icon::dpi::PhysicalPosition<f64> {
    tray_icon::dpi::PhysicalPosition::new(
        icon.position.x + f64::from(icon.size.width) / 2.,
        icon.position.y + f64::from(icon.size.height) / 2.,
    )
}

fn root_bounds(icon: tray_icon::Rect, scale: f64, work: Bounds<Pixels>) -> Bounds<Pixels> {
    let at = center(icon).to_logical::<f32>(scale);
    let menu = size(px(264.), row_top(None) + px(PADDING));
    let mut origin = point(px(at.x) - menu.width / 2., px(at.y) - menu.height / 2.);
    if px(at.y) >= work.bottom() {
        origin.y = work.bottom() - menu.height;
    } else if px(at.y) <= work.top() {
        origin.y = work.top();
    } else if px(at.x) <= work.left() {
        origin.x = work.left();
    } else if px(at.x) >= work.right() {
        origin.x = work.right() - menu.width;
    } else {
        // The overflow tray floats inside the work area. Leave its icon visible.
        let top = px(icon.position.to_logical::<f32>(scale).y);
        origin.y = if top - work.top() >= menu.height {
            top - menu.height
        } else {
            top + px(icon.size.to_logical::<f32>(scale).height)
        };
    }
    origin.x = origin.x.min(work.right() - menu.width).max(work.left());
    origin.y = origin.y.min(work.bottom() - menu.height).max(work.top());
    Bounds::new(origin, menu)
}

pub(super) fn placement(
    icon: tray_icon::Rect,
    scale: f64,
    work: Bounds<Pixels>,
) -> Option<Placement> {
    let mut root = root_bounds(icon, scale, work);
    let column = px(FLYOUT + GAP);
    let width = root.size.width + column;
    if root.size.height > work.size.height || width > work.size.width {
        return None;
    }
    // Prefer opening right. If neither side fits, keep the nearer alignment by
    // moving both panels together just enough to fit on the wider side.
    let right = work.right() - root.right();
    let left = root.left() - work.left();
    let offset = if right < column && left > right {
        column
    } else {
        px(0.)
    };
    let x = (root.left() - offset).clamp(work.left(), work.right() - width);
    let bottom = row_top(Some(Section::Proxy)) + px(HEIGHT + 1.) * VISIBLE_CHOICES + px(PADDING);
    let window = Bounds::new(
        point(x, root.top()),
        size(width, bottom.min(work.bottom() - root.top())),
    );
    root.origin = point(offset, px(0.));
    Some(Placement {
        window,
        root,
        #[cfg(windows)]
        scale: tray_icon::dpi::Pixel::from_f64(scale),
    })
}
