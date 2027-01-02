//! Pure 3-plane role separation, evidence-only cross-family verification,
//! 100% deterministic Zero-LLM Gatekeeper, and HMAC-SHA256 one-shot release tokens (`orbit-core`, zero I/O).

use serde::{Deserialize, Serialize};
use serde_json::json;
use time::OffsetDateTime;

use crate::auth::{constant_time_eq_bytes, hmac_sha256_hex, TenantId};
use crate::context_builder::sha256_hex;
use crate::error::CoreError;
use crate::ids::{AttemptEpoch, AttestationId, ContentDigest, ReceiptId, ReleaseTokenId, TaskId};
use crate::receipt::{canonicalize_json_rfc8785, ReceiptVerificationStatus};
use crate::tool::TaintState;
use crate::worker_card::{ActionRiskClass, RequiredCheckSpec, TrustTier};

/// Prefix identifying one-shot Gatekeeper capability release tokens (redacted by `SecretVault`).
pub const RELEASE_TOKEN_PREFIX: &str = "orb_rel_";

/// Default TTL in seconds for newly minted one-shot Gatekeeper release tokens.
pub const DEFAULT_RELEASE_TOKEN_TTL_SECS: u64 = 300;

/// Strict 3-plane execution role.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaneRole {
    Worker,
    Verifier,
    Gatekeeper,
}

/// Verdict emitted by Plane 2 (Evidence-Only Cross-Family Verifier).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerifierDecision {
    Pass,
    Fail,
    Escalate,
}

impl VerifierDecision {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pass => "pass",
            Self::Fail => "fail",
            Self::Escalate => "escalate",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, CoreError> {
        match raw {
            "pass" => Ok(Self::Pass),
            "fail" => Ok(Self::Fail),
            "escalate" => Ok(Self::Escalate),
            _ => Err(CoreError::GatekeeperDenied {
                reason: format!("unknown verifier decision '{raw}'"),
            }),
        }
    }
}

/// Outcome of a single deterministic check (tests, schema, lint, etc.).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeterministicCheckOutcome {
    pub check_id: String,
    pub kind: String,
    pub passed: bool,
    pub summary: String,
}

/// Immutable, evidence-only input bundle for Plane 2 verification (NO chat transcript field).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerifierEvidenceInput {
    pub receipt_id: ReceiptId,
    pub card_digest: ContentDigest,
    pub context_bundle_sha256: ContentDigest,
    #[serde(default)]
    pub diff_sha256: Option<ContentDigest>,
    pub tool_calls_merkle_root: ContentDigest,
    #[serde(default)]
    pub deterministic_checks: Vec<DeterministicCheckOutcome>,
    pub taint_state: TaintState,
}

impl VerifierEvidenceInput {
    /// Computes the canonical RFC-8785 SHA-256 digest of this evidence bundle.
    #[must_use]
    pub fn compute_evidence_digest(&self) -> ContentDigest {
        let mut checks = self.deterministic_checks.clone();
        checks.sort_by(|a, b| {
            a.check_id
                .cmp(&b.check_id)
                .then_with(|| a.kind.cmp(&b.kind))
        });
        let normalized = json!({
            "receipt_id": self.receipt_id,
            "card_digest": self.card_digest,
            "context_bundle_sha256": self.context_bundle_sha256,
            "diff_sha256": self.diff_sha256,
            "tool_calls_merkle_root": self.tool_calls_merkle_root,
            "deterministic_checks": checks,
            "taint_state": self.taint_state,
        });
        let canonical = canonicalize_json_rfc8785(&normalized);
        let mut bytes = Vec::with_capacity(b"orbit-verifier-evidence-v1\0".len() + canonical.len());
        bytes.extend_from_slice(b"orbit-verifier-evidence-v1\0");
        bytes.extend_from_slice(canonical.as_bytes());
        ContentDigest::new(sha256_hex(&bytes)).expect("sha256 hex digest is valid")
    }
}

/// Recorded Plane 2 verifier attestation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerifierAttestation {
    pub attestation_id: AttestationId,
    pub tenant_id: TenantId,
    pub task_id: TaskId,
    pub attempt_epoch: AttemptEpoch,
    pub receipt_id: ReceiptId,
    pub card_digest: ContentDigest,
    pub worker_model_pin: String,
    pub verifier_model_family: String,
    pub verdict: VerifierDecision,
    pub evidence_sha256: ContentDigest,
    #[serde(default)]
    pub rationale_codes: Vec<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

