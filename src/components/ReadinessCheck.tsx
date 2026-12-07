import type { ReactNode } from "react";

export type Readiness = "pending" | "checking" | "ready" | "action_needed" | "error";

const readinessText: Record<Readiness, string> = {
  pending: "等待检查", checking: "正在检查", ready: "已通过", action_needed: "待操作", error: "需要处理",
};
const readinessDot: Record<Readiness, string> = {
  pending: "status-unknown", checking: "status-starting", ready: "status-ready",
  action_needed: "status-starting", error: "status-fault",
};

export function ReadinessCheck({ label, status, action }: { label: string; status: Readiness; action?: ReactNode }) {
  return (
    <div className="readiness-row">
      <span className={"service-status-dot " + readinessDot[status]} aria-hidden="true" />
      <span>{label}</span>
      <span className="readiness-state">{readinessText[status]}</span>
      {action}
    </div>
  );
}
