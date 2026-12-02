import React, { useId } from "react";
import appIconPng from "../../assets/icons/app.png";
import clipboardIconPng from "../../assets/icons/clipboard.png";
import optionsIconPng from "../../assets/icons/options.png";
import { cn } from "./Primitives";

export type SlimIconName =
  | "app"
  | "remote"
  | "transfer"
  | "clipboard"
  | "perf"
  | "topology"
  | "devices"
  | "options"
  | "shortcuts";

interface SlimIconProps {
  name: SlimIconName;
  size?: number;
  className?: string;
  alt?: string;
}

const RASTER_ICONS: Partial<Record<SlimIconName, string>> = {
  app: appIconPng,
  clipboard: clipboardIconPng,
  options: optionsIconPng,
};

// Continuous Apple-style superellipse squircle matching our PIL mask
const SQUIRCLE =
  "M 50 1 C 85.5 1 99 14.5 99 50 C 99 85.5 85.5 99 50 99 C 14.5 99 1 85.5 1 50 C 1 14.5 14.5 1 50 1 Z";

/**
 * Unified SlimKVM Icon System:
 * - `app`, `clipboard`, `options` render bespoke Nano Banana 3D obsidian-titanium squircle renders.
 * - Companion icons (`remote`, `transfer`, `perf`, `topology`, `devices`, `shortcuts`) share the exact
 *   same obsidian matte-glass backdrop, machined brushed-titanium metallic bezel, and luminous accent glow.
 */