/// Known router / cloud aggregator prefixes stripped before extracting the underlying model family.
const ROUTER_PREFIXES: &[&str] = &[
    "openrouter/",
    "azure/",
    "azure-openai/",
    "bedrock/",
    "aws/",
    "vertex/",
    "vertex_ai/",
    "together/",
    "together_ai/",
    "fireworks/",
    "groq/",
    "nvidia/",
    "litellm/",
    "cloudflare/",
    "deepinfra/",
    "us.",
    "eu.",
    "ap.",
    "apac.",
    "global.",
];

/// Extracts the canonical model family identifier from a model pin or family string,
/// stripping known router/cloud prefixes so `openrouter/openai/gpt-4o`, `azure/gpt-4o`,
/// `bedrock/anthropic.claude-3`, and `vertex/gemini-2.5` resolve to their real family.
#[must_use]
pub fn extract_model_family(model_pin: &str) -> String {
    let mut s = model_pin.trim().to_ascii_lowercase();
    if s.is_empty() {
        return String::new();
    }
    if s == "deterministic_only" {
        return "deterministic_only".to_string();
    }
    // Iteratively strip any router/aggregator prefix (e.g. `openrouter/azure/gpt-4o`).
    loop {
        let mut stripped = false;
        for prefix in ROUTER_PREFIXES {
            if let Some(rest) = s.strip_prefix(prefix) {
                s = rest.trim_start_matches('/').to_string();
                stripped = true;
                break;
            }
        }
        if !stripped {
            break;
        }
    }
    // Check vendor/model-family tokens cleanly (aligned with verification::normalize_model_family).
    if s.starts_with("openai/")
        || s.starts_with("openai.")
        || s.starts_with("gpt-")
        || s.starts_with("gpt4")
        || s.starts_with("gpt5")
        || s.starts_with("o1")
        || s.starts_with("o3")
        || s.starts_with("o4")
        || s == "openai"
        || s == "gpt"
    {
        return "openai".to_string();
    }
    if s.starts_with("anthropic/")
        || s.starts_with("anthropic.")
        || s.starts_with("claude-")
        || s.starts_with("claude.")
        || s == "anthropic"
        || s == "claude"
    {
        return "anthropic".to_string();
    }
    if s.starts_with("google/")
        || s.starts_with("google.")
        || s.starts_with("gemini-")
        || s.starts_with("gemini.")
        || s == "google"
        || s == "gemini"
    {
        return "google".to_string();
    }
    if s.starts_with("meta/")
        || s.starts_with("meta-llama/")
        || s.starts_with("meta.")
        || s.starts_with("llama-")
        || s.contains("/meta-llama/")
        || s.contains("/llama-")
        || s == "meta"
        || s == "llama"
    {
        return "meta".to_string();
    }
    if s.starts_with("deepseek/") || s.starts_with("deepseek-") || s == "deepseek" {
        return "deepseek".to_string();
    }
    if s.starts_with("qwen/")
        || s.starts_with("qwen-")
        || s.starts_with("qwen2")
        || s.starts_with("qwen3")
        || s == "qwen"
    {
        return "qwen".to_string();
    }
    if s.starts_with("mistral/")
        || s.starts_with("mistralai/")
        || s.starts_with("mistral-")
        || s == "mistral"
    {
        return "mistral".to_string();
    }
    if s.starts_with("moonshot/")
        || s.starts_with("kimi-")
        || s.starts_with("kimi/")
        || s == "kimi"
        || s == "moonshot"
    {
        return "kimi".to_string();
    }
    if s.starts_with("z-ai/") || s.starts_with("zhipu/") || s.starts_with("glm-") || s == "glm" {
        return "glm".to_string();
    }
    if s.starts_with("nemotron") || s.contains("/nemotron") {
        return "nemotron".to_string();
    }
    if s.starts_with("minimax/") || s.starts_with("minimax-") || s == "minimax" {
        return "minimax".to_string();
    }
    if let Some((prefix, _)) = s.split_once('/') {
        return prefix.to_string();
    }
    if let Some((prefix, _)) = s.split_once(':') {
        return prefix.to_string();
    }
    s
}

