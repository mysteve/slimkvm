use crate::layout::{DesktopRect, calc_edge_ratio};
use crate::net::frame::Edge;

/// Edge transition detector with dead-corners and dwell-time anti-accidental trigger.
pub struct EdgeDetector {
    pub desktop: DesktopRect,
    pub neighbor_mask: u8, // bit0=L, bit1=R, bit2=T, bit3=B
    pub dead_corner_px: i32,
    pub delay_ms: u32,
    pending_edge: Option<Edge>,
    pending_since_ms: u64,
    cooldown_until_ms: u64,
}

impl EdgeDetector {
    pub const fn new() -> Self {
        Self {
            desktop: DesktopRect {
                x: 0,
                y: 0,
                w: 1920,
                h: 1080,
            },
            neighbor_mask: 0,
            dead_corner_px: 16,
            delay_ms: 0,
            pending_edge: None,
            pending_since_ms: 0,
            cooldown_until_ms: 0,
        }
    }

    pub fn set_cooldown(&mut self, now_ms: u64, duration_ms: u64) {
        self.cooldown_until_ms = now_ms.saturating_add(duration_ms);
        self.pending_edge = None;
    }

    /// Pure integer edge check safe to call directly inside `WH_MOUSE_LL`.
    pub fn check(&mut self, x: i32, y: i32, now_ms: u64, modifier_ok: bool) -> Option<(Edge, u16)> {
        if now_ms < self.cooldown_until_ms || !modifier_ok {
            self.pending_edge = None;
            return None;
        }
        let d = self.desktop;
        let corner = self.dead_corner_px.max(0);
        let in_v_corner = y < d.y + corner || y >= d.bottom() - corner;
        let in_h_corner = x < d.x + corner || x >= d.right() - corner;

        let hit = if x <= d.x && (self.neighbor_mask & (1 << 0)) != 0 && !in_v_corner {
            Some(Edge::Left)
        } else if x >= d.right() - 1 && (self.neighbor_mask & (1 << 1)) != 0 && !in_v_corner {
            Some(Edge::Right)
        } else if y <= d.y && (self.neighbor_mask & (1 << 2)) != 0 && !in_h_corner {
            Some(Edge::Top)
        } else if y >= d.bottom() - 1 && (self.neighbor_mask & (1 << 3)) != 0 && !in_h_corner {
            Some(Edge::Bottom)
        } else {
            None
        };

        let Some(edge) = hit else {
            self.pending_edge = None;
            return None;
        };

        if self.delay_ms == 0 {
            self.pending_edge = None;
            return Some((edge, calc_edge_ratio(edge, x, y, d)));
        }

        if self.pending_edge != Some(edge) {
            self.pending_edge = Some(edge);
            self.pending_since_ms = now_ms;
            return None;
        }

        if now_ms.saturating_sub(self.pending_since_ms) >= self.delay_ms as u64 {
            self.pending_edge = None;
            Some((edge, calc_edge_ratio(edge, x, y, d)))
        } else {
            None
        }
    }
}
