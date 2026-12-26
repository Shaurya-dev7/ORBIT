import { describe, expect, it, vi } from "vitest";
import { createUndoExecutor } from "../src/lib/useUndoableAction";

describe("useUndoableAction / createUndoExecutor", () => {
  it("executes reversible action, emits toast with Undo button, and executes undo once", async () => {
    let state = false;
    const toasts: Array<{
      title: string;
      variant: "success" | "error";
      durationMs?: number;
      action?: { label: string; onClick: () => Promise<void> };
    }> = [];

    const runUndoable = createUndoExecutor((t) => {
      toasts.push(t);
    });

    await runUndoable({
      label: "India DPDP PII Shield enabled",
      execute: async () => {
        state = true;
      },
      undo: async () => {
        state = false;
      },
      undoSuccessLabel: "PII Shield setting reverted.",
    });

    expect(state).toBe(true);
    expect(toasts).toHaveLength(1);
    expect(toasts[0]?.title).toBe("India DPDP PII Shield enabled");
    expect(toasts[0]?.durationMs).toBe(8000);
    expect(toasts[0]?.action?.label).toBe("Undo");

    await toasts[0]?.action?.onClick();
    expect(state).toBe(false);
    expect(toasts).toHaveLength(2);
    expect(toasts[1]?.title).toBe("PII Shield setting reverted.");

    // Clicking Undo a second time is a safe no-op
    await toasts[0]?.action?.onClick();
    expect(toasts).toHaveLength(2);
  });

  it("surfaces an error toast if undo fails", async () => {
    const notify = vi.fn();
    const runUndoable = createUndoExecutor(notify);

    await runUndoable({
      label: "Changed setting",
      execute: async () => "ok",
      undo: async () => {
        throw new Error("Network timeout");
      },
    });

    const firstToast = notify.mock.calls[0]?.[0] as {
      action?: { onClick: () => Promise<void> };
    };
    await firstToast.action?.onClick();

    expect(notify).toHaveBeenCalledTimes(2);
    expect(notify.mock.calls[1]?.[0]).toMatchObject({
      title: "Network timeout",
      variant: "error",
    });
  });
});