/// Validates that Plane 2 verifier attestation is independent from Plane 1 worker execution.
pub fn validate_verifier_separation(
    worker_model_pin: &str,
    verifier_model_family: &str,
    caller_is_worker_token: bool,
) -> Result<(), CoreError> {
    if caller_is_worker_token {
        return Err(CoreError::WorkerSelfAttestationForbidden {
            reason: "orb_wt_ worker tokens cannot submit verifier attestations".to_string(),
        });
    }
    let verifier_family = extract_model_family(verifier_model_family);
    if verifier_family.is_empty() {
        return Err(CoreError::GatekeeperDenied {
            reason: "verifier_model_family must not be empty".to_string(),
        });
    }
    if verifier_family == "deterministic_only" {
        return Ok(());
    }
    let worker_family = extract_model_family(worker_model_pin);
    if worker_family == verifier_family {
        return Err(CoreError::VerifierSameFamilyForbidden {
            worker_family,
            verifier_family,
        });
    }
    Ok(())
}

/// Exact scope bound into a one-shot Gatekeeper capability release token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseTokenRequestScope {
    pub tool_id: String,
    pub action_class: String,
    pub target_digest: ContentDigest,
    pub action_risk_class: ActionRiskClass,
}

/// Pure input bundle for the 100% deterministic Zero-LLM Gatekeeper.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GatekeeperPolicyInput {
    pub card_status: String,
    pub card_digest: ContentDigest,
    pub schedule_eligible: bool,
    pub required_checks: Vec<RequiredCheckSpec>,
    pub trust_tier: TrustTier,
    pub scope: ReleaseTokenRequestScope,
    pub receipt_verification: Option<ReceiptVerificationStatus>,
    pub receipt_card_digest_match: bool,
    pub receipt_taint_clean: bool,
    pub verifier_attestation: Option<VerifierAttestation>,
    pub deterministic_checks: Vec<DeterministicCheckOutcome>,
    pub human_approved_by: Option<String>,
    pub now: OffsetDateTime,
}

/// Deterministic decision returned by Plane 3 (Zero-LLM Gatekeeper).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum GatekeeperVerdict {
    Approved {
        ttl_seconds: u64,
        effective_trust_tier: TrustTier,
        approved_via: String,
    },
    Denied {
        error_code: String,
        reasons: Vec<String>,
    },
}

fn receipt_is_verified(status: &Option<ReceiptVerificationStatus>) -> bool {
    matches!(
        status,
        Some(
            ReceiptVerificationStatus::Verified | ReceiptVerificationStatus::VerifiedHistoricalKey
        )
    )
}