export function SlimIcon({ name, size = 24, className, alt = "" }: SlimIconProps) {
  const uid = useId().replace(/:/g, "");
  const raster = RASTER_ICONS[name];

  if (raster) {
    return (
      <img
        src={raster}
        alt={alt}
        width={size}
        height={size}
        draggable={false}
        style={{ width: size, height: size }}
        className={cn(
          "shrink-0 select-none object-contain drop-shadow-[0_1px_2px_rgba(0,0,0,0.28)]",
          className
        )}
      />
    );
  }

  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 100 100"
      fill="none"
      aria-hidden={!alt}
      role={alt ? "img" : undefined}
      style={{ width: size, height: size }}
      className={cn(
        "shrink-0 select-none drop-shadow-[0_1px_2px_rgba(0,0,0,0.28)]",
        className
      )}
    >
      <defs>
        {/* Shared Obsidian Matte-Glass Backdrop matching Nano Banana renders */}
        <linearGradient id={`${uid}_bg`} x1="18" y1="0" x2="82" y2="100" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stopColor="#262d38" />
          <stop offset="48%" stopColor="#141821" />
          <stop offset="100%" stopColor="#090b10" />
        </linearGradient>
        <radialGradient id={`${uid}_sheen`} cx="28%" cy="18%" r="65%">
          <stop offset="0%" stopColor="#ffffff" stopOpacity="0.13" />
          <stop offset="100%" stopColor="#ffffff" stopOpacity="0" />
        </radialGradient>
        {/* Brushed Anodized Titanium Metallic Gradient */}
        <linearGradient id={`${uid}_ti`} x1="14" y1="12" x2="86" y2="88" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stopColor="#f3f6fa" />
          <stop offset="32%" stopColor="#a7b1bf" />
          <stop offset="68%" stopColor="#758090" />
          <stop offset="100%" stopColor="#dce3ec" />
        </linearGradient>
        <linearGradient id={`${uid}_glass`} x1="20" y1="20" x2="80" y2="80" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stopColor="#353d4a" />
          <stop offset="100%" stopColor="#171b24" />
        </linearGradient>
        <filter id={`${uid}_glow`} x="-30%" y="-30%" width="160%" height="160%">
          <feGaussianBlur stdDeviation="3.4" result="blur" />
          <feMerge>
            <feMergeNode in="blur" />
            <feMergeNode in="SourceGraphic" />
          </feMerge>
        </filter>
      </defs>

      {/* Base Squircle */}
      <path d={SQUIRCLE} fill={`url(#${uid}_bg)`} />
      <path d={SQUIRCLE} fill={`url(#${uid}_sheen)`} />
      <path d={SQUIRCLE} stroke="rgba(255,255,255,0.12)" strokeWidth="1.4" />

      {name === "remote" && (
        <g>
          {/* Ambient emerald-cyan screen halo */}
          <ellipse cx="50" cy="52" rx="28" ry="18" fill="#34d399" opacity="0.14" />
          {/* Brushed titanium cinema display */}
          <rect x="16" y="22" width="68" height="46" rx="9" fill={`url(#${uid}_ti)`} />
          <rect x="20" y="26" width="60" height="38" rx="6" fill={`url(#${uid}_glass)`} />
          {/* Luminous white-cyan play emblem */}
          <path
            d="M44 37.5 C44 35.8 45.8 34.8 47.2 35.6 L60.2 43.1 C61.6 43.9 61.6 46.1 60.2 46.9 L47.2 54.4 C45.8 55.2 44 54.2 44 52.5 Z"
            fill="#ecfeff"
            filter={`url(#${uid}_glow)`}
          />
          {/* Subtle emerald live bar */}
          <rect x="38" y="61" width="24" height="2.4" rx="1.2" fill="#6ee7b7" filter={`url(#${uid}_glow)`} />
          {/* Sculpted aluminum stand */}
          <path d="M44 68 H56 L58 76 H42 Z" fill={`url(#${uid}_ti)`} opacity="0.9" />
          <rect x="34" y="75" width="32" height="4.2" rx="2.1" fill={`url(#${uid}_ti)`} />
        </g>
      )}

      {name === "transfer" && (
        <g>
          <circle cx="50" cy="48" r="26" fill="#60a5fa" opacity="0.14" />
          {/* Tilted smoked-glass file slab */}
          <rect x="24" y="18" width="52" height="64" rx="10" fill={`url(#${uid}_ti)`} opacity="0.92" />
          <rect x="27.5" y="21.5" width="45" height="57" rx="7.5" fill={`url(#${uid}_glass)`} />
          {/* Luminous sapphire-ice upload stream arrow */}
          <g filter={`url(#${uid}_glow)`}>
            <path
              d="M50 64 V37 M39 46.5 L50 35.5 L61 46.5"
              stroke="#dbeafe"
              strokeWidth="5.2"
              strokeLinecap="round"
              strokeLinejoin="round"
            />
          </g>
          <rect x="37" y="69" width="26" height="3.2" rx="1.6" fill="#93c5fd" opacity="0.85" />
        </g>
      )}

      {name === "perf" && (
        <g>
          <circle cx="50" cy="50" r="30" fill="#10b981" opacity="0.12" />
          {/* Smoked glass telemetry gauge ring */}
          <circle cx="50" cy="50" r="31" fill={`url(#${uid}_glass)`} stroke={`url(#${uid}_ti)`} strokeWidth="3.5" />
          <circle
            cx="50"
            cy="50"
            r="24.5"
            stroke="rgba(255,255,255,0.12)"
            strokeWidth="1.5"
            strokeDasharray="3 4"
          />
          {/* Luminous emerald heartbeat waveform */}
          <path
            d="M23 53 H35 L42 35 L50 64 L58 41 L64 53 H77"
            stroke="#a7f3d0"
            strokeWidth="4.6"
            strokeLinecap="round"
            strokeLinejoin="round"
            filter={`url(#${uid}_glow)`}
          />
        </g>
      )}

      {name === "topology" && (
        <g>
          <circle cx="35" cy="35" r="22" fill="#34d399" opacity="0.14" />
          {/* 2x2 interconnected brushed-titanium screen tiles */}
          {/* Primary local tile (top-left) */}
          <rect x="17" y="18" width="29" height="28" rx="6.5" fill={`url(#${uid}_ti)`} />
          <rect x="20" y="21" width="23" height="22" rx="4.5" fill="#1b2c2a" />
          <rect x="25" y="28" width="13" height="8" rx="2.5" fill="#a7f3d0" filter={`url(#${uid}_glow)`} />
          {/* Top-right tile */}
          <rect x="54" y="18" width="29" height="28" rx="6.5" fill={`url(#${uid}_ti)`} opacity="0.82" />
          <rect x="57" y="21" width="23" height="22" rx="4.5" fill={`url(#${uid}_glass)`} />
          {/* Bottom-left tile */}
          <rect x="17" y="54" width="29" height="28" rx="6.5" fill={`url(#${uid}_ti)`} opacity="0.82" />
          <rect x="20" y="57" width="23" height="22" rx="4.5" fill={`url(#${uid}_glass)`} />
          {/* Bottom-right subtle dashed slot */}
          <rect
            x="55"
            y="55"
            width="27"
            height="26"
            rx="6"
            stroke="rgba(226,232,240,0.34)"
            strokeWidth="2.2"
            strokeDasharray="4 4"
          />
          {/* Glowing link dots */}
          <circle cx="50" cy="32" r="4" fill="#e2fcef" filter={`url(#${uid}_glow)`} />
          <circle cx="31.5" cy="50" r="4" fill="#e2fcef" filter={`url(#${uid}_glow)`} />
        </g>
      )}

      {name === "devices" && (
        <g>
          <circle cx="56" cy="48" r="24" fill="#38bdf8" opacity="0.14" />
          {/* Main workstation display */}
          <rect x="16" y="22" width="52" height="38" rx="7.5" fill={`url(#${uid}_ti)`} />
          <rect x="19.5" y="25.5" width="45" height="31" rx="5" fill={`url(#${uid}_glass)`} />
          <rect x="35" y="60" width="14" height="5.5" rx="1.5" fill={`url(#${uid}_ti)`} opacity="0.85" />
          <rect x="27" y="65" width="30" height="3.5" rx="1.75" fill={`url(#${uid}_ti)`} />
          {/* Floating paired secondary device */}
          <rect x="52" y="42" width="32" height="36" rx="6.5" fill={`url(#${uid}_ti)`} />
          <rect x="55" y="45" width="26" height="30" rx="4.2" fill="#142333" />
          {/* Luminous sky-cyan pairing indicator */}
          <circle cx="68" cy="60" r="5.5" fill="#bae6fd" filter={`url(#${uid}_glow)`} />
          <path
            d="M36 41 C41 36 47 36 52 41"
            stroke="#7dd3fc"
            strokeWidth="3.2"
            strokeLinecap="round"
            filter={`url(#${uid}_glow)`}
          />
        </g>
      )}

      {name === "shortcuts" && (
        <g>
          <circle cx="50" cy="50" r="24" fill="#e2e8f0" opacity="0.09" />
          {/* Sculpted dark anodized mechanical keycap */}
          <rect x="17" y="18" width="66" height="66" rx="15" fill={`url(#${uid}_ti)`} />
          <rect x="21.5" y="21" width="57" height="54" rx="11" fill={`url(#${uid}_glass)`} />
          {/* Luminous pearl-white Command clover glyph */}
          <g
            stroke="#f8fafc"
            strokeWidth="4.4"
            strokeLinecap="round"
            strokeLinejoin="round"
            filter={`url(#${uid}_glow)`}
          >
            <rect x="43" y="41" width="14" height="14" rx="1" />
            <path d="M43 41 V35.5 A5.5 5.5 0 1 0 37.5 41 H43 Z" />
            <path d="M57 41 V35.5 A5.5 5.5 0 1 1 62.5 41 H57 Z" />
            <path d="M43 55 V60.5 A5.5 5.5 0 1 1 37.5 55 H43 Z" />
            <path d="M57 55 V60.5 A5.5 5.5 0 1 0 62.5 55 H57 Z" />
          </g>
        </g>
      )}
    </svg>
  );
}
