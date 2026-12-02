import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import type {
  AppState,
  ClipboardPreview,
  PerfResponse,
  UpdateInfo,
  UpdateProgress,
} from "./types";

interface BackendInfo {
  base_url: string;
  ws_url: string;
  token: string;
  ready: boolean;
}

export function isTauriRuntime(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

const urlParams = new URLSearchParams(window.location.search);
const isPreviewDemo = !isTauriRuntime() && urlParams.get("demo") === "1";

let cachedBackend: BackendInfo | null = null;

// Interactive preview fallback used ONLY when explicitly viewing Vite dev with ?demo=1
let demoTick = 0;
let demoLang = "zh";
let demoClip = "https://github.com/assistant-ui/assistant-ui\nSlimKVM Tauri v2 + assistant-ui 剪贴板实时同步测试";
const demoState: AppState = {
  local_node_id: "a4f9c2817e30b6d1f0529e4c83a1d722",
  local_name: "Workstation-Main",
  ctrl_port: 47321,
  data_port: 47322,
  discovery_port: 47320,
  portable: false,
  status: "local",
  active_target_name: "",
  paused: false,
  locked_local: false,
  layout_version: 3,
  recv_bytes: 184549376,
  effective_lang: "zh",
  nodes: [
    {
      node_id: "a4f9c2817e30b6d1f0529e4c83a1d722",
      name: "Workstation-Main",
      grid_x: 1,
      grid_y: 0,
      online: true,
      is_local: true,
      monitors: [
        { w: 3840, h: 2160, dpi: 144 },
        { w: 2560, h: 1440, dpi: 96 },
      ],
    },
    {
      node_id: "7b21e80a94c311f402ab59de1189c044",
      name: "MacBook-Studio",
      grid_x: 2,
      grid_y: 0,
      online: true,
      is_local: false,
      monitors: [{ w: 2560, h: 1600, dpi: 144 }],
    },
    {
      node_id: "c910f32b51a780e34d2298bc60ef3319",
      name: "Render-Node-01",
      grid_x: 1,
      grid_y: 1,
      online: true,
      is_local: false,
      monitors: [{ w: 1920, h: 1080, dpi: 96 }],
    },
    {
      node_id: "e504d19c88b266a17f3044ed912a8807",
      name: "Surface-Laptop",
      grid_x: 0,
      grid_y: 0,
      online: false,
      is_local: false,
      monitors: [{ w: 2256, h: 1504, dpi: 144 }],
    },
  ],
  discovered: [
    {
      node_id: "11223344556677889900aabbccddeeff",
      name: "MiniPC-Lab",
      ip: "192.168.1.142",
      ctrl_port: 47321,
    },
  ],
  paired: [
    {
      node_id: "7b21e80a94c311f402ab59de1189c044",
      name: "MacBook-Studio",
      ip: "192.168.1.108",
      online: true,
      rtt_us: 1420,
      allow_control_me: true,
    },
    {
      node_id: "c910f32b51a780e34d2298bc60ef3319",
      name: "Render-Node-01",
      ip: "192.168.1.115",
      online: true,
      rtt_us: 6850,
      allow_control_me: true,
    },
    {
      node_id: "e504d19c88b266a17f3044ed912a8807",
      name: "Surface-Laptop",
      ip: "192.168.1.129",
      online: false,
      rtt_us: 0,
      allow_control_me: false,
    },
  ],
  options: {
    edge_delay_ms: 80,
    dead_corner_px: 24,
    proportional_mapping: true,
    raw_input_mode: true,
    game_mode_relative: false,
    draw_software_cursor: false,
    disable_in_fullscreen: true,
    focus_steal_on_leave: false,
    clip_text: true,
    clip_image: true,
    clip_files: true,
    clip_target_only: false,
    clip_exclude_history: true,
    cut_delete_source: false,
    autostart: true,
    log_level: 2,
    language: "auto",
  },
};

export async function ensureBackend(): Promise<BackendInfo> {
  if (cachedBackend?.ready) return cachedBackend;
  if (isTauriRuntime()) {
    for (let i = 0; i < 40; i++) {
      const info = await invoke<BackendInfo>("get_backend_info");
      if (info.ready) {
        cachedBackend = info;
        return info;
      }
      await new Promise((r) => setTimeout(r, 80));
    }
  }
  const base = urlParams.get("api") || window.location.origin;
  const tok = urlParams.get("token") || sessionStorage.getItem("skvm_tok") || "";
  if (tok) sessionStorage.setItem("skvm_tok", tok);
  cachedBackend = {
    base_url: base,
    ws_url: base.replace(/^http/, "ws"),
    token: tok,
    ready: true,
  };
  return cachedBackend;
}

export async function apiRequest<T = { ok: boolean }>(
  path: string,
  body?: unknown
): Promise<T> {
  if (isPreviewDemo) {
    return handleDemoRequest(path, body) as T;
  }
  const b = await ensureBackend();
  const headers: Record<string, string> = { "X-SlimKVM-Token": b.token };
  const opts: RequestInit = { headers };
  if (body !== undefined) {
    opts.method = "POST";
    headers["Content-Type"] = "application/json";
    opts.body = JSON.stringify(body);
  }
  const res = await fetch(`${b.base_url}${path}`, opts);
  if (!res.ok) throw new Error(`HTTP ${res.status}`);
  return (await res.json()) as T;
}

export async function uploadFileStream(peerId: string, file: File): Promise<{ ok: boolean }> {
  if (isPreviewDemo) return { ok: true };
  const b = await ensureBackend();
  const res = await fetch(
    `${b.base_url}/api/files/push?peer=${peerId}&name=${encodeURIComponent(file.name)}`,
    {
      method: "POST",
      headers: { "X-SlimKVM-Token": b.token },
      body: file,
    }
  );
  return (await res.json()) as { ok: boolean };
}

export async function buildRemoteWsUrl(params: {
  peer: string;
  mon: number;
  w: number;
  kbps: number;
  fps: number;
  codec: number;
}): Promise<string> {
  const b = await ensureBackend();
  return `${b.ws_url}/ws/remote?token=${encodeURIComponent(b.token)}&peer=${params.peer}&mon=${params.mon}&w=${params.w}&kbps=${params.kbps}&fps=${params.fps}&codec=${params.codec}`;
}

// Tauri v2 Frameless Window Bridge
export const windowBridge = {
  isDesktop: () => isTauriRuntime() || isPreviewDemo,
  async minimize() {
    if (isTauriRuntime()) await getCurrentWindow().minimize();
  },
  async toggleMaximize(): Promise<boolean> {
    if (isTauriRuntime()) {
      const w = getCurrentWindow();
      await w.toggleMaximize();
      return await w.isMaximized();
    }
    return false;
  },
  async isMaximized(): Promise<boolean> {
    if (isTauriRuntime()) return await getCurrentWindow().isMaximized();
    return false;
  },
  async close() {
    if (isTauriRuntime()) await getCurrentWindow().close();
  },
  async setFullscreen(on: boolean) {
    if (isTauriRuntime()) await getCurrentWindow().setFullscreen(on);
  },
  async setTheme(dark: boolean) {
    if (isTauriRuntime()) {
      try {
        await getCurrentWindow().setTheme(dark ? "dark" : "light");
      } catch {
        // Older Windows builds ignore setTheme cleanly
      }
    }
  },
  async onResized(cb: (maximized: boolean) => void): Promise<() => void> {
    if (!isTauriRuntime()) return () => {};
    const w = getCurrentWindow();
    const unlisten = await w.onResized(async () => {
      cb(await w.isMaximized());
    });
    return unlisten;
  },
};

const demoProgressListeners = new Set<(p: UpdateProgress) => void>();

// GitHub Upstream Release Self-Updater Bridge
export const updaterBridge = {
  async getVersion(): Promise<string> {
    if (isTauriRuntime()) {
      try {
        return await invoke<string>("get_app_version");
      } catch {
        return "0.1.0";
      }
    }
    return "0.1.0";
  },
  async checkForUpdate(): Promise<UpdateInfo> {
    if (isTauriRuntime()) {
      return await invoke<UpdateInfo>("check_for_update");
    }
    if (isPreviewDemo) {
      await new Promise((r) => setTimeout(r, 380));
      return {
        current_version: "0.1.0",
        latest_version: "0.2.0",
        tag_name: "v0.2.0",
        has_update: true,
        install_mode: "portable",
        release_url: "https://github.com/mysteve/slimkvm/releases/tag/v0.2.0",
        published_at: "2026-12-02T01:36:00Z",
        notes:
          "- 新增上游 GitHub Releases 自动检测与一键校验更新\n- 优化多机远程桌面 60 FPS 硬件编码吞吐与剪贴板同步体验\n- 修复英文版 Windows 下 UTF-16 INI 主机名编码问题",
        asset_name: "SlimKVM-v0.2.0-win64-portable.exe",
        asset_url: "https://github.com/mysteve/slimkvm/releases/download/v0.2.0/SlimKVM-v0.2.0-win64-portable.exe",
        asset_size: 6100480,
        checksums_url: "https://github.com/mysteve/slimkvm/releases/download/v0.2.0/SHA256SUMS.txt",
      };
    }
    throw new Error("Update check requires Tauri desktop runtime");
  },
  async performUpdate(info: UpdateInfo): Promise<void> {
    if (isTauriRuntime()) {
      await invoke("perform_update", { info });
      return;
    }
    if (isPreviewDemo) {
      const total = info.asset_size || 6100480;
      for (let pct = 10; pct <= 100; pct += 15) {
        const dl = Math.round((total * Math.min(100, pct)) / 100);
        demoProgressListeners.forEach((fn) =>
          fn({ stage: "downloading", downloaded: dl, total, percent: Math.min(100, pct) })
        );
        await new Promise((r) => setTimeout(r, 140));
      }
      demoProgressListeners.forEach((fn) =>
        fn({ stage: "verifying", downloaded: total, total, percent: 100 })
      );
      await new Promise((r) => setTimeout(r, 320));
      demoProgressListeners.forEach((fn) =>
        fn({ stage: "installing", downloaded: total, total, percent: 100 })
      );
      return;
    }
    throw new Error("Update apply requires Tauri desktop runtime");
  },
  async onProgress(cb: (p: UpdateProgress) => void): Promise<() => void> {
    if (isTauriRuntime()) {
      return await listen<UpdateProgress>("update-progress", (ev) => cb(ev.payload));
    }
    demoProgressListeners.add(cb);
    return () => {
      demoProgressListeners.delete(cb);
    };
  },
  async openExternal(url: string): Promise<void> {
    if (isTauriRuntime()) {
      await invoke("open_external_url", { url });
      return;
    }
    window.open(url, "_blank", "noopener,noreferrer");
  },
};

function handleDemoRequest(path: string, body?: unknown): unknown {
  if (path === "/api/state") {
    demoState.effective_lang = demoLang;
    return { ...demoState };
  }
  if (path.startsWith("/api/perf")) {
    demoTick++;
    const wave = Math.sin(demoTick * 0.45);
    const hasPeer = path.includes("peer=");
    const resp: PerfResponse = {
      local: {
        cpu_pct_10: Math.round(185 + wave * 65),
        mem_used_mb: 11240,
        mem_total_mb: 32768,
        mem_pct: 34,
        proc_mem_kb: 9420,
        net_tx_bps: Math.round(420000 + Math.abs(wave) * 380000),
        net_rx_bps: Math.round(185000 + Math.abs(Math.cos(demoTick * 0.35)) * 210000),
        net_tx_total: 1284000000 + demoTick * 500000,
        net_rx_total: 642000000 + demoTick * 200000,
        input_eps: 94,
        last_encode_us: 2300,
        uptime_sec: 5420 + demoTick,
      },
      remote: hasPeer
        ? {
            cpu_pct_10: Math.round(290 + Math.cos(demoTick * 0.4) * 90),
            mem_used_mb: 16400,
            mem_total_mb: 32768,
            mem_pct: 50,
            proc_mem_kb: 8900,
            net_tx_bps: 150000,
            net_rx_bps: 420000,
            net_tx_total: 500000000,
            net_rx_total: 900000000,
            input_eps: 12,
            last_encode_us: 1900,
            uptime_sec: 8100 + demoTick,
          }
        : null,
      peers: demoState.paired.map((p) => ({
        node_id: p.node_id,
        name: p.name,
        online: p.online,
        rtt_us: p.rtt_us,
      })),
      transfers: [
        {
          id: 1,
          peer_name: "MacBook-Studio",
          file_name: "design-tokens-v4.fig",
          total_bytes: 48234496,
          done_bytes: 33764147,
          is_upload: true,
          status: 0,
          speed_bps: 42800000,
          saved_path: "",
        },
        {
          id: 2,
          peer_name: "Render-Node-01",
          file_name: "demo_capture_60fps.mp4",
          total_bytes: 162529280,
          done_bytes: 162529280,
          is_upload: false,
          status: 1,
          speed_bps: 86400000,
          saved_path: "recv/2026-12-01/demo_capture_60fps.mp4",
        },
      ],
    };
    return resp;
  }
  if (path === "/api/clipboard") {
    const clip: ClipboardPreview = {
      kind: "text",
      origin: "MacBook-Studio",
      size_bytes: new TextEncoder().encode(demoClip).length,
      file_count: 0,
      text: demoClip,
    };
    return clip;
  }
  if (path === "/api/clipboard/push" && body && typeof body === "object") {
    const txt = (body as { text?: string }).text;
    if (txt) demoClip = txt;
    return { ok: true };
  }
  if (path === "/api/language" && body && typeof body === "object") {
    const l = (body as { language?: string }).language;
    if (l) demoLang = l;
    return { ok: true };
  }
  if (path === "/api/action" && body && typeof body === "object") {
    const act = (body as { action?: string }).action;
    if (act === "toggle_pause") demoState.paused = !demoState.paused;
    if (act === "toggle_lock") demoState.locked_local = !demoState.locked_local;
    return { ok: true };
  }
  return { ok: true };
}
