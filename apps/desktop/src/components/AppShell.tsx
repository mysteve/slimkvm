import React from "react";
import {
  ArrowDownToLine,
  Copy,
  Globe,
  Lock,
  Minus,
  Moon,
  PanelLeft,
  Pause,
  RefreshCw,
  Square,
  Sun,
  X,
} from "lucide-react";
import type { AppState, Lang, TabId, UpdateInfo, UpdateProgress } from "../lib/types";
import { Badge, TooltipIconButton, cn } from "./ui/Primitives";
import { SlimIcon, type SlimIconName } from "./ui/SlimIcon";

interface AppShellProps {
  activeTab: TabId;
  onSelectTab: (tab: TabId) => void;
  collapsed: boolean;
  onToggleCollapsed: () => void;
  dark: boolean;
  onToggleTheme: () => void;
  lang: Lang;
  onToggleLang: () => void;
  state: AppState | null;
  rmActive: boolean;
  activeTransfers: number;
  dirtyOpts: boolean;
  maximized: boolean;
  isDesktop: boolean;
  isFullscreen: boolean;
  onMinimize: () => void;
  onToggleMaximize: () => void;
  onClose: () => void;
  onTogglePause: () => void;
  onToggleLock: () => void;
  appVersion: string;
  updateInfo: UpdateInfo | null;
  checkingUpdate: boolean;
  updating: boolean;
  updateProgress: UpdateProgress | null;
  onClickUpdate: () => void;
  t: (k: string) => string;
  children: React.ReactNode;
}

const NAV_GROUPS: {
  labelKey: string;
  items: { id: TabId; labelKey: string; icon: SlimIconName }[];
}[] = [
  {
    labelKey: "grp_workspace",
    items: [
      { id: "remote", labelKey: "nav_remote", icon: "remote" },
      { id: "transfer", labelKey: "nav_transfer", icon: "clipboard" },
      { id: "perf", labelKey: "nav_perf", icon: "perf" },
    ],
  },
  {
    labelKey: "grp_mesh",
    items: [
      { id: "layout", labelKey: "nav_layout", icon: "topology" },
      { id: "devices", labelKey: "nav_devices", icon: "devices" },
    ],
  },
  {
    labelKey: "grp_system",
    items: [
      { id: "options", labelKey: "nav_options", icon: "options" },
      { id: "shortcuts", labelKey: "nav_shortcuts", icon: "shortcuts" },
    ],
  },
];

