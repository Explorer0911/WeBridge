import { Component, type ReactNode } from "react";
import { GeminiWeb } from "./components/WeBridge";
import { WindowChrome } from "./components/WindowChrome";
import "./styles.css";

class ErrorBoundary extends Component<
  { children: ReactNode },
  { error: string | null }
> {
  state: { error: string | null } = { error: null };

  static getDerivedStateFromError(error: unknown) {
    return { error: error instanceof Error ? error.message : String(error) };
  }

  render() {
    if (this.state.error) {
      return (
        <main className="wb-main">
          <section className="wb-card">
            <h2>界面渲染异常</h2>
            <p className="wb-detail">{this.state.error}</p>
            <div className="wb-actions-top">
              <button
                className="primary"
                type="button"
                onClick={() => window.location.reload()}
              >
                重新加载界面
              </button>
            </div>
          </section>
        </main>
      );
    }
    return this.props.children;
  }
}

export function App() {
  return (
    <WindowChrome>
      <ErrorBoundary>
        <GeminiWeb />
      </ErrorBoundary>
    </WindowChrome>
  );
}
