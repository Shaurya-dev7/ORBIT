-- Phase 5 Step 5.5: Tier 2 sandbox policy & Wasm artifact reference on registered tools.

ALTER TABLE tools ADD COLUMN sandbox_policy_json TEXT;
ALTER TABLE tools ADD COLUMN wasm_artifact_ref_json TEXT;
