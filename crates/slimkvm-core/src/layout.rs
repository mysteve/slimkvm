use alloc::string::String;
use alloc::vec::Vec;
use core::mem::size_of;
use core::ptr;
use windows_sys::Win32::Foundation::{LPARAM, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO,
};
use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, MONITORINFOF_PRIMARY, SM_CXSCREEN, SM_CXVIRTUALSCREEN, SM_CYSCREEN,
    SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};

use crate::config::{Config, NodeId};
use crate::net::frame::{Edge, LayoutNodeEntry, MonitorRect};

#[derive(Copy, Clone, PartialEq, Eq, Default)]
pub struct DesktopRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl DesktopRect {
    pub fn right(&self) -> i32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> i32 {
        self.y + self.h
    }
}

pub fn virtual_desktop_rect() -> DesktopRect {
    unsafe {
        let x = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let y = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let w = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1);
        let h = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1);
        DesktopRect { x, y, w, h }
    }
}

pub fn primary_screen_center() -> (i32, i32) {
    unsafe {
        let w = GetSystemMetrics(SM_CXSCREEN).max(1);
        let h = GetSystemMetrics(SM_CYSCREEN).max(1);
        (w / 2, h / 2)
    }
}

pub fn enum_local_monitors() -> Vec<MonitorRect> {
    unsafe extern "system" fn enum_proc(
        hmon: HMONITOR,
        _hdc: HDC,
        _rect: *mut RECT,
        lparam: LPARAM,
    ) -> i32 {
        let out = unsafe { &mut *(lparam as *mut Vec<MonitorRect>) };
        let mut info: MONITORINFO = unsafe { core::mem::zeroed() };
        info.cbSize = size_of::<MONITORINFO>() as u32;
        if unsafe { GetMonitorInfoW(hmon, &mut info) } != 0 {
            let mut dpi_x: u32 = 96;
            let mut dpi_y: u32 = 96;
            let _ = unsafe { GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) };
            out.push(MonitorRect {
                left: info.rcMonitor.left,
                top: info.rcMonitor.top,
                right: info.rcMonitor.right,
                bottom: info.rcMonitor.bottom,
                dpi: dpi_x as u16,
                is_primary: (info.dwFlags & MONITORINFOF_PRIMARY) != 0,
            });
        }
        1
    }

    let mut monitors = Vec::new();
    unsafe {
        EnumDisplayMonitors(
            ptr::null_mut(),
            ptr::null(),
            Some(enum_proc),
            &mut monitors as *mut Vec<MonitorRect> as LPARAM,
        );
    }
    if monitors.is_empty() {
        let d = virtual_desktop_rect();
        monitors.push(MonitorRect {
            left: d.x,
            top: d.y,
            right: d.right(),
            bottom: d.bottom(),
            dpi: 96,
            is_primary: true,
        });
    }
    monitors
}

#[derive(Clone)]
pub struct MachineNode {
    pub node_id: NodeId,
    pub name: String,
    pub grid_x: i32,
    pub grid_y: i32,
    pub monitors: Vec<MonitorRect>,
    pub online: bool,
    pub is_local: bool,
}

pub struct LayoutState {
    pub local_id: NodeId,
    pub version: u64,
    pub modified_ts: u64,
    pub nodes: Vec<MachineNode>,
}

impl LayoutState {
    pub fn from_config(local_id: NodeId, cfg: &Config) -> Self {
        let mut nodes = Vec::new();
        nodes.push(MachineNode {
            node_id: local_id,
            name: cfg.local_name.clone(),
            grid_x: cfg.local_grid_x,
            grid_y: cfg.local_grid_y,
            monitors: enum_local_monitors(),
            online: true,
            is_local: true,
        });
        for (idx, p) in cfg.peers.iter().enumerate() {
            let (gx, gy) = if p.grid_x == cfg.local_grid_x && p.grid_y == cfg.local_grid_y {
                ((idx as i32 + 1) % 4, (idx as i32 + 1) / 4)
            } else {
                (p.grid_x, p.grid_y)
            };
            nodes.push(MachineNode {
                node_id: p.node_id,
                name: p.name.clone(),
                grid_x: gx,
                grid_y: gy,
                monitors: Vec::new(),
                online: false,
                is_local: false,
            });
        }
        Self {
            local_id,
            version: cfg.layout_version,
            modified_ts: cfg.layout_modified,
            nodes,
        }
    }

