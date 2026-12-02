import React, { useEffect, useRef, useState } from "react";
import { clsx, type ClassValue } from "clsx";
import { twMerge } from "tailwind-merge";
import { Check, Copy } from "lucide-react";

export function cn(...inputs: ClassValue[]) {
  return twMerge(clsx(inputs));
}

interface ButtonProps extends React.ButtonHTMLAttributes<HTMLButtonElement> {
  variant?: "default" | "primary" | "ghost" | "danger" | "danger-solid";
  size?: "md" | "sm";
}

export function Button({
  variant = "default",
  size = "md",
  className,
  ...props
}: ButtonProps) {
  return (
    <button
      {...props}
      className={cn(
        "inline-flex items-center justify-center gap-1.5 rounded-lg border font-medium whitespace-nowrap cursor-pointer transition-all duration-150 active:scale-[0.98] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[var(--aui-ring)] disabled:opacity-50 disabled:pointer-events-none",
        size === "md" ? "h-8 px-3 text-[12.5px]" : "h-[27px] px-2.5 text-[11.8px] rounded-[7px]",
        variant === "default" &&
          "bg-[var(--aui-bg)] text-[var(--aui-fg)] border-[var(--aui-border)] shadow-2xs hover:bg-[var(--aui-surface)] hover:border-[var(--aui-border-strong)]",
        variant === "primary" &&
          "bg-[var(--aui-primary)] text-[var(--aui-primary-fg)] border-[var(--aui-primary)] shadow-2xs hover:bg-[var(--aui-primary-hover)] hover:border-[var(--aui-primary-hover)]",
        variant === "ghost" &&
          "bg-transparent text-[var(--aui-muted)] border-transparent hover:bg-[var(--aui-surface-2)] hover:text-[var(--aui-fg)]",
        variant === "danger" &&
          "bg-[var(--aui-bg)] text-[var(--aui-danger)] border-[color-mix(in_oklch,var(--aui-danger)_28%,transparent)] hover:bg-[var(--aui-danger-soft)] hover:border-[var(--aui-danger)]",
        variant === "danger-solid" &&
          "bg-[var(--aui-danger)] text-white border-[var(--aui-danger)] hover:brightness-110",
        className
      )}
    />
  );
}

interface TooltipIconButtonProps extends React.ButtonHTMLAttributes<HTMLButtonElement> {
  tooltip: string;
  bordered?: boolean;
  active?: boolean;
  sm?: boolean;
}

export function TooltipIconButton({
  tooltip,
  bordered,
  active,
  sm,
  className,
  children,
  ...props
}: TooltipIconButtonProps) {
  return (
    <button
      title={tooltip}
      aria-label={tooltip}
      {...props}
      className={cn(
        "inline-grid place-items-center shrink-0 border cursor-pointer transition-all duration-150 active:scale-95 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[var(--aui-ring)]",
        sm ? "w-[26px] h-[26px] rounded-[6px]" : "w-[30px] h-[30px] rounded-lg",
        active
          ? "bg-[var(--aui-primary)] text-[var(--aui-primary-fg)] border-[var(--aui-primary)] hover:bg-[var(--aui-primary-hover)] hover:border-[var(--aui-primary-hover)]"
          : bordered
            ? "bg-[var(--aui-bg)] text-[var(--aui-muted)] border-[var(--aui-border)] hover:bg-[var(--aui-surface)] hover:border-[var(--aui-border-strong)] hover:text-[var(--aui-fg)]"
            : "bg-transparent text-[var(--aui-muted)] border-transparent hover:bg-[var(--aui-surface-2)] hover:text-[var(--aui-fg)]",
        className
      )}
    >
      {children}
    </button>
  );
}

interface BadgeProps extends React.HTMLAttributes<HTMLSpanElement> {
  tone?: "neutral" | "ok" | "info" | "warn" | "danger";
}

