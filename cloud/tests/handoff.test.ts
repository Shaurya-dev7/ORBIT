import { describe, expect, it } from "vitest";
import { parseHandoffSearch } from "../src/lib/handoff";

describe("Cross-Site Handoff Contract (site/ -> cloud/)", () => {
  it("parses valid credit pack handoff params cleanly", () => {
    const parsed = parseHandoffSearch("?intent=credits&pack=8000&currency=INR&from=site");
    expect(parsed).toEqual({
      intent: "credits",
      pack: 8000,
      currency: "INR",
      from: "site",
    });
  });

  it("maps workspace=org to organization onboarding intent", () => {
    const parsed = parseHandoffSearch("?intent=signup&workspace=org&from=site");
    expect(parsed).toEqual({
      intent: "signup",
      workspace: "organization",
      from: "site",
    });
  });

  it("parses mcp intent cleanly", () => {
    const parsed = parseHandoffSearch("?intent=mcp");
    expect(parsed).toEqual({ intent: "mcp" });
  });

  it("ignores arbitrary redirect URLs, unknown intents, and invalid pack amounts", () => {
    const parsed = parseHandoffSearch(
      "?intent=evil&redirect=https://evil.example&next=//evil.com&pack=999999&currency=EUR&from=phish",
    );
    expect(parsed).toBeNull();
  });
});
