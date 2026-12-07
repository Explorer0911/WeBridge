import { useEffect, useRef, useState } from "react";
import {
  formatLogTime,
  parseActivityLog,
  type BridgeChannel,
  type LogEntry,
} from "./webBridgeTypes";

export function ActivityLogRow({ log }: { log: LogEntry; channel: BridgeChannel }) {
  const [copied, setCopied] = useState(false);
  const timerRef = useRef<number | null>(null);
  const parsed = parseActivityLog(log.message);

  useEffect(() => {
    return () => {
      if (timerRef.current !== null) window.clearTimeout(timerRef.current);
    };
  }, []);

  async function copyLogMessage() {
    try {
      await navigator.clipboard.writeText(log.message);
      if (timerRef.current !== null) window.clearTimeout(timerRef.current);
      setCopied(true);
      timerRef.current = window.setTimeout(() => {
        setCopied(false);
        timerRef.current = null;
      }, 1600);
    } catch {
      // Clipboard may be unavailable in restricted contexts.
    }
  }

  return (
    <details className="wb-activity-event">
      <summary className="wb-activity-row">
        <time className="wb-act-time">{formatLogTime(log.tsMs)}</time>
        <span className="wb-act-kind">{parsed.action}</span>
        <code className="wb-act-detail">{parsed.detail}</code>
        <span
          className={"wb-act-outcome wb-act-" + parsed.outcome}
          data-running={parsed.statusLabel === "运行中" ? "" : undefined}
        >
          {parsed.statusLabel}
        </span>
      </summary>
      <div className="wb-activity-detail">
        <pre>{log.message}</pre>
        <div className="wb-activity-detail-actions">
          <button
            type="button"
            className="secondary wb-mini-btn"
            onClick={() => void copyLogMessage()}
          >
            {copied ? "已复制" : "复制详情"}
          </button>
        </div>
      </div>
    </details>
  );
}
