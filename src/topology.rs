use serde::{Deserialize, Serialize};

use crate::protocol::Edge;

/// Physical display rectangle in Windows virtual desktop pixel coordinates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitorRect {
    pub id: String,
    pub name: String,
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
    pub is_primary: bool,
}

impl MonitorRect {
    pub fn right(&self) -> i32 {
        self.left + self.width
    }

    pub fn bottom(&self) -> i32 {
        self.top + self.height
    }

    pub fn translated(&self, dx: i32, dy: i32) -> Self {
        let mut copy = self.clone();
        copy.left += dx;
        copy.top += dy;
        copy
    }

    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.left && x < self.right() && y >= self.top && y < self.bottom()
    }
}

/// Result of crossing a shared border from one laptop's monitor cluster into the other's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CrossingResult {
    /// Entry coordinate in the destination laptop's native virtual desktop space.
    pub target_x: i32,
    pub target_y: i32,
    /// Edge of the source monitor being crossed.
    pub exit_edge: Edge,
    /// Normalized position along the destination virtual desktop axis (0..=65535) for compact UDP transport.
    pub pos_ratio: u16,
}

/// 2D multi-monitor arrangement for two laptops.
/// Local monitors live at their native virtual desktop coordinates;
/// Peer monitors are placed in the same 2D space by shifting them by `peer_offset`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DesktopTopology {
    pub local_monitors: Vec<MonitorRect>,
    pub peer_monitors: Vec<MonitorRect>,
    pub peer_offset: (i32, i32),
}

impl DesktopTopology {
    pub fn new(
        local_monitors: Vec<MonitorRect>,
        peer_monitors: Vec<MonitorRect>,
        peer_offset: (i32, i32),
    ) -> Self {
        Self {
            local_monitors,
            peer_monitors,
            peer_offset,
        }
    }

    pub fn bounding_box(monitors: &[MonitorRect]) -> (i32, i32, i32, i32) {
        if monitors.is_empty() {
            return (0, 0, 1920, 1080);
        }
        let mut min_x = i32::MAX;
        let mut min_y = i32::MAX;
        let mut max_x = i32::MIN;
        let mut max_y = i32::MIN;
        for m in monitors {
            min_x = min_x.min(m.left);
            min_y = min_y.min(m.top);
            max_x = max_x.max(m.right());
            max_y = max_y.max(m.bottom());
        }
        (min_x, min_y, max_x, max_y)
    }

    /// Computes a clean default offset placing peer monitors adjacent to `edge` of local monitors.
    pub fn preset_offset(&self, edge: Edge) -> (i32, i32) {
        let (lx1, ly1, lx2, ly2) = Self::bounding_box(&self.local_monitors);
        let (px1, py1, px2, py2) = Self::bounding_box(&self.peer_monitors);
        let pw = px2 - px1;
        let ph = py2 - py1;
        let lw = lx2 - lx1;
        let lh = ly2 - ly1;

        match edge {
            Edge::Right => (lx2 - px1, ly1 - py1 + (lh - ph) / 2),
            Edge::Left => (lx1 - px2, ly1 - py1 + (lh - ph) / 2),
            Edge::Top => (lx1 - px1 + (lw - pw) / 2, ly1 - py2),
            Edge::Bottom => (lx1 - px1 + (lw - pw) / 2, ly2 - py1),
        }
    }