    pub fn set_peer_online(&mut self, id: NodeId, online: bool) {
        if let Some(n) = self.nodes.iter_mut().find(|n| n.node_id == id) {
            n.online = online;
        }
    }

    pub fn update_peer_info(&mut self, id: NodeId, name: String, monitors: Vec<MonitorRect>) {
        if let Some(n) = self.nodes.iter_mut().find(|n| n.node_id == id) {
            if !name.is_empty() {
                n.name = name;
            }
            if !monitors.is_empty() {
                n.monitors = monitors;
            }
            n.online = true;
        } else {
            let (gx, gy) = self.find_free_cell();
            self.nodes.push(MachineNode {
                node_id: id,
                name,
                grid_x: gx,
                grid_y: gy,
                monitors,
                online: true,
                is_local: false,
            });
        }
    }

    pub fn refresh_local_monitors(&mut self) {
        let mons = enum_local_monitors();
        if let Some(n) = self.nodes.iter_mut().find(|n| n.is_local) {
            n.monitors = mons;
        }
    }

    pub fn find_free_cell(&self) -> (i32, i32) {
        for y in 0..2 {
            for x in 0..4 {
                if !self.nodes.iter().any(|n| n.grid_x == x && n.grid_y == y) {
                    return (x, y);
                }
            }
        }
        (self.nodes.len() as i32, 0)
    }

    /// Find online neighbor adjacent to `from_id` in direction `edge`.
    pub fn neighbor(&self, from_id: NodeId, edge: Edge) -> Option<NodeId> {
        let cur = self.nodes.iter().find(|n| n.node_id == from_id)?;
        let (dx, dy) = match edge {
            Edge::Left => (-1, 0),
            Edge::Right => (1, 0),
            Edge::Top => (0, -1),
            Edge::Bottom => (0, 1),
        };
        // Prefer immediate grid neighbor if online
        if let Some(n) = self
            .nodes
            .iter()
            .find(|n| n.online && n.grid_x == cur.grid_x + dx && n.grid_y == cur.grid_y + dy)
        {
            return Some(n.node_id);
        }
        // Otherwise pick closest online machine in the same row/column along that direction
        let mut best: Option<(i32, NodeId)> = None;
        for n in &self.nodes {
            if !n.online || n.node_id == from_id {
                continue;
            }
            let dist = match edge {
                Edge::Left if n.grid_y == cur.grid_y && n.grid_x < cur.grid_x => cur.grid_x - n.grid_x,
                Edge::Right if n.grid_y == cur.grid_y && n.grid_x > cur.grid_x => n.grid_x - cur.grid_x,
                Edge::Top if n.grid_x == cur.grid_x && n.grid_y < cur.grid_y => cur.grid_y - n.grid_y,
                Edge::Bottom if n.grid_x == cur.grid_x && n.grid_y > cur.grid_y => n.grid_y - cur.grid_y,
                _ => continue,
            };
            if best.is_none_or(|(bd, _)| dist < bd) {
                best = Some((dist, n.node_id));
            }
        }
        best.map(|(_, id)| id)
    }

    /// Bitmask of edges from `node_id` that have an online neighbor (bit 0=L, 1=R, 2=T, 3=B).
    pub fn neighbor_mask(&self, node_id: NodeId) -> u8 {
        let mut mask = 0u8;
        if self.neighbor(node_id, Edge::Left).is_some() {
            mask |= 1 << 0;
        }
        if self.neighbor(node_id, Edge::Right).is_some() {
            mask |= 1 << 1;
        }
        if self.neighbor(node_id, Edge::Top).is_some() {
            mask |= 1 << 2;
        }
        if self.neighbor(node_id, Edge::Bottom).is_some() {
            mask |= 1 << 3;
        }
        mask
    }

    /// Return the Nth machine (1-based, sorted by grid (y, x)) for Ctrl+Alt+1..8 switching.
    pub fn machine_by_slot(&self, slot_1_based: usize) -> Option<NodeId> {
        if slot_1_based == 0 {
            return None;
        }
        let mut sorted: Vec<&MachineNode> = self.nodes.iter().collect();
        // Tiny insertion sort (at most 8 machines) avoids pulling 3.5 KB of core::slice::sort
        for i in 1..sorted.len() {
            let cur = sorted[i];
            let cur_key = (cur.grid_y, cur.grid_x, cur.node_id);
            let mut j = i;
            while j > 0 {
                let p = sorted[j - 1];
                if (p.grid_y, p.grid_x, p.node_id) > cur_key {
                    sorted[j] = p;
                    j -= 1;
                } else {
                    break;
                }
            }
            sorted[j] = cur;
        }
        sorted
            .get(slot_1_based - 1)
            .filter(|n| n.online)
            .map(|n| n.node_id)
    }

