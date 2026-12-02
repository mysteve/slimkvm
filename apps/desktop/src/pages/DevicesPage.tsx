import React, { useState } from "react";
import { Monitor, Plus, Radio, RefreshCw, Shield } from "lucide-react";
import type { DiscoveredPeer, PairedPeer } from "../lib/types";
import { Badge, Button, Card, CardHeader, Modal, Switch, cn } from "../components/ui/Primitives";

interface DevicesPageProps {
  discovered: DiscoveredPeer[];
  paired: PairedPeer[];
  onRefresh: () => Promise<void>;
  onPair: (ip: string, port: number) => Promise<void>;
  onUnpair: (nodeId: string) => Promise<void>;
  onAllowControl: (nodeId: string, allow: boolean) => Promise<void>;
  onOpenRemote: (nodeId: string) => void;
  onToast: (msg: string) => void;
  t: (k: string) => string;
}

export function DevicesPage({
  discovered,
  paired,
  onRefresh,
  onPair,
  onUnpair,
  onAllowControl,
  onOpenRemote,
  onToast,
  t,
}: DevicesPageProps) {
  const [addOpen, setAddOpen] = useState(false);
  const [ipVal, setIpVal] = useState("");
  const [portVal, setPortVal] = useState("47321");

  const submitAdd = async () => {
    const ip = ipVal.trim();
    if (!ip) {
      onToast(t("toast_bad_ip"));
      return;
    }
    setAddOpen(false);
    await onPair(ip, Number(portVal) || 47321);
    setIpVal("");
  };

  return (
    <div className="aui-page-enter">
      <div className="flex items-start justify-between gap-3 mb-3.5 flex-wrap">
        <div className="flex items-center gap-3 min-w-0">
          <div className="w-9 h-9 rounded-[10px] border border-[var(--aui-border)] bg-[var(--aui-surface)] text-[var(--aui-fg)] grid place-items-center shrink-0 shadow-2xs">
            <Monitor className="w-[18px] h-[18px] stroke-[1.8]" />
          </div>
          <div className="min-w-0">
            <h2 className="text-[18px] font-semibold tracking-[-0.025em] leading-tight">
              {t("dev_title")}
            </h2>
            <p className="text-[12.5px] text-[var(--aui-muted)] mt-1">{t("dev_sub")}</p>
          </div>
        </div>
        <div className="flex items-center gap-2">
          <Button onClick={onRefresh}>
            <RefreshCw className="w-3.5 h-3.5" />
            <span>{t("refresh")}</span>
          </Button>
          <Button variant="primary" onClick={() => setAddOpen(true)}>
            <Plus className="w-3.5 h-3.5" />
            <span>{t("add_ip")}</span>
          </Button>
        </div>
      </div>

      <div className="aui-grid2">
        <Card>
          <CardHeader
            icon={<Radio className="w-4 h-4" />}
            title={t("lan_discovered")}
            right={<Badge className="tnum">{discovered.length}</Badge>}
          />
          <div className="flex flex-col gap-2 min-h-[132px]">
            {discovered.length === 0 ? (
              <div className="flex flex-col items-center justify-center gap-1.5 min-h-[120px] text-[12.5px] text-[var(--aui-muted)] border border-dashed border-[var(--aui-border)] rounded-[10px] bg-[var(--aui-surface)] p-4 text-center">
                <Monitor className="w-5 h-5 opacity-55" />
                <span>{t("empty_disc")}</span>
              </div>
            ) : (
              discovered.map((d) => (
                <div
                  key={d.node_id}
                  className="p-2.5 rounded-[10px] border border-[var(--aui-border)] bg-[var(--aui-surface)] hover:bg-[var(--aui-bg)] hover:border-[var(--aui-border-strong)] flex items-center justify-between gap-2.5 flex-wrap transition-colors"
                >
                  <div className="flex items-center gap-2.5 min-w-[160px] flex-1">
                    <div className="w-[34px] h-[34px] rounded-[9px] bg-[var(--aui-bg)] border border-[var(--aui-border)] grid place-items-center text-[var(--aui-muted)] shrink-0">
                      <Monitor className="w-4 h-4" />
                    </div>
                    <div className="min-w-0 flex-1">
                      <div className="font-semibold text-[13px] truncate">{d.name}</div>
                      <div className="text-[11.5px] text-[var(--aui-muted)] tnum truncate">
                        {d.ip}:{d.ctrl_port}
                      </div>
                    </div>
                  </div>
                  <Button
                    size="sm"
                    variant="primary"
                    onClick={() => onPair(d.ip, d.ctrl_port)}
                  >
                    {t("btn_pair")}
                  </Button>
                </div>
              ))
            )}
          </div>
        </Card>

        <Card>
          <CardHeader
            icon={<Shield className="w-4 h-4" />}
            title={t("paired_list")}
            right={
              <Badge tone="ok" className="tnum">
                {paired.length}
              </Badge>
            }
          />
          <div className="flex flex-col gap-2 min-h-[132px]">
            {paired.length === 0 ? (
              <div className="flex flex-col items-center justify-center gap-1.5 min-h-[120px] text-[12.5px] text-[var(--aui-muted)] border border-dashed border-[var(--aui-border)] rounded-[10px] bg-[var(--aui-surface)] p-4 text-center">
                <Monitor className="w-5 h-5 opacity-55" />
                <span>{t("empty_pair")}</span>
              </div>
            ) : (
              paired.map((p) => {
                const ms = p.rtt_us / 1000;
                const rTone = !p.online ? "neutral" : ms < 5 ? "ok" : ms < 20 ? "info" : "warn";
                return (
                  <div
                    key={p.node_id}
                    className="p-2.5 rounded-[10px] border border-[var(--aui-border)] bg-[var(--aui-surface)] hover:bg-[var(--aui-bg)] hover:border-[var(--aui-border-strong)] flex items-center justify-between gap-2.5 flex-wrap transition-colors"
                  >
                    <div className="flex items-center gap-2.5 min-w-[165px] flex-1">
                      <div
                        className={cn(
                          "w-[34px] h-[34px] rounded-[9px] grid place-items-center shrink-0",
                          p.online
                            ? "bg-[var(--aui-ok-soft)] text-[var(--aui-ok)]"
                            : "bg-[var(--aui-bg)] border border-[var(--aui-border)] text-[var(--aui-muted)]"
                        )}
                      >
                        <Monitor className="w-4 h-4" />
                      </div>
                      <div className="min-w-0 flex-1">
                        <div className="font-semibold text-[13px] flex items-center gap-1.5 flex-wrap">
                          <span className="truncate">{p.name}</span>
                          <Badge tone={rTone} className="tnum">
                            {p.online ? `${ms.toFixed(1)} ms` : t("tag_offline")}
                          </Badge>
                        </div>
                        <div className="text-[11.5px] text-[var(--aui-muted)] tnum truncate mt-0.5">
                          {p.ip} · {p.node_id.slice(0, 8)}
                        </div>
                      </div>
                    </div>

                    <div className="flex items-center gap-2 shrink-0">
                      {p.online && (
                        <Button
                          size="sm"
                          variant="primary"
                          onClick={() => onOpenRemote(p.node_id)}
                        >
                          {t("btn_remote")}
                        </Button>
                      )}
                      <Switch
                        checked={p.allow_control_me}
                        title={t("allow_ctrl")}
                        onChange={(allow) => onAllowControl(p.node_id, allow)}
                      />
                      <Button size="sm" variant="danger" onClick={() => onUnpair(p.node_id)}>
                        {t("btn_unpair")}
                      </Button>
                    </div>
                  </div>
                );
              })
            )}
          </div>
        </Card>
      </div>

      <Modal
        open={addOpen}
        title={t("add_ip_title")}
        subtitle={t("add_ip_sub")}
        onClose={() => setAddOpen(false)}
        footer={
          <>
            <Button onClick={() => setAddOpen(false)}>{t("cancel")}</Button>
            <Button variant="primary" onClick={submitAdd}>
              {t("start_pair")}
            </Button>
          </>
        }
      >
        <div>
          <label className="block text-[12px] font-medium mb-1.5">{t("ip_host")}</label>
          <input
            autoFocus
            value={ipVal}
            onChange={(e) => setIpVal(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter") submitAdd();
            }}
            placeholder="192.168.1.100"
            className="w-full h-8 px-2.5 rounded-lg border border-[var(--aui-border)] bg-[var(--aui-bg)] text-[12.5px] outline-none focus:border-[var(--aui-fg)] focus:ring-[3px] focus:ring-[var(--aui-ring)]"
          />
        </div>
        <div>
          <label className="block text-[12px] font-medium mb-1.5">{t("ctrl_port")}</label>
          <input
            type="number"
            value={portVal}
            onChange={(e) => setPortVal(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter") submitAdd();
            }}
            className="w-full h-8 px-2.5 rounded-lg border border-[var(--aui-border)] bg-[var(--aui-bg)] text-[12.5px] tnum outline-none focus:border-[var(--aui-fg)] focus:ring-[3px] focus:ring-[var(--aui-ring)]"
          />
        </div>
      </Modal>
    </div>
  );
}
