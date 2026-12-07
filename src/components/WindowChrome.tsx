import { isTauri } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { useEffect, useState, type MouseEvent, type PropsWithChildren } from "react";
import { APP_NAME } from "../appModel";
import { WeBridgeAppIcon } from "./BrandIcons";

export function WindowChrome({ children }: PropsWithChildren) {
  const [maximized, setMaximized] = useState(false);

  useEffect(() => {
    if (!isTauri()) return;
    const window = getCurrentWindow();
    let live = true;
    let latest = 0;
    let unlisten: (() => void) | undefined;

    function update() {
      const request = ++latest;
      void window.isMaximized().then((value) => {
        if (live && request === latest) setMaximized(value);
      }).catch(() => undefined);
    }

    void window.onResized(update).then((dispose) => {
      if (!live) {
        dispose();
        return;
      }
      unlisten = dispose;
      update();
    }).catch(update);
    return () => {
      live = false;
      unlisten?.();
    };
  }, []);

  const startDrag = (event: MouseEvent<HTMLElement>) => {
    if (event.button !== 0) return;
    void getCurrentWindow().startDragging();
  };

  const stopDrag = (event: MouseEvent<HTMLButtonElement>) => {
    event.stopPropagation();
  };

  return (
    <div className="window-chrome" data-maximized={maximized ? "true" : undefined}>
      <header className="window-titlebar" onMouseDown={startDrag}>
        <span
          className="window-title"
          style={{ display: "inline-flex", alignItems: "center", gap: 7 }}
        >
          <WeBridgeAppIcon size={18} />
          {APP_NAME}
        </span>
        <div className="window-titlebar-right" style={{ display: "flex", alignItems: "center", gap: 6, height: "100%" }}>
          <div id="wb-titlebar-actions" className="wb-titlebar-slot" />
          <div className="window-controls" aria-label="窗口控制">
          <button
            type="button"
            className="window-control"
            aria-label="最小化"
            onMouseDown={stopDrag}
            onClick={() => void getCurrentWindow().minimize()}
          >
            <span aria-hidden="true">−</span>
          </button>
          <button
            type="button"
            className="window-control window-close"
            aria-label="关闭"
            onMouseDown={stopDrag}
            onClick={() => void getCurrentWindow().close()}
          >
            <span aria-hidden="true">×</span>
          </button>
        </div>
        </div>
      </header>
      <div className="window-content">{children}</div>
    </div>
  );
}