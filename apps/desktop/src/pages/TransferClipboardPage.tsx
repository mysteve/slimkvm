import React, { useRef, useState } from "react";
import {
  ArrowDown,
  ArrowUp,
  Clipboard,
  Download,
  FileText,
  FolderDown,
  Upload,
} from "lucide-react";
import { fmtBytes } from "../lib/i18n";
import type { ClipboardPreview, PairedPeer, TransferRecord } from "../lib/types";
import { ClipboardAssistantThread } from "../components/ClipboardAssistantThread";
import { Badge, Button, Card, CardHeader, CopyButton, cn } from "../components/ui/Primitives";

interface TransferClipboardPageProps {
  peers: PairedPeer[];
  transfers: TransferRecord[];
  clipboard: ClipboardPreview;
  onUploadFiles: (peerId: string, files: FileList) => Promise<void>;
  onPushClipboard: (peerId: string, text: string) => Promise<void>;
  onAction: (act: string, toastKey?: string) => Promise<void>;
  onToast: (msg: string) => void;
  t: (k: string) => string;
}

export function TransferClipboardPage({
  peers,
  transfers,
  clipboard,
  onUploadFiles,
  onPushClipboard,
  onAction,
  onToast,
  t,
}: TransferClipboardPageProps) {
  const onlinePeers = peers.filter((p) => p.online);
  const [filePeerId, setFilePeerId] = useState("");
  const [clipPeerId, setClipPeerId] = useState("");
  const [dragOver, setDragOver] = useState(false);
  const fileInputRef = useRef<HTMLInputElement>(null);

  const effectiveFilePeer =
    onlinePeers.some((p) => p.node_id === filePeerId)
      ? filePeerId
      : onlinePeers[0]?.node_id || "";

  const previewText =
    clipboard.kind === "text"
      ? clipboard.text || "(empty)"
      : clipboard.kind === "image"
        ? `[PNG Image · ${fmtBytes(clipboard.size_bytes)}]`
        : clipboard.kind === "files"
          ? `[${clipboard.file_count} Virtual File(s) Ready for Ctrl+V]`
          : "-";

  return (
    <div className="aui-page-enter">
      <div className="flex items-start justify-between gap-3 mb-3.5 flex-wrap">
        <div className="flex items-center gap-3 min-w-0">
          <div className="w-9 h-9 rounded-[10px] border border-[var(--aui-border)] bg-[var(--aui-surface)] text-[var(--aui-fg)] grid place-items-center shrink-0 shadow-2xs">
            <Upload className="w-[18px] h-[18px] stroke-[1.8]" />
          </div>
          <div className="min-w-0">
            <h2 className="text-[18px] font-semibold tracking-[-0.025em] leading-tight">
              {t("tf_title")}
            </h2>
            <p className="text-[12.5px] text-[var(--aui-muted)] mt-1">{t("tf_sub")}</p>
          </div>
        </div>
        <div className="flex items-center gap-2 flex-wrap">
          <Button onClick={() => onAction("dl_copy")}>
            <Download className="w-3.5 h-3.5" />
            <span>{t("dl_copy")}</span>
          </Button>
          <Button onClick={() => onAction("dl_folder")}>
            <FolderDown className="w-3.5 h-3.5" />
            <span>{t("dl_folder")}</span>
          </Button>
        </div>
      </div>

      <div className="aui-grid2">
        {/* Left Card: Direct Streaming File Push + Attachment-style Cards */}
        <Card>
          <CardHeader
            icon={<FileText className="w-4 h-4" />}
            title={t("file_push_title")}
            right={
              <select
                value={effectiveFilePeer}
                onChange={(e) => setFilePeerId(e.target.value)}
                className="aui-select max-w-[210px]"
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
            }
          />

          <div
            onClick={() => fileInputRef.current?.click()}
            onDragOver={(e) => {
              e.preventDefault();
              setDragOver(true);
            }}
            onDragLeave={() => setDragOver(false)}
            onDrop={(e) => {
              e.preventDefault();
              setDragOver(false);
              if (!effectiveFilePeer) {
                onToast(t("toast_no_peer"));
                return;
              }
              if (e.dataTransfer.files.length) onUploadFiles(effectiveFilePeer, e.dataTransfer.files);
            }}
            className={cn(
              "group border-[1.5px] border-dashed rounded-xl py-5 px-4 text-center cursor-pointer flex flex-col items-center gap-2 transition-all",
              dragOver
                ? "border-[var(--aui-fg)] bg-[var(--aui-surface-2)] text-[var(--aui-fg)]"
                : "border-[var(--aui-border-strong)] bg-[var(--aui-surface)] text-[var(--aui-muted)] hover:border-[var(--aui-fg)] hover:bg-[var(--aui-surface-2)] hover:text-[var(--aui-fg)]"
            )}
          >
            <div className="w-9.5 h-9.5 rounded-[10px] bg-[var(--aui-bg)] border border-[var(--aui-border)] grid place-items-center text-[var(--aui-fg)] shadow-2xs group-hover:-translate-y-0.5 transition-transform">
              <Upload className="w-4.5 h-4.5" />
            </div>
            <div className="font-semibold text-[var(--aui-fg)] text-[13px]">{t("drop_hint")}</div>
            <div className="text-[11.5px] max-w-[320px]">{t("drop_sub")}</div>
          </div>

          <input
            ref={fileInputRef}
            type="file"
            multiple
            className="hidden"
            onChange={(e) => {
              if (!effectiveFilePeer) {
                onToast(t("toast_no_peer"));
                return;
              }
              if (e.target.files?.length) onUploadFiles(effectiveFilePeer, e.target.files);
              e.target.value = "";
            }}
          />

          <div className="flex flex-col gap-2 mt-3">
            {transfers.length === 0 ? (
              <div className="flex items-center justify-center min-h-[84px] text-[12.5px] text-[var(--aui-muted)] border border-dashed border-[var(--aui-border)] rounded-[10px] bg-[var(--aui-surface)] px-4 text-center">
                {t("empty_xfer")}
              </div>
            ) : (
              transfers.map((x) => {
                const pct =
                  x.total_bytes > 0
                    ? Math.min(100, Math.round((x.done_bytes * 100) / x.total_bytes))
                    : 100;
                const tone = x.status === 1 ? "ok" : x.status === 2 ? "danger" : "info";
                const stTxt =
                  x.status === 1 ? t("st_done") : x.status === 2 ? t("st_fail") : t("st_uploading");
                return (
                  <div
                    key={x.id}
                    className="p-2.5 rounded-[11px] border border-[var(--aui-border)] bg-[var(--aui-surface)] hover:bg-[var(--aui-bg)] hover:border-[var(--aui-border-strong)] flex items-center gap-2.5 transition-colors"
                  >
                    <div
                      className={cn(
                        "w-[34px] h-[34px] rounded-[9px] grid place-items-center shrink-0",
                        x.is_upload
                          ? "bg-[var(--aui-info-soft)] text-[var(--aui-info)]"
                          : "bg-[var(--aui-ok-soft)] text-[var(--aui-ok)]"
                      )}
                    >
                      {x.is_upload ? (
                        <ArrowUp className="w-4 h-4" />
                      ) : (
                        <ArrowDown className="w-4 h-4" />
                      )}
                    </div>
                    <div className="flex-1 min-w-0 flex flex-col gap-1.5">
                      <div className="flex items-center justify-between gap-2">
                        <span
                          className="text-[12.5px] font-semibold truncate"
                          title={x.file_name}
                        >
                          {x.file_name}
                        </span>
                        <Badge tone={tone} className="tnum">
                          {stTxt} · {x.status === 0 ? `${pct}% · ` : ""}
                          {fmtBytes(x.speed_bps)}/s
                        </Badge>
                      </div>
                      <div className="text-[11px] text-[var(--aui-muted)] flex items-center gap-1.5">
                        <span className="truncate">{x.peer_name}</span>
                        <span>·</span>
                        <span className="tnum shrink-0">
                          {fmtBytes(x.done_bytes)} / {fmtBytes(x.total_bytes)}
                        </span>
                      </div>
                      <div className="h-1 rounded-full bg-[var(--aui-border)] overflow-hidden">
                        <div
                          className={cn(
                            "h-full rounded-full transition-[width] duration-200",
                            x.status === 1
                              ? "bg-[var(--aui-ok)]"
                              : x.status === 2
                                ? "bg-[var(--aui-danger)]"
                                : "bg-[var(--aui-primary)]"
                          )}
                          style={{ width: `${pct}%` }}
                        />
                      </div>
                    </div>
                  </div>
                );
              })
            )}
          </div>
        </Card>

        {/* Right Card: Clipboard Inspector + Real @assistant-ui/react Thread & Composer */}
        <Card>
          <CardHeader
            icon={<Clipboard className="w-4 h-4" />}
            title={t("clip_panel_title")}
            right={
              <Badge
                tone={
                  clipboard.kind === "empty"
                    ? "neutral"
                    : clipboard.kind === "files"
                      ? "ok"
                      : "info"
                }
              >
                {clipboard.kind}
              </Badge>
            }
          />

          <div className="border border-[var(--aui-border)] rounded-[11px] bg-[var(--aui-surface)] overflow-hidden mb-3">
            <div className="flex items-center justify-between gap-2 px-2.5 py-1.5 border-b border-[var(--aui-border)] bg-[var(--aui-bg)]">
              <span className="text-[11.5px] text-[var(--aui-muted)] tnum truncate">
                {clipboard.origin || "-"} ·{" "}
                {clipboard.kind === "files"
                  ? `${clipboard.file_count} files`
                  : fmtBytes(clipboard.size_bytes)}
              </span>
              <CopyButton
                text={previewText}
                tooltip={t("copy_local")}
                onCopied={() => onToast(t("toast_copied"))}
              />
            </div>
            <div className="aui-scroll px-3 py-2.5 text-[12.5px] leading-relaxed min-h-[54px] max-h-[88px] overflow-auto whitespace-pre-wrap break-words selectable">
              {previewText}
            </div>
          </div>

          <div className="text-[12px] font-medium mb-1.5 flex items-center justify-between">
            <span>{t("clip_stream_title")}</span>
            <span className="text-[10.5px] text-[var(--aui-muted)] tnum">assistant-ui</span>
          </div>
          <ClipboardAssistantThread
            peers={peers}
            targetPeerId={clipPeerId}
            onTargetPeerChange={setClipPeerId}
            t={t}
            onPushClipboard={onPushClipboard}
          />
        </Card>
      </div>
    </div>
  );
}
