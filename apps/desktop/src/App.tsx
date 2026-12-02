import React, { useCallback, useEffect, useRef, useState } from "react";
import { Check } from "lucide-react";
import { apiRequest, updaterBridge, uploadFileStream, windowBridge } from "./lib/api";
import { fmtBytes, I18N } from "./lib/i18n";
import type {
  AppState,
  ClipboardPreview,
  Lang,
  MachineNode,
  PerfResponse,
  SlimOptions,
  TabId,
  UpdateInfo,
  UpdateProgress,
} from "./lib/types";
import { AppShell } from "./components/AppShell";
import { UpdateModal } from "./components/UpdateModal";
import { RemoteDesktopPage } from "./pages/RemoteDesktopPage";
import { TransferClipboardPage } from "./pages/TransferClipboardPage";
import { PerformancePage, type PerfHistory } from "./pages/PerformancePage";
import { TopologyPage } from "./pages/TopologyPage";
import { DevicesPage } from "./pages/DevicesPage";
import { OptionsPage } from "./pages/OptionsPage";
import { ShortcutsPage } from "./pages/ShortcutsPage";

const DEFAULT_OPTIONS: SlimOptions = {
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
  autostart: false,
  log_level: 2,
  language: "auto",
};

const HIST_LEN = 60;

function pushRing(arr: number[], v: number): number[] {
  const next = [...arr, v];
  return next.length > HIST_LEN ? next.slice(next.length - HIST_LEN) : next;
}