    pub fn to_sync_entries(&self) -> Vec<LayoutNodeEntry> {
        self.nodes
            .iter()
            .map(|n| LayoutNodeEntry {
                node_id: n.node_id,
                grid_x: n.grid_x,
                grid_y: n.grid_y,
                name: n.name.clone(),
            })
            .collect()
    }

    /// Merge incoming LayoutSync using (version, modified_ts) conflict resolution (Section 4.1).
    pub fn merge_sync(
        &mut self,
        version: u64,
        modified_ts: u64,
        entries: &[LayoutNodeEntry],
    ) -> bool {
        if (version, modified_ts) <= (self.version, self.modified_ts) {
            return false;
        }
        self.version = version;
        self.modified_ts = modified_ts;
        for e in entries {
            if let Some(n) = self.nodes.iter_mut().find(|n| n.node_id == e.node_id) {
                n.grid_x = e.grid_x;
                n.grid_y = e.grid_y;
                if !n.is_local && !e.name.is_empty() {
                    n.name = e.name.clone();
                }
            }
        }
        true
    }

    pub fn bump_version(&mut self, now_ts: u64) {
        self.version = self.version.saturating_add(1);
        self.modified_ts = now_ts;
    }

    pub fn apply_to_config(&self, cfg: &mut Config) {
        cfg.layout_version = self.version;
        cfg.layout_modified = self.modified_ts;
        for n in &self.nodes {
            if n.is_local {
                cfg.local_grid_x = n.grid_x;
                cfg.local_grid_y = n.grid_y;
                cfg.local_name = n.name.clone();
            } else if let Some(p) = cfg.peers.iter_mut().find(|p| p.node_id == n.node_id) {
                p.grid_x = n.grid_x;
                p.grid_y = n.grid_y;
                p.name = n.name.clone();
            }
        }
    }
}

/// Convert coordinate along an edge to normalized 0..65535 ratio.
pub fn calc_edge_ratio(edge: Edge, x: i32, y: i32, rect: DesktopRect) -> u16 {
    let (pos, span) = match edge {
        Edge::Left | Edge::Right => (y - rect.y, (rect.h - 1).max(1)),
        Edge::Top | Edge::Bottom => (x - rect.x, (rect.w - 1).max(1)),
    };
    let clamped = pos.clamp(0, span) as u64;
    ((clamped * 65535) / (span as u64)).min(65535) as u16
}

/// Map incoming edge + ratio onto target virtual desktop pixel coordinates (inset 2 px).
pub fn map_edge_entry(
    enter_edge: Edge,
    ratio_u16: u16,
    proportional: bool,
    pixel_offset_y: i32,
    rect: DesktopRect,
) -> (i32, i32) {
    let inset = 2;
    let w_span = (rect.w - 1).max(1) as i64;
    let h_span = (rect.h - 1).max(1) as i64;
    match enter_edge {
        Edge::Left => {
            let x = (rect.x + inset).min(rect.right() - 1);
            let y = if proportional {
                rect.y + ((ratio_u16 as i64 * h_span) / 65535) as i32
            } else {
                (rect.y + ((ratio_u16 as i64 * h_span) / 65535) as i32 + pixel_offset_y)
                    .clamp(rect.y, rect.bottom() - 1)
            };
            (x, y)
        }
        Edge::Right => {
            let x = (rect.right() - 1 - inset).max(rect.x);
            let y = if proportional {
                rect.y + ((ratio_u16 as i64 * h_span) / 65535) as i32
            } else {
                (rect.y + ((ratio_u16 as i64 * h_span) / 65535) as i32 + pixel_offset_y)
                    .clamp(rect.y, rect.bottom() - 1)
            };
            (x, y)
        }
        Edge::Top => {
            let x = rect.x + ((ratio_u16 as i64 * w_span) / 65535) as i32;
            let y = (rect.y + inset).min(rect.bottom() - 1);
            (x, y)
        }
        Edge::Bottom => {
            let x = rect.x + ((ratio_u16 as i64 * w_span) / 65535) as i32;
            let y = (rect.bottom() - 1 - inset).max(rect.y);
            (x, y)
        }
    }
}
