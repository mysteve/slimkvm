import React, { useCallback, useEffect, useRef, useState } from "react";
import {
  Activity,
  Clipboard,
  EyeOff,
  Maximize2,
  Minimize2,
  Monitor,
  MonitorPlay,
  Paperclip,
  Play,
  Square,
  X,
} from "lucide-react";
import { buildRemoteWsUrl, isTauriRuntime } from "../lib/api";
import { SCANCODES } from "../lib/scancodes";
import type { PairedPeer } from "../lib/types";
import { ClipboardAssistantThread } from "../components/ClipboardAssistantThread";
import { Button, TooltipIconButton, cn } from "../components/ui/Primitives";

interface RemoteDesktopPageProps {
  peers: PairedPeer[];
  selectedPeerId: string;
  onSelectPeer: (id: string) => void;
  autoConnectToken: number;
  isFullscreen: boolean;
  onToggleFullscreen: () => void;
  onActiveChange: (active: boolean, fps: number) => void;
  onUploadFiles: (peerId: string, files: FileList) => Promise<void>;
  onPushClipboard: (peerId: string, text: string) => Promise<void>;
  onToast: (msg: string) => void;
  t: (k: string) => string;
}

const hasWebCodecs =
  typeof VideoDecoder === "function" && typeof EncodedVideoChunk === "function";

function parseSpsCodec(u8: Uint8Array): string {
  for (let i = 0; i + 6 < u8.length; i++) {
    let nPos = -1;
    if (u8[i] === 0 && u8[i + 1] === 0 && u8[i + 2] === 1) nPos = i + 3;
    else if (u8[i] === 0 && u8[i + 1] === 0 && u8[i + 2] === 0 && u8[i + 3] === 1) nPos = i + 4;
    if (nPos > 0 && nPos + 3 < u8.length && (u8[nPos] & 0x1f) === 7) {
      const h2 = (v: number) => v.toString(16).padStart(2, "0");
      return `avc1.${h2(u8[nPos + 1])}${h2(u8[nPos + 2])}${h2(u8[nPos + 3])}`;
    }
  }
  return "avc1.42e028";
}

