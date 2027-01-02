import { describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { MemoryRouter } from "react-router-dom";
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
    expect(screen.getByRole("dialog")).toHaveAttribute("aria-modal", "true");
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

  it("supports Escape dismissal, copy feedback, and resets state when switching receipt", async () => {
    const onClose = vi.fn();
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText },
    });

    const { rerender } = render(
      <ReceiptInspectorDrawer
        open
        onClose={onClose}
        receipt={{
          ...BASE_RECEIPT,
          verification: { valid: true, status: "verified", detail: "ok" },
        }}
      />,
    );

    fireEvent.click(screen.getByRole("button", { name: "Copy base_tree_sha" }));
    await waitFor(() => {
      expect(writeText).toHaveBeenCalledWith("111111111111");
      expect(screen.getByText("Hash copied to clipboard")).toBeInTheDocument();
    });

    rerender(
      <ReceiptInspectorDrawer
        open
        onClose={onClose}
        receipt={{
          ...BASE_RECEIPT,
          receipt_id: "rcpt-2",
          verification: { valid: false, status: "tampered", detail: "bad sig" },
        }}
      />,
    );

    expect(screen.getByText("TAMPERED")).toBeInTheDocument();
    expect(screen.queryByText("Hash copied to clipboard")).not.toBeInTheDocument();

    fireEvent.keyDown(window, { key: "Escape" });
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("blocks Execute Revert on irreversible effects until local_workspace_only + ack are enabled, shows sibling conflict link, Escape, and resets on task switch", () => {
    const onClose = vi.fn();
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

    const { rerender } = render(
      <MemoryRouter>
        <RecoveryReplayDrawer
          open
          onClose={onClose}
          taskId="task-a"
          workspaceId="ws-1"
          initialPreview={preview}
        />
      </MemoryRouter>,
    );

    expect(screen.getByRole("dialog")).toHaveAttribute("aria-modal", "true");
    expect(screen.getByText(/Irreversible External Effects Detected/i)).toBeInTheDocument();
    const siblingLink = screen.getByRole("link", { name: /task-sibling-99/i });
    expect(siblingLink).toHaveAttribute("href", "/tasks/task-sibling-99");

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

    // Switching taskId resets ack checkbox back to unchecked
    rerender(
      <MemoryRouter>
        <RecoveryReplayDrawer
          open
          onClose={onClose}
          taskId="task-b"
          workspaceId="ws-1"
          initialPreview={{ ...preview, target_task_id: "task-b" }}
        />
      </MemoryRouter>,
    );
    expect(
      screen.getByRole("checkbox", {
        name: /I acknowledge external side effects will remain untouched/i,
      }),
    ).not.toBeChecked();

    fireEvent.keyDown(window, { key: "Escape" });
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("maps nested worker metadata, action outcomes, auto-verifies receipt, and auto-previews recovery without trailing empty brackets", async () => {
    const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.includes("/verify")) {
        return new Response(
          JSON.stringify({
            result: { valid: true, status: "verified", detail: "sig ok" },
          }),
          { status: 200, headers: { "content-type": "application/json" } },
        );
      }
      if (url.includes("/recover/preview")) {
        return new Response(
          JSON.stringify({
            preview: {
              target_task_id: "task-auto",
              workspace_id: "ws-auto",
              scope: "local_workspace_only",
              status: "blocked_irreversible",
              file_actions: [],
              saga_compensations: [],
              irreversible_effects: [
                {
                  effect_id: "eff-auto-1",
                  capability: "net.egress:localhost",
                  status: "",
                },
              ],
            },
          }),
          { status: 200, headers: { "content-type": "application/json" } },
        );
      }
      return new Response("{}", { status: 200 });
    });
    vi.stubGlobal("fetch", fetchMock);

    render(
      <ReceiptInspectorDrawer
        open
        onClose={() => undefined}
        receipt={{
          receipt_id: "rcpt-auto",
          task_id: "task-auto",
          envelope: {
            schema_version: "orbit.receipt.v1",
            signer_kid: "kid-auto",
            signer_seq: 9,
            signature_hex: "bb".repeat(64),
            payload: {
              worker: { worker_id: "wrk-nested-7", attempt_epoch: 3 },
            },
          },
        }}
        outcomes={[
          {
            outcome_id: "out-1",
            reversibility_class: "local_workspace",
            ...({
              action_class: "fs.write",
              verification_status: "verified_pass",
            } as Record<string, unknown>),
          },
        ]}
      />,
    );

    expect(screen.getByText("wrk-nested-7")).toBeInTheDocument();
    expect(screen.getByText("3")).toBeInTheDocument();
    expect(screen.getByText("fs.write")).toBeInTheDocument();
    expect(screen.getByText("verified_pass")).toBeInTheDocument();

    await waitFor(() => {
      expect(screen.getByText("VERIFIED")).toBeInTheDocument();
    });

    render(
      <MemoryRouter>
        <RecoveryReplayDrawer
          open
          onClose={() => undefined}
          taskId="task-auto"
          workspaceId="ws-auto"
        />
      </MemoryRouter>,
    );

    await waitFor(() => {
      expect(screen.getByText("net.egress:localhost")).toBeInTheDocument();
    });
    expect(screen.queryByText(/net\.egress:localhost \[\]/)).not.toBeInTheDocument();
    vi.unstubAllGlobals();
  });
});
