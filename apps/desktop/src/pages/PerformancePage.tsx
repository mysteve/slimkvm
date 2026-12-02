import React from "react";
import { Activity, Wifi } from "lucide-react";
import { fmtBytes } from "../lib/i18n";
import type { PairedPeer, PerfResponse } from "../lib/types";
import { Badge, Button, Card, CardHeader } from "../components/ui/Primitives";

export interface PerfHistory {
  cpu: number[];
  rcpu: number[];
  mem: number[];
  rmem: number[];
  tx: number[];
  rx: number[];
  fps: number[];
}

interface PerformancePageProps {
  peers: PairedPeer[];
  perf: PerfResponse | null;
  hist: PerfHistory;
  comparePeerId: string;
  onComparePeerChange: (id: string) => void;
  rmActive: boolean;
  rmFps: number;
  onOpenRemote: (peerId: string) => void;
  t: (k: string) => string;
}

const HIST_LEN = 60;

function Sparkline({
  id,
  seriesA,
  seriesB,
  maxVal,
  colA,
  colB,
}: {
  id: string;
  seriesA: number[];
  seriesB?: number[];
  maxVal: number;
  colA: string;
  colB?: string;
}) {
  const mx = Math.max(maxVal, ...seriesA, ...(seriesB || []), 1);
  const toPts = (arr: number[]) =>
    arr.map((v, i) => {
      const x = arr.length > 1 ? (i / (HIST_LEN - 1)) * 200 : 200;
      const y = 55 - Math.min(1, v / mx) * 48;
      return [x, y] as const;
    });

  const ptsA = seriesA.length > 1 ? toPts(seriesA) : null;
  const ptsB = seriesB && seriesB.length > 1 ? toPts(seriesB) : null;
  const strA = ptsA?.map(([x, y]) => `${x.toFixed(1)},${y.toFixed(1)}`).join(" ");
  const strB = ptsB?.map(([x, y]) => `${x.toFixed(1)},${y.toFixed(1)}`).join(" ");
  const lastA = ptsA?.[ptsA.length - 1];
  const firstA = ptsA?.[0];
  const gid = `grad_${id}`;

  return (
    <svg
      className="w-full h-[74px] block mt-2 overflow-visible"
      viewBox="0 0 200 60"
      preserveAspectRatio="none"
    >
      <defs>
        <linearGradient id={gid} x1="0" y1="0" x2="0" y2="1">
          <stop offset="0%" stopColor={`var(${colA})`} stopOpacity={0.22} />
          <stop offset="100%" stopColor={`var(${colA})`} stopOpacity={0} />
        </linearGradient>
      </defs>
      <line
        x1="0"
        y1="31"
        x2="200"
        y2="31"
        stroke="var(--aui-border)"
        strokeWidth="1"
        strokeDasharray="2,3"
      />
      <line x1="0" y1="55" x2="200" y2="55" stroke="var(--aui-border)" strokeWidth="1" />
      {ptsA && strA && firstA && lastA && (
        <>
          <polygon
            fill={`url(#${gid})`}
            points={`${firstA[0].toFixed(1)},55 ${strA} ${lastA[0].toFixed(1)},55`}
          />
          <polyline
            fill="none"
            stroke={`var(${colA})`}
            strokeWidth="1.8"
            strokeLinejoin="round"
            strokeLinecap="round"
            points={strA}
          />
          <circle cx={lastA[0]} cy={lastA[1]} r="2.6" fill={`var(${colA})`} />
        </>
      )}
      {ptsB && strB && colB && (
        <polyline
          fill="none"
          stroke={`var(${colB})`}
          strokeWidth="1.5"
          strokeDasharray="3,2.5"
          strokeLinejoin="round"
          points={strB}
        />
      )}
    </svg>
  );
}

