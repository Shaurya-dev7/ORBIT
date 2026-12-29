import { StrictMode, Suspense } from "react";
import { createRoot } from "react-dom/client";
import "./index.css";
import App from "./App";
import { AppErrorBoundary } from "./components/AppErrorBoundary";
import { ToastProvider } from "./components/ToastProvider";
import { installGlobalErrorHandlers } from "./lib/errorTracking";

installGlobalErrorHandlers();

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <AppErrorBoundary>
      <ToastProvider>
        <Suspense fallback={<div style={{ minHeight: "100svh", background: "var(--bg-inset)" }} />}>
          <App />
        </Suspense>
      </ToastProvider>
    </AppErrorBoundary>
  </StrictMode>,
);
