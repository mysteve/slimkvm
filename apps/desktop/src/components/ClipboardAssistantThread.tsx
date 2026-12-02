import React, { useMemo, useRef } from "react";
import {
  ActionBarPrimitive,
  AssistantRuntimeProvider,
  ComposerPrimitive,
  MessagePrimitive,
  ThreadPrimitive,
  useLocalRuntime,
  type ChatModelAdapter,
} from "@assistant-ui/react";
import { ArrowUp, Check, Copy, Lock } from "lucide-react";
import type { PairedPeer } from "../lib/types";
import { cn } from "./ui/Primitives";
import { SlimIcon } from "./ui/SlimIcon";

interface ClipboardAssistantThreadProps {
  peers: PairedPeer[];
  targetPeerId: string;
  onTargetPeerChange?: (id: string) => void;
  showPeerSelector?: boolean;
  compact?: boolean;
  t: (k: string) => string;
  onPushClipboard: (peerId: string, text: string) => Promise<void>;
}

/**
 * Powered directly by `@assistant-ui/react`:
 * Uses `AssistantRuntimeProvider` + `useLocalRuntime` + `ThreadPrimitive` + `ComposerPrimitive`
 * + `MessagePrimitive` + `ActionBarPrimitive.Copy` to deliver a real assistant-ui encrypted
 * clipboard push thread & composer.
 */
export function ClipboardAssistantThread({
  peers,
  targetPeerId,
  onTargetPeerChange,
  showPeerSelector = true,
  compact = false,
  t,
  onPushClipboard,
}: ClipboardAssistantThreadProps) {
  const peerIdRef = useRef(targetPeerId);
  peerIdRef.current = targetPeerId;
  const peersRef = useRef(peers);
  peersRef.current = peers;
  const pushRef = useRef(onPushClipboard);
  pushRef.current = onPushClipboard;
  const tRef = useRef(t);
  tRef.current = t;

  const adapter = useMemo<ChatModelAdapter>(
    () => ({
      async run({ messages }) {
        const last = messages[messages.length - 1];
        const text =
          last?.content
            .filter((p): p is { type: "text"; text: string } => p.type === "text")
            .map((p) => p.text)
            .join("\n")
            .trim() || "";
        if (!text) {
          return { content: [] };
        }
        const pid = peerIdRef.current;
        await pushRef.current(pid, text);
        const targetObj = peersRef.current.find((p) => p.node_id === pid);
        const dest = targetObj ? targetObj.name : tRef.current("all_peers");
        const bytes = new TextEncoder().encode(text).length;
        return {
          content: [
            {
              type: "text",
              text: `${tRef.current("clip_ack")} ${dest} (${bytes} B)`,
            },
          ],
        };
      },
    }),
    []
  );

  const runtime = useLocalRuntime(adapter);

  return (
    <AssistantRuntimeProvider runtime={runtime}>
      <ThreadPrimitive.Root className="flex flex-col">
        {!compact && (
          <ThreadPrimitive.Viewport className="aui-scroll mb-2.5 max-h-[146px] min-h-[76px] overflow-y-auto rounded-[11px] border border-[var(--aui-border)] bg-[var(--aui-surface)] px-3 py-2.5 space-y-2">
            <ThreadPrimitive.Empty>
              <div className="flex flex-col items-center justify-center py-2.5 text-center text-[11.5px] text-[var(--aui-muted)] gap-1.5">
                <SlimIcon name="clipboard" size={30} className="opacity-90" />
                <span>{t("clip_stream_empty")}</span>
              </div>
            </ThreadPrimitive.Empty>
            <ThreadPrimitive.Messages
              components={{
                UserMessage: () => (
                  <MessagePrimitive.Root className="flex justify-end">
                    <div className="group relative max-w-[88%] rounded-xl bg-[var(--aui-primary)] text-[var(--aui-primary-fg)] px-3 py-1.5 text-[12px] leading-relaxed selectable">
                      <MessagePrimitive.Content />
                      <ActionBarPrimitive.Root
                        hideWhenRunning
                        autohide="not-last"
                        className="mt-1 flex justify-end"
                      >
                        <ActionBarPrimitive.Copy
                          title={t("copy_local")}
                          className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-[10px] opacity-75 hover:opacity-100 cursor-pointer"
                        >
                          <Copy className="w-2.5 h-2.5" />
                        </ActionBarPrimitive.Copy>
                      </ActionBarPrimitive.Root>
                    </div>
                  </MessagePrimitive.Root>
                ),
                AssistantMessage: () => (
                  <MessagePrimitive.Root className="flex items-center gap-1.5 text-[11.5px] text-[var(--aui-muted)]">
                    <span className="inline-flex h-4 w-4 shrink-0 items-center justify-center rounded-full bg-[var(--aui-ok-soft)] text-[var(--aui-ok)]">
                      <Check className="w-2.5 h-2.5" />
                    </span>
                    <div className="min-w-0 truncate">
                      <MessagePrimitive.Content />
                    </div>
                  </MessagePrimitive.Root>
                ),
              }}
            />
          </ThreadPrimitive.Viewport>
        )}

        <ComposerPrimitive.Root
          className={cn(
            "flex flex-col rounded-2xl border border-[var(--aui-border-strong)] bg-[var(--aui-surface)] px-3 pt-2.5 pb-2 transition-all focus-within:border-[var(--aui-fg)] focus-within:bg-[var(--aui-bg)] focus-within:ring-[3px] focus-within:ring-[var(--aui-ring)]"
          )}
        >
          <ComposerPrimitive.Input
            autoFocus={compact}
            rows={compact ? 2 : 3}
            placeholder={t("clip_ph")}
            className="w-full max-h-[150px] resize-none border-none bg-transparent text-[13px] leading-relaxed text-[var(--aui-fg)] placeholder:text-[var(--aui-muted)] outline-none"
          />
          <div className="mt-2 pt-2 border-t border-[var(--aui-border)] flex items-center justify-between gap-2">
            <div className="flex items-center gap-2 min-w-0 flex-1 flex-wrap">
              {showPeerSelector && onTargetPeerChange ? (
                <select
                  value={targetPeerId}
                  onChange={(e) => onTargetPeerChange(e.target.value)}
                  className="aui-select max-w-[185px]"
                >
                  <option value="">{t("all_peers")}</option>
                  {peers
                    .filter((p) => p.online)
                    .map((p) => (
                      <option key={p.node_id} value={p.node_id}>
                        {p.name} ({p.ip})
                      </option>
                    ))}
                </select>
              ) : (
                <span className="inline-flex items-center gap-1 text-[11px] text-[var(--aui-muted)] tnum">
                  <Lock className="w-3 h-3" />
                  AES-256-GCM
                </span>
              )}
              <span className="text-[11px] text-[var(--aui-muted)] tnum">Enter ↵</span>
            </div>

            <ComposerPrimitive.Send
              title={t("clip_push")}
              aria-label={t("clip_push")}
              className="w-[30px] h-[30px] rounded-full bg-[var(--aui-primary)] text-[var(--aui-primary-fg)] inline-grid place-items-center shrink-0 cursor-pointer transition-transform hover:bg-[var(--aui-primary-hover)] hover:scale-105 active:scale-95 disabled:opacity-40 disabled:pointer-events-none"
            >
              <ArrowUp className="w-4 h-4 stroke-[2.2]" />
            </ComposerPrimitive.Send>
          </div>
        </ComposerPrimitive.Root>
      </ThreadPrimitive.Root>
    </AssistantRuntimeProvider>
  );
}
