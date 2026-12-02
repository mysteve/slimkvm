import React from "react";
import {
  AlertCircle,
  ArrowRight,
  CheckCircle2,
  Download,
  ExternalLink,
  MonitorSmartphone,
  RefreshCw,
  ShieldCheck,
} from "lucide-react";
import { fmtBytes } from "../lib/i18n";
import type { UpdateInfo, UpdateProgress } from "../lib/types";
import { Badge, Button, Modal } from "./ui/Primitives";

interface UpdateModalProps {
  open: boolean;
  currentVersion: string;
  info: UpdateInfo | null;
  checking: boolean;
  updating: boolean;
  progress: UpdateProgress | null;
  error: string | null;
  onClose: () => void;
  onRecheck: () => void;
  onPerformUpdate: () => void;
  onOpenExternal: (url: string) => void;
  t: (k: string) => string;
}

export function UpdateModal({
  open,
  currentVersion,
  info,
  checking,
  updating,
  progress,
  error,
  onClose,
  onRecheck,
  onPerformUpdate,
  onOpenExternal,
  t,
}: UpdateModalProps) {
  const hasUpdate = !!info?.has_update;
  const releaseUrl = info?.release_url || "https://github.com/mysteve/slimkvm/releases";
  const stageText =
    progress?.stage === "verifying"
      ? t("upd_verifying")
      : progress?.stage === "installing"
        ? t("upd_installing")
        : t("upd_dl");

  return (
    <Modal
      open={open}
      title={t("upd_modal_title")}
      subtitle={t("upd_modal_sub")}
      onClose={() => {
        if (!updating) onClose();
      }}
      footer={
        <>
          <Button
            size="sm"
            onClick={() => onOpenExternal(releaseUrl)}
            className="mr-auto"
          >
            <ExternalLink className="w-3.5 h-3.5" />
            <span>{t("upd_open_gh")}</span>
          </Button>
          <Button size="sm" disabled={checking || updating} onClick={onRecheck}>
            <RefreshCw className={`w-3.5 h-3.5 ${checking ? "animate-spin" : ""}`} />
            <span>{t("upd_recheck")}</span>
          </Button>
          {hasUpdate ? (
            <Button
              size="sm"
              variant="primary"
              disabled={updating || !info?.asset_url}
              onClick={onPerformUpdate}
            >
              <Download className="w-3.5 h-3.5" />
              <span>{updating ? `${progress?.percent ?? 0}%` : t("upd_now")}</span>
            </Button>
          ) : (
            <Button size="sm" variant="primary" disabled={updating} onClick={onClose}>
              {t("confirm")}
            </Button>
          )}
        </>
      }
    >
      {/* Version Header Card */}
      <div className="p-3 rounded-xl border border-[var(--aui-border)] bg-[var(--aui-surface)] flex items-center gap-3">
        <div className="w-10 h-10 rounded-[10px] bg-[var(--aui-primary)] text-[var(--aui-primary-fg)] grid place-items-center shrink-0 shadow-2xs">
          <MonitorSmartphone className="w-5 h-5 stroke-[1.9]" />
        </div>
        <div className="min-w-0 flex-1">
          <div className="flex items-center gap-2 flex-wrap">
            <Badge className="tnum">
              {t("upd_cur_ver")} v{info?.current_version || currentVersion}
            </Badge>
            {info && (
              <>
                <ArrowRight className="w-3.5 h-3.5 text-[var(--aui-muted)] shrink-0" />
                <Badge tone={hasUpdate ? "ok" : "neutral"} className="tnum">
                  {t("upd_new_ver")} v{info.latest_version}
                </Badge>
              </>
            )}
          </div>
          <div className="text-[11.5px] text-[var(--aui-muted)] mt-1.5 flex items-center gap-2 flex-wrap">
            {info && (
              <>
                <span>
                  {info.install_mode === "installer"
                    ? t("upd_mode_installer")
                    : t("upd_mode_portable")}
                </span>
                {info.asset_size > 0 && (
                  <span className="tnum">· {fmtBytes(info.asset_size)}</span>
                )}
              </>
            )}
          </div>
        </div>
      </div>

      {/* Verification Badge */}
      {hasUpdate && (
        <div className="flex items-center justify-between gap-2.5 px-3 py-2 rounded-[10px] bg-[var(--aui-ok-soft)] text-[var(--aui-ok)] text-[11.8px] font-medium">
          <span className="inline-flex items-center gap-1.5 shrink-0 whitespace-nowrap">
            <ShieldCheck className="w-4 h-4 shrink-0" />
            <span>{t("upd_verified")}</span>
          </span>
          <span
            title={info?.asset_name}
            className="tnum text-[11px] opacity-85 min-w-0 truncate"
          >
            {info?.asset_name}
          </span>
        </div>
      )}

      {/* Up-to-date notice */}
      {info && !hasUpdate && !error && (
        <div className="flex items-center gap-2 px-3 py-2.5 rounded-[10px] border border-[var(--aui-border)] bg-[var(--aui-surface)] text-[12.5px] text-[var(--aui-fg)]">
          <CheckCircle2 className="w-4 h-4 text-[var(--aui-ok)] shrink-0" />
          <span>{t("upd_up_to_date_msg")}</span>
        </div>
      )}

      {/* Release Notes */}
      {info?.notes && hasUpdate && (
        <div>
          <div className="text-[11.5px] font-semibold text-[var(--aui-muted)] mb-1.5">
            {t("upd_notes")} ({info.tag_name})
          </div>
          <div className="aui-scroll max-h-[148px] overflow-y-auto rounded-[10px] border border-[var(--aui-border)] bg-[var(--aui-surface)] px-3 py-2 text-[12px] leading-relaxed whitespace-pre-wrap break-words selectable">
            {info.notes}
          </div>
        </div>
      )}

      {/* Live Download / Verify / Install Progress */}
      {updating && progress && (
        <div className="p-3 rounded-[10px] border border-[var(--aui-border)] bg-[var(--aui-surface)] flex flex-col gap-2">
          <div className="flex items-center justify-between gap-2 text-[12px] font-medium">
            <span className="truncate">{stageText}</span>
            <span className="tnum shrink-0 font-semibold">{progress.percent}%</span>
          </div>
          <div className="h-1.5 rounded-full bg-[var(--aui-border)] overflow-hidden">
            <div
              className="h-full rounded-full bg-[var(--aui-ok)] transition-[width] duration-150"
              style={{ width: `${progress.percent}%` }}
            />
          </div>
          {progress.total > 0 && (
            <div className="text-[11px] text-[var(--aui-muted)] tnum flex justify-between">
              <span>
                {fmtBytes(progress.downloaded)} / {fmtBytes(progress.total)}
              </span>
              <span>{info?.asset_name}</span>
            </div>
          )}
        </div>
      )}

      {/* Error Box */}
      {error && (
        <div className="flex items-start gap-2 px-3 py-2.5 rounded-[10px] bg-[var(--aui-danger-soft)] text-[var(--aui-danger)] text-[12px] leading-snug">
          <AlertCircle className="w-4 h-4 shrink-0 mt-0.5" />
          <span className="break-words">{error}</span>
        </div>
      )}
    </Modal>
  );
}
