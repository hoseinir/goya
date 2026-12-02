import React from "react";
import ReactDOM from "react-dom/client";
import "./styles.css";
import { App } from "./App";

class ErrorBoundary extends React.Component<
  { children: React.ReactNode },
  { error: string | null }
> {
  constructor(props: { children: React.ReactNode }) {
    super(props);
    this.state = { error: null };
  }
  static getDerivedStateFromError(err: any) {
    return { error: String(err?.stack || err?.message || err) };
  }
  render() {
    if (this.state.error) {
      return (
        <div
          style={{
            width: "100%",
            height: "100%",
            padding: 24,
            background: "#161822",
            color: "#f3f5fa",
            fontFamily: "monospace",
            fontSize: 12,
            direction: "ltr",
            overflow: "auto",
            whiteSpace: "pre-wrap",
          }}
        >
          <div style={{ color: "#f87171", fontWeight: 700, marginBottom: 8 }}>
            Goya UI Error:
          </div>
          {this.state.error}
        </div>
      );
    }
    return this.props.children;
  }
}

async function boot() {
  if (import.meta.env.DEV && !(window as any).__TAURI_INTERNALS__) {
    await import("../dev-mock");
  }
  ReactDOM.createRoot(document.getElementById("root")!).render(
  <React.StrictMode>
    <ErrorBoundary>
      <App />
    </ErrorBoundary>
  </React.StrictMode>
  );
}
boot();