export function PerformancePage({
  peers,
  perf,
  hist,
  comparePeerId,
  onComparePeerChange,
  rmActive,
  rmFps,
  onOpenRemote,
  t,
}: PerformancePageProps) {
  const L = perf?.local;
  const R = perf?.remote;
  const cpu = L ? L.cpu_pct_10 / 10 : 0;
  const rcpu = R ? R.cpu_pct_10 / 10 : null;
  const perfPeers = perf?.peers || [];
  const selPeerObj =
    perfPeers.find((p) => p.node_id === comparePeerId) || perfPeers.find((p) => p.online);
  const rttMsVal = selPeerObj && selPeerObj.online ? selPeerObj.rtt_us / 1000 : null;
  const rttTone =
    rttMsVal === null ? "neutral" : rttMsVal < 5 ? "ok" : rttMsVal < 20 ? "info" : "warn";

  return (
    <div className="aui-page-enter">
      <div className="flex items-start justify-between gap-3 mb-3.5 flex-wrap">
        <div className="flex items-center gap-3 min-w-0">
          <div className="w-9 h-9 rounded-[10px] border border-[var(--aui-border)] bg-[var(--aui-surface)] text-[var(--aui-fg)] grid place-items-center shrink-0 shadow-2xs">
            <Activity className="w-[18px] h-[18px] stroke-[1.8]" />
          </div>
          <div className="min-w-0">
            <h2 className="text-[18px] font-semibold tracking-[-0.025em] leading-tight">
              {t("pf_title")}
            </h2>
            <p className="text-[12.5px] text-[var(--aui-muted)] mt-1">{t("pf_sub")}</p>
          </div>
        </div>
        <div className="flex items-center gap-2">
          <span className="text-[12px] text-[var(--aui-muted)]">{t("pf_compare")}</span>
          <select
            value={comparePeerId}
            onChange={(e) => onComparePeerChange(e.target.value)}
            className="aui-select min-w-[168px]"
          >
            <option value="">{t("pf_none")}</option>
            {peers
              .filter((p) => p.online)
              .map((p) => (
                <option key={p.node_id} value={p.node_id}>
                  {p.name} ({p.ip})
                </option>
              ))}
          </select>
        </div>
      </div>

      <div className="aui-kpi-grid mb-3.5">
        <div className="min-w-0 bg-[var(--aui-bg)] border border-[var(--aui-border)] hover:border-[var(--aui-border-strong)] rounded-xl px-3.5 pt-3 pb-2.5 shadow-2xs flex flex-col transition-colors">
          <div className="flex items-center justify-between gap-1.5 text-[11.5px] font-medium text-[var(--aui-muted)] whitespace-nowrap">
            <span className="truncate">{t("pf_cpu")}</span>
            <Badge tone={rcpu !== null ? "info" : "neutral"}>
              {rcpu !== null ? `R ${rcpu.toFixed(1)}%` : "Local"}
            </Badge>
          </div>
          <div className="text-[23px] font-bold tracking-[-0.03em] leading-tight mt-1.5 mb-0.5 tnum">
            {cpu.toFixed(1)}%
          </div>
          <div className="text-[11px] text-[var(--aui-muted)] truncate tnum">
            Up {Math.floor((L?.uptime_sec || 0) / 60)}m {(L?.uptime_sec || 0) % 60}s
          </div>
          <Sparkline
            id="cpu"
            seriesA={hist.cpu}
            seriesB={hist.rcpu}
            maxVal={100}
            colA="--aui-chart-1"
            colB="--aui-chart-4"
          />
        </div>

        <div className="min-w-0 bg-[var(--aui-bg)] border border-[var(--aui-border)] hover:border-[var(--aui-border-strong)] rounded-xl px-3.5 pt-3 pb-2.5 shadow-2xs flex flex-col transition-colors">
          <div className="flex items-center justify-between gap-1.5 text-[11.5px] font-medium text-[var(--aui-muted)] whitespace-nowrap">
            <span className="truncate">{t("pf_mem")}</span>
            <Badge tone={R ? "warn" : "neutral"}>{R ? `R ${R.mem_pct}%` : "Local"}</Badge>
          </div>
          <div className="text-[23px] font-bold tracking-[-0.03em] leading-tight mt-1.5 mb-0.5 tnum">
            {L?.mem_pct || 0}%
          </div>
          <div className="text-[11px] text-[var(--aui-muted)] truncate tnum">
            {((L?.mem_used_mb || 0) / 1024).toFixed(1)}/{((L?.mem_total_mb || 0) / 1024).toFixed(1)}{" "}
            GB · App {((L?.proc_mem_kb || 0) / 1024).toFixed(1)} MB
          </div>
          <Sparkline
            id="mem"
            seriesA={hist.mem}
            seriesB={hist.rmem}
            maxVal={100}
            colA="--aui-chart-2"
            colB="--aui-chart-3"
          />
        </div>

        <div className="min-w-0 bg-[var(--aui-bg)] border border-[var(--aui-border)] hover:border-[var(--aui-border-strong)] rounded-xl px-3.5 pt-3 pb-2.5 shadow-2xs flex flex-col transition-colors">
          <div className="flex items-center justify-between gap-1.5 text-[11.5px] font-medium text-[var(--aui-muted)] whitespace-nowrap">
            <span className="truncate">{t("pf_net")}</span>
            <Badge tone="ok">AES-GCM</Badge>
          </div>
          <div className="text-[23px] font-bold tracking-[-0.03em] leading-tight mt-1.5 mb-0.5 tnum">
            {fmtBytes((L?.net_tx_bps || 0) + (L?.net_rx_bps || 0))}/s
          </div>
          <div className="text-[11px] text-[var(--aui-muted)] truncate tnum">
            ↑{fmtBytes(L?.net_tx_bps || 0)}/s · ↓{fmtBytes(L?.net_rx_bps || 0)}/s (Σ{" "}
            {fmtBytes((L?.net_tx_total || 0) + (L?.net_rx_total || 0))})
          </div>
          <Sparkline
            id="net"
            seriesA={hist.tx}
            seriesB={hist.rx}
            maxVal={128}
            colA="--aui-chart-1"
            colB="--aui-chart-2"
          />
        </div>

        <div className="min-w-0 bg-[var(--aui-bg)] border border-[var(--aui-border)] hover:border-[var(--aui-border-strong)] rounded-xl px-3.5 pt-3 pb-2.5 shadow-2xs flex flex-col transition-colors">
          <div className="flex items-center justify-between gap-1.5 text-[11.5px] font-medium text-[var(--aui-muted)] whitespace-nowrap">
            <span className="truncate">{t("pf_video")}</span>
            <Badge tone={rttTone} className="tnum">
              {rttMsVal !== null ? `${rttMsVal.toFixed(1)} ms` : "- ms"}
            </Badge>
          </div>
          <div className="text-[23px] font-bold tracking-[-0.03em] leading-tight mt-1.5 mb-0.5 tnum">
            {rmActive ? rmFps : 0} FPS
          </div>
          <div className="text-[11px] text-[var(--aui-muted)] truncate tnum">
            Enc {((L?.last_encode_us || 0) / 1000).toFixed(1)}ms · {L?.input_eps || 0} ev/s
          </div>
          <Sparkline id="fps" seriesA={hist.fps} maxVal={60} colA="--aui-chart-3" />
        </div>
      </div>

      <Card>
        <CardHeader icon={<Wifi className="w-4 h-4" />} title={t("pf_peers_table")} />
        <table className="w-full border-collapse">
          <thead>
            <tr className="border-b border-[var(--aui-border)] text-[11px] font-semibold uppercase tracking-[0.03em] text-[var(--aui-muted)]">
              <th className="py-2 px-2.5 text-left">{t("col_node")}</th>
              <th className="py-2 px-2.5 text-left">{t("col_status")}</th>
              <th className="py-2 px-2.5 text-left">{t("col_rtt")}</th>
              <th className="py-2 px-2.5 text-right">{t("col_action")}</th>
            </tr>
          </thead>
          <tbody>
            {perfPeers.length === 0 ? (
              <tr>
                <td colSpan={4} className="py-5 text-center text-[var(--aui-muted)] text-[12.5px]">
                  {t("empty_pair")}
                </td>
              </tr>
            ) : (
              perfPeers.map((p) => {
                const ms = p.rtt_us / 1000;
                const rTone = !p.online ? "neutral" : ms < 5 ? "ok" : ms < 20 ? "info" : "warn";
                return (
                  <tr
                    key={p.node_id}
                    className="border-b last:border-b-0 border-[var(--aui-border)] hover:bg-[var(--aui-surface)] transition-colors"
                  >
                    <td className="py-2.5 px-2.5 text-[12.8px]">
                      <span className="font-semibold">{p.name}</span>
                      <span className="tnum text-[11.5px] text-[var(--aui-muted)] ml-2">
                        {p.node_id.slice(0, 8)}
                      </span>
                    </td>
                    <td className="py-2.5 px-2.5">
                      <Badge tone={p.online ? "ok" : "neutral"}>
                        <span
                          className="w-1.5 h-1.5 rounded-full"
                          style={{
                            background: p.online ? "var(--aui-ok)" : "var(--aui-muted)",
                          }}
                        />
                        {p.online ? t("tag_online") : t("tag_offline")}
                      </Badge>
                    </td>
                    <td className="py-2.5 px-2.5">
                      <Badge tone={rTone} className="tnum">
                        {p.online ? `${ms.toFixed(2)} ms` : "-"}
                      </Badge>
                    </td>
                    <td className="py-2.5 px-2.5 text-right">
                      {p.online && (
                        <Button size="sm" onClick={() => onOpenRemote(p.node_id)}>
                          {t("btn_remote")}
                        </Button>
                      )}
                    </td>
                  </tr>
                );
              })
            )}
          </tbody>
        </table>
      </Card>
    </div>
  );
}
