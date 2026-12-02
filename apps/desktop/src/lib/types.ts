export type TabId =
  | "remote"
  | "transfer"
  | "perf"
  | "layout"
  | "devices"
  | "options"
  | "shortcuts";

export type Lang = "zh" | "en";

export interface MonitorRect {
  w: number;
  h: number;
  dpi: number;
}

export interface MachineNode {
  node_id: string;
  name: string;
  grid_x: number;
  grid_y: number;
  online: boolean;
  is_local: boolean;
  monitors: MonitorRect[];
}

export interface DiscoveredPeer {
  node_id: string;
  name: string;
  ip: string;
  ctrl_port: number;
}

export interface PairedPeer {
  node_id: string;
  name: string;
  ip: string;
  online: boolean;
  rtt_us: number;
  allow_control_me: boolean;
}

export interface SlimOptions {
  edge_delay_ms: number;
  dead_corner_px: number;
  proportional_mapping: boolean;
  raw_input_mode: boolean;
  game_mode_relative: boolean;
  draw_software_cursor: boolean;
  disable_in_fullscreen: boolean;
  focus_steal_on_leave: boolean;
  clip_text: boolean;
  clip_image: boolean;
  clip_files: boolean;
  clip_target_only: boolean;
  clip_exclude_history: boolean;
  cut_delete_source: boolean;
  autostart: boolean;
  log_level: number;
  language: string;
}

export interface AppState {
  local_node_id: string;
  local_name: string;
  ctrl_port: number;
  data_port: number;
  discovery_port: number;
  portable: boolean;
  status: "disconnected" | "local" | "remote" | "error";
  active_target_name: string;
  paused: boolean;
  locked_local: boolean;
  layout_version: number;
  recv_bytes: number;
  effective_lang: string;
  nodes: MachineNode[];
  discovered: DiscoveredPeer[];
  paired: PairedPeer[];
  options: SlimOptions;
}

export interface PerfSnapshot {
  cpu_pct_10: number;
  mem_used_mb: number;
  mem_total_mb: number;
  mem_pct: number;
  proc_mem_kb: number;
  net_tx_bps: number;
  net_rx_bps: number;
  net_tx_total: number;
  net_rx_total: number;
  input_eps: number;
  last_encode_us: number;
  uptime_sec: number;
}

export interface TransferRecord {
  id: number;
  peer_name: string;
  file_name: string;
  total_bytes: number;
  done_bytes: number;
  is_upload: boolean;
  status: number; // 0=uploading, 1=done, 2=fail
  speed_bps: number;
  saved_path: string;
}

export interface PerfResponse {
  local: PerfSnapshot;
  remote: PerfSnapshot | null;
  peers: { node_id: string; name: string; online: boolean; rtt_us: number }[];
  transfers: TransferRecord[];
}

export interface ClipboardPreview {
  kind: "empty" | "text" | "image" | "files";
  origin: string;
  size_bytes: number;
  file_count: number;
  text: string;
}

export interface UpdateInfo {
  current_version: string;
  latest_version: string;
  tag_name: string;
  has_update: boolean;
  install_mode: "installer" | "portable" | string;
  release_url: string;
  published_at: string;
  notes: string;
  asset_name: string;
  asset_url: string;
  asset_size: number;
  checksums_url: string;
}

export interface UpdateProgress {
  stage: "downloading" | "verifying" | "installing" | string;
  downloaded: number;
  total: number;
  percent: number;
}