    /// Snaps a dragged `(raw_dx, raw_dy)` offset so Peer B's cluster attaches cleanly
    /// along an outer edge of Local A's monitors with zero gap and zero overlap.
    pub fn snap_peer_offset(&self, raw_dx: i32, raw_dy: i32) -> (i32, i32) {
        if self.local_monitors.is_empty() || self.peer_monitors.is_empty() {
            return (raw_dx, raw_dy);
        }

        let mut best: Option<(i64, i32, i32)> = None;

        for lm in &self.local_monitors {
            for pm in &self.peer_monitors {
                // Candidate 1: pm left touches lm right
                let candidates = [
                    // Peer on Right of Local
                    (
                        lm.right() - pm.left,
                        raw_dy.clamp(lm.top - pm.bottom() + 40, lm.bottom() - pm.top - 40),
                    ),
                    // Peer on Left of Local
                    (
                        lm.left - pm.right(),
                        raw_dy.clamp(lm.top - pm.bottom() + 40, lm.bottom() - pm.top - 40),
                    ),
                    // Peer on Bottom of Local
                    (
                        raw_dx.clamp(lm.left - pm.right() + 40, lm.right() - pm.left - 40),
                        lm.bottom() - pm.top,
                    ),
                    // Peer on Top of Local
                    (
                        raw_dx.clamp(lm.left - pm.right() + 40, lm.right() - pm.left - 40),
                        lm.top - pm.bottom(),
                    ),
                ];

                for (cx, cy) in candidates {
                    if self.clusters_overlap(cx, cy) {
                        continue;
                    }
                    // Also snap alignment if within 60px of top/left edge
                    let mut snapped_x = cx;
                    let mut snapped_y = cy;
                    if (pm.top + snapped_y - lm.top).abs() <= 60 {
                        let try_y = lm.top - pm.top;
                        if !self.clusters_overlap(snapped_x, try_y) {
                            snapped_y = try_y;
                        }
                    }
                    if (pm.left + snapped_x - lm.left).abs() <= 60 {
                        let try_x = lm.left - pm.left;
                        if !self.clusters_overlap(try_x, snapped_y) {
                            snapped_x = try_x;
                        }
                    }

                    let dist_sq = (snapped_x - raw_dx) as i64 * (snapped_x - raw_dx) as i64
                        + (snapped_y - raw_dy) as i64 * (snapped_y - raw_dy) as i64;
                    if best.map_or(true, |(b_dist, _, _)| dist_sq < b_dist) {
                        best = Some((dist_sq, snapped_x, snapped_y));
                    }
                }
            }
        }

        best.map(|(_, x, y)| (x, y)).unwrap_or((raw_dx, raw_dy))
    }

    fn clusters_overlap(&self, dx: i32, dy: i32) -> bool {
        for lm in &self.local_monitors {
            for pm in &self.peer_monitors {
                let p = pm.translated(dx, dy);
                let overlap_x = lm.left < p.right() && p.left < lm.right();
                let overlap_y = lm.top < p.bottom() && p.top < lm.bottom();
                if overlap_x && overlap_y {
                    return true;
                }
            }
        }
        false
    }

    /// Checks whether a cursor at `(local_x, local_y)` on this PC has reached a shared border
    /// with any peer monitor. If so, returns the exact destination coordinates on the peer.
    pub fn check_exit_to_peer(&self, local_x: i32, local_y: i32) -> Option<CrossingResult> {
        let (dx, dy) = self.peer_offset;
        const EDGE_TOL: i32 = 1;
        const BORDER_TOL: i32 = 4;
        const INSET: i32 = 3;

        for lm in &self.local_monitors {
            if !lm.contains(local_x, local_y)
                && !(local_x >= lm.left - 1
                    && local_x <= lm.right()
                    && local_y >= lm.top - 1
                    && local_y <= lm.bottom())
            {
                continue;
            }

            for pm in &self.peer_monitors {
                let p = pm.translated(dx, dy);

                // Crossing Right edge of local monitor into Left edge of peer monitor
                if local_x >= lm.right() - 1 - EDGE_TOL
                    && (p.left - lm.right()).abs() <= BORDER_TOL
                    && local_y >= p.top
                    && local_y < p.bottom()
                {
                    let target_x = (pm.left + INSET).min(pm.right() - 1);
                    let target_y = (local_y - dy).clamp(pm.top, pm.bottom() - 1);
                    return Some(self.make_crossing(target_x, target_y, Edge::Right, true));
                }

                // Crossing Left edge of local monitor into Right edge of peer monitor
                if local_x <= lm.left + EDGE_TOL
                    && (p.right() - lm.left).abs() <= BORDER_TOL
                    && local_y >= p.top
                    && local_y < p.bottom()
                {
                    let target_x = (pm.right() - 1 - INSET).max(pm.left);
                    let target_y = (local_y - dy).clamp(pm.top, pm.bottom() - 1);
                    return Some(self.make_crossing(target_x, target_y, Edge::Left, true));
                }

                // Crossing Bottom edge of local monitor into Top edge of peer monitor
                if local_y >= lm.bottom() - 1 - EDGE_TOL
                    && (p.top - lm.bottom()).abs() <= BORDER_TOL
                    && local_x >= p.left
                    && local_x < p.right()
                {
                    let target_x = (local_x - dx).clamp(pm.left, pm.right() - 1);
                    let target_y = (pm.top + INSET).min(pm.bottom() - 1);
                    return Some(self.make_crossing(target_x, target_y, Edge::Bottom, true));
                }

                // Crossing Top edge of local monitor into Bottom edge of peer monitor
                if local_y <= lm.top + EDGE_TOL
                    && (p.bottom() - lm.top).abs() <= BORDER_TOL
                    && local_x >= p.left
                    && local_x < p.right()
                {
                    let target_x = (local_x - dx).clamp(pm.left, pm.right() - 1);
                    let target_y = (pm.bottom() - 1 - INSET).max(pm.top);
                    return Some(self.make_crossing(target_x, target_y, Edge::Top, true));
                }
            }
        }
        None
    }

