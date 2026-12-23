//! Dragging app buttons, and tray icons, along the dock to put them in
//! another order. The others make way as the pointer passes them. Pinned
//! apps and tray icons keep their new order for good; the rest, until they
//! close.

use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, GetSystemMetrics, GetWindowRect, SM_CXDRAG};

use super::Host;
use super::bar::BarHit;
use super::flyout::FlyoutKind;
use super::tray::order_key;
use crate::layout::{RectF, RectI};

/// A button held down, and dragged once the pointer has moved enough.
pub(super) struct Press {
    /// The dock (index), the app's group key, and where it was pressed (px).
    bar: usize,
    key: String,
    at: (i32, i32),
    dragging: bool,
    /// A tray icon, `key` its order key.
    tray: bool,
}

/// The button a pointer at `pos` (along the dock) is on, the ends reaching
/// to infinity.
pub fn slot_at(cells: &[RectF], pos: f32, vertical: bool) -> Option<usize> {
    let end = |r: &RectF| if vertical { r.y + r.h } else { r.x + r.w };
    let last = cells.len().checked_sub(1)?;
    Some(cells.iter().position(|r| pos < end(r)).unwrap_or(last))
}

/// The tray order after icon `from` is dragged to `to`, on the dock or (`in_more`)
/// in the "^" flyout: the dock's icons, then the flyout's, then those of apps
/// not running now, as `before` had them.
pub fn tray_order_after(dock: &[String], more: &[String], before: &[String], in_more: bool, from: usize, to: usize) -> Vec<String> {
    let (dock, more) = if in_more { (dock.to_vec(), moved(more, from, to)) } else { (moved(dock, from, to), more.to_vec()) };
    let mut all = [dock, more].concat();
    let away: Vec<String> = before.iter().filter(|k| !all.contains(k)).cloned().collect();
    all.extend(away);
    all
}

/// The tray order after moving `key` across zones (between the dock and the
/// "^" overflow flyout).
pub fn tray_order_after_promote(dock: &[String], more: &[String], before: &[String], key: &str, promote: bool, insert_at: Option<usize>) -> Vec<String> {
    let mut dock: Vec<String> = dock.iter().filter(|k| k.as_str() != key).cloned().collect();
    let mut more: Vec<String> = more.iter().filter(|k| k.as_str() != key).cloned().collect();
    if promote {
        let pos = insert_at.unwrap_or(dock.len()).min(dock.len());
        dock.insert(pos, key.to_string());
    } else {
        let pos = insert_at.unwrap_or(0).min(more.len());
        more.insert(pos, key.to_string());
    }
    let mut all = [dock, more].concat();
    let away: Vec<String> = before.iter().filter(|k| !all.contains(k)).cloned().collect();
    all.extend(away);
    all
}

fn rect_of(hwnd: HWND) -> Option<RectI> {
    let mut r = RECT::default();
    unsafe { GetWindowRect(hwnd, &mut r) }.ok()?;
    Some(RectI { left: r.left, top: r.top, right: r.right, bottom: r.bottom })
}

fn cursor_pos() -> (i32, i32) {
    let mut p = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut p);
    }
    (p.x, p.y)
}

fn rect_contains(r: RectI, x: i32, y: i32, pad: i32) -> bool {
    x >= r.left - pad && x <= r.right + pad && y >= r.top - pad && y <= r.bottom + pad
}

fn distance_outside(r: RectI, x: i32, y: i32) -> i32 {
    let dx = if x < r.left { r.left - x } else if x > r.right { x - r.right } else { 0 };
    let dy = if y < r.top { r.top - y } else if y > r.bottom { y - r.bottom } else { 0 };
    dx.max(dy)
}

/// A press on an icon in the "^" flyout: which, where (px), and whether it
/// is being dragged.
#[derive(Clone, Copy)]
pub(super) struct FlyoutPress {
    icon: usize,
    at: (i32, i32),
    dragging: bool,
}

/// `list` with the item at `from` moved to `to`.
pub fn moved<T: Clone>(list: &[T], from: usize, to: usize) -> Vec<T> {
    let mut v = list.to_vec();
    if from < v.len() && to < v.len() {
        let item = v.remove(from);
        v.insert(to, item);
    }
    v
}

impl Host {
    /// The button went down on the "^" flyout's icon `icon`, at `at` (px).
    pub(super) fn flyout_press(&mut self, icon: Option<usize>, at: (i32, i32)) {
        self.flyout_press = icon.map(|icon| FlyoutPress { icon, at, dragging: false });
    }

