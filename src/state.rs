use crate::protocol::Edge;

/// Virtual screen bounding rectangle in pixels (supports multi-monitor setups).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenRect {
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
}

impl ScreenRect {
    pub fn right(self) -> i32 {
        self.left + self.width - 1
    }

    pub fn bottom(self) -> i32 {
        self.top + self.height - 1
    }

    pub fn center(self) -> (i32, i32) {
        (self.left + self.width / 2, self.top + self.height / 2)
    }

    /// Returns `Some(pos_ratio)` (0..=65535) if point `(x, y)` has reached `edge`.
    pub fn check_edge_hit(self, edge: Edge, x: i32, y: i32) -> Option<u16> {
        let hit = match edge {
            Edge::Right => x >= self.right(),
            Edge::Left => x <= self.left,
            Edge::Top => y <= self.top,
            Edge::Bottom => y >= self.bottom(),
        };
        if !hit {
            return None;
        }
        let ratio = match edge {
            Edge::Right | Edge::Left => normalize_coord(y, self.top, self.height),
            Edge::Top | Edge::Bottom => normalize_coord(x, self.left, self.width),
        };
        Some(ratio)
    }

    /// Computes entry coordinates on this screen when entering from `from_edge` with `pos_ratio`.
    /// Offsets 2 pixels inward to prevent immediately bouncing back across the edge.
    pub fn entry_point(self, from_edge: Edge, pos_ratio: u16) -> (i32, i32) {
        let inset = 2;
        match from_edge {
            Edge::Left => (
                (self.left + inset).min(self.right()),
                denormalize_coord(pos_ratio, self.top, self.height),
            ),
            Edge::Right => (
                (self.right() - inset).max(self.left),
                denormalize_coord(pos_ratio, self.top, self.height),
            ),
            Edge::Top => (
                denormalize_coord(pos_ratio, self.left, self.width),
                (self.top + inset).min(self.bottom()),
            ),
            Edge::Bottom => (
                denormalize_coord(pos_ratio, self.left, self.width),
                (self.bottom() - inset).max(self.top),
            ),
        }
    }
}

fn normalize_coord(val: i32, origin: i32, span: i32) -> u16 {
    if span <= 1 {
        return 0;
    }
    let clamped = (val - origin).clamp(0, span - 1) as u64;
    ((clamped * u16::MAX as u64) / (span - 1) as u64) as u16
}

fn denormalize_coord(ratio: u16, origin: i32, span: i32) -> i32 {
    if span <= 1 {
        return origin;
    }
    let offset = ((ratio as u64 * (span - 1) as u64) / u16::MAX as u64) as i32;
    origin + offset
}

/// Checks whether a sequence number `incoming` is newer than `last`, handling u32 wrap-around.
pub fn is_newer_seq(incoming: u32, last: u32) -> bool {
    let diff = incoming.wrapping_sub(last);
    diff != 0 && diff < (u32::MAX / 2)
}

/// Fixed-size sliding window deduplicator for reliable event IDs (prevents duplicate keystrokes on UDP retries).
pub struct Deduplicator {
    seen: Vec<u32>,
    cursor: usize,
    capacity: usize,
}

impl Deduplicator {
    pub fn new(capacity: usize) -> Self {
        let cap = capacity.max(16);
        Self {
            seen: Vec::with_capacity(cap),
            cursor: 0,
            capacity: cap,
        }
    }

    /// Returns `true` if `id` is new (not seen recently) and records it.
    pub fn check_and_insert(&mut self, id: u32) -> bool {
        if self.seen.contains(&id) {
            return false;
        }
        if self.seen.len() < self.capacity {
            self.seen.push(id);
        } else {
            self.seen[self.cursor] = id;
            self.cursor = (self.cursor + 1) % self.capacity;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn right_edge_hit_and_entry_point() {
        let host = ScreenRect {
            left: 0,
            top: 0,
            width: 1920,
            height: 1080,
        };
        let client = ScreenRect {
            left: 0,
            top: 0,
            width: 1366,
            height: 768,
        };

        // Not at edge
        assert_eq!(host.check_edge_hit(Edge::Right, 1900, 540), None);

        // At right edge, middle vertically
        let ratio = host
            .check_edge_hit(Edge::Right, 1919, 540)
            .expect("should hit right edge");
        assert!(ratio > 32000 && ratio < 33500);

        // Enter client from its Left edge
        let (cx, cy) = client.entry_point(Edge::Left, ratio);
        assert_eq!(cx, 2);
        assert!((cy - 384).abs() <= 2);
    }

    #[test]
    fn sequence_comparison_handles_wraparound() {
        assert!(is_newer_seq(2, 1));
        assert!(!is_newer_seq(1, 1));
        assert!(!is_newer_seq(1, 2));
        assert!(is_newer_seq(0, u32::MAX));
        assert!(!is_newer_seq(u32::MAX, 0));
    }

    #[test]
    fn deduplicator_filters_retries() {
        let mut dedup = Deduplicator::new(32);
        assert!(dedup.check_and_insert(10));
        assert!(!dedup.check_and_insert(10));
        assert!(dedup.check_and_insert(11));
    }
}
