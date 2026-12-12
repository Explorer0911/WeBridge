import type { WebBridgePage } from "./webBridgeTypes";

export function WeBridgeAppIcon({ size = 18 }: { size?: number }) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 100 100"
      fill="none"
      aria-hidden="true"
      style={{ flexShrink: 0, display: "block" }}
    >
      <defs>
        <clipPath id="wb-app-clip">
          <rect x="4" y="4" width="92" height="92" rx="22" />
        </clipPath>
        <mask id="wb-app-hole">
          <rect width="100" height="100" fill="#FFFFFF" />
          <circle cx="50.00" cy="37.33" r="3.80" fill="#000000" />
        </mask>
        <linearGradient id="wb-app-bg" x1="6" y1="6" x2="94" y2="94" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stopColor="#0EA5E9" />
          <stop offset="46%" stopColor="#2563EB" />
          <stop offset="100%" stopColor="#6D28D9" />
        </linearGradient>
        <linearGradient id="wb-app-shoulder" x1="50" y1="25" x2="50" y2="70" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stopColor="#FFFFFF" />
          <stop offset="22%" stopColor="#F6F9FF" />
          <stop offset="65%" stopColor="#D2E2FF" />
          <stop offset="100%" stopColor="#A3C2FA" />
        </linearGradient>
        <linearGradient id="wb-app-left" x1="4" y1="36" x2="36" y2="69" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stopColor="#67E8F9" />
          <stop offset="46%" stopColor="#2DD4BF" />
          <stop offset="100%" stopColor="#10B981" />
        </linearGradient>
        <linearGradient id="wb-app-right" x1="96" y1="36" x2="64" y2="69" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stopColor="#FEF08A" />
          <stop offset="46%" stopColor="#FBBF24" />
          <stop offset="100%" stopColor="#F97316" />
        </linearGradient>
        <linearGradient id="wb-app-front" x1="50" y1="29" x2="50" y2="75" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stopColor="#FFFFFF" />
          <stop offset="72%" stopColor="#F8FAFF" />
          <stop offset="100%" stopColor="#E4ECFF" />
        </linearGradient>
      </defs>
      <g clipPath="url(#wb-app-clip)">
        <rect x="4" y="4" width="92" height="92" rx="22" fill="url(#wb-app-bg)" />
        <path
          d="M3.08 25.71 L17.34 25.71 C24.42 25.71 28.10 29.39 29.76 36.66 C32.06 46.78 34.82 57.36 37.12 67.02 L27.92 67.30 C25.16 55.06 22.03 43.56 20.38 36.66 C19.64 33.44 17.62 32.52 14.58 32.52 L3.08 32.52 Z"
          fill="url(#wb-app-shoulder)"
        />
        <path
          d="M96.92 25.71 L82.66 25.71 C75.58 25.71 71.90 29.39 70.24 36.66 C67.94 46.78 65.18 57.36 62.88 67.02 L72.08 67.30 C74.84 55.06 77.97 43.56 79.62 36.66 C80.36 33.44 82.38 32.52 85.42 32.52 L96.92 32.52 Z"
          fill="url(#wb-app-shoulder)"
        />
        <path
          d="M3.08 35.56 C14.58 36.11 24.42 38.96 30.50 46.14 C33.90 50.46 36.66 56.44 38.50 64.26 L26.63 67.94 C24.98 59.20 23.14 50.46 20.56 45.40 C17.43 41.26 12.46 39.51 3.08 38.96 Z"
          fill="url(#wb-app-left)"
        />
        <path
          d="M96.92 35.56 C85.42 36.11 75.58 38.96 69.50 46.14 C66.10 50.46 63.34 56.44 61.50 64.26 L73.37 67.94 C75.02 59.20 76.86 50.46 79.44 45.40 C82.57 41.26 87.54 39.51 96.92 38.96 Z"
          fill="url(#wb-app-right)"
        />
        <g mask="url(#wb-app-hole)">
          <path
            d="M42.55 41.90 C36.94 53.31 32.15 63.06 30.86 65.46 C29.39 67.85 27.55 68.12 26.63 67.66 C26.82 71.71 29.67 74.20 33.44 74.20 C36.57 74.20 38.50 72.36 39.97 69.32 C43.38 62.42 46.78 55.52 50.00 48.95 L50.00 40.34 L42.55 41.90 Z"
            fill="url(#wb-app-front)"
          />
          <path
            d="M57.45 41.90 C63.06 53.31 67.85 63.06 69.14 65.46 C70.61 67.85 72.45 68.12 73.37 67.66 C73.18 71.71 70.33 74.20 66.56 74.20 C63.43 74.20 61.50 72.36 60.03 69.32 C56.62 62.42 53.22 55.52 50.00 48.95 L50.00 40.34 L57.45 41.90 Z"
            fill="url(#wb-app-front)"
          />
          <circle cx="50.00" cy="37.33" r="8.02" fill="url(#wb-app-front)" />
        </g>
      </g>
    </svg>
  );
}

const channelBrandAssets = {
  web: new URL("../../assets/icons/gemini-web.png", import.meta.url).href,
  aistudio: new URL("../../assets/icons/ai-studio.png", import.meta.url).href,
  deepseek: new URL("../../assets/icons/deepseek.svg", import.meta.url).href,
  gpt: new URL("../../assets/icons/chatgpt.svg", import.meta.url).href,
};

export function ChannelPageIcon({
  page,
  connected,
  connecting = false,
}: {
  page: WebBridgePage | "gpt";
  connected: boolean;
  connecting?: boolean;
}) {
  const url = channelBrandAssets[page];
  const mask = 'url("' + url + '")';
  const state = connected ? "connected" : connecting ? "connecting" : "offline";
  return (
    <span className="wb-page-icon" data-state={state} aria-hidden="true">
      {connected ? (
        <img src={url} width={18} height={18} alt="" />
      ) : (
        <span className="wb-page-icon-muted" style={{ WebkitMaskImage: mask, maskImage: mask }} />
      )}
    </span>
  );
}
