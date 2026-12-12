import type { ReactNode } from "react";

export function ChannelStatusBar({ title, dotClass, running, busy, startDisabled = false, onStart, onStop, children }: {
  title: ReactNode; dotClass: string; running: boolean; busy: boolean; startDisabled?: boolean;
  onStart: () => void; onStop: () => void; children?: ReactNode;
}) {
  return <div className="wb-status-hero">
    <div className="wb-status-hero-left">
      <span className={`service-status-dot ${dotClass}`} aria-hidden="true" />
      <span className="wb-status-title">{title}</span>
    </div>
    <div className="inline-actions wb-service-controls">
      {children}
      {running
        ? <button type="button" className="secondary service-stop wb-btn-sm" disabled={busy} onClick={onStop}>停止桥接</button>
        : <button type="button" className="primary wb-btn-sm" disabled={busy || startDisabled} onClick={onStart}>启动桥接</button>}
    </div>
  </div>;
}
