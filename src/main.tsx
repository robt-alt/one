import React from "react";
import ReactDOM, { type Root } from "react-dom/client";
import "@/i18n";
import "@/shared/styles/tokens.css";
import "@/shared/styles/app.css";
import { AppShell } from "@/app/AppShell";
import { isMacDesktopOverlay } from "@/shared/config/layout";
import { ErrorBoundary } from "@/shared/ui/ErrorBoundary";

if (isMacDesktopOverlay()) {
  document.documentElement.classList.add("platform-macos-overlay");
}

declare global {
  interface Window {
    __oneReactRoot?: Root;
  }
}

const container = document.getElementById("root") as HTMLElement;
const root = window.__oneReactRoot ?? (window.__oneReactRoot = ReactDOM.createRoot(container));

root.render(
  <React.StrictMode>
    <ErrorBoundary>
      <AppShell />
    </ErrorBoundary>
  </React.StrictMode>
);
