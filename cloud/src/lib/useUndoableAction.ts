import { useCallback } from "react";
import { useToast } from "../components/ToastProvider";

export interface UndoableOptions<T> {
  label: string;
  description?: string;
  execute: () => Promise<T>;
  undo: () => Promise<void>;
  undoSuccessLabel?: string;
  onUndoError?: (err: unknown) => void;
}

/**
 * Pure helper for executing a genuinely reversible action and exposing a
 * single-use undo callback (8s window via Toast).
 *
 * Safety boundary: NEVER attach this to irreversible operations such as
 * payments, workspace deletion, or revoking an orb_... secret key.
 */
export function createUndoExecutor(
  notify: (opts: {
    title: string;
    description?: string;
    variant: "success" | "error";
    durationMs?: number;
    action?: { label: string; onClick: () => Promise<void> };
  }) => void,
) {
  return async function runUndoable<T>(opts: UndoableOptions<T>): Promise<T> {
    const result = await opts.execute();
    let undone = false;

    notify({
      title: opts.label,
      description: opts.description,
      variant: "success",
      durationMs: 8000,
      action: {
        label: "Undo",
        onClick: async () => {
          if (undone) return;
          undone = true;
          try {
            await opts.undo();
            notify({
              title: opts.undoSuccessLabel ?? "Change reverted.",
              variant: "success",
              durationMs: 4000,
            });
          } catch (err) {
            opts.onUndoError?.(err);
            notify({
              title: err instanceof Error ? err.message : "Failed to revert change",
              variant: "error",
              durationMs: 8000,
            });
          }
        },
      },
    });

    return result;
  };
}

export function useUndoableAction() {
  const { pushToast } = useToast();

  return useCallback(
    <T>(opts: UndoableOptions<T>) => {
      const run = createUndoExecutor((t) => {
        pushToast(t);
      });
      return run(opts);
    },
    [pushToast],
  );
}