    /// The pointer moved in the "^" flyout with the button down, over icon
    /// `over`; whether a drag is on.
    pub(super) fn flyout_drag(&mut self, hwnd: windows::Win32::Foundation::HWND, at: (i32, i32), over: Option<usize>) -> bool {
        let far = unsafe { GetSystemMetrics(SM_CXDRAG) }.max(4) * 2;
        let Some(mut p) = self.flyout_press else { return false };
        if !p.dragging {
            if (at.0 - p.at.0).abs().max((at.1 - p.at.1).abs()) < far {
                return false;
            }
            p.dragging = true;
            unsafe {
                SetCapture(hwnd);
            }
            self.tip.hide();
        }
        if let Some(to) = over.filter(|to| *to != p.icon) {
            self.move_tray_icon(true, p.icon, to);
            p.icon = to;
        }
        self.flyout_press = Some(p);
        true
    }

    /// The button came up in the "^" flyout; whether it ends a drag (and so
    /// isn't a click). When `committed` is true and the pointer is dropped on
    /// the dock, the icon is promoted onto the dock.
    pub(super) fn flyout_release(&mut self, committed: bool) -> bool {
        let Some(p) = self.flyout_press.take().filter(|p| p.dragging) else { return false };
        unsafe {
            let _ = ReleaseCapture();
        }
        if committed
            && let Some((bar, fly_rect)) = self
                .flyout
                .as_ref()
                .filter(|f| f.flyout.kind == FlyoutKind::TrayOverflow)
                .map(|f| (f.bar, rect_of(f.flyout.hwnd)))
            && let Some(dock_rect) = self.bars.get(bar).and_then(|b| b.dock())
        {
            let (sx, sy) = cursor_pos();
            let in_flyout = fly_rect.is_some_and(|r| rect_contains(r, sx, sy, 0));
            let scale: f32 = self.bars[bar].monitor.scale;
            let pad = (16.0_f32 * scale).round() as i32;
            if !in_flyout && rect_contains(dock_rect, sx, sy, pad)
                && let Some(icon) = self.tray_view.more.get(p.icon).cloned()
            {
                let vertical = self.side.is_vertical();
                let win_rect = rect_of(self.bars[bar].hwnd).unwrap_or(dock_rect);
                let pos = if vertical { sy - win_rect.top } else { sx - win_rect.left } as f32 / scale;
                let insert_at = slot_at(&self.bars[bar].parts.tray, pos, vertical);
                if self.set_tray_promoted(&icon, true, insert_at) {
                    return true;
                }
            }
        }
        self.save_tray_order();
        true
    }

    pub(super) fn save_tray_order(&self) {
        self.save("tray_order", &crate::settings::edit::toml_array(&self.cfg.tray_order));
    }

    pub(super) fn on_press(&mut self, i: usize, x: i32, y: i32) {
        self.press = match self.bars[i].hit(x, y) {
            Some(BarHit::Task(g)) => self.bar_groups(i).get(g).map(|g| Press { bar: i, key: g.key.clone(), at: (x, y), dragging: false, tray: false }),
            Some(BarHit::Tray(k)) => self.tray_view.shown.get(k).map(|ic| Press { bar: i, key: order_key(ic), at: (x, y), dragging: false, tray: true }),
            _ => None,
        };
    }

    /// The pointer moved with the button down; whether a drag is on.
    pub(super) fn on_drag(&mut self, i: usize, x: i32, y: i32) -> bool {
        let far = unsafe { GetSystemMetrics(SM_CXDRAG) }.max(4) * 2;
        let Some(p) = self.press.as_mut().filter(|p| p.bar == i) else { return false };
        if !p.dragging {
            if (x - p.at.0).abs().max((y - p.at.1).abs()) < far {
                return false;
            }
            p.dragging = true;
            let hwnd = self.bars[i].hwnd;
            unsafe {
                SetCapture(hwnd);
            }
            self.tip.hide();
            self.close_peek();
        }
        self.drag_to(i, x, y);
        true
    }

    fn drag_to(&mut self, i: usize, x: i32, y: i32) {
        let Some((key, tray)) = self.press.as_ref().map(|p| (p.key.clone(), p.tray)) else { return };
        let vertical = self.side.is_vertical();
        let pos = if vertical { y } else { x } as f32 / self.bars[i].monitor.scale;
        if tray {
            return self.drag_tray_to(i, &key, pos, vertical);
        }
        let groups = self.bar_groups(i);
        let Some(to) = slot_at(&self.bars[i].parts.tasks, pos, vertical) else { return };
        let Some(from) = groups.iter().position(|g| g.key == key) else { return };
        let Some(target) = groups.get(to).filter(|_| to != from).cloned() else { return };
        match (groups[from].pin, target.pin) {
            (Some(a), Some(b)) => {
                let list = self.cfg.pinned.clone().unwrap_or_default();
                self.cfg.pinned = Some(moved(&list, a, b));
                // Pins without an app of their own are told apart by place.
                if groups.iter().any(|g| g.key.starts_with("pin:")) {
                    self.icons.clear();
                }
                // The same pins in another order: nothing to read again, which
                // could hold up the drag at every step (#183).
                self.tasks.move_pin(a, b);
            }
            (None, None) => self.tasks.move_group(&key, &target.key),
            // Pinned apps stay in front of the rest.
            _ => return,
        }
        self.redraw_all();
        self.set_hover(i, Some(BarHit::Task(to)));
    }