/// 100% deterministic Zero-LLM Gatekeeper policy evaluator.
#[must_use]
pub fn evaluate_gatekeeper_policy(input: &GatekeeperPolicyInput) -> GatekeeperVerdict {
    if input.card_status != "active" {
        return GatekeeperVerdict::Denied {
            error_code: "WORKER_CARD_REVOKED".to_string(),
            reasons: vec![format!(
                "worker card status is '{}', expected 'active'",
                input.card_status
            )],
        };
    }
    if input.trust_tier == TrustTier::Quarantined {
        return GatekeeperVerdict::Denied {
            error_code: "GATEKEEPER_DENIED".to_string(),
            reasons: vec!["worker card digest is quarantined".to_string()],
        };
    }

    let mut reasons = Vec::new();
    for check in &input.required_checks {
        if !check.required {
            continue;
        }
        match check.kind.as_str() {
            "signed_receipt" => {
                if !receipt_is_verified(&input.receipt_verification) {
                    reasons.push(format!(
                        "required check '{}' (signed_receipt) failed: receipt missing or invalid",
                        check.check_id
                    ));
                } else if !input.receipt_card_digest_match {
                    reasons.push(format!(
                        "required check '{}' (signed_receipt) failed: card_digest mismatch",
                        check.check_id
                    ));
                }
            }
            "taint_clean" => {
                if !input.receipt_taint_clean {
                    reasons.push(format!(
                        "required check '{}' (taint_clean) failed: run is tainted",
                        check.check_id
                    ));
                }
            }
            "cross_family_verifier" => match &input.verifier_attestation {
                None => reasons.push(format!(
                    "required check '{}' (cross_family_verifier) failed: attestation missing",
                    check.check_id
                )),
                Some(att) => {
                    if att.verdict != VerifierDecision::Pass {
                        reasons.push(format!(
                            "required check '{}' failed: verifier verdict is '{}'",
                            check.check_id,
                            att.verdict.as_str()
                        ));
                    }
                    if att.card_digest != input.card_digest {
                        reasons.push(format!(
                            "required check '{}' failed: attestation card_digest mismatch",
                            check.check_id
                        ));
                    }
                    if let Err(err) = validate_verifier_separation(
                        &att.worker_model_pin,
                        &att.verifier_model_family,
                        false,
                    ) {
                        reasons.push(format!("required check '{}' failed: {err}", check.check_id));
                    }
                }
            },
            "deterministic_test" | "schema_check" => {
                let passed = input
                    .deterministic_checks
                    .iter()
                    .any(|c| c.check_id == check.check_id && c.passed);
                if !passed {
                    reasons.push(format!(
                        "required check '{}' ({}) did not pass",
                        check.check_id, check.kind
                    ));
                }
            }
            other => {
                reasons.push(format!(
                    "unknown required check kind '{other}' for '{}'",
                    check.check_id
                ));
            }
        }
    }

    if !reasons.is_empty() {
        return GatekeeperVerdict::Denied {
            error_code: "GATEKEEPER_DENIED".to_string(),
            reasons,
        };
    }

    let has_human = input
        .human_approved_by
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty());
    let risk = input.scope.action_risk_class;

    // Hard law: IrreversibleWide ALWAYS requires explicit non-worker human approval.
    if risk == ActionRiskClass::IrreversibleWide {
        return if has_human {
            GatekeeperVerdict::Approved {
                ttl_seconds: DEFAULT_RELEASE_TOKEN_TTL_SECS,
                effective_trust_tier: input.trust_tier,
                approved_via: "human_approval".to_string(),
            }
        } else {
            GatekeeperVerdict::Denied {
                error_code: "GATEKEEPER_APPROVAL_REQUIRED".to_string(),
                reasons: vec![
                    "irreversible_wide always requires explicit non-worker human approval"
                        .to_string(),
                ],
            }
        };
    }

    match input.trust_tier {
        TrustTier::Quarantined => GatekeeperVerdict::Denied {
            error_code: "GATEKEEPER_DENIED".to_string(),
            reasons: vec!["worker card digest is quarantined".to_string()],
        },
        TrustTier::Manual => {
            if matches!(
                risk,
                ActionRiskClass::ReversibleWide
                    | ActionRiskClass::IrreversibleNarrow
                    | ActionRiskClass::IrreversibleWide
            ) && !has_human
            {
                GatekeeperVerdict::Denied {
                    error_code: "GATEKEEPER_APPROVAL_REQUIRED".to_string(),
                    reasons: vec![format!(
                        "manual trust tier requires human approval for '{}' actions",
                        risk.as_str()
                    )],
                }
            } else {
                GatekeeperVerdict::Approved {
                    ttl_seconds: DEFAULT_RELEASE_TOKEN_TTL_SECS,
                    effective_trust_tier: input.trust_tier,
                    approved_via: if has_human {
                        "human_approval".to_string()
                    } else {
                        "assisted_verified".to_string()
                    },
                }
            }
        }
        TrustTier::Assisted => {
            let verified_receipt =
                receipt_is_verified(&input.receipt_verification) && input.receipt_card_digest_match;
            let verifier_ok = input
                .verifier_attestation
                .as_ref()
                .is_some_and(|a| a.verdict == VerifierDecision::Pass);
            if risk == ActionRiskClass::IrreversibleNarrow
                && !has_human
                && !(verified_receipt && verifier_ok)
            {
                GatekeeperVerdict::Denied {
                    error_code: "GATEKEEPER_APPROVAL_REQUIRED".to_string(),
                    reasons: vec![
                        "assisted irreversible_narrow requires verified receipt + passing cross-family verifier or human approval".to_string(),
                    ],
                }
            } else {
                GatekeeperVerdict::Approved {
                    ttl_seconds: DEFAULT_RELEASE_TOKEN_TTL_SECS,
                    effective_trust_tier: input.trust_tier,
                    approved_via: if has_human {
                        "human_approval".to_string()
                    } else {
                        "assisted_verified".to_string()
                    },
                }
            }
        }
        TrustTier::Scheduled => {
            if !input.schedule_eligible {
                return if has_human {
                    GatekeeperVerdict::Approved {
                        ttl_seconds: DEFAULT_RELEASE_TOKEN_TTL_SECS,
                        effective_trust_tier: input.trust_tier,
                        approved_via: "human_approval".to_string(),
                    }
                } else {
                    GatekeeperVerdict::Denied {
                        error_code: "GATEKEEPER_APPROVAL_REQUIRED".to_string(),
                        reasons: vec![
                            "worker card is not schedule_eligible; human approval required"
                                .to_string(),
                        ],
                    }
                };
            }
            if has_human {
                GatekeeperVerdict::Approved {
                    ttl_seconds: DEFAULT_RELEASE_TOKEN_TTL_SECS,
                    effective_trust_tier: input.trust_tier,
                    approved_via: "human_approval".to_string(),
                }
            } else if receipt_is_verified(&input.receipt_verification)
                && input.receipt_card_digest_match
            {
                GatekeeperVerdict::Approved {
                    ttl_seconds: DEFAULT_RELEASE_TOKEN_TTL_SECS,
                    effective_trust_tier: input.trust_tier,
                    approved_via: "scheduled_policy".to_string(),
                }
            } else {
                GatekeeperVerdict::Denied {
                    error_code: "GATEKEEPER_DENIED".to_string(),
                    reasons: vec![
                        "scheduled policy requires a verified signed receipt matching card_digest"
                            .to_string(),
                    ],
                }
            }
        }
    }
}

