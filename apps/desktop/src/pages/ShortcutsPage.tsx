import React from "react";
import { Keyboard, Server } from "lucide-react";
import type { AppState } from "../lib/types";
import { Card, CardHeader, CopyButton } from "../components/ui/Primitives";

interface ShortcutsPageProps {
  state: AppState | null;
  onToast: (msg: string) => void;
  t: (k: string) => string;
}

const HOTKEYS: { keys: string[]; descKey: string }[] = [
  { keys: ["Ctrl", "Alt", "Home"], descKey: "hk_home" },
  { keys: ["Ctrl", "Alt", "← / →"], descKey: "hk_lr" },
  { keys: ["Ctrl", "Alt", "1…8"], descKey: "hk_num" },
  { keys: ["Ctrl", "Alt", "V"], descKey: "hk_dl" },
  { keys: ["Ctrl", "Alt", "S"], descKey: "hk_shot" },
  { keys: ["Ctrl", "Alt", "End"], descKey: "hk_sas" },
  { keys: ["Ctrl", "Alt", "ScrollLock"], descKey: "hk_lock" },
  { keys: ["["], descKey: "hk_rail" },
];

export function ShortcutsPage({ state, onToast, t }: ShortcutsPageProps) {
  const portsStr = state
    ? `UDP ${state.discovery_port} / TCP ${state.ctrl_port} / TCP ${state.data_port}`
    : "-";

  return (
    <div className="aui-page-enter">
      <div className="flex items-center gap-2.5 mb-3">
        <div className="w-8 h-8 rounded-[9px] border border-[var(--aui-border)] bg-[var(--aui-surface)] text-[var(--aui-fg)] grid place-items-center shrink-0 shadow-2xs">
          <Keyboard className="w-4 h-4 stroke-[1.8]" />
        </div>
        <h2 className="text-[17px] font-semibold tracking-[-0.02em] leading-none truncate">
          {t("hk_title")}
        </h2>
      </div>

      <Card>
        <CardHeader icon={<Keyboard className="w-4 h-4" />} title={t("hk_global")} />
        <table className="w-full border-collapse">
          <tbody>
            {HOTKEYS.map((row) => (
              <tr
                key={row.descKey}
                className="border-b last:border-b-0 border-[var(--aui-border)] hover:bg-[var(--aui-surface)] transition-colors"
              >
                <td className="py-2.5 px-2.5 w-[240px]">
                  <div className="inline-flex items-center gap-1.5 flex-wrap">
                    {row.keys.map((k, idx) => (
                      <React.Fragment key={k}>
                        {idx > 0 && <span className="text-[var(--aui-muted)] text-[11px]">+</span>}
                        <kbd>{k}</kbd>
                      </React.Fragment>
                    ))}
                  </div>
                </td>
                <td className="py-2.5 px-2.5 text-[12.8px]">{t(row.descKey)}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </Card>

      <Card>
        <CardHeader icon={<Server className="w-4 h-4" />} title={t("sys_info")} />
        <div className="aui-kv-grid">
          <div className="p-3 rounded-[10px] bg-[var(--aui-surface)] border border-[var(--aui-border)] flex items-start justify-between gap-2">
            <div className="min-w-0 flex-1">
              <div className="text-[11.5px] text-[var(--aui-muted)]">{t("info_node_id")}</div>
              <div className="text-[12.5px] font-semibold tnum mt-1 break-all selectable">
                {state?.local_node_id || "-"}
              </div>
            </div>
            <CopyButton
              text={state?.local_node_id || ""}
              tooltip={t("copy_local")}
              onCopied={() => onToast(t("toast_copied"))}
            />
          </div>

          <div className="p-3 rounded-[10px] bg-[var(--aui-surface)] border border-[var(--aui-border)]">
            <div className="text-[11.5px] text-[var(--aui-muted)]">{t("info_name")}</div>
            <div className="text-[12.5px] font-semibold tnum mt-1 break-all selectable">
              {state ? state.local_name + (state.portable ? " (Portable)" : "") : "-"}
            </div>
          </div>

          <div className="p-3 rounded-[10px] bg-[var(--aui-surface)] border border-[var(--aui-border)] flex items-start justify-between gap-2">
            <div className="min-w-0 flex-1">
              <div className="text-[11.5px] text-[var(--aui-muted)]">{t("info_ports")}</div>
              <div className="text-[12.5px] font-semibold tnum mt-1 break-all selectable">
                {portsStr}
              </div>
            </div>
            <CopyButton
              text={portsStr}
              tooltip={t("copy_local")}
              onCopied={() => onToast(t("toast_copied"))}
            />
          </div>

          <div className="p-3 rounded-[10px] bg-[var(--aui-surface)] border border-[var(--aui-border)]">
            <div className="text-[11.5px] text-[var(--aui-muted)]">{t("info_crypto")}</div>
            <div className="text-[12.5px] font-semibold tnum mt-1 break-all selectable">
              CNG X25519 · Noise-XX · AES-256-GCM · DPAPI
            </div>
          </div>
        </div>
      </Card>
    </div>
  );
}
