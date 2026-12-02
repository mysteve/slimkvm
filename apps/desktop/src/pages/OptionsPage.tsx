import React from "react";
import {
  ArrowDownToLine,
  Clipboard,
  Mouse,
  RefreshCw,
  Settings,
  SlidersHorizontal,
} from "lucide-react";
import type { SlimOptions, UpdateInfo } from "../lib/types";
import { Badge, Button, Card, CardHeader, Switch } from "../components/ui/Primitives";

interface OptionsPageProps {
  options: SlimOptions;
  recvBytes: number;
  dirty: boolean;
  appVersion: string;
  updateInfo: UpdateInfo | null;
  checkingUpdate: boolean;
  onChange: (next: SlimOptions) => void;
  onSave: () => Promise<void>;
  onCleanRecv: () => Promise<void>;
  onCheckUpdate: () => void;
  onOpenUpdateModal: () => void;
  t: (k: string) => string;
}

export function OptionsPage({
  options,
  recvBytes,
  dirty,
  appVersion,
  updateInfo,
  checkingUpdate,
  onChange,
  onSave,
  onCleanRecv,
  onCheckUpdate,
  onOpenUpdateModal,
  t,
}: OptionsPageProps) {
  const set = <K extends keyof SlimOptions>(key: K, val: SlimOptions[K]) => {
    onChange({ ...options, [key]: val });
  };

  return (
    <div className="aui-page-enter">
      <div className="flex items-start justify-between gap-3 mb-3.5 flex-wrap">
        <div className="flex items-center gap-3 min-w-0">
          <div className="w-9 h-9 rounded-[10px] border border-[var(--aui-border)] bg-[var(--aui-surface)] text-[var(--aui-fg)] grid place-items-center shrink-0 shadow-2xs">
            <SlidersHorizontal className="w-[18px] h-[18px] stroke-[1.8]" />
          </div>
          <div className="min-w-0">
            <h2 className="text-[18px] font-semibold tracking-[-0.025em] leading-tight">
              {t("opt_title")}
            </h2>
            <p className="text-[12.5px] text-[var(--aui-muted)] mt-1">{t("opt_sub")}</p>
          </div>
        </div>
        <div className="flex items-center gap-2">
          {dirty && <Badge tone="warn">{t("unsaved")}</Badge>}
          <Button variant="primary" onClick={onSave}>
            {t("save_options")}
          </Button>
        </div>
      </div>

      <Card>
        <CardHeader icon={<Mouse className="w-4 h-4" />} title={t("sec_input")} />
        <div className="aui-opt-grid">
          <div className="flex items-center justify-between gap-3 py-2.5 border-b border-[var(--aui-border)]">
            <span className="text-[13px] font-medium">{t("opt_edge_delay")}</span>
            <div className="inline-flex items-center gap-1.5">
              <input
                type="number"
                min={0}
                max={2000}
                value={options.edge_delay_ms}
                onChange={(e) => set("edge_delay_ms", Number(e.target.value) || 0)}
                className="w-[82px] h-7 px-2 rounded-lg border border-[var(--aui-border)] bg-[var(--aui-bg)] text-right text-[12px] tnum outline-none focus:border-[var(--aui-fg)] focus:ring-[3px] focus:ring-[var(--aui-ring)]"
              />
              <span className="text-[11.5px] text-[var(--aui-muted)] tnum">ms</span>
            </div>
          </div>

          <div className="flex items-center justify-between gap-3 py-2.5 border-b border-[var(--aui-border)]">
            <span className="text-[13px] font-medium">{t("opt_dead_corner")}</span>
            <div className="inline-flex items-center gap-1.5">
              <input
                type="number"
                min={0}
                max={200}
                value={options.dead_corner_px}
                onChange={(e) => set("dead_corner_px", Number(e.target.value) || 0)}
                className="w-[82px] h-7 px-2 rounded-lg border border-[var(--aui-border)] bg-[var(--aui-bg)] text-right text-[12px] tnum outline-none focus:border-[var(--aui-fg)] focus:ring-[3px] focus:ring-[var(--aui-ring)]"
              />
              <span className="text-[11.5px] text-[var(--aui-muted)] tnum">px</span>
            </div>
          </div>

          {(
            [
              ["proportional_mapping", "opt_proportional"],
              ["raw_input_mode", "opt_raw_input"],
              ["game_mode_relative", "opt_game_mode"],
              ["draw_software_cursor", "opt_sw_cursor"],
              ["disable_in_fullscreen", "opt_fullscreen"],
              ["focus_steal_on_leave", "opt_focus_steal"],
            ] as const
          ).map(([field, labelKey], idx, arr) => (
            <div
              key={field}
              className={`flex items-center justify-between gap-3 py-2.5 ${idx < arr.length - 2 ? "border-b border-[var(--aui-border)]" : ""}`}
            >
              <span className="text-[13px] font-medium">{t(labelKey)}</span>
              <Switch checked={options[field]} onChange={(v) => set(field, v)} />
            </div>
          ))}
        </div>
      </Card>

      <Card>
        <CardHeader icon={<Clipboard className="w-4 h-4" />} title={t("sec_clip")} />
        <div className="aui-opt-grid">
          {(
            [
              ["clip_text", "opt_clip_text"],
              ["clip_image", "opt_clip_image"],
              ["clip_files", "opt_clip_files"],
              ["clip_target_only", "opt_target_only"],
              ["clip_exclude_history", "opt_no_history"],
              ["cut_delete_source", "opt_cut_delete"],
            ] as const
          ).map(([field, labelKey], idx, arr) => (
            <div
              key={field}
              className={`flex items-center justify-between gap-3 py-2.5 ${idx < arr.length - 2 ? "border-b border-[var(--aui-border)]" : ""}`}
            >
              <span className="text-[13px] font-medium">{t(labelKey)}</span>
              <Switch checked={options[field]} onChange={(v) => set(field, v)} />
            </div>
          ))}
        </div>

        <div className="flex items-center justify-between gap-3 mt-3 px-3 py-2.5 rounded-[10px] bg-[var(--aui-surface)] border border-[var(--aui-border)]">
          <div>
            <div className="text-[13px] font-medium">{t("recv_cache")}</div>
            <div className="text-[11.5px] text-[var(--aui-muted)] tnum mt-0.5">
              {(recvBytes / 1048576).toFixed(1)} MB
            </div>
          </div>
          <Button size="sm" variant="danger" onClick={onCleanRecv}>
            {t("clean_recv")}
          </Button>
        </div>
      </Card>

      <Card>
        <CardHeader icon={<Settings className="w-4 h-4" />} title={t("sec_sys")} />
        <div className="aui-opt-grid">
          <div className="flex items-center justify-between gap-3 py-2.5 border-b border-[var(--aui-border)]">
            <span className="text-[13px] font-medium">{t("opt_language")}</span>
            <select
              value={options.language || "auto"}
              onChange={(e) => set("language", e.target.value)}
              className="aui-select"
            >
              <option value="auto">{t("lang_auto")}</option>
              <option value="zh">简体中文</option>
              <option value="en">English</option>
            </select>
          </div>
          <div className="flex items-center justify-between gap-3 py-2.5 border-b border-[var(--aui-border)]">
            <span className="text-[13px] font-medium">{t("opt_log_level")}</span>
            <select
              value={String(options.log_level)}
              onChange={(e) => set("log_level", Number(e.target.value))}
              className="aui-select"
            >
              <option value="0">Error</option>
              <option value="1">Warn</option>
              <option value="2">Info</option>
              <option value="3">Debug</option>
            </select>
          </div>
          <div className="flex items-center justify-between gap-3 py-2.5">
            <span className="text-[13px] font-medium">{t("opt_autostart")}</span>
            <Switch checked={options.autostart} onChange={(v) => set("autostart", v)} />
          </div>
        </div>
      </Card>

      <Card>
        <CardHeader
          icon={<ArrowDownToLine className="w-4 h-4" />}
          title={t("sec_update")}
          right={
            <Badge tone={updateInfo?.has_update ? "ok" : "neutral"} className="tnum">
              {updateInfo?.has_update
                ? `v${appVersion} → v${updateInfo.latest_version}`
                : `v${appVersion}`}
            </Badge>
          }
        />
        <div className="flex items-center justify-between gap-3 flex-wrap px-3 py-2.5 rounded-[10px] bg-[var(--aui-surface)] border border-[var(--aui-border)]">
          <div className="min-w-0 flex-1">
            <div className="text-[13px] font-medium flex items-center gap-2 flex-wrap">
              <span>SlimKVM v{appVersion}</span>
              {updateInfo?.has_update ? (
                <Badge tone="ok" className="tnum">
                  {t("upd_available")} v{updateInfo.latest_version}
                </Badge>
              ) : updateInfo ? (
                <Badge>{t("upd_latest")}</Badge>
              ) : null}
            </div>
            <div className="text-[11.5px] text-[var(--aui-muted)] mt-0.5">
              {t("upd_card_desc")}
            </div>
          </div>
          <div className="flex items-center gap-2 shrink-0">
            <Button size="sm" disabled={checkingUpdate} onClick={onCheckUpdate}>
              <RefreshCw className={`w-3.5 h-3.5 ${checkingUpdate ? "animate-spin" : ""}`} />
              <span>{checkingUpdate ? t("upd_checking") : t("upd_check")}</span>
            </Button>
            {updateInfo?.has_update && (
              <Button size="sm" variant="primary" onClick={onOpenUpdateModal}>
                <ArrowDownToLine className="w-3.5 h-3.5" />
                <span>{t("upd_now")}</span>
              </Button>
            )}
          </div>
        </div>
      </Card>
    </div>
  );
}