export function App() {
  const [activeTab, setActiveTab] = useState<TabId>("remote");
  const [collapsed, setCollapsed] = useState(() => localStorage.getItem("skvm_rail") === "1");
  const [dark, setDark] = useState(() => {
    const saved = localStorage.getItem("skvm_theme") || "auto";
    return saved === "dark" || (saved === "auto" && matchMedia("(prefers-color-scheme:dark)").matches);
  });
  const [lang, setLang] = useState<Lang>("zh");
  const [maximized, setMaximized] = useState(false);
  const [isFullscreen, setIsFullscreen] = useState(false);

  const [state, setState] = useState<AppState | null>(null);
  const [perf, setPerf] = useState<PerfResponse | null>(null);
  const [clipboard, setClipboard] = useState<ClipboardPreview>({
    kind: "empty",
    origin: "-",
    size_bytes: 0,
    file_count: 0,
    text: "",
  });
  const [hist, setHist] = useState<PerfHistory>({
    cpu: [],
    rcpu: [],
    mem: [],
    rmem: [],
    tx: [],
    rx: [],
    fps: [],
  });

  const [draftNodes, setDraftNodes] = useState<MachineNode[]>([]);
  const [dirtyLayout, setDirtyLayout] = useState(false);
  const [draftOpts, setDraftOpts] = useState<SlimOptions>(DEFAULT_OPTIONS);
  const [dirtyOpts, setDirtyOpts] = useState(false);

  const [rmPeerId, setRmPeerId] = useState("");
  const [rmAutoConnectToken, setRmAutoConnectToken] = useState(0);
  const [rmActive, setRmActive] = useState(false);
  const [rmFps, setRmFps] = useState(0);
  const [comparePeerId, setComparePeerId] = useState("");
  const [toast, setToast] = useState<string | null>(null);

  const [appVersion, setAppVersion] = useState("0.1.0");
  const [updateInfo, setUpdateInfo] = useState<UpdateInfo | null>(null);
  const [checkingUpdate, setCheckingUpdate] = useState(false);
  const [updating, setUpdating] = useState(false);
  const [updateProgress, setUpdateProgress] = useState<UpdateProgress | null>(null);
  const [updateError, setUpdateError] = useState<string | null>(null);
  const [updateModalOpen, setUpdateModalOpen] = useState(false);

  const toastTimerRef = useRef<number | null>(null);
  const dirtyLayoutRef = useRef(false);
  const dirtyOptsRef = useRef(false);
  const comparePeerRef = useRef("");
  const rmActiveRef = useRef(false);
  const rmFpsRef = useRef(0);

  dirtyLayoutRef.current = dirtyLayout;
  dirtyOptsRef.current = dirtyOpts;
  comparePeerRef.current = comparePeerId;
  rmActiveRef.current = rmActive;
  rmFpsRef.current = rmFps;

  const t = useCallback((k: string) => (I18N[lang] || I18N.en)[k] || k, [lang]);

  const showToast = useCallback((msg: string) => {
    setToast(msg);
    if (toastTimerRef.current) window.clearTimeout(toastTimerRef.current);
    toastTimerRef.current = window.setTimeout(() => setToast(null), 2500);
  }, []);

  // Atomic Light/Dark theme switch + Tauri DWM theme sync
  useEffect(() => {
    const root = document.documentElement;
    root.classList.add("no-trans");
    root.dataset.theme = dark ? "dark" : "light";
    void root.offsetHeight;
    root.classList.remove("no-trans");
    windowBridge.setTheme(dark);
  }, [dark]);

  useEffect(() => {
    document.documentElement.lang = lang === "zh" ? "zh-CN" : "en";
  }, [lang]);

  // Listen to Tauri maximize/restore resize changes
  useEffect(() => {
    let unlisten = () => {};
    windowBridge.isMaximized().then(setMaximized);
    windowBridge.onResized(setMaximized).then((fn) => {
      unlisten = fn;
    });
    return () => unlisten();
  }, []);

  // Upstream GitHub Release update checker + live download progress listener
  const runUpdateCheck = useCallback(
    async (interactive: boolean) => {
      setCheckingUpdate(true);
      setUpdateError(null);
      try {
        const info = await updaterBridge.checkForUpdate();
        setUpdateInfo(info);
        setAppVersion(info.current_version);
        if (interactive) {
          if (info.has_update) {
            setUpdateModalOpen(true);
          } else {
            showToast(`${t("upd_toast_latest")} (v${info.current_version})`);
          }
        }
      } catch (err) {
        const msg = err instanceof Error ? err.message : String(err);
        if (interactive) {
          setUpdateError(msg);
          setUpdateModalOpen(true);
        }
      } finally {
        setCheckingUpdate(false);
      }
    },
    [showToast, t]
  );

  useEffect(() => {
    updaterBridge.getVersion().then(setAppVersion);
    let unlisten = () => {};
    updaterBridge.onProgress(setUpdateProgress).then((fn) => {
      unlisten = fn;
    });
    const timer = window.setTimeout(() => {
      void runUpdateCheck(false);
    }, 1200);
    return () => {
      window.clearTimeout(timer);
      unlisten();
    };
    // Run silent check once on launch
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const handlePerformUpdate = useCallback(async () => {
    if (!updateInfo || updating) return;
    setUpdating(true);
    setUpdateError(null);
    setUpdateProgress({ stage: "downloading", downloaded: 0, total: updateInfo.asset_size, percent: 0 });
    try {
      await updaterBridge.performUpdate(updateInfo);
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      setUpdateError(msg);
      showToast(`${t("upd_fail")}${msg}`);
      setUpdating(false);
    }
  }, [showToast, t, updateInfo, updating]);

  const handleClickTopbarUpdate = useCallback(() => {
    if (updating || updateInfo?.has_update) {
      setUpdateModalOpen(true);
      return;
    }
    void runUpdateCheck(true);
  }, [runUpdateCheck, updateInfo, updating]);

  // Global keyboard shortcuts: '[' toggles sidebar rail, Esc exits fullscreen
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape" && isFullscreen) {
        setIsFullscreen(false);
        windowBridge.setFullscreen(false);
        return;
      }
      const tag = (e.target as HTMLElement | null)?.tagName || "";
      if (
        e.key === "[" &&
        !e.ctrlKey &&
        !e.altKey &&
        !e.metaKey &&
        tag !== "INPUT" &&
        tag !== "TEXTAREA" &&
        tag !== "SELECT" &&
        tag !== "CANVAS"
      ) {
        setCollapsed((v) => {
          localStorage.setItem("skvm_rail", !v ? "1" : "0");
          return !v;
        });
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [isFullscreen]);

  const pollState = useCallback(async () => {
    try {
      const s = await apiRequest<AppState>("/api/state");
      setState(s);
      setLang(s.effective_lang === "zh" ? "zh" : "en");
      if (!dirtyLayoutRef.current) setDraftNodes(s.nodes || []);
      if (!dirtyOptsRef.current && s.options) setDraftOpts(s.options);
    } catch {
      // backend still warming up
    }
  }, []);

  const pollPerf = useCallback(async () => {
    try {
      const rPeer = comparePeerRef.current;
      const data = await apiRequest<PerfResponse>("/api/perf" + (rPeer ? `?peer=${rPeer}` : ""));
      setPerf(data);
      const L = data.local;
      const R = data.remote;
      setHist((prev) => ({
        cpu: pushRing(prev.cpu, L.cpu_pct_10 / 10),
        rcpu: R ? pushRing(prev.rcpu, R.cpu_pct_10 / 10) : [],
        mem: pushRing(prev.mem, L.mem_pct),
        rmem: R ? pushRing(prev.rmem, R.mem_pct) : [],
        tx: pushRing(prev.tx, L.net_tx_bps / 1024),
        rx: pushRing(prev.rx, L.net_rx_bps / 1024),
        fps: pushRing(prev.fps, rmActiveRef.current ? rmFpsRef.current : 0),
      }));
    } catch {
      // ignore transient error
    }
  }, []);

  const pollClipboard = useCallback(async () => {
    try {
      const c = await apiRequest<ClipboardPreview>("/api/clipboard");
      setClipboard(c);
    } catch {
      // ignore
    }
  }, []);

  useEffect(() => {
    pollState();
    pollPerf();
    pollClipboard();
    const idState = window.setInterval(pollState, 2000);
    const idPerf = window.setInterval(pollPerf, 1000);
    const idClip = window.setInterval(pollClipboard, 2000);
    return () => {
      window.clearInterval(idState);
      window.clearInterval(idPerf);
      window.clearInterval(idClip);
    };
  }, [pollClipboard, pollPerf, pollState]);

  const handleAction = useCallback(
    async (action: string, toastKey?: string) => {
      await apiRequest("/api/action", { action });
      if (toastKey) showToast(t(toastKey));
      await pollState();
    },
    [pollState, showToast, t]
  );

  const handlePushClipboard = useCallback(
    async (peerId: string, text: string) => {
      await apiRequest("/api/clipboard/push", peerId ? { peer: peerId, text } : { text });
      showToast(t("toast_clip_sent"));
      await pollClipboard();
    },
    [pollClipboard, showToast, t]
  );

  const handleUploadFiles = useCallback(
    async (peerId: string, files: FileList) => {
      for (const f of Array.from(files)) {
        try {
          showToast(`${t("st_uploading")}: ${f.name} (${fmtBytes(f.size)})`);
          const res = await uploadFileStream(peerId, f);
          showToast(res.ok ? t("toast_push_ok") + f.name : `${t("toast_push_fail")}: ${f.name}`);
        } catch {
          showToast(`${t("toast_push_fail")}: ${f.name}`);
        }
        await pollPerf();
      }
    },
    [pollPerf, showToast, t]
  );

  const handleRemoteActiveChange = useCallback((act: boolean, fps: number) => {
    setRmActive(act);
    setRmFps(fps);
  }, []);

  const handleOpenRemote = useCallback((peerId: string) => {
    setRmPeerId(peerId);
    setActiveTab("remote");
    setRmAutoConnectToken((n) => n + 1);
  }, []);

  const handleToggleFullscreen = useCallback(async () => {
    const next = !isFullscreen;
    setIsFullscreen(next);
    await windowBridge.setFullscreen(next);
  }, [isFullscreen]);

  const activeTransfers = (perf?.transfers || []).filter((x) => x.status === 0).length;

  return (
    <>
      <AppShell
        activeTab={activeTab}
        onSelectTab={setActiveTab}
        collapsed={collapsed}
        onToggleCollapsed={() => {
          setCollapsed((v) => {
            localStorage.setItem("skvm_rail", !v ? "1" : "0");
            return !v;
          });
        }}
        dark={dark}
        onToggleTheme={() => {
          setDark((v) => {
            localStorage.setItem("skvm_theme", !v ? "dark" : "light");
            return !v;
          });
        }}
        lang={lang}
        onToggleLang={async () => {
          const next: Lang = lang === "zh" ? "en" : "zh";
          setLang(next);
          setDraftOpts((o) => ({ ...o, language: next }));
          try {
            await apiRequest("/api/language", { language: next });
          } catch {
            // ignore
          }
        }}
        state={state}
        rmActive={rmActive}
        activeTransfers={activeTransfers}
        dirtyOpts={dirtyOpts}
        maximized={maximized}
        isDesktop={windowBridge.isDesktop()}
        isFullscreen={isFullscreen}
        onMinimize={() => windowBridge.minimize()}
        onToggleMaximize={async () => {
          const next = await windowBridge.toggleMaximize();
          setMaximized((prev) => (windowBridge.isDesktop() && !("__TAURI_INTERNALS__" in window) ? !prev : next));
        }}
        onClose={() => windowBridge.close()}
        onTogglePause={() => handleAction("toggle_pause")}
        onToggleLock={() => handleAction("toggle_lock")}
        appVersion={appVersion}
        updateInfo={updateInfo}
        checkingUpdate={checkingUpdate}
        updating={updating}
        updateProgress={updateProgress}
        onClickUpdate={handleClickTopbarUpdate}
        t={t}
      >
        <div style={{ display: activeTab === "remote" ? "block" : "none" }} className={isFullscreen ? "h-full" : undefined}>
          <RemoteDesktopPage
            peers={state?.paired || []}
            selectedPeerId={rmPeerId}
            onSelectPeer={setRmPeerId}
            autoConnectToken={rmAutoConnectToken}
            isFullscreen={isFullscreen}
            onToggleFullscreen={handleToggleFullscreen}
            onActiveChange={handleRemoteActiveChange}
            onUploadFiles={handleUploadFiles}
            onPushClipboard={handlePushClipboard}
            onToast={showToast}
            t={t}
          />
        </div>

        {activeTab === "transfer" && (
          <TransferClipboardPage
            peers={state?.paired || []}
            transfers={perf?.transfers || []}
            clipboard={clipboard}
            onUploadFiles={handleUploadFiles}
            onPushClipboard={handlePushClipboard}
            onAction={handleAction}
            onToast={showToast}
            t={t}
          />
        )}

        {activeTab === "perf" && (
          <PerformancePage
            peers={state?.paired || []}
            perf={perf}
            hist={hist}
            comparePeerId={comparePeerId}
            onComparePeerChange={setComparePeerId}
            rmActive={rmActive}
            rmFps={rmFps}
            onOpenRemote={handleOpenRemote}
            t={t}
          />
        )}

        {activeTab === "layout" && (
          <TopologyPage
            nodes={draftNodes}
            layoutVersion={state?.layout_version || 1}
            dirty={dirtyLayout}
            onChangeNodes={(next) => {
              setDraftNodes(next);
              setDirtyLayout(true);
            }}
            onApply={async () => {
              await apiRequest("/api/layout", {
                nodes: draftNodes.map((n) => ({
                  node_id: n.node_id,
                  grid_x: n.grid_x,
                  grid_y: n.grid_y,
                  name: n.name,
                })),
              });
              setDirtyLayout(false);
              await pollState();
              showToast(t("toast_layout"));
            }}
            onReset={async () => {
              await apiRequest("/api/layout/reset", {});
              setDirtyLayout(false);
              await pollState();
              showToast(t("toast_layout"));
            }}
            onOpenRemote={handleOpenRemote}
            onAction={handleAction}
            t={t}
          />
        )}

        {activeTab === "devices" && (
          <DevicesPage
            discovered={state?.discovered || []}
            paired={state?.paired || []}
            onRefresh={() => handleAction("refresh", "toast_refresh")}
            onPair={async (ip, port) => {
              await apiRequest("/api/pair", { ip, port });
              showToast(t("toast_pair"));
            }}
            onUnpair={async (node_id) => {
              await apiRequest("/api/unpair", { node_id });
              showToast(t("toast_unpair"));
              await pollState();
            }}
            onAllowControl={async (node_id, allow) => {
              await apiRequest("/api/peer/allow", { node_id, allow });
              await pollState();
            }}
            onOpenRemote={handleOpenRemote}
            onToast={showToast}
            t={t}
          />
        )}

        {activeTab === "options" && (
          <OptionsPage
            options={draftOpts}
            recvBytes={state?.recv_bytes || 0}
            dirty={dirtyOpts}
            appVersion={appVersion}
            updateInfo={updateInfo}
            checkingUpdate={checkingUpdate}
            onChange={(next) => {
              setDraftOpts(next);
              setDirtyOpts(true);
            }}
            onSave={async () => {
              await apiRequest("/api/options", draftOpts);
              setDirtyOpts(false);
              await pollState();
              showToast(t("toast_saved"));
            }}
            onCleanRecv={() => handleAction("clean_recv", "toast_clean")}
            onCheckUpdate={() => {
              setUpdateModalOpen(true);
              void runUpdateCheck(true);
            }}
            onOpenUpdateModal={() => setUpdateModalOpen(true)}
            t={t}
          />
        )}

        {activeTab === "shortcuts" && (
          <ShortcutsPage state={state} onToast={showToast} t={t} />
        )}
      </AppShell>

      <UpdateModal
        open={updateModalOpen}
        currentVersion={appVersion}
        info={updateInfo}
        checking={checkingUpdate}
        updating={updating}
        progress={updateProgress}
        error={updateError}
        onClose={() => setUpdateModalOpen(false)}
        onRecheck={() => void runUpdateCheck(true)}
        onPerformUpdate={() => void handlePerformUpdate()}
        onOpenExternal={(url) => void updaterBridge.openExternal(url)}
        t={t}
      />

      {/* Sonner-style Floating Toast */}
      <div
        role="status"
        aria-live="polite"
        className={`fixed right-4.5 bottom-4.5 z-50 bg-[var(--aui-primary)] text-[var(--aui-primary-fg)] px-3.5 py-2 rounded-[10px] text-[12.8px] font-medium inline-flex items-center gap-2 max-w-[380px] shadow-2xl pointer-events-none transition-all duration-200 ${
          toast ? "opacity-100 translate-y-0 scale-100" : "opacity-0 translate-y-2.5 scale-95"
        }`}
      >
        <Check className="w-3.5 h-3.5 shrink-0" />
        <span>{toast || ""}</span>
      </div>
    </>
  );
}