export function RemoteDesktopPage({
  peers,
  selectedPeerId,
  onSelectPeer,
  autoConnectToken,
  isFullscreen,
  onToggleFullscreen,
  onActiveChange,
  onUploadFiles,
  onPushClipboard,
  onToast,
  t,
}: RemoteDesktopPageProps) {
  const onlinePeers = peers.filter((p) => p.online);
  const effectivePeerId =
    onlinePeers.some((p) => p.node_id === selectedPeerId)
      ? selectedPeerId
      : onlinePeers[0]?.node_id || "";

  const [mon, setMon] = useState(0);
  const [qual, setQual] = useState("1920:6000");
  const [fpsCfg, setFpsCfg] = useState(60);
  const [active, setActive] = useState(false);
  const [hasFrame, setHasFrame] = useState(false);
  const [showHud, setShowHud] = useState(true);
  const [privacyWanted, setPrivacyWanted] = useState(false);
  const [privacyLive, setPrivacyLive] = useState(false);
  const [drawerOpen, setDrawerOpen] = useState(false);
  const [dropActive, setDropActive] = useState(false);
  const [perfText, setPerfText] = useState("FPS: 0 · Enc: 0ms · 0 KB");
  const [connectedPeerName, setConnectedPeerName] = useState("-");

  const isDemoMode =
    !isTauriRuntime() && new URLSearchParams(window.location.search).get("demo") === "1";

  const canvasRef = useRef<HTMLCanvasElement>(null);
  const fileInputRef = useRef<HTMLInputElement>(null);
  const wsRef = useRef<WebSocket | null>(null);
  const decRef = useRef<VideoDecoder | null>(null);
  const decKeyRef = useRef("");
  const gotKeyRef = useRef(false);
  const gotFrameRef = useRef(false);
  const swFallbackRef = useRef(false);
  const jpegFallbackRef = useRef(false);
  const remoteErrNotifiedRef = useRef(false);
  const connectGenRef = useRef(0);
  const activeRef = useRef(false);
  const privacyWantedRef = useRef(false);
  privacyWantedRef.current = privacyWanted;
  const onActiveChangeRef = useRef(onActiveChange);
  onActiveChangeRef.current = onActiveChange;
  const streamCfgRef = useRef({ mon, qual, fpsCfg });
  streamCfgRef.current = { mon, qual, fpsCfg };
  const lastMoveRef = useRef(0);
  const statsRef = useRef({
    fpsCnt: 0,
    fpsCur: 0,
    bytesAcc: 0,
    lastTick: performance.now(),
    rttMs: "-",
  });

  const wsSend = useCallback((obj: Record<string, unknown>) => {
    if (wsRef.current && wsRef.current.readyState === 1) {
      wsRef.current.send(JSON.stringify(obj));
    }
  }, []);

  const closeDecoder = useCallback(() => {
    if (decRef.current) {
      try {
        decRef.current.close();
      } catch {
        // ignore
      }
      decRef.current = null;
    }
    decKeyRef.current = "";
    gotKeyRef.current = false;
  }, []);

  const stopRemote = useCallback(() => {
    connectGenRef.current++;
    const ws = wsRef.current;
    wsRef.current = null;
    activeRef.current = false;
    gotFrameRef.current = false;
    setActive(false);
    setHasFrame(false);
    setPrivacyLive(false);
    onActiveChangeRef.current(false, 0);
    closeDecoder();
    const canvas = canvasRef.current;
    if (canvas) {
      canvas.getContext("2d")?.clearRect(0, 0, canvas.width, canvas.height);
    }
    if (ws) {
      try {
        if (ws.readyState === 1) {
          ws.send(JSON.stringify({ kind: "privacy", on: false }));
          ws.send(JSON.stringify({ kind: "release" }));
        }
        ws.close();
      } catch {
        // ignore
      }
    }
  }, [closeDecoder]);

  const stopRemoteRef = useRef(stopRemote);
  stopRemoteRef.current = stopRemote;

  const handleDecodeFailure = useCallback(() => {
    closeDecoder();
    if (!swFallbackRef.current) {
      swFallbackRef.current = true;
      wsSend({ kind: "keyframe" });
    } else if (!jpegFallbackRef.current) {
      jpegFallbackRef.current = true;
      const { mon: curMon, qual: curQual, fpsCfg: curFps } = streamCfgRef.current;
      const [curW, curKbps] = curQual.split(":").map(Number);
      wsSend({
        kind: "reconfig",
        mon: curMon,
        w: curW,
        kbps: curKbps,
        fps: curFps,
        codec: 0,
      });
    } else {
      wsSend({ kind: "keyframe" });
    }
  }, [closeDecoder, wsSend]);

  const togglePrivacy = useCallback(() => {
    const next = !(privacyLive || privacyWanted);
    setPrivacyWanted(next);
    if (activeRef.current && wsRef.current?.readyState === 1) {
      wsSend({ kind: "privacy", on: next });
      return;
    }
    if (isDemoMode) {
      setPrivacyLive(next);
      onToast(t(next ? "rm_privacy_toast_on" : "rm_privacy_toast_off"));
    } else if (next) {
      onToast(t("rm_privacy_toast_armed"));
    } else {
      onToast(t("rm_privacy_toast_off"));
    }
  }, [isDemoMode, onToast, privacyLive, privacyWanted, t, wsSend]);

  const ensureDecoder = useCallback(
    (codecStr: string, w: number, h: number) => {
      const accel = swFallbackRef.current ? "prefer-software" : "prefer-hardware";
      const key = `${codecStr}:${w}x${h}:${accel}`;
      if (decRef.current && decRef.current.state === "configured" && decKeyRef.current === key) {
        return true;
      }
      closeDecoder();
      try {
        decRef.current = new VideoDecoder({
          output: (frame) => {
            const canvas = canvasRef.current;
            if (canvas) {
              if (canvas.width !== frame.displayWidth || canvas.height !== frame.displayHeight) {
                canvas.width = frame.displayWidth;
                canvas.height = frame.displayHeight;
              }
              const ctx = canvas.getContext("2d");
              ctx?.drawImage(frame, 0, 0);
            }
            frame.close();
            if (!gotFrameRef.current) {
              gotFrameRef.current = true;
              setHasFrame(true);
            }
            statsRef.current.fpsCnt++;
          },
          error: () => {
            handleDecodeFailure();
          },
        });
        decRef.current.configure({
          codec: codecStr,
          codedWidth: w,
          codedHeight: h,
          optimizeForLatency: true,
          hardwareAcceleration: accel,
        });
        decKeyRef.current = key;
        return true;
      } catch {
        closeDecoder();
        return false;
      }
    },
    [closeDecoder, handleDecodeFailure]
  );

  const startRemote = useCallback(
    async (pidOverride?: string) => {
      const pid = pidOverride || effectivePeerId;
      if (!pid) {
        onToast(t("toast_no_peer"));
        return;
      }
      stopRemote();
      const gen = ++connectGenRef.current;
      activeRef.current = true;
      gotFrameRef.current = false;
      swFallbackRef.current = false;
      jpegFallbackRef.current = false;
      remoteErrNotifiedRef.current = false;
      setActive(true);
      setHasFrame(false);
      onActiveChangeRef.current(true, 0);
      gotKeyRef.current = false;
      statsRef.current = {
        fpsCnt: 0,
        fpsCur: 0,
        bytesAcc: 0,
        lastTick: performance.now(),
        rttMs: "-",
      };
      const peerObj = peers.find((p) => p.node_id === pid);
      const peerLabel = peerObj ? peerObj.name : pid.slice(0, 8);
      setConnectedPeerName(peerLabel);
      setPerfText(t("rm_connecting"));
      canvasRef.current?.focus();

      if (isDemoMode) {
        const canvas = canvasRef.current;
        if (canvas) {
          canvas.width = 1280;
          canvas.height = 720;
          const ctx = canvas.getContext("2d");
          if (ctx) {
            const g = ctx.createLinearGradient(0, 0, 1280, 720);
            g.addColorStop(0, "#111827");
            g.addColorStop(1, "#09090b");
            ctx.fillStyle = g;
            ctx.fillRect(0, 0, 1280, 720);
            ctx.fillStyle = "rgba(255,255,255,0.88)";
            ctx.font = "600 28px system-ui, sans-serif";
            ctx.textAlign = "center";
            ctx.fillText(`Demo Stream · ${peerLabel}`, 640, 345);
            ctx.fillStyle = "rgba(161,161,170,0.85)";
            ctx.font = "16px system-ui, sans-serif";
            ctx.fillText("DXGI · H.264 60 FPS · AES-256-GCM", 640, 382);
          }
        }
        gotFrameRef.current = true;
        setHasFrame(true);
        setPerfText("H.264 HW·DXGI · 1280×720 · 60 FPS · Enc 2.1ms · 42.0KB (4.80 Mbps) · RTT 1.4ms");
        onActiveChangeRef.current(true, 60);
        if (privacyWantedRef.current) setPrivacyLive(true);
        return;
      }

      const [w, kbps] = qual.split(":").map(Number);
      const wsUrl = await buildRemoteWsUrl({
        peer: pid,
        mon,
        w,
        kbps,
        fps: fpsCfg,
        codec: hasWebCodecs && !jpegFallbackRef.current ? 1 : 0,
      });
      if (gen !== connectGenRef.current || !activeRef.current) return;

      let ws: WebSocket;
      try {
        ws = new WebSocket(wsUrl);
      } catch {
        onToast(t("rm_err_connect_failed"));
        stopRemote();
        return;
      }
      ws.binaryType = "arraybuffer";
      wsRef.current = ws;

      ws.onopen = () => {
        if (ws === wsRef.current && privacyWantedRef.current) {
          ws.send(JSON.stringify({ kind: "privacy", on: true }));
        }
      };

      ws.onmessage = async (ev) => {
        if (!activeRef.current || ws !== wsRef.current) return;
        if (typeof ev.data === "string") {
          try {
            const msg = JSON.parse(ev.data) as { kind?: string; state?: string; code?: string };
            if (msg.kind === "privacy") {
              if (msg.state === "on") {
                setPrivacyLive(true);
                setPrivacyWanted(true);
                onToast(t("rm_privacy_toast_on"));
              } else if (msg.state === "unsupported") {
                setPrivacyLive(false);
                setPrivacyWanted(false);
                onToast(t("rm_privacy_toast_unsup"));
              } else {
                setPrivacyLive(false);
                setPrivacyWanted(false);
                onToast(t("rm_privacy_toast_off"));
              }
            } else if (msg.kind === "error") {
              remoteErrNotifiedRef.current = true;
              if (msg.code === "control_disabled") {
                onToast(t("rm_err_control_disabled"));
              } else if (msg.code === "capture_failed") {
                onToast(t("rm_err_capture_failed"));
              } else {
                onToast(t("rm_err_connect_failed"));
              }
              stopRemote();
            }
          } catch {
            // ignore malformed JSON
          }
          return;
        }
        if (!(ev.data instanceof ArrayBuffer)) return;
        if (ev.data.byteLength <= 20) return;
        const dv = new DataView(ev.data);
        const codec = dv.getUint8(0);
        const flags = dv.getUint8(1);
        const fw = dv.getUint16(2, true);
        const fh = dv.getUint16(4, true);
        const encUs = dv.getUint32(6, true);
        const seq = dv.getUint32(10, true);
        const rttUs = dv.getUint32(14, true);
        const isKey = (flags & 1) !== 0;
        const isDxgi = (flags & 2) !== 0;
        const isPrivacy = (flags & 4) !== 0;
        setPrivacyLive((prev) => (prev === isPrivacy ? prev : isPrivacy));
        const payload = new Uint8Array(ev.data, 20);

        const st = statsRef.current;
        st.bytesAcc += payload.byteLength;
        if (rttUs > 0) st.rttMs = (rttUs / 1000).toFixed(1);
        const codecLabel =
          codec === 2
            ? isDxgi
              ? "H.264 HW·DXGI"
              : "H.264 HW"
            : codec === 1
              ? isDxgi
                ? "H.264 SW·DXGI"
                : "H.264 SW"
              : "JPEG";

        if (codec >= 1 && hasWebCodecs) {
          if (isKey) {
            const cStr = parseSpsCodec(payload);
            if (ensureDecoder(cStr, fw, fh)) {
              gotKeyRef.current = true;
            } else {
              handleDecodeFailure();
            }
          }
          if (gotKeyRef.current && decRef.current && decRef.current.state === "configured") {
            if (!isKey && decRef.current.decodeQueueSize > 4) return;
            try {
              decRef.current.decode(
                new EncodedVideoChunk({
                  type: isKey ? "key" : "delta",
                  timestamp: seq * 16666,
                  data: payload,
                })
              );
            } catch {
              handleDecodeFailure();
            }
          }
        } else if (codec === 0) {
          try {
            const bmp = await createImageBitmap(new Blob([payload], { type: "image/jpeg" }));
            const canvas = canvasRef.current;
            if (canvas) {
              if (canvas.width !== bmp.width || canvas.height !== bmp.height) {
                canvas.width = bmp.width;
                canvas.height = bmp.height;
              }
              canvas.getContext("2d")?.drawImage(bmp, 0, 0);
            }
            bmp.close();
            if (!gotFrameRef.current) {
              gotFrameRef.current = true;
              setHasFrame(true);
            }
            st.fpsCnt++;
          } catch {
            // ignore bad frame
          }
        }

        const now = performance.now();
        if (now - st.lastTick >= 1000 || seq === 1) {
          const sec = Math.max(0.05, (now - st.lastTick) / 1000);
          let mbps = "0.00";
          if (now - st.lastTick >= 1000) {
            st.fpsCur = Math.round(st.fpsCnt / sec);
            mbps = ((st.bytesAcc * 8) / (sec * 1e6)).toFixed(2);
            st.fpsCnt = 0;
            st.bytesAcc = 0;
            st.lastTick = now;
            onActiveChangeRef.current(true, st.fpsCur);
          }
          setPerfText(
            `${codecLabel} · ${fw}×${fh} · ${st.fpsCur} FPS · Enc ${(encUs / 1000).toFixed(1)}ms · ${(payload.byteLength / 1024).toFixed(1)}KB (${mbps} Mbps) · RTT ${st.rttMs}ms`
          );
        }
      };

      ws.onclose = () => {
        if (ws === wsRef.current && activeRef.current) {
          if (!remoteErrNotifiedRef.current && !gotFrameRef.current) {
            remoteErrNotifiedRef.current = true;
            onToast(t("rm_err_connect_failed"));
          }
          stopRemote();
        }
      };
      ws.onerror = () => {
        if (ws === wsRef.current && activeRef.current) {
          if (!remoteErrNotifiedRef.current && !gotFrameRef.current) {
            remoteErrNotifiedRef.current = true;
            onToast(t("rm_err_connect_failed"));
          }
          stopRemote();
        }
      };
    },
    [
      effectivePeerId,
      fpsCfg,
      isDemoMode,
      mon,
      onToast,
      peers,
      qual,
      stopRemote,
      t,
      ensureDecoder,
      handleDecodeFailure,
    ]
  );

  // Trigger connect when navigated from Layout/Devices/Performance "Remote" buttons
  useEffect(() => {
    if (autoConnectToken > 0 && selectedPeerId) {
      startRemote(selectedPeerId);
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [autoConnectToken]);

  useEffect(() => {
    const onBlur = () => {
      if (activeRef.current) wsSend({ kind: "release" });
    };
    window.addEventListener("blur", onBlur);
    return () => {
      window.removeEventListener("blur", onBlur);
      stopRemoteRef.current();
    };
  }, [wsSend]);

  const sendLiveReconfig = (nextMon: number, nextQual: string, nextFps: number) => {
    if (!activeRef.current) return;
    closeDecoder();
    const [w, kbps] = nextQual.split(":").map(Number);
    wsSend({
      kind: "reconfig",
      mon: nextMon,
      w,
      kbps,
      fps: nextFps,
      codec: hasWebCodecs && !jpegFallbackRef.current ? 1 : 0,
    });
  };

  const normCanvasCoord = (e: React.MouseEvent<HTMLCanvasElement>): [number, number] => {
    const canvas = canvasRef.current!;
    const rect = canvas.getBoundingClientRect();
    const cw = canvas.width || 16;
    const ch = canvas.height || 9;
    const scale = Math.min(rect.width / cw, rect.height / ch);
    const drawW = cw * scale;
    const drawH = ch * scale;
    const offX = rect.left + (rect.width - drawW) / 2;
    const offY = rect.top + (rect.height - drawH) / 2;
    const nx = Math.max(0, Math.min(65535, Math.round(((e.clientX - offX) / drawW) * 65535)));
    const ny = Math.max(0, Math.min(65535, Math.round(((e.clientY - offY) / drawH) * 65535)));
    return [nx, ny];
  };

  const mapBtn = (b: number) => (b === 0 ? 0 : b === 2 ? 1 : b === 1 ? 2 : b === 3 ? 3 : 4);

  const pickFiles = () => {
    if (!effectivePeerId) {
      onToast(t("toast_no_peer"));
      return;
    }
    fileInputRef.current?.click();
  };

  return (
    <div className={cn("aui-page-enter", isFullscreen && "h-full w-full")}>
      {!isFullscreen && (
        <>
          <div className="flex items-start justify-between gap-3 mb-3.5 flex-wrap">
            <div className="flex items-center gap-3 min-w-0">
              <div className="w-9 h-9 rounded-[10px] border border-[var(--aui-border)] bg-[var(--aui-surface)] text-[var(--aui-fg)] grid place-items-center shrink-0 shadow-2xs">
                <MonitorPlay className="w-[18px] h-[18px] stroke-[1.8]" />
              </div>
              <div className="min-w-0">
                <h2 className="text-[18px] font-semibold tracking-[-0.025em] leading-tight">
                  {t("rm_title")}
                </h2>
                <p className="text-[12.5px] text-[var(--aui-muted)] mt-1">{t("rm_sub")}</p>
              </div>
            </div>
            <div className="flex items-center gap-2">
              <Button onClick={onToggleFullscreen}>
                <Maximize2 className="w-3.5 h-3.5" />
                <span>{t("rm_fullscreen")}</span>
              </Button>
              <Button
                variant={active ? "danger-solid" : "primary"}
                onClick={() => (active ? stopRemote() : startRemote())}
              >
                {active ? <Square className="w-3.5 h-3.5" /> : <Play className="w-3.5 h-3.5" />}
                <span>{active ? t("rm_disconnect") : t("rm_connect")}</span>
              </Button>
            </div>
          </div>

          <div className="flex items-center justify-between gap-2 flex-wrap px-2.5 py-2 mb-2.5 rounded-xl bg-[var(--aui-surface)] border border-[var(--aui-border)]">
            <div className="flex items-center gap-1.5 flex-wrap flex-1 min-w-0">
              <select
                value={effectivePeerId}
                onChange={(e) => onSelectPeer(e.target.value)}
                className="aui-select min-w-[175px]"
              >
                {onlinePeers.length === 0 ? (
                  <option value="">{t("no_online")}</option>
                ) : (
                  onlinePeers.map((p) => (
                    <option key={p.node_id} value={p.node_id}>
                      {p.name} ({p.ip})
                    </option>
                  ))
                )}
              </select>
              <select
                value={mon}
                onChange={(e) => {
                  const v = Number(e.target.value);
                  setMon(v);
                  sendLiveReconfig(v, qual, fpsCfg);
                }}
                className="aui-select"
              >
                <option value={0}>{t("mon_1")}</option>
                <option value={1}>{t("mon_2")}</option>
                <option value={255}>{t("mon_all")}</option>
              </select>
              <select
                value={qual}
                onChange={(e) => {
                  setQual(e.target.value);
                  sendLiveReconfig(mon, e.target.value, fpsCfg);
                }}
                className="aui-select"
              >
                <option value="1280:3000">{t("q_smooth")}</option>
                <option value="1920:6000">{t("q_balanced")}</option>
                <option value="0:12000">{t("q_native")}</option>
              </select>
              <select
                value={fpsCfg}
                onChange={(e) => {
                  const v = Number(e.target.value);
                  setFpsCfg(v);
                  sendLiveReconfig(mon, qual, v);
                }}
                className="aui-select"
              >
                <option value={30}>30 FPS</option>
                <option value={60}>60 FPS</option>
              </select>
            </div>
            <div className="flex items-center gap-1 shrink-0">
              <TooltipIconButton
                bordered
                active={privacyLive || privacyWanted}
                tooltip={t("rm_privacy_tip")}
                onClick={togglePrivacy}
              >
                <EyeOff className="w-3.5 h-3.5" />
              </TooltipIconButton>
              <TooltipIconButton bordered tooltip={t("rm_send_file")} onClick={pickFiles}>
                <Paperclip className="w-3.5 h-3.5" />
              </TooltipIconButton>
              <TooltipIconButton
                bordered
                active={drawerOpen}
                tooltip={t("rm_clip")}
                onClick={() => setDrawerOpen((v) => !v)}
              >
                <Clipboard className="w-3.5 h-3.5" />
              </TooltipIconButton>
              <TooltipIconButton
                bordered
                active={showHud}
                tooltip={t("rm_hud")}
                onClick={() => setShowHud((v) => !v)}
              >
                <Activity className="w-3.5 h-3.5" />
              </TooltipIconButton>
            </div>
          </div>
        </>
      )}

      {/* Video Stage + Floating Glass ActionBar HUD + assistant-ui Slide-Over Drawer */}
      <div
        onDragOver={(e) => {
          e.preventDefault();
          setDropActive(true);
        }}
        onDragLeave={() => setDropActive(false)}
        onDrop={(e) => {
          e.preventDefault();
          setDropActive(false);
          if (!effectivePeerId) {
            onToast(t("toast_no_peer"));
            return;
          }
          if (e.dataTransfer.files.length) onUploadFiles(effectivePeerId, e.dataTransfer.files);
        }}
        className={cn(
          "relative bg-[#09090b] overflow-hidden flex items-center justify-center outline-none",
          isFullscreen
            ? "w-screen h-screen rounded-none border-none"
            : "min-h-[380px] h-[calc(100vh-236px)] rounded-xl border border-[var(--aui-border-strong)]",
          dropActive && "ring-2 ring-inset ring-[var(--aui-info)]"
        )}
      >
        <canvas
          ref={canvasRef}
          tabIndex={0}
          className="w-full h-full object-contain block outline-none"
          onMouseMove={(e) => {
            if (!activeRef.current) return;
            const now = performance.now();
            if (now - lastMoveRef.current < 8) return;
            lastMoveRef.current = now;
            const [x, y] = normCanvasCoord(e);
            wsSend({ kind: "move", x, y, mon });
          }}
          onMouseDown={(e) => {
            if (!activeRef.current) return;
            e.preventDefault();
            canvasRef.current?.focus();
            const [x, y] = normCanvasCoord(e);
            wsSend({ kind: "move", x, y, mon });
            wsSend({ kind: "btn", b: mapBtn(e.button), down: true });
          }}
          onMouseUp={(e) => {
            if (!activeRef.current) return;
            e.preventDefault();
            wsSend({ kind: "btn", b: mapBtn(e.button), down: false });
          }}
          onContextMenu={(e) => {
            if (activeRef.current) e.preventDefault();
          }}
          onWheel={(e) => {
            if (!activeRef.current) return;
            e.preventDefault();
            const h = Math.abs(e.deltaX) > Math.abs(e.deltaY);
            const d = h ? (e.deltaX > 0 ? 120 : -120) : e.deltaY < 0 ? 120 : -120;
            wsSend({ kind: "wheel", h, d });
          }}
          onKeyDown={(e) => {
            if (!activeRef.current) return;
            const m = SCANCODES[e.code];
            if (!m) return;
            e.preventDefault();
            wsSend({ kind: "key", sc: m[0], ext: !!m[1], up: false });
          }}
          onKeyUp={(e) => {
            if (!activeRef.current) return;
            const m = SCANCODES[e.code];
            if (!m) return;
            e.preventDefault();
            wsSend({ kind: "key", sc: m[0], ext: !!m[1], up: true });
          }}
        />

        {active && !hasFrame && (
          <div className="absolute inset-0 flex flex-col items-center justify-center gap-2.5 text-center p-6 pointer-events-none">
            <div className="w-8 h-8 rounded-full border-2 border-white/15 border-t-zinc-200 animate-spin" />
            <div className="text-[13px] font-medium text-zinc-200">{t("rm_connecting")}</div>
          </div>
        )}

        {!active && (
          <div
            className="absolute inset-0 flex flex-col items-center justify-center gap-3 text-center p-7 pointer-events-none"
            style={{
              backgroundImage:
                "radial-gradient(circle at 50% 42%, rgba(255,255,255,0.045) 0%, transparent 58%), radial-gradient(rgba(255,255,255,0.08) 1px, transparent 1px)",
              backgroundSize: "100% 100%, 22px 22px",
            }}
          >
            <div className="w-[52px] h-[52px] rounded-[14px] bg-white/[0.06] border border-white/[0.11] grid place-items-center text-zinc-200">
              <Monitor className="w-6 h-6" />
            </div>
            <div className="text-[14px] font-semibold text-zinc-100">{t("rm_empty_title")}</div>
            <p className="text-[12.5px] text-zinc-400 max-w-[490px] leading-relaxed">
              {t("rm_idle_hint")}
            </p>
            <div className="flex gap-1.5 flex-wrap justify-center mt-0.5">
              {["DXGI · H.264 60 FPS", "AES-256-GCM", "Privacy Screen", "Drag & Drop Files"].map(
                (pill) => (
                  <span
                    key={pill}
                    className="text-[11px] tnum text-zinc-300 px-2.5 py-0.5 rounded-full bg-white/[0.05] border border-white/10"
                  >
                    {pill}
                  </span>
                )
              )}
            </div>
          </div>
        )}

        {/* Privacy Screen Live Status Pill */}
        {(privacyLive || privacyWanted) && (
          <div
            className={cn(
              "absolute top-3 left-3 z-10 backdrop-blur-md border rounded-full px-2.5 py-1 inline-flex items-center gap-1.5 text-[11.5px] font-medium pointer-events-none shadow-lg",
              privacyLive
                ? "bg-emerald-950/85 border-emerald-400/35 text-emerald-200"
                : "bg-zinc-950/78 border-white/15 text-zinc-200"
            )}
          >
            <span
              className={cn(
                "w-1.5 h-1.5 rounded-full shrink-0",
                privacyLive ? "bg-emerald-400 aui-dot-pulse" : "bg-zinc-400"
              )}
            />
            <EyeOff className="w-3.5 h-3.5 shrink-0" />
            <span>{privacyLive ? t("rm_privacy_on") : t("rm_privacy_armed")}</span>
          </div>
        )}

        {/* Auto-fading Floating ActionBar HUD */}
        {(active || isFullscreen) && (
          <div className="absolute top-3 left-1/2 -translate-x-1/2 z-10 bg-zinc-950/82 backdrop-blur-md text-zinc-50 border border-white/15 rounded-full py-1 pl-3 pr-1.5 flex items-center gap-1 text-[12px] whitespace-nowrap max-w-[calc(100%-20px)] shadow-2xl opacity-35 hover:opacity-100 focus-within:opacity-100 transition-opacity">
            <div className="flex items-center gap-1.5 pr-1.5 max-w-[140px]">
              <span className="w-2 h-2 rounded-full bg-emerald-400 shrink-0" />
              <span className="font-semibold truncate">{connectedPeerName}</span>
            </div>
            <div className="w-px h-3.5 bg-white/15 mx-0.5 shrink-0" />
            <button
              onClick={togglePrivacy}
              className={cn(
                "h-[26px] px-2.5 rounded-full inline-flex items-center gap-1.5 text-[11.5px] cursor-pointer transition-colors",
                privacyLive
                  ? "bg-emerald-500/25 text-emerald-200 hover:bg-emerald-500/35"
                  : "text-zinc-200 hover:bg-white/15 hover:text-white"
              )}
            >
              <EyeOff className="w-3 h-3" />
              <span>{privacyLive ? t("rm_privacy_on") : t("rm_privacy")}</span>
            </button>
            <button
              onClick={pickFiles}
              className="h-[26px] px-2.5 rounded-full inline-flex items-center gap-1.5 text-[11.5px] text-zinc-200 hover:bg-white/15 hover:text-white cursor-pointer"
            >
              <Paperclip className="w-3 h-3" />
              <span>{t("rm_send_file")}</span>
            </button>
            <button
              onClick={() => setDrawerOpen((v) => !v)}
              className="h-[26px] px-2.5 rounded-full inline-flex items-center gap-1.5 text-[11.5px] text-zinc-200 hover:bg-white/15 hover:text-white cursor-pointer"
            >
              <Clipboard className="w-3 h-3" />
              <span>{t("rm_clip")}</span>
            </button>
            <button
              onClick={() => wsSend({ kind: "sas" })}
              className="h-[26px] px-2.5 rounded-full text-[11.5px] text-zinc-200 hover:bg-white/15 hover:text-white cursor-pointer"
            >
              Ctrl+Alt+Del
            </button>
            <button
              onClick={() => wsSend({ kind: "release" })}
              className="h-[26px] px-2.5 rounded-full text-[11.5px] text-zinc-200 hover:bg-white/15 hover:text-white cursor-pointer"
            >
              {t("rm_release")}
            </button>
            <button
              onClick={onToggleFullscreen}
              className="h-[26px] px-2.5 rounded-full inline-flex items-center gap-1 text-[11.5px] text-zinc-200 hover:bg-white/15 hover:text-white cursor-pointer"
            >
              {isFullscreen ? <Minimize2 className="w-3 h-3" /> : <Maximize2 className="w-3 h-3" />}
              <span>{isFullscreen ? t("rm_exit_fs") : t("rm_fullscreen")}</span>
            </button>
            {active && (
              <button
                onClick={stopRemote}
                className="h-[26px] px-2.5 rounded-full text-[11.5px] bg-red-500/25 text-red-200 hover:bg-red-600 hover:text-white ml-0.5 cursor-pointer"
              >
                {t("rm_disconnect")}
              </button>
            )}
          </div>
        )}

        {active && showHud && (
          <div className="absolute bottom-3 left-3 z-10 bg-zinc-950/78 backdrop-blur-sm text-zinc-200 border border-white/12 rounded-lg px-2.5 py-1 tnum text-[11px] pointer-events-none max-w-[calc(100%-24px)] truncate">
            {perfText}
          </div>
        )}

        {/* Slide-Over @assistant-ui/react Clipboard Composer Drawer */}
        {drawerOpen && (
          <div className="absolute right-3 bottom-3 w-[356px] max-w-[calc(100%-24px)] z-20 bg-[var(--aui-popover)] border border-[var(--aui-border-strong)] rounded-2xl p-3 shadow-2xl">
            <div className="flex items-center justify-between mb-2 px-0.5">
              <div className="flex items-center gap-2 min-w-0">
                <Clipboard className="w-3.5 h-3.5 text-[var(--aui-muted)] shrink-0" />
                <span className="text-[12.5px] font-semibold truncate">{t("clip_quick")}</span>
              </div>
              <TooltipIconButton sm tooltip="Close" onClick={() => setDrawerOpen(false)}>
                <X className="w-3.5 h-3.5" />
              </TooltipIconButton>
            </div>
            <ClipboardAssistantThread
              compact
              showPeerSelector={false}
              peers={peers}
              targetPeerId={effectivePeerId}
              t={t}
              onPushClipboard={async (pid, text) => {
                await onPushClipboard(pid || effectivePeerId, text);
                setDrawerOpen(false);
              }}
            />
          </div>
        )}

        <input
          ref={fileInputRef}
          type="file"
          multiple
          className="hidden"
          onChange={(e) => {
            if (effectivePeerId && e.target.files?.length) {
              onUploadFiles(effectivePeerId, e.target.files);
            }
            e.target.value = "";
          }}
        />
      </div>
    </div>
  );
}