    /// Checks whether a cursor at `(peer_x, peer_y)` on the peer PC has crossed back into
    /// any local monitor.
    pub fn check_return_to_local(&self, peer_x: i32, peer_y: i32) -> Option<CrossingResult> {
        let inverted = DesktopTopology {
            local_monitors: self.peer_monitors.clone(),
            peer_monitors: self.local_monitors.clone(),
            peer_offset: (-self.peer_offset.0, -self.peer_offset.1),
        };
        inverted.check_exit_to_peer(peer_x, peer_y)
    }

    fn make_crossing(
        &self,
        target_x: i32,
        target_y: i32,
        exit_edge: Edge,
        to_peer: bool,
    ) -> CrossingResult {
        let target_monitors = if to_peer {
            &self.peer_monitors
        } else {
            &self.local_monitors
        };
        let (x1, y1, x2, y2) = Self::bounding_box(target_monitors);
        let pos_ratio = match exit_edge {
            Edge::Right | Edge::Left => normalize_axis(target_y, y1, (y2 - y1).max(1)),
            Edge::Top | Edge::Bottom => normalize_axis(target_x, x1, (x2 - x1).max(1)),
        };
        CrossingResult {
            target_x,
            target_y,
            exit_edge,
            pos_ratio,
        }
    }
}

fn normalize_axis(val: i32, origin: i32, span: i32) -> u16 {
    if span <= 1 {
        return 0;
    }
    let clamped = (val - origin).clamp(0, span - 1) as u64;
    ((clamped * u16::MAX as u64) / (span - 1) as u64) as u16
}