export function Badge({ tone = "neutral", className, ...props }: BadgeProps) {
  return (
    <span
      {...props}
      className={cn(
        "inline-flex items-center gap-1.5 px-2 py-0.5 rounded-full text-[11px] font-semibold leading-[1.45] whitespace-nowrap border",
        tone === "neutral" &&
          "bg-[var(--aui-surface)] text-[var(--aui-muted)] border-[var(--aui-border)]",
        tone === "ok" && "bg-[var(--aui-ok-soft)] text-[var(--aui-ok)] border-transparent",
        tone === "info" && "bg-[var(--aui-info-soft)] text-[var(--aui-info)] border-transparent",
        tone === "warn" && "bg-[var(--aui-warn-soft)] text-[var(--aui-warn)] border-transparent",
        tone === "danger" &&
          "bg-[var(--aui-danger-soft)] text-[var(--aui-danger)] border-transparent",
        className
      )}
    />
  );
}

export function Card({
  className,
  ...props
}: React.HTMLAttributes<HTMLDivElement>) {
  return (
    <div
      {...props}
      className={cn(
        "min-w-0 bg-[var(--aui-bg)] border border-[var(--aui-border)] rounded-xl p-4 shadow-2xs mb-3.5",
        className
      )}
    />
  );
}

export function CardHeader({
  icon,
  title,
  right,
}: {
  icon?: React.ReactNode;
  title: string;
  right?: React.ReactNode;
}) {
  return (
    <div className="flex items-center justify-between gap-2 flex-wrap mb-3">
      <div className="flex items-center gap-2 text-[13px] font-semibold tracking-[-0.01em]">
        {icon && <span className="text-[var(--aui-muted)]">{icon}</span>}
        <span>{title}</span>
      </div>
      {right}
    </div>
  );
}

export function Switch({
  checked,
  onChange,
  title,
}: {
  checked: boolean;
  onChange: (next: boolean) => void;
  title?: string;
}) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={checked}
      title={title}
      onClick={() => onChange(!checked)}
      className={cn(
        "relative inline-flex h-5 w-9 shrink-0 items-center rounded-full cursor-pointer transition-colors duration-150 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[var(--aui-ring)]",
        checked ? "bg-[var(--aui-primary)]" : "bg-[var(--aui-border-strong)]"
      )}
    >
      <span
        className={cn(
          "pointer-events-none block h-4 w-4 rounded-full shadow-xs transition-transform duration-150",
          checked
            ? "translate-x-[18px] bg-[var(--aui-primary-fg)]"
            : "translate-x-[2px] bg-[var(--aui-bg)]"
        )}
      />
    </button>
  );
}

export function CopyButton({
  text,
  tooltip,
  onCopied,
}: {
  text: string;
  tooltip: string;
  onCopied?: () => void;
}) {
  const [copied, setCopied] = useState(false);
  const handleCopy = () => {
    if (!text || text === "-") return;
    navigator.clipboard?.writeText(text).then(() => {
      setCopied(true);
      onCopied?.();
      setTimeout(() => setCopied(false), 1400);
    });
  };
  return (
    <TooltipIconButton sm tooltip={tooltip} onClick={handleCopy}>
      {copied ? <Check className="w-3.5 h-3.5 text-[var(--aui-ok)]" /> : <Copy className="w-3.5 h-3.5" />}
    </TooltipIconButton>
  );
}

export function Modal({
  open,
  title,
  subtitle,
  onClose,
  children,
  footer,
}: {
  open: boolean;
  title: string;
  subtitle?: string;
  onClose: () => void;
  children: React.ReactNode;
  footer: React.ReactNode;
}) {
  const overlayRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [open, onClose]);

  if (!open) return null;
  return (
    <div
      ref={overlayRef}
      onClick={(e) => {
        if (e.target === overlayRef.current) onClose();
      }}
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/50 backdrop-blur-[4px]"
    >
      <div
        role="dialog"
        aria-modal="true"
        className="w-[380px] max-w-[92vw] rounded-[14px] border border-[var(--aui-border-strong)] bg-[var(--aui-popover)] p-5 shadow-2xl"
      >
        <h3 className="text-[15px] font-semibold tracking-[-0.015em]">{title}</h3>
        {subtitle && (
          <p className="text-[12px] text-[var(--aui-muted)] mt-1 mb-3.5">{subtitle}</p>
        )}
        <div className="space-y-3">{children}</div>
        <div className="flex justify-end gap-2 mt-4">{footer}</div>
      </div>
    </div>
  );
}
