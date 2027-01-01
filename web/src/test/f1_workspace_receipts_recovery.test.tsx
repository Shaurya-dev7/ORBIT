import { describe, expect, it } from "vitest";
import { fireEvent, render, screen } from "@testing-library/react";
import { StatusBadge } from "../components/StatusBadge";
import { ReceiptInspectorDrawer } from "../components/ReceiptInspectorDrawer";
import { RecoveryReplayDrawer } from "../components/RecoveryReplayDrawer";
import type { ReceiptRecordDto, RecoveryPreviewDto } from "../api/types";

const BASE_RECEIPT: ReceiptRecordDto = {
  receipt_id: "rcpt-1",
  task_id: "task-1",
  envelope: {
    schema_version: "orbit.receipt.v1",
    signer_kid: "kid-1",
    signer_seq: 4,
    signature_hex: "aa".repeat(64),
    payload: {
      receipt_id: "rcpt-1",
      signer_trust_tier: "local_dev",
      sandbox_enforcement_tier: "unenforced_dev",
      base_tree_sha: "111111111111",
      post_tree_sha: "222222222222",
    },
  },
};

describe("F1 Web Ops Console components", () => {
  it("renders CONFLICTED and QUARANTINED status badges", () => {
    const { rerender } = render(<StatusBadge status="conflicted" />);
    expect(screen.getByText(/conflicted/i)).toBeInTheDocument();

    rerender(<StatusBadge status="quarantined" />);
    expect(screen.getByText(/quarantined/i)).toBeInTheDocument();
  });

  it("renders VERIFIED, KEY_REVOKED, TAMPERED states and dev trust warnings in ReceiptInspectorDrawer", () => {
    const { rerender } = render(
      <ReceiptInspectorDrawer
        open
        onClose={() => undefined}
        receipt={{
          ...BASE_RECEIPT,
          verification: { valid: true, status: "verified", detail: "ok" },
        }}
      />,
    );
    expect(screen.getByText("VERIFIED")).toBeInTheDocument();
    expect(screen.getByText(/Dev Trust Warning/i)).toBeInTheDocument();
    expect(screen.getAllByText(/local_dev/i).length).toBeGreaterThanOrEqual(1);
    expect(screen.getAllByText(/unenforced_dev/i).length).toBeGreaterThanOrEqual(1);

    rerender(
      <ReceiptInspectorDrawer
        open
        onClose={() => undefined}
        receipt={{
          ...BASE_RECEIPT,
          verification: { valid: false, status: "key_revoked", detail: "revoked" },
        }}
      />,
    );
    expect(screen.getByText("KEY_REVOKED")).toBeInTheDocument();

    rerender(
      <ReceiptInspectorDrawer
        open
        onClose={() => undefined}
        receipt={{
          ...BASE_RECEIPT,
          verification: { valid: false, status: "tampered", detail: "bad sig" },
        }}
      />,
    );
    expect(screen.getByText("TAMPERED")).toBeInTheDocument();
  });

  it("blocks Execute Revert on irreversible effects until local_workspace_only + ack are enabled, and shows sibling conflict IDs", () => {
    const preview: RecoveryPreviewDto = {
      target_task_id: "task-a",
      workspace_id: "ws-1",
      scope: "full",
      status: "blocked_irreversible",
      file_actions: [
        {
          action: "dependency_conflict",
          rel_path: "src/shared.rs",
          conflicting_task_ids: ["task-sibling-99"],
        },
      ],
      saga_compensations: [],
      irreversible_effects: [
        {
          effect_id: "eff-1",
          capability: "mail:send",
          status: "OUTCOME_UNKNOWN",
        },
      ],
    };

    render(
      <RecoveryReplayDrawer
        open
        onClose={() => undefined}
        taskId="task-a"
        workspaceId="ws-1"
        initialPreview={preview}
      />,
    );

    expect(screen.getByText(/Irreversible External Effects Detected/i)).toBeInTheDocument();
    expect(screen.getByText(/task-sibling-99/i)).toBeInTheDocument();

    const execBtn = screen.getByRole("button", { name: /Execute Revert/i });
    expect(execBtn).toBeDisabled();

    // Check acknowledgment checkbox -> button enables because initial scope defaults to local_workspace_only
    const ackCheckbox = screen.getByRole("checkbox", {
      name: /I acknowledge external side effects will remain untouched/i,
    });
    fireEvent.click(ackCheckbox);
    expect(execBtn).toBeEnabled();

    // Switching back to full scope re-disables Execute Revert
    const scopeSelect = screen.getByRole("combobox");
    fireEvent.change(scopeSelect, { target: { value: "full" } });
    expect(execBtn).toBeDisabled();
  });
});