/// Enumerates all physical displays attached to this Windows PC using `EnumDisplayMonitors`.
#[cfg(windows)]
pub fn enumerate_local_monitors() -> Vec<MonitorRect> {
    use std::mem::size_of;
    use windows_sys::Win32::Foundation::{BOOL, LPARAM, RECT};
    use windows_sys::Win32::Graphics::Gdi::{
        EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW,
    };

    const MONITORINFOF_PRIMARY: u32 = 1;

    unsafe extern "system" fn enum_proc(
        hmon: HMONITOR,
        _hdc: HDC,
        _rect: *mut RECT,
        data: LPARAM,
    ) -> BOOL {
        let list = &mut *(data as *mut Vec<MonitorRect>);
        let mut info: MONITORINFOEXW = std::mem::zeroed();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        if GetMonitorInfoW(hmon, &mut info.monitorInfo as *mut _) != 0 {
            let r = info.monitorInfo.rcMonitor;
            let raw_name = &info.szDevice;
            let end = raw_name
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(raw_name.len());
            let device_str = String::from_utf16_lossy(&raw_name[..end]);
            let clean_name = device_str
                .trim_start_matches("\\\\.\\")
                .to_string();
            let idx = list.len() + 1;
            list.push(MonitorRect {
                id: if clean_name.is_empty() {
                    format!("DISPLAY{idx}")
                } else {
                    clean_name.clone()
                },
                name: format!("Display {idx} ({}x{})", r.right - r.left, r.bottom - r.top),
                left: r.left,
                top: r.top,
                width: (r.right - r.left).max(1),
                height: (r.bottom - r.top).max(1),
                is_primary: (info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY) != 0,
            });
        }
        1
    }

    let mut monitors: Vec<MonitorRect> = Vec::new();
    unsafe {
        EnumDisplayMonitors(
            std::ptr::null_mut(),
            std::ptr::null(),
            Some(enum_proc),
            (&mut monitors as *mut Vec<MonitorRect>) as LPARAM,
        );
    }

    if monitors.is_empty() {
        let rect = crate::win32_input::get_virtual_screen();
        monitors.push(MonitorRect {
            id: "DISPLAY1".to_string(),
            name: format!("Display 1 ({}x{})", rect.width, rect.height),
            left: rect.left,
            top: rect.top,
            width: rect.width,
            height: rect.height,
            is_primary: true,
        });
    }

    monitors
}

#[cfg(not(windows))]
pub fn enumerate_local_monitors() -> Vec<MonitorRect> {
    vec![MonitorRect {
        id: "DISPLAY1".to_string(),
        name: "Display 1 (1920x1080)".to_string(),
        left: 0,
        top: 0,
        width: 1920,
        height: 1080,
        is_primary: true,
    }]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mon(id: &str, left: i32, top: i32, width: i32, height: i32, primary: bool) -> MonitorRect {
        MonitorRect {
            id: id.to_string(),
            name: id.to_string(),
            left,
            top,
            width,
            height,
            is_primary: primary,
        }
    }

    #[test]
    fn multi_monitor_crossing_right_and_return_left() {
        // Lap A has 2 monitors side by side: [0..1920] and [1920..3840]
        let local = vec![
            mon("A1", 0, 0, 1920, 1080, true),
            mon("A2", 1920, 0, 1920, 1080, false),
        ];
        // Lap B has 1 monitor placed to the right of A2 at offset (3840, 200)
        let peer = vec![mon("B1", 0, 0, 1366, 768, true)];
        let topo = DesktopTopology::new(local, peer, (3840, 200));

        // Above B1's top (y = 100 < 200) -> should NOT cross
        assert!(topo.check_exit_to_peer(3839, 100).is_none());

        // Inside overlapping Y range (y = 500 -> peer y = 300) -> crosses cleanly!
        let cross = topo
            .check_exit_to_peer(3839, 500)
            .expect("should cross to B1");
        assert_eq!(cross.exit_edge, Edge::Right);
        assert_eq!(cross.target_x, 3);
        assert_eq!(cross.target_y, 300);

        // Return from B1 left edge (x = 0, y = 300) -> lands on A2 right edge at y = 500!
        let ret = topo
            .check_return_to_local(0, 300)
            .expect("should return to A2");
        assert_eq!(ret.exit_edge, Edge::Left);
        assert_eq!(ret.target_x, 3836);
        assert_eq!(ret.target_y, 500);
    }

    #[test]
    fn snap_prevents_overlap_and_aligns_edges() {
        let local = vec![mon("A1", 0, 0, 1920, 1080, true)];
        let peer = vec![mon("B1", 0, 0, 1920, 1080, true)];
        let topo = DesktopTopology::new(local, peer, (1920, 0));

        // Dragged slightly overlapping right edge & 25px off vertically -> snaps to (1920, 0)
        let snapped = topo.snap_peer_offset(1850, 25);
        assert_eq!(snapped, (1920, 0));

        // Dragged above A1 -> snaps cleanly to (0, -1080)
        let snapped_top = topo.snap_peer_offset(20, -1050);
        assert_eq!(snapped_top, (0, -1080));
    }
}
