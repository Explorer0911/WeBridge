import { useState } from "react";
import { presetTemplates, splitPresetArgs, surfaceThemeLabels, shortPermissionLabels, type PresetCommand, type SurfaceTheme, type PermissionLevel } from "./webBridgeTypes";

export function PresetCommandsSection({
  presets,
  busy,
  onSavePresets,
}: {
  presets: PresetCommand[];
  busy: boolean;
  onSavePresets: (next: PresetCommand[]) => void;
}) {
  const [presetName, setPresetName] = useState("");
  const [presetCommand, setPresetCommand] = useState("");
  const [presetArgsText, setPresetArgsText] = useState("");
  const [presetDesc, setPresetDesc] = useState("");

  return (
    <section className="wb-setting-group">
      <div className="wb-setting-title">预设命令白名单（{presets.length}）</div>
      {presets.length > 0 && (
        <div className="wb-client-list" style={{ marginBottom: 8 }}>
          {presets.map((preset) => (
            <div className="wb-client-row" key={preset.name}>
              <div>
                <strong>{preset.name}</strong>
                <div className="wb-muted wb-small">
                  <code>{[preset.command, ...preset.args].join(" ")}</code>
                  {preset.description ? ` · ${preset.description}` : ""}
                </div>
              </div>
              <button
                className="secondary wb-mini-btn"
                type="button"
                disabled={busy}
                onClick={() =>
                  onSavePresets(
                    presets.filter(
                      (item) => item.name.toLowerCase() !== preset.name.toLowerCase(),
                    ),
                  )
                }
              >
                删除
              </button>
            </div>
          ))}
        </div>
      )}

      <div className="wb-recent-row" style={{ marginTop: 0, marginBottom: 8 }}>
        {presetTemplates.map((tpl) => {
          const exists = presets.some(
            (item) => item.name.toLowerCase() === tpl.name.toLowerCase(),
          );
          return (
            <button
              key={tpl.name}
              type="button"
              className="wb-recent-chip"
              disabled={busy || exists}
              title={[tpl.command, ...tpl.args].join(" ")}
              onClick={() => onSavePresets([...presets, tpl])}
            >
              + {tpl.name}
            </button>
          );
        })}
      </div>

      <div className="wb-preset-grid">
        <input
          type="text"
          value={presetName}
          placeholder="预设名称（如 unit-test）"
          onChange={(event) => setPresetName(event.target.value)}
        />
        <input
          type="text"
          value={presetCommand}
          placeholder="可执行程序（如 cargo / npm）"
          onChange={(event) => setPresetCommand(event.target.value)}
        />
        <input
          type="text"
          value={presetArgsText}
          placeholder="参数（空格分隔）"
          onChange={(event) => setPresetArgsText(event.target.value)}
        />
        <input
          type="text"
          value={presetDesc}
          placeholder="说明（可选）"
          onChange={(event) => setPresetDesc(event.target.value)}
        />
        <div className="wb-preset-grid-actions">
          <button
            className="secondary wb-btn-sm"
            type="button"
            disabled={busy || !presetName.trim() || !presetCommand.trim()}
            onClick={() => {
              const nextItem: PresetCommand = {
                name: presetName.trim(),
                command: presetCommand.trim(),
                args: splitPresetArgs(presetArgsText),
                description: presetDesc.trim(),
              };
              onSavePresets([...presets, nextItem]);
              setPresetName("");
              setPresetCommand("");
              setPresetArgsText("");
              setPresetDesc("");
            }}
          >
            添加预设
          </button>
        </div>
      </div>
    </section>
  );
}

export function SettingsToggle({
  label,
  checked,
  disabled,
  title,
  onChange,
}: {
  label: string;
  checked: boolean;
  disabled: boolean;
  title?: string;
  onChange: (checked: boolean) => void;
}) {
  return (
    <label className="wb-toggle-row" title={title}>
      <span>{label}</span>
      <input
        type="checkbox"
        role="switch"
        className="wb-toggle"
        checked={checked}
        disabled={disabled}
        onChange={(event) => onChange(event.target.checked)}
      />
    </label>
  );
}


export function ThemeSection({ theme, busy, onChange }: { theme: SurfaceTheme; busy: boolean; onChange: (theme: SurfaceTheme) => void }) {
  return <section className="wb-setting-group">
    <div className="wb-setting-title">背景主题</div>
    <div className="wb-segmented" role="radiogroup" aria-label="背景主题">
      {(["default", "crystal", "alabaster"] as const).map((item) =>
        <button key={item} type="button" role="radio" aria-checked={theme === item} disabled={busy}
          className={`wb-seg-btn ${theme === item ? "selected" : ""}`} onClick={() => onChange(item)}>{surfaceThemeLabels[item]}</button>)}
    </div>
  </section>;
}

export function PolicySection({ permission, shellEnabled, shellAutoApprove, autoStart, busy, onPermission, onShell, onShellAutoApprove, onAutoStart, shared }: {
  permission: PermissionLevel; shellEnabled: boolean; shellAutoApprove: boolean; autoStart: boolean; busy: boolean;
  onPermission: (value: PermissionLevel) => void; onShell: (value: boolean) => void;
  onShellAutoApprove: (value: boolean) => void; onAutoStart: (value: boolean) => void;
  shared?: { allowListFiles: boolean; wakeOnApproval: boolean; onAllowListFiles?: (value: boolean) => void; onWakeOnApproval?: (value: boolean) => void };
}) {
  const allowed = shellEnabled && permission === "directReadWrite";
  return <>
    <section className="wb-setting-group">
      <div className="wb-setting-title">权限模式</div>
      <div className="wb-segmented wb-segmented-4" role="radiogroup" aria-label="权限模式">
        {(["readOnly", "approval", "autoRead", "directReadWrite"] as const).map((item) =>
          <button key={item} type="button" role="radio" aria-checked={permission === item} disabled={busy}
            className={`wb-seg-btn ${permission === item ? "selected" : ""}`} onClick={() => onPermission(item)}>{shortPermissionLabels[item]}</button>)}
      </div>
    </section>
    <section className="wb-setting-group">
      <SettingsToggle label="启用命令行" checked={shellEnabled && permission !== "readOnly"} disabled={busy || permission === "readOnly"} onChange={onShell}
        title={permission === "readOnly" ? "只读模式下不可启用命令行" : undefined} />
      <SettingsToggle label="命令行免审批" checked={allowed && shellAutoApprove} disabled={busy || !allowed}
        title={!shellEnabled ? "需先开启“启用命令行”" : permission !== "directReadWrite" ? "需将权限模式切换为“直接读写”后才可开启" : "开启后 PowerShell 命令将直接执行，不再逐条弹窗审批"} onChange={onShellAutoApprove} />
      <SettingsToggle label="启动时自动连接" checked={autoStart} disabled={busy} onChange={onAutoStart} />
      {shared && <>
        <SettingsToggle label="允许列出文件名" checked={shared.allowListFiles} disabled={busy || !shared.onAllowListFiles} onChange={(value) => shared.onAllowListFiles?.(value)} />
        <SettingsToggle label="审批时自动弹窗" checked={shared.wakeOnApproval} disabled={busy || !shared.onWakeOnApproval} onChange={(value) => shared.onWakeOnApproval?.(value)} />
      </>}
    </section>
  </>;
}