    fn drag_tray_to(&mut self, i: usize, key: &str, pos: f32, vertical: bool) {
        let Some(to) = slot_at(&self.bars[i].parts.tray, pos, vertical) else { return };
        let Some(from) = self.tray_view.shown.iter().position(|ic| order_key(ic) == key) else { return };
        if from == to {
            return;
        }
        self.move_tray_icon(false, from, to);
        self.redraw_tray_bars();
        self.set_hover(i, Some(BarHit::Tray(to)));
    }

    /// The button came up, or the drag was broken off. Whether it ends a
    /// drag (and so isn't a click). When `committed` is true and a tray icon is
    /// dropped on "^", on the overflow flyout, or pulled well off the dock, it
    /// is demoted into the overflow flyout.
    pub(super) fn end_press(&mut self, committed: bool) -> bool {
        let Some(p) = self.press.take().filter(|p| p.dragging) else { return false };
        unsafe {
            let _ = ReleaseCapture();
        }
        if p.tray {
            if committed && p.bar < self.bars.len() {
                let (sx, sy) = cursor_pos();
                let scale: f32 = self.bars[p.bar].monitor.scale;
                let on_chevron = self.bars[p.bar]
                    .part_on_screen(BarHit::Chevron)
                    .is_some_and(|r| rect_contains(r, sx, sy, (6.0_f32 * scale).round() as i32));
                let on_overflow = self
                    .flyout
                    .as_ref()
                    .filter(|f| f.flyout.kind == FlyoutKind::TrayOverflow)
                    .and_then(|f| rect_of(f.flyout.hwnd))
                    .is_some_and(|r| rect_contains(r, sx, sy, (8.0_f32 * scale).round() as i32));
                let pulled_off = self.bars[p.bar]
                    .dock()
                    .is_some_and(|r| distance_outside(r, sx, sy) > (48.0_f32 * scale).round() as i32);
                if (on_chevron || on_overflow || pulled_off)
                    && let Some(icon) = self.tray_view.shown.iter().find(|ic| order_key(ic) == p.key).cloned()
                    && self.set_tray_promoted(&icon, false, Some(0))
                {
                    return true;
                }
            }
            self.save_tray_order();
            return true;
        }
        if self.tasks.groups().iter().any(|g| g.key == p.key && g.pin.is_some())
            && let Some(list) = self.cfg.pinned.clone()
        {
            self.save("pinned", &crate::settings::edit::toml_array(&list));
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pointer_is_always_over_some_button() {
        let cells: Vec<RectF> = (0..3).map(|i| RectF { x: 0.0, y: 50.0 + 36.0 * i as f32, w: 36.0, h: 36.0 }).collect();
        assert_eq!(slot_at(&cells, 0.0, true), Some(0));
        assert_eq!(slot_at(&cells, 100.0, true), Some(1));
        assert_eq!(slot_at(&cells, 900.0, true), Some(2));
        assert_eq!(slot_at(&[], 10.0, true), None);
    }

    #[test]
    fn a_tray_drag_keeps_the_order_of_the_other_place_and_of_apps_not_running() {
        let v = |s: &[&str]| s.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let (dock, more, before) = (v(&["a", "b"]), v(&["c", "d", "e"]), v(&["gone", "a", "b", "c", "d", "e"]));
        // In the "^" flyout: e goes first there.
        assert_eq!(tray_order_after(&dock, &more, &before, true, 2, 0), v(&["a", "b", "e", "c", "d", "gone"]));
        // On the dock.
        assert_eq!(tray_order_after(&dock, &more, &before, false, 0, 1), v(&["b", "a", "c", "d", "e", "gone"]));
    }

    #[test]
    fn the_others_make_way() {
        assert_eq!(moved(&["a", "b", "c", "d"], 0, 2), ["b", "c", "a", "d"]);
        assert_eq!(moved(&["a", "b", "c", "d"], 3, 1), ["a", "d", "b", "c"]);
        assert_eq!(moved(&["a"], 0, 4), ["a"]);
    }

    #[test]
    fn tray_promote_and_demote_update_order_and_keep_away_apps() {
        let v = |s: &[&str]| s.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let (dock, more, before) = (v(&["a", "b"]), v(&["c", "d"]), v(&["gone", "a", "b", "c", "d"]));
        // Promote "d" to index 1 on the dock.
        assert_eq!(tray_order_after_promote(&dock, &more, &before, "d", true, Some(1)), v(&["a", "d", "b", "c", "gone"]));
        // Demote "a" to index 0 in the overflow flyout.
        assert_eq!(tray_order_after_promote(&dock, &more, &before, "a", false, Some(0)), v(&["b", "a", "c", "d", "gone"]));
    }
}
