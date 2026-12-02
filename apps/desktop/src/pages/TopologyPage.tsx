import React, { useState } from "react";
import { FileText, LayoutGrid, Pencil, RefreshCw, Zap } from "lucide-react";
import type { MachineNode } from "../lib/types";
import { Badge, Button, Card, CardHeader, Modal, cn } from "../components/ui/Primitives";

interface TopologyPageProps {
  nodes: MachineNode[];
  layoutVersion: number;
  dirty: boolean;
  onChangeNodes: (nodes: MachineNode[]) => void;
  onApply: () => Promise<void>;
  onReset: () => Promise<void>;
  onOpenRemote: (peerId: string) => void;
  onAction: (act: string, toastKey?: string) => Promise<void>;
  t: (k: string) => string;
}

export function TopologyPage({
  nodes,
  layoutVersion,
  dirty,
  onChangeNodes,
  onApply,
  onReset,
  onOpenRemote,
  onAction,
  t,
}: TopologyPageProps) {
  const [dragNodeId, setDragNodeId] = useState<string | null>(null);
  const [overKey, setOverKey] = useState<string | null>(null);
  const [renameTarget, setRenameTarget] = useState<MachineNode | null>(null);
  const [renameVal, setRenameVal] = useState("");

  const map = new Map<string, MachineNode>();
  for (const n of nodes) map.set(`${n.grid_x},${n.grid_y}`, n);

  const openRename = (n: MachineNode) => {
    setRenameTarget(n);
    setRenameVal(n.name);
  };

  const commitRename = () => {
    const v = renameVal.trim();
    if (v && renameTarget) {
      onChangeNodes(nodes.map((n) => (n.node_id === renameTarget.node_id ? { ...n, name: v } : n)));
    }
    setRenameTarget(null);
  };

  const handleDrop = (x: number, y: number) => {
    setOverKey(null);
    if (!dragNodeId) return;
    const src = nodes.find((n) => n.node_id === dragNodeId);
    if (!src) return;
    const dst = nodes.find((n) => n.grid_x === x && n.grid_y === y);
    const next = nodes.map((n) => {
      if (n.node_id === src.node_id) return { ...n, grid_x: x, grid_y: y };
      if (dst && dst.node_id !== src.node_id && n.node_id === dst.node_id) {
        return { ...n, grid_x: src.grid_x, grid_y: src.grid_y };
      }
      return n;
    });
    onChangeNodes(next);
    setDragNodeId(null);
  };

  const cells: { x: number; y: number }[] = [];
  for (let y = 0; y < 2; y++) for (let x = 0; x < 4; x++) cells.push({ x, y });

  return (
    <div className="aui-page-enter">
      <div className="flex items-start justify-between gap-3 mb-3.5 flex-wrap">
        <div className="flex items-center gap-3 min-w-0">
          <div className="w-9 h-9 rounded-[10px] border border-[var(--aui-border)] bg-[var(--aui-surface)] text-[var(--aui-fg)] grid place-items-center shrink-0 shadow-2xs">
            <LayoutGrid className="w-[18px] h-[18px] stroke-[1.8]" />
          </div>
          <div className="min-w-0">
            <h2 className="text-[18px] font-semibold tracking-[-0.025em] leading-tight">
              {t("layout_title")}
            </h2>
            <p className="text-[12.5px] text-[var(--aui-muted)] mt-1">{t("layout_sub")}</p>
          </div>
        </div>
        <div className="flex items-center gap-2">
          {dirty && <Badge tone="warn">{t("unsaved")}</Badge>}
          <Button onClick={onReset}>{t("reset_grid")}</Button>
          <Button variant="primary" onClick={onApply}>
            {t("apply_sync")}
          </Button>
        </div>
      </div>

      <Card>
        <CardHeader
          icon={<LayoutGrid className="w-4 h-4" />}
          title={t("topology_grid")}
          right={<Badge className="tnum">v{layoutVersion}</Badge>}
        />
        <div className="aui-dot-stage aui-topo-grid p-3.5 rounded-xl border border-[var(--aui-border)]">
          {cells.map(({ x, y }) => {
            const key = `${x},${y}`;
            const node = map.get(key);
            const rN = map.get(`${x + 1},${y}`);
            const bN = map.get(`${x},${y + 1}`);
            return (
              <div
                key={key}
                onDragOver={(e) => {
                  e.preventDefault();
                  setOverKey(key);
                }}
                onDragLeave={() => setOverKey((prev) => (prev === key ? null : prev))}
                onDrop={(e) => {
                  e.preventDefault();
                  handleDrop(x, y);
                }}
                className={cn(
                  "min-w-0 rounded-[11px] border-[1.5px] flex items-center justify-center relative transition-colors",
                  overKey === key
                    ? "border-solid border-[var(--aui-fg)] bg-[var(--aui-surface-2)]"
                    : "border-dashed border-[var(--aui-border)]"
                )}
              >
                <span className="absolute top-1.5 left-2 text-[10px] text-[var(--aui-muted)] opacity-60 tnum">
                  {x},{y}
                </span>

                {node && (
                  <div
                    draggable
                    onDragStart={() => setDragNodeId(node.node_id)}
                    onDragEnd={() => {
                      setDragNodeId(null);
                      setOverKey(null);
                    }}
                    onDoubleClick={() => openRename(node)}
                    className={cn(
                      "group w-full h-full min-w-0 rounded-[10px] border bg-[var(--aui-bg)] p-2.5 flex flex-col justify-between cursor-grab active:cursor-grabbing shadow-2xs transition-all hover:-translate-y-0.5 hover:shadow-sm relative",
                      dragNodeId === node.node_id && "opacity-45 scale-[0.97]",
                      node.is_local
                        ? "border-[color-mix(in_oklch,var(--aui-ok)_55%,transparent)]"
                        : node.online
                          ? "border-[color-mix(in_oklch,var(--aui-info)_55%,transparent)]"
                          : "border-[var(--aui-border-strong)]"
                    )}
                  >
                    <div className="flex items-center justify-between gap-1">
                      <div className="flex items-center gap-1.5 min-w-0">
                        <span
                          className="w-[7px] h-[7px] rounded-full shrink-0"
                          style={{
                            background: node.is_local
                              ? "var(--aui-ok)"
                              : node.online
                                ? "var(--aui-info)"
                                : "var(--aui-muted)",
                          }}
                        />
                        <span className="font-semibold text-[12.5px] truncate">{node.name}</span>
                      </div>
                      <button
                        aria-label="Rename"
                        onClick={(e) => {
                          e.stopPropagation();
                          openRename(node);
                        }}
                        className="w-[22px] h-[22px] rounded-[6px] grid place-items-center text-[var(--aui-muted)] opacity-65 group-hover:opacity-100 hover:bg-[var(--aui-surface-2)] hover:text-[var(--aui-fg)] cursor-pointer shrink-0"
                      >
                        <Pencil className="w-3 h-3" />
                      </button>
                    </div>

                    <div className="flex-1 flex items-center justify-center gap-1.5 my-1">
                      {(node.monitors.length ? node.monitors : [{ w: 1920, h: 1080, dpi: 96 }])
                        .slice(0, 3)
                        .map((m, idx) => {
                          const mw = Math.min(
                            54,
                            Math.round(30 * Math.max(0.8, Math.min(2.3, (m.w || 1920) / (m.h || 1080))))
                          );
                          return (
                            <div key={idx} className="flex flex-col items-center gap-0.5">
                              <div
                                style={{ width: mw, height: 30 }}
                                className={cn(
                                  "rounded-[4px] border-[1.5px]",
                                  node.is_local
                                    ? "border-[var(--aui-ok)] bg-[var(--aui-ok-soft)]"
                                    : node.online
                                      ? "border-[var(--aui-info)] bg-[var(--aui-info-soft)]"
                                      : "border-[var(--aui-border-strong)] bg-[var(--aui-surface)]"
                                )}
                              />
                              <div
                                className={cn(
                                  "w-3 h-[2px] rounded-full",
                                  node.is_local
                                    ? "bg-[var(--aui-ok)]"
                                    : node.online
                                      ? "bg-[var(--aui-info)]"
                                      : "bg-[var(--aui-border-strong)]"
                                )}
                              />
                            </div>
                          );
                        })}
                    </div>

                    <div className="flex items-center justify-between text-[11px] text-[var(--aui-muted)]">
                      {node.is_local ? (
                        <Badge tone="ok">{t("tag_local")}</Badge>
                      ) : node.online ? (
                        <Button
                          size="sm"
                          variant="primary"
                          onClick={(e) => {
                            e.stopPropagation();
                            onOpenRemote(node.node_id);
                          }}
                        >
                          {t("btn_remote")}
                        </Button>
                      ) : (
                        <Badge>{t("tag_offline")}</Badge>
                      )}
                      <span className="tnum">
                        {Math.max(1, node.monitors.length)} {t("monitors_unit")}
                      </span>
                    </div>

                    {node.online && rN && rN.online && (
                      <div className="absolute -right-[17px] top-1/2 -translate-y-1/2 z-10 w-5 h-5 rounded-full bg-[var(--aui-primary)] text-[var(--aui-primary-fg)] border-2 border-[var(--aui-bg)] text-[10px] grid place-items-center pointer-events-none shadow-xs">
                        ⇄
                      </div>
                    )}
                    {node.online && bN && bN.online && (
                      <div className="absolute -bottom-[17px] left-1/2 -translate-x-1/2 z-10 w-5 h-5 rounded-full bg-[var(--aui-primary)] text-[var(--aui-primary-fg)] border-2 border-[var(--aui-bg)] text-[10px] grid place-items-center pointer-events-none shadow-xs">
                        ⇅
                      </div>
                    )}
                  </div>
                )}
              </div>
            );
          })}
        </div>
      </Card>

      <Card>
        <CardHeader icon={<Zap className="w-4 h-4" />} title={t("quick_files")} />
        <div className="flex items-center gap-2 flex-wrap">
          <Button onClick={() => onAction("reconnect", "toast_reconnect")}>
            <RefreshCw className="w-3.5 h-3.5" />
            <span>{t("reconnect")}</span>
          </Button>
          <Button onClick={() => onAction("open_log")}>
            <FileText className="w-3.5 h-3.5" />
            <span>{t("open_log")}</span>
          </Button>
        </div>
      </Card>

      <Modal
        open={!!renameTarget}
        title={t("rename_title")}
        subtitle={t("rename_sub")}
        onClose={() => setRenameTarget(null)}
        footer={
          <>
            <Button onClick={() => setRenameTarget(null)}>{t("cancel")}</Button>
            <Button variant="primary" onClick={commitRename}>
              {t("confirm")}
            </Button>
          </>
        }
      >
        <div>
          <label className="block text-[12px] font-medium mb-1.5">{t("device_name")}</label>
          <input
            autoFocus
            value={renameVal}
            onChange={(e) => setRenameVal(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter") commitRename();
            }}
            className="w-full h-8 px-2.5 rounded-lg border border-[var(--aui-border)] bg-[var(--aui-bg)] text-[12.5px] outline-none focus:border-[var(--aui-fg)] focus:ring-[3px] focus:ring-[var(--aui-ring)]"
          />
        </div>
      </Modal>
    </div>
  );
}