/// Computes canonical HMAC message binding a one-shot release token to its exact scope.
#[allow(clippy::too_many_arguments)]
fn release_token_canonical_msg(
    release_token_id: ReleaseTokenId,
    tenant_id: &str,
    task_id: TaskId,
    attempt_epoch: AttemptEpoch,
    card_digest: &ContentDigest,
    tool_id: &str,
    target_digest: &ContentDigest,
) -> Vec<u8> {
    format!(
        "orbit-rel-v1\0{release_token_id}\0{tenant_id}\0{task_id}\0{}\0{card_digest}\0{tool_id}\0{target_digest}",
        attempt_epoch.as_u64()
    )
    .into_bytes()
}

/// Derives a scoped, one-shot `"orb_rel_<64-hex>"` capability release token via HMAC-SHA256.
#[must_use]
#[allow(clippy::too_many_arguments)]
pub fn derive_gatekeeper_release_token(
    secret: &str,
    release_token_id: ReleaseTokenId,
    tenant_id: &str,
    task_id: TaskId,
    attempt_epoch: AttemptEpoch,
    card_digest: &ContentDigest,
    tool_id: &str,
    target_digest: &ContentDigest,
) -> String {
    let msg = release_token_canonical_msg(
        release_token_id,
        tenant_id,
        task_id,
        attempt_epoch,
        card_digest,
        tool_id,
        target_digest,
    );
    let mac = hmac_sha256_hex(secret.as_bytes(), &msg);
    format!("{RELEASE_TOKEN_PREFIX}{mac}")
}

/// Constant-time verification of a one-shot `"orb_rel_..."` release token against its exact scope.
#[must_use]
#[allow(clippy::too_many_arguments)]
pub fn verify_gatekeeper_release_token(
    secret: &str,
    candidate_token: &str,
    release_token_id: ReleaseTokenId,
    tenant_id: &str,
    task_id: TaskId,
    attempt_epoch: AttemptEpoch,
    card_digest: &ContentDigest,
    tool_id: &str,
    target_digest: &ContentDigest,
) -> bool {
    let expected = derive_gatekeeper_release_token(
        secret,
        release_token_id,
        tenant_id,
        task_id,
        attempt_epoch,
        card_digest,
        tool_id,
        target_digest,
    );
    constant_time_eq_bytes(expected.as_bytes(), candidate_token.as_bytes())
}

/// Computes the canonical `target_digest` for a tool invocation from `(tool_id, args)`.
#[must_use]
pub fn compute_tool_target_digest(tool_id: &str, args: &serde_json::Value) -> ContentDigest {
    let canonical = canonicalize_json_rfc8785(&json!({
        "tool_id": tool_id,
        "arguments": args,
    }));
    ContentDigest::new(sha256_hex(canonical.as_bytes())).expect("sha256 hex digest is valid")
}
