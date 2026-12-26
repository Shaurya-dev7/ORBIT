import React, {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { AlertCircle, CheckCircle2, Info, AlertTriangle, X } from "lucide-react";

export type ToastVariant = "success" | "error" | "warning" | "info";

export interface ToastAction {
  label: string;
  onClick: () => void | Promise<void>;
}

export interface ToastOptions {
  title: string;
  description?: string;
  variant?: ToastVariant;
  durationMs?: number;
  action?: ToastAction;
}

interface ToastItem extends Required<Pick<ToastOptions, "title" | "variant">> {
  id: string;
  description?: string;
  durationMs: number;
  action?: ToastAction;
  paused: boolean;
}

interface ToastContextValue {
  pushToast: (opts: ToastOptions) => string;
  dismissToast: (id: string) => void;
  clearToasts: () => void;
}

const ToastContext = createContext<ToastContextValue | null>(null);

const MAX_VISIBLE_TOASTS = 3;

export function ToastProvider({ children }: { children: React.ReactNode }) {
  const [toasts, setToasts] = useState<ToastItem[]>([]);
  const timersRef = useRef<Map<string, ReturnType<typeof setTimeout>>>(new Map());
  const seqRef = useRef(0);

  const dismissToast = useCallback((id: string) => {
    const existing = timersRef.current.get(id);
    if (existing) {
      clearTimeout(existing);
      timersRef.current.delete(id);
    }
    setToasts((prev) => prev.filter((t) => t.id !== id));
  }, []);

  const clearToasts = useCallback(() => {
    for (const timer of timersRef.current.values()) {
      clearTimeout(timer);
    }
    timersRef.current.clear();
    setToasts([]);
  }, []);

  const scheduleDismiss = useCallback(
    (id: string, durationMs: number) => {
      const existing = timersRef.current.get(id);
      if (existing) {
        clearTimeout(existing);
        timersRef.current.delete(id);
      }
      if (durationMs <= 0) return;
      const timer = setTimeout(() => {
        timersRef.current.delete(id);
        setToasts((prev) => prev.filter((t) => t.id !== id));
      }, durationMs);
      timersRef.current.set(id, timer);
    },
    [],
  );

  const pushToast = useCallback(
    (opts: ToastOptions): string => {
      seqRef.current += 1;
      const id = `orbit_toast_${Date.now()}_${seqRef.current}`;
      const variant: ToastVariant = opts.variant ?? "info";
      const defaultDuration = opts.action ? 8000 : variant === "error" ? 8000 : 5000;
      const durationMs = opts.durationMs ?? defaultDuration;

      const item: ToastItem = {
        id,
        title: opts.title,
        description: opts.description,
        variant,
        durationMs,
        action: opts.action,
        paused: false,
      };

      setToasts((prev) => {
        const next = [...prev, item];
        if (next.length > MAX_VISIBLE_TOASTS) {
          const evicted = next.slice(0, next.length - MAX_VISIBLE_TOASTS);
          for (const e of evicted) {
            const t = timersRef.current.get(e.id);
            if (t) {
              clearTimeout(t);
              timersRef.current.delete(e.id);
            }
          }
          return next.slice(-MAX_VISIBLE_TOASTS);
        }
        return next;
      });

      scheduleDismiss(id, durationMs);
      return id;
    },
    [scheduleDismiss],
  );

  const setPaused = useCallback(
    (id: string, paused: boolean) => {
      setToasts((prev) =>
        prev.map((t) => {
          if (t.id !== id) return t;
          if (paused) {
            const existing = timersRef.current.get(id);
            if (existing) {
              clearTimeout(existing);
              timersRef.current.delete(id);
            }
          } else {
            scheduleDismiss(id, t.durationMs);
          }
          return { ...t, paused };
        }),
      );
    },
    [scheduleDismiss],
  );

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      setToasts((prev) => {
        if (prev.length === 0) return prev;
        const latest = prev[prev.length - 1];
        const timer = timersRef.current.get(latest.id);
        if (timer) {
          clearTimeout(timer);
          timersRef.current.delete(latest.id);
        }
        return prev.slice(0, -1);
      });
    };
    window.addEventListener("keydown", onKeyDown);
    return () => {
      window.removeEventListener("keydown", onKeyDown);
      for (const timer of timersRef.current.values()) {
        clearTimeout(timer);
      }
      timersRef.current.clear();
    };
  }, []);

  const value = useMemo<ToastContextValue>(
    () => ({ pushToast, dismissToast, clearToasts }),
    [pushToast, dismissToast, clearToasts],
  );

  return (
    <ToastContext.Provider value={value}>
      {children}
      <div
        className="orbit-toast-stack"
        aria-live="polite"
        aria-relevant="additions text"
      >
        {toasts.map((t) => {
          const Icon =
            t.variant === "success"
              ? CheckCircle2
              : t.variant === "error"
                ? AlertCircle
                : t.variant === "warning"
                  ? AlertTriangle
                  : Info;
          return (
            <div
              key={t.id}
              role={t.variant === "error" ? "alert" : "status"}
              className={`orbit-toast orbit-toast-${t.variant}`}
              onMouseEnter={() => setPaused(t.id, true)}
              onMouseLeave={() => setPaused(t.id, false)}
              onFocus={() => setPaused(t.id, true)}
              onBlur={() => setPaused(t.id, false)}
            >
              <Icon size={16} className="orbit-toast-icon" aria-hidden="true" />
              <div className="orbit-toast-body">
                <div className="orbit-toast-title">{t.title}</div>
                {t.description ? (
                  <div className="orbit-toast-desc">{t.description}</div>
                ) : null}
              </div>
              {t.action ? (
                <button
                  type="button"
                  className="orbit-toast-undo"
                  onClick={() => {
                    const fn = t.action?.onClick;
                    dismissToast(t.id);
                    if (fn) void fn();
                  }}
                >
                  {t.action.label}
                </button>
              ) : null}
              <button
                type="button"
                className="orbit-toast-close"
                aria-label={`Dismiss notification: ${t.title}`}
                onClick={() => dismissToast(t.id)}
              >
                <X size={14} aria-hidden="true" />
              </button>
            </div>
          );
        })}
      </div>
    </ToastContext.Provider>
  );
}

const NOOP_TOAST: ToastContextValue = {
  pushToast: () => "",
  dismissToast: () => undefined,
  clearToasts: () => undefined,
};

export function useToast(): ToastContextValue {
  const ctx = useContext(ToastContext);
  return ctx ?? NOOP_TOAST;
}
