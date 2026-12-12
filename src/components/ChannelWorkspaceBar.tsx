import { shortPermissionLabels, type PermissionLevel } from "./webBridgeTypes";

export function ChannelWorkspaceBar({
  folder, permission, autoStart, shellEnabled, busy, onPermission, onAutoStart, onShell, onOpenProjects,
}: {
  folder: string;
  permission: PermissionLevel;
  autoStart: boolean;
  shellEnabled: boolean;
  busy: boolean;
  onPermission: (permission: PermissionLevel) => void;
  onAutoStart: (enabled: boolean) => void;
  onShell: (enabled: boolean) => void;
  onOpenProjects: () => void;
}) {
  const folderPath = folder.replace(/[\\/]+$/, "") || folder;
  const parentEnd = Math.max(folderPath.lastIndexOf("\\"), folderPath.lastIndexOf("/")) + 1;
  const parent = folderPath.slice(0, parentEnd);
  const project = folderPath.slice(parentEnd) || folderPath;
  const cycle = () => {
    const order: PermissionLevel[] = ["readOnly", "approval", "autoRead", "directReadWrite"];
    onPermission(order[(order.indexOf(permission) + 1) % order.length]);
  };
  const label = shortPermissionLabels[permission];
  return (
    <section className="wb-workspace-bar" aria-label="工作目录">
      <div className="wb-workspace-badges" role="group" aria-label="当前策略">
        <button type="button" disabled={busy}
          className={"wb-workspace-badge" + (permission === "approval" ? "" : " wb-badge-info")}
          aria-label={`当前权限：${label}，点击切换`}
          title={`当前权限：${label}（点击循环切换：只读 / 读写审批 / 仅写审批 / 直接读写）`}
          onClick={cycle}>{label}</button>
        <button type="button" disabled={busy}
          className={"wb-workspace-badge wb-badge-toggle" + (autoStart ? " is-on" : "")}
          aria-pressed={autoStart} aria-label={autoStart ? "自动桥接：开" : "自动桥接：关"}
          title={autoStart ? "自动桥接：开" : "自动桥接：关"} onClick={() => onAutoStart(!autoStart)}>自动桥接</button>
        <button type="button" disabled={busy || permission === "readOnly"}
          className={"wb-workspace-badge wb-badge-toggle" + (shellEnabled ? " is-on wb-badge-warning" : "")}
          aria-pressed={shellEnabled} aria-label={shellEnabled ? "启用Shell：开" : "启用Shell：关"}
          title={permission === "readOnly" ? "只读模式下不可启用 Shell" : shellEnabled ? "启用Shell：开" : "启用Shell：关"}
          onClick={() => onShell(!shellEnabled)}>启用Shell</button>
      </div>
      <div className="wb-workspace-directory">
        <strong className="wb-workspace-heading">工作目录</strong>
        {folder ? <span className="wb-workspace-path" title={folder} aria-label={folder}>
          {parent && <span className="wb-workspace-parent" dir="rtl"><bdi dir="ltr">{parent}</bdi></span>}
          <strong className="wb-workspace-project">{project}</strong>
        </span> : <span className="wb-workspace-path wb-muted">尚未选择工作目录</span>}
        <button type="button" className="ghost wb-workspace-switch" aria-label="切换 工作目录"
          disabled={busy} onClick={onOpenProjects}>切换</button>
      </div>
    </section>
  );
}