export function AppShell({
  activeTab,
  onSelectTab,
  collapsed,
  onToggleCollapsed,
  dark,
  onToggleTheme,
  lang,
  onToggleLang,
  state,
  rmActive,
  activeTransfers,
  dirtyOpts,
  maximized,
  isDesktop,
  isFullscreen,
  onMinimize,
  onToggleMaximize,
  onClose,
  onTogglePause,
  onToggleLock,
  appVersion,
  updateInfo,
  checkingUpdate,
  updating,
  updateProgress,
  onClickUpdate,
  t,
  children,
}: AppShellProps) {
  const onlineCnt = (state?.paired || []).filter((p) => p.online).length;
  const nodeCnt = (state?.nodes || []).length;

  let stLabel = t("st_disc");
  let stTone: "neutral" | "ok" | "remote" | "err" = "neutral";
  if (state?.status === "remote") {
    stTone = "remote";
    stLabel = t("st_remote") + (state.active_target_name ? ` · ${state.active_target_name}` : "");
  } else if (state?.status === "local") {
    stTone = "ok";
    stLabel = t("st_local");
  } else if (state?.status === "error") {
    stTone = "err";
    stLabel = t("st_err");
  }

  const getPill = (id: TabId): { text: string; tone: "neutral" | "live" | "warn" } | null => {
    if (id === "remote" && rmActive) return { text: "LIVE", tone: "live" };
    if (id === "transfer" && activeTransfers > 0)
      return { text: String(activeTransfers), tone: "neutral" };
    if (id === "layout" && nodeCnt > 0) return { text: String(nodeCnt), tone: "neutral" };
    if (id === "devices" && onlineCnt > 0) return { text: String(onlineCnt), tone: "live" };
    if (id === "options" && dirtyOpts) return { text: "•", tone: "warn" };
    return null;
  };

  return (
    <div className="flex h-screen w-screen overflow-hidden bg-[var(--aui-sidebar)]">
      {/* Collapsible assistant-ui ThreadListSidebar */}
      {!isFullscreen && (
        <aside
          className={cn(
            "shrink-0 flex flex-col pt-3 pb-2.5 gap-0.5 overflow-hidden transition-[width,padding] duration-200 ease-[cubic-bezier(0.16,1,0.3,1)]",
            collapsed ? "w-[62px] px-2" : "w-[236px] px-2.5"
          )}
        >
          {/* Draggable Brand Header (integrated with frameless titlebar) */}
          <div
            data-tauri-drag-region
            onDoubleClick={onToggleMaximize}
            className={cn(
              "flex items-center gap-2.5 min-h-[44px] pb-2.5 overflow-hidden",
              collapsed ? "justify-center px-0" : "px-1.5"
            )}
          >
            <div
              data-tauri-drag-region
              className="w-[34px] h-[34px] grid place-items-center shrink-0"
            >
              <SlimIcon name="app" size={34} alt="SlimKVM" />
            </div>
            {!collapsed && (
              <div data-tauri-drag-region className="min-w-0 flex flex-col">
                <div
                  data-tauri-drag-region
                  className="text-[14px] font-semibold tracking-[-0.02em] leading-tight"
                >
                  SlimKVM
                </div>
                <div
                  data-tauri-drag-region
                  className="text-[11px] text-[var(--aui-muted)] leading-tight mt-0.5 truncate"
                >
                  Tauri v2 · Encrypted
                </div>
              </div>
            )}
          </div>

          <nav className="flex-1 overflow-y-auto overflow-x-hidden flex flex-col gap-0.5 py-0.5">
            {NAV_GROUPS.map((grp, gi) => (
              <React.Fragment key={grp.labelKey}>
                {collapsed ? (
                  gi > 0 && <div className="my-1.5 mx-2.5 border-b border-[var(--aui-border)] opacity-70" />
                ) : (
                  <div
                    className={cn(
                      "text-[10.5px] font-semibold uppercase tracking-[0.03em] text-[var(--aui-muted)] px-2.5 pb-1",
                      gi === 0 ? "pt-1" : "pt-2.5"
                    )}
                  >
                    {t(grp.labelKey)}
                  </div>
                )}
                {grp.items.map((item) => {
                  const active = activeTab === item.id;
                  const pill = getPill(item.id);
                  const label = t(item.labelKey);
                  return (
                    <button
                      key={item.id}
                      onClick={() => onSelectTab(item.id)}
                      title={collapsed ? label : undefined}
                      aria-label={label}
                      className={cn(
                        "group relative flex items-center w-full rounded-lg border text-[13px] cursor-pointer whitespace-nowrap transition-all duration-150 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[var(--aui-ring)]",
                        collapsed ? "justify-center py-1.5 px-0 gap-0" : "gap-2.5 px-2 py-[6.5px]",
                        active
                          ? "bg-[var(--aui-bg)] text-[var(--aui-fg)] font-semibold border-[var(--aui-border)] shadow-2xs"
                          : "bg-transparent text-[var(--aui-muted)] font-medium border-transparent hover:bg-[var(--aui-surface-2)] hover:text-[var(--aui-fg)]"
                      )}
                    >
                      <SlimIcon
                        name={item.icon}
                        size={22}
                        className={cn(
                          "transition-all duration-150",
                          active
                            ? "opacity-100 scale-100"
                            : "opacity-82 group-hover:opacity-100 group-hover:scale-[1.04]"
                        )}
                      />
                      {!collapsed && <span className="flex-1 min-w-0 text-left truncate">{label}</span>}
                      {!collapsed && pill && (
                        <span
                          className={cn(
                            "text-[10.5px] font-semibold tnum px-1.5 py-0.2 rounded-full border leading-[1.45]",
                            pill.tone === "live" &&
                              "bg-[var(--aui-ok-soft)] text-[var(--aui-ok)] border-transparent",
                            pill.tone === "warn" &&
                              "bg-[var(--aui-warn-soft)] text-[var(--aui-warn)] border-transparent",
                            pill.tone === "neutral" &&
                              "bg-[var(--aui-surface-2)] text-[var(--aui-muted)] border-[var(--aui-border)]"
                          )}
                        >
                          {pill.text}
                        </span>
                      )}
                      {collapsed && pill?.tone === "live" && (
                        <span className="absolute top-1.5 right-2 w-1.5 h-1.5 rounded-full bg-[var(--aui-ok)]" />
                      )}
                    </button>
                  );
                })}
              </React.Fragment>
            ))}
          </nav>

          {/* Sidebar Footer Status & Quick Toggles */}
          <div className="pt-2 border-t border-[var(--aui-border)]">
            <div
              className={cn(
                "bg-[var(--aui-bg)] border border-[var(--aui-border)] rounded-[10px] shadow-2xs flex flex-col gap-2",
                collapsed ? "p-1.5 items-center" : "p-2.5"
              )}
            >
              <div
                title={stLabel}
                className={cn(
                  "flex items-center gap-2 text-[12px] font-semibold min-w-0",
                  collapsed && "justify-center"
                )}
              >
                <span
                  className={cn(
                    "w-[7px] h-[7px] rounded-full shrink-0",
                    stTone === "ok" && "bg-[var(--aui-ok)] aui-dot-pulse",
                    stTone === "remote" &&
                      "bg-[var(--aui-info)] shadow-[0_0_0_3px_var(--aui-info-soft)]",
                    stTone === "err" &&
                      "bg-[var(--aui-danger)] shadow-[0_0_0_3px_var(--aui-danger-soft)]",
                    stTone === "neutral" && "bg-[var(--aui-muted)]"
                  )}
                />
                {!collapsed && <span className="truncate">{stLabel}</span>}
              </div>
              <div className={cn("grid gap-1.5 w-full", collapsed ? "grid-cols-1" : "grid-cols-2")}>
                <button
                  onClick={onTogglePause}
                  title={t("pause")}
                  aria-label={t("pause")}
                  className={cn(
                    "inline-flex items-center justify-center gap-1.5 py-1.5 rounded-[7px] border text-[11.5px] font-medium cursor-pointer transition-colors",
                    collapsed ? "px-0" : "px-2",
                    state?.paused
                      ? "bg-[var(--aui-warn-soft)] text-[var(--aui-warn)] border-[color-mix(in_oklch,var(--aui-warn)_40%,transparent)] font-semibold"
                      : "bg-[var(--aui-surface)] text-[var(--aui-muted)] border-[var(--aui-border)] hover:text-[var(--aui-fg)] hover:bg-[var(--aui-surface-2)]"
                  )}
                >
                  <Pause className="w-3 h-3 shrink-0" />
                  {!collapsed && <span className="truncate">{t("pause")}</span>}
                </button>
                <button
                  onClick={onToggleLock}
                  title={t("lock_local")}
                  aria-label={t("lock_local")}
                  className={cn(
                    "inline-flex items-center justify-center gap-1.5 py-1.5 rounded-[7px] border text-[11.5px] font-medium cursor-pointer transition-colors",
                    collapsed ? "px-0" : "px-2",
                    state?.locked_local
                      ? "bg-[var(--aui-warn-soft)] text-[var(--aui-warn)] border-[color-mix(in_oklch,var(--aui-warn)_40%,transparent)] font-semibold"
                      : "bg-[var(--aui-surface)] text-[var(--aui-muted)] border-[var(--aui-border)] hover:text-[var(--aui-fg)] hover:bg-[var(--aui-surface-2)]"
                  )}
                >
                  <Lock className="w-3 h-3 shrink-0" />
                  {!collapsed && <span className="truncate">{t("lock_local")}</span>}
                </button>
              </div>
            </div>
          </div>
        </aside>
      )}

      {/* SidebarInset Main Workspace + Integrated Tauri v2 Frameless Titlebar */}
      <div
        className={cn(
          "flex-1 min-w-0 flex flex-col bg-[var(--aui-bg)] overflow-hidden transition-[margin,border-radius] duration-150",
          isFullscreen
            ? "m-0 rounded-none border-none"
            : maximized
              ? "m-0 rounded-none border-l border-[var(--aui-border)]"
              : "my-1.5 mr-1.5 ml-0 rounded-xl border border-[var(--aui-border)] shadow-xs"
        )}
      >
        {!isFullscreen && (
          <header
            data-tauri-drag-region
            onDoubleClick={(e) => {
              if ((e.target as HTMLElement).closest("button")) return;
              onToggleMaximize();
            }}
            className="h-[46px] shrink-0 flex items-center justify-between gap-2.5 pl-3.5 pr-3 border-b border-[var(--aui-border)] bg-[var(--aui-bg)]"
          >
            <div className="flex items-center gap-2 min-w-0">
              <TooltipIconButton tooltip={t("tip_sidebar")} onClick={onToggleCollapsed}>
                <PanelLeft className="w-4 h-4" />
              </TooltipIconButton>
              <div className="w-px h-4 bg-[var(--aui-border)] shrink-0" />
              <div
                data-tauri-drag-region
                className="flex items-center gap-1.5 text-[13px] min-w-0 whitespace-nowrap"
              >
                <span data-tauri-drag-region className="text-[var(--aui-muted)] font-medium">
                  SlimKVM
                </span>
                <span data-tauri-drag-region className="text-[var(--aui-border-strong)]">
                  /
                </span>
                <span data-tauri-drag-region className="font-semibold truncate">
                  {t(`nav_${activeTab}`)}
                </span>
              </div>
            </div>

            {/* Flexible Native Tauri Drag Spacer */}
            <div data-tauri-drag-region className="flex-1 self-stretch min-w-4" />

            <div className="flex items-center gap-1.5 shrink-0">
              {/* Upstream GitHub Release Sync / Update Button */}
              <button
                onClick={onClickUpdate}
                title={
                  updateInfo?.has_update
                    ? `${t("upd_available")} v${updateInfo.latest_version}`
                    : t("upd_check")
                }
                aria-label={
                  updateInfo?.has_update
                    ? `${t("upd_available")} v${updateInfo.latest_version}`
                    : t("upd_check")
                }
                className={cn(
                  "h-[27px] px-2.5 rounded-[7px] border text-[11.8px] font-medium inline-flex items-center gap-1.5 cursor-pointer transition-colors tnum",
                  updating
                    ? "bg-[var(--aui-info-soft)] text-[var(--aui-info)] border-transparent font-semibold"
                    : updateInfo?.has_update
                      ? "bg-[var(--aui-ok-soft)] text-[var(--aui-ok)] border-[color-mix(in_oklch,var(--aui-ok)_35%,transparent)] hover:brightness-95 font-semibold"
                      : "bg-[var(--aui-bg)] text-[var(--aui-muted)] border-[var(--aui-border)] hover:bg-[var(--aui-surface)] hover:text-[var(--aui-fg)] hover:border-[var(--aui-border-strong)]"
                )}
              >
                {updating ? (
                  <>
                    <ArrowDownToLine className="w-3.5 h-3.5 animate-bounce" />
                    <span>{updateProgress?.percent ?? 0}%</span>
                  </>
                ) : checkingUpdate ? (
                  <>
                    <RefreshCw className="w-3 h-3 animate-spin" />
                    <span>{t("upd_checking")}</span>
                  </>
                ) : updateInfo?.has_update ? (
                  <>
                    <span className="w-1.5 h-1.5 rounded-full bg-[var(--aui-ok)] aui-dot-pulse" />
                    <ArrowDownToLine className="w-3.5 h-3.5" />
                    <span>
                      {t("upd_available")} v{updateInfo.latest_version}
                    </span>
                  </>
                ) : (
                  <>
                    <RefreshCw className="w-3 h-3" />
                    <span>v{appVersion}</span>
                  </>
                )}
              </button>

              <Badge tone={onlineCnt > 0 ? "ok" : "neutral"}>
                <span
                  className={cn(
                    "w-1.5 h-1.5 rounded-full",
                    onlineCnt > 0 ? "bg-[var(--aui-ok)]" : "bg-[var(--aui-muted)]"
                  )}
                />
                <span>
                  {onlineCnt} {t("online_unit")}
                </span>
              </Badge>

              <button
                onClick={onToggleLang}
                title={t("tip_lang")}
                aria-label={t("tip_lang")}
                className="h-[27px] px-2.5 rounded-[7px] border border-[var(--aui-border)] bg-[var(--aui-bg)] text-[var(--aui-fg)] text-[11.8px] font-medium inline-flex items-center gap-1.5 cursor-pointer hover:bg-[var(--aui-surface)] hover:border-[var(--aui-border-strong)] transition-colors"
              >
                <Globe className="w-3.5 h-3.5 text-[var(--aui-muted)]" />
                <span>{lang === "zh" ? "中文" : "EN"}</span>
              </button>

              <TooltipIconButton bordered tooltip={t("tip_theme")} onClick={onToggleTheme}>
                {dark ? <Sun className="w-4 h-4" /> : <Moon className="w-4 h-4" />}
              </TooltipIconButton>

              {isDesktop && (
                <div className="flex items-center gap-0.5 ml-0.5">
                  <div className="w-px h-4 bg-[var(--aui-border)] mx-1 shrink-0" />
                  <button
                    onClick={onMinimize}
                    title={t("win_min")}
                    aria-label={t("win_min")}
                    className="w-8 h-7 rounded-[7px] inline-grid place-items-center text-[var(--aui-muted)] hover:bg-[var(--aui-surface-2)] hover:text-[var(--aui-fg)] cursor-pointer transition-colors"
                  >
                    <Minus className="w-3.5 h-3.5" />
                  </button>
                  <button
                    onClick={onToggleMaximize}
                    title={maximized ? t("win_restore") : t("win_max")}
                    aria-label={maximized ? t("win_restore") : t("win_max")}
                    className="w-8 h-7 rounded-[7px] inline-grid place-items-center text-[var(--aui-muted)] hover:bg-[var(--aui-surface-2)] hover:text-[var(--aui-fg)] cursor-pointer transition-colors"
                  >
                    {maximized ? (
                      <Copy className="w-3 h-3" />
                    ) : (
                      <Square className="w-3 h-3" />
                    )}
                  </button>
                  <button
                    onClick={onClose}
                    title={t("win_close")}
                    aria-label={t("win_close")}
                    className="w-8 h-7 rounded-[7px] inline-grid place-items-center text-[var(--aui-muted)] hover:bg-[#e81123] hover:text-white cursor-pointer transition-colors"
                  >
                    <X className="w-3.5 h-3.5" />
                  </button>
                </div>
              )}
            </div>
          </header>
        )}

        <main
          className={cn(
            "aui-viewport flex-1 overflow-x-hidden",
            isFullscreen ? "p-0 overflow-hidden" : "px-5.5 pt-4.5 pb-6 overflow-y-auto"
          )}
        >
          <div className={cn(isFullscreen ? "h-full w-full" : "max-w-[1040px] mx-auto")}>
            {children}
          </div>
        </main>
      </div>
    </div>
  );
}
