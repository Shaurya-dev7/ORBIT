//! ORBIT core domain crate (zero I/O).
//!
//! Owns pure domain types, Task FSM, atomic budget math, capability attenuation rules,
//! agent registry models, checkpoints, side-effect ledger, and event envelopes.

pub mod admin;
pub mod agent;
pub mod auth;
pub mod autonomy;
pub mod billing;
pub mod budget;
pub mod capability;
pub mod checkpoint;
pub mod clock;
pub mod cloud;
pub mod comms;
pub mod compaction;
pub mod context_builder;
pub mod dag;
pub mod effect;
pub mod ephemeral;
pub mod error;
pub mod event;
pub mod gatekeeper;
pub mod goal;
pub mod godmode_v2;
pub mod handoff;
pub mod hybrid_search;
pub mod ids;
pub mod license;
pub mod pii;
pub mod planning;
pub mod provenance;
pub mod provider;
pub mod provider_health;
pub mod quarantine;
pub mod receipt;
pub mod recovery;
pub mod responses;
pub mod routing;
pub mod sandbox;
pub mod scheduler;
pub mod state_coord;
pub mod task_fsm;
pub mod tool;
pub mod tool_ops;
pub mod verification;
pub mod watchdog;
pub mod worker_card;
pub mod workspace_coord;

pub use admin::{
    build_offline_keygen_commands, classify_vps_vitals, compute_admin_audit_hash,
    find_first_broken_audit_seq_id, inr_paise_to_nano_usd, usd_cents_to_nano_usd,
    validate_admin_reason, validate_enterprise_lead_submission, verify_admin_audit_chain,
    AdminAuditEntry, CreditMeteringScheduleOverride, EnterpriseDeploymentModel, EnterpriseLead,
    EnterpriseLeadStatus, EnterpriseLicenseRecord, EnterpriseLicenseStatus, LicenseCommandSpec,
    ModelPricingOverride, OfflineKeygenCommands, PaymentProvider, PaymentWebhookDelivery,
    PlatformKillSwitches, PlatformRateOverrides, PlatformSettings, ProviderCircuitMode,
    ProviderCircuitOverride, PublicSiteConfig, SignupMode, SiteAnnouncementBanner,
    VpsWatchdogStatus, WebhookDeliveryStatus, ADMIN_AUDIT_GENESIS_HASH,
    DEFAULT_INR_PER_USD_RATE_MILLIS, DEFAULT_MIN_TOPUP_INR_PAISE, DEFAULT_MIN_TOPUP_USD_CENTS,
    MAX_ADMIN_REASON_CHARS, MAX_BANNER_MESSAGE_CHARS, MIN_ADMIN_REASON_CHARS,
};
pub use agent::{validate_registration, validate_task_admission, AgentSpec, AgentStatus};
pub use auth::{
    authorize_action, compute_audit_bundle_digest, constant_time_eq_bytes,
    derive_worker_task_token, hmac_sha256_hex, role_allows, verify_tenant_active,
    verify_worker_task_token, AuthAction, AuthMethod, AuthPrincipal, ProjectId, Role, TenantId,
    TenantQuota, TenantRecord, TenantStatus, DEFAULT_PROJECT_ID, DEFAULT_TENANT_ID,
    WORKER_TASK_TOKEN_PREFIX,
};
pub use autonomy::{
    evaluate_drift, evaluate_promotion_eligibility, evaluate_schedule_dispatch,
    should_trigger_audit_probe, wilson_lower_bound_95, AutonomyGovernanceConfig, DriftReport,
    EvidenceOutcomeSample, PromotionEligibility, ScheduleDispatchVerdict,
};
pub use billing::{
    compute_invoice_tax_breakdown, format_invoice_number, indian_financial_year_code,
    BillingInvoiceRecord, CheckoutOrderRecord, CheckoutOrderStatus, InvoiceDocumentKind,
    InvoiceTaxBreakdown, InvoiceTaxMode, SupplierTaxConfig, DEFAULT_GST_RATE_BPS,
    DEFAULT_SUPPLIER_SAC_CODE, MAX_RULE46_INVOICE_NUMBER_LEN,
};
pub use budget::{
    evaluate_soft_budget_downgrade, BudgetDelta, BudgetDimension, BudgetHierarchy, BudgetLimits,
    BudgetReservation, BudgetScope, BudgetThresholds, BudgetTier, NanoUsd, SettlementReport,
    SoftBudgetDecision, ThresholdCrossed, ThresholdKind, MAX_SAFE_BUDGET_UNITS,
};
pub use capability::{
    verify_bound_params, AuthorizationDecision, Capability, CapabilityGrant, CapabilitySet,
    WildcardPolicy,
};
pub use checkpoint::{CheckpointKind, CheckpointRecord, ExecutionMode, PayloadRef};
pub use clock::{OrbitClock, VirtualClock};
pub use cloud::{
    classify_project_log_severity, compute_data_export_digest, decide_low_balance_alert,
    decrypt_tenant_secret, decrypt_tenant_secret_v2, encrypt_tenant_secret,
    encrypt_tenant_secret_v2, evaluate_credit_access, evaluate_credit_access_with_mode,
    evaluate_invite_acceptance, evaluate_project_daily_budget, hash_invite_token,
    mask_orbit_api_key, mask_secret_hint, parse_key_alias_model, parse_vault_master_key_hex,
    redact_profile_for_deletion, resolve_project_route, slugify_project_name, utc_day_string,
    validate_and_normalize_gstin, validate_avatar_url, validate_key_display_name,
    validate_project_slug, validate_team_invite_role, validate_workspace_deletion_confirmation,
    AccountType, CreditAccessOutcome, CreditLedgerKind, CreditPricingSchedule, DpdpConsentRecord,
    GatewayRouteFailure, GatewayRouteFailureCode, LowBalanceAlertKind, MeteredOperation,
    ProjectRecord, ProjectRoutingConfig, ProjectRoutingMode, ProjectStatus, ResolvedProjectRoute,
    RoleRouteTarget, TenantActivationStatus, TenantBillingProfile, TenantCreditAccount,
    TenantGuardrailPolicy, TenantInviteRecord, TenantInviteStatus, TenantMemberRecord,
    TenantNotificationPreferences, TenantProfile, TenantProviderKey, DEFAULT_CREDIT_GRACE_HOURS,
    DEFAULT_DELETION_PURGE_DAYS, DEFAULT_DPDP_NOTICE_PURPOSES,
    DEFAULT_LOW_BALANCE_THRESHOLD_NANO_USD, DEFAULT_MAX_INFLIGHT_OVERDRAFT_NANO_USD,
    LOW_BALANCE_WARNING_THRESHOLD_NANO_USD, MAX_PROVIDER_KEYS_PER_TENANT,
};
pub use comms::{
    check_mailbox_rate_limit, evaluate_supervision, validate_mailbox_or_topic_name,
    validate_payload_against_schema, MessageDeliveryKind, MessageEnvelope, MessageStatus,
    SupervisionDecision, SupervisionPolicy,
};
pub use compaction::{
    canonicalize_tool_definitions, estimate_tokens_approx, group_atomic_message_spans,
    plan_context_compaction, plan_context_compaction_with_cache_state, AtomicMessageSpan,
    CompactionConfig, CompactionMessage, CompactionPlan, CompactionRole, CompactionStage,
    OffloadSpan, TokenCalibrationState, TokenEstimator,
};
pub use context_builder::{
    assemble_context_bundle, merge_taint_states, sha256_hex, strip_raw_history, ArtifactCandidate,
    BlackboardCandidate, ContextBudgetConfig, ContextBundle, ContextSourceItem, UpstreamCandidate,
};
pub use dag::{
    evaluate_barrier, evaluate_dag_readiness, validate_dag, BarrierDecision, BarrierSpec,
    BarrierStatus, BarrierTimeoutPolicy, DagFailurePolicy, DagNodeSnapshot, DagReadinessActions,
};
pub use effect::{
    verify_idempotent_lookup, EffectRecord, EffectResolutionSource, EffectStatus, EffectTransition,
};
pub use ephemeral::{
    evaluate_ephemeral_key_policy, normalize_ephemeral_provider_slug,
    parse_ephemeral_provider_keys, redact_ephemeral_secrets, EphemeralKeyError,
    EphemeralProviderKeys, EphemeralRouteDecision, EphemeralSecret,
    MAX_EPHEMERAL_KEYS_HEADER_BYTES, MAX_EPHEMERAL_KEY_BYTES, MAX_EPHEMERAL_KEY_ENTRIES,
    MAX_PROVIDER_SLUG_LEN,
};
pub use error::CoreError;
pub use event::{EventKind, EventRecord};
pub use gatekeeper::{
    compute_tool_target_digest, derive_gatekeeper_release_token, evaluate_gatekeeper_policy,
    extract_model_family, validate_verifier_separation, verify_gatekeeper_release_token,
    DeterministicCheckOutcome, GatekeeperPolicyInput, GatekeeperVerdict, PlaneRole,
    ReleaseTokenRequestScope, VerifierAttestation, VerifierDecision, VerifierEvidenceInput,
    DEFAULT_RELEASE_TOKEN_TTL_SECS, RELEASE_TOKEN_PREFIX,
};
pub use goal::{
    evaluate_goal_complexity, AgentRoleCard, GoalExecutionMode, GoalRecord, GoalRoutingDecision,
    GoalStatus,
};
pub use godmode_v2::{
    compute_coupon_benefit_nano_usd, compute_error_fingerprint, csv_escape_cell,
    detect_safe_image_mime, ip_matches_rule, is_rule_active, normalize_coupon_code,
    normalize_error_title, normalize_route_pattern, redact_telemetry_json, redact_telemetry_text,
    validate_cms_content, validate_coupon_spec, validate_flag_key, validate_hex_color,
    validate_ip_or_cidr, validate_notice_fields, validate_safe_cms_url,
    validate_support_ticket_fields, ChangelogEntryRecord, CouponRecord, CouponRedemptionRecord,
    CreditPackRecord, ErrorGroupRecord, ErrorSampleRecord, IpAccessRuleRecord,
    RateLimitEventRecord, SiteCmsRevisionRecord, SiteMediaAssetRecord, StatusIncidentRecord,
    SupportTicketRecord, TenantFeatureFlagRecord, TenantNoticeRecord,
    TenantRateLimitOverrideRecord, MAX_BULK_CANCEL_TASKS, MAX_CMS_CONTENT_BYTES,
    MAX_CMS_EXTRA_COPY_KEYS, MAX_ERROR_MESSAGE_BYTES, MAX_ERROR_SAMPLES_PER_GROUP,
    MAX_ERROR_STACK_BYTES, MAX_MEDIA_UPLOAD_BYTES, MAX_NOTICE_MESSAGE_CHARS,
    MAX_NOTICE_TITLE_CHARS, MAX_TICKET_DESCRIPTION_CHARS, MAX_TICKET_SUBJECT_CHARS,
};
pub use handoff::{
    build_gateway_handoff_message, inject_handoff_preserving_prefix, parse_context_from_header,
    truncate_utf8_bytes, GatewayRunHandoffRecord, HandoffContextBlock, HandoffContextEntry,
    DEFAULT_HANDOFF_INLINE_BYTES, HANDOFF_OFFLOAD_THRESHOLD_BYTES, MAX_HANDOFF_PARENTS,
};
pub use hybrid_search::{
    binary_quantize_sign, cosine_similarity, decode_embedding_f32_le, encode_embedding_f32_le,
    fuse_rrf, hamming_distance, validate_embedding, DEFAULT_RRF_K, MAX_EMBEDDING_DIM,
};
pub use ids::{
    AgentId, AttemptEpoch, AttestationId, BarrierId, ContentDigest, ContextBundleId, EffectId,
    EventSeq, GoalId, GrantId, IdempotencyKey, MessageId, PlanId, PromotionRequestId, ReceiptId,
    RecoveryId, ReleaseTokenId, ReservationId, ScheduleId, StepKey, TaskId, ToolId, VerificationId,
    WorkerCardId, WorkflowId, MAX_KEY_LEN,
};
pub use license::{
    decode_license_claims_unverified, evaluate_license_policy,
    evaluate_license_policy_with_revoked, parse_seed_hex, parse_verifying_key_hex,
    require_license_tier, sign_license_claims_with_seed, verify_license_against_keyring,
    verify_license_against_keyring_with_revoked, verify_license_key, verify_license_with_context,
    LicenseClaims, LicenseEvalContext, LicenseStatus, LicenseTier, VerifyingKeyEntry,
    DEFAULT_LICENSE_KID, DEFAULT_MAX_CLOCK_SKEW_SECS, DEFAULT_ORBIT_LICENSE_PUBLIC_KEY_HEX,
    LICENSE_SIGNING_DOMAIN, LICENSE_TOKEN_PREFIX, REVOKED_LICENSE_IDS, VERIFYING_KEY_RING,
};
pub use pii::{
    is_valid_iban, is_valid_luhn, is_valid_verhoeff, scan_and_transform_text, PiiAction,
    PiiEntityKind, PiiPolicyConfig, PiiRegionPreset, PiiStreamBuffer, PiiTokenVault,
    PiiTransformResult,
};
pub use planning::{
    assess_goal_complexity, collect_parent_bundle_inputs, validate_plan_completion,
    validate_replan_eligibility, validate_untrusted_plan, ComplexityAssessment, ExecutionPlan,
    PlanStatus, PlannedTaskSpec, PlannerConfig, ReplanProposal,
};
pub use provenance::{
    evaluate_tool_argument_provenance, scan_tool_definition_for_poisoning, ProvenanceDecision,
    ProvenanceEnforcementMode, ProvenanceOrigin, ProvenanceViolation, SinkPolicy,
    ToolDescriptionScanResult, ValueProvenance,
};
pub use provider::{
    builtin_provider_presets, resolve_provider_and_model, validate_provider_id,
    validate_provider_spec, ProviderAuthScheme, ProviderProtocol, ProviderQuirks, ProviderSpec,
};
pub use provider_health::{
    classify_upstream_error, parse_rate_limit_headers, prefix_affinity_key,
    rank_candidates_by_health, rank_candidates_with_affinity,
    rank_candidates_with_affinity_and_default, AimdConfig, AimdLimiterState, CircuitState,
    CircuitTransition, DispatchPermit, EffectiveCircuitState, ParsedRateLimitHint,
    ProviderCooldownNotification, ProviderCooldownSignal, ProviderHealthConfig,
    ProviderHealthState, RankedCandidates, UpstreamErrorKind,
};
pub use quarantine::{
    validate_quarantined_output, validate_quarantined_schema, QuarantinedExtractPolicy,
};
pub use receipt::{
    build_dsse_pae, canonical_json_bytes, canonicalize_json_rfc8785,
    compute_tool_calls_merkle_root, decode_receipt_payload_unverified, hex_encode_lower,
    verify_receipt_offline, wrap_signed_receipt, ActionOutcomeRecord, EffectReversibilityClass,
    ReceiptVerificationResult, ReceiptVerificationStatus, RunReceiptPayload,
    RunReceiptUnsignedInput, SignedRunReceipt, SignerTrustTier, SigningKeyRecord, SigningKeyStatus,
    ToolCallProofEntry, WorkerIdentityBinding, WorkspaceProof, RECEIPT_DSSE_DOMAIN,
    RECEIPT_PAYLOAD_TYPE, RECEIPT_SCHEMA_VERSION,
};
pub use recovery::{
    classify_fork_effect_skip, plan_selective_workspace_revert, validate_replay_workspace_base,
    FileRevertAction, HonestReplayMode, IrreversibleEffectNotice, RecoveryPlanStatus,
    RecoveryPreview, RecoveryScope, RegisteredCompensatorContract, SagaCompensationPlanStep,
    SelectiveRevertPlanInput, WorkspaceCommitFileDelta,
};
pub use responses::{
    chat_response_to_responses_body, chat_sse_chunk_to_responses_sse_frames,
    responses_request_to_chat_body,
};
pub use routing::{
    compute_llm_cache_key, evaluate_budget_pressure, is_cache_eligible, select_model,
    BudgetPolicyThresholds, BudgetPressureState, ModelCapability, ModelCostTier, ModelHealthStatus,
    ModelSpec, RoutingDecision, RoutingMode, RoutingPreference, SkippedModelReason,
};
pub use sandbox::{
    select_sandbox_backend, validate_container_mount_path, validate_http_push_entrypoint,
    validate_sandbox_policy, ComputeQuota, HostSandboxCapabilities, IsolationTier,
    OciIsolationRuntime, SandboxExecutionMetrics, SandboxPolicy, SandboxRuntimeBackend,
    DEFAULT_CONTAINER_MAX_MEMORY_BYTES, DEFAULT_CONTAINER_MAX_PIDS,
    DEFAULT_SANDBOX_MAX_OUTPUT_BYTES, DEFAULT_SANDBOX_WALL_TIME_MS, DEFAULT_WASM_MAX_FUEL,
    DEFAULT_WASM_MAX_MEMORY_BYTES,
};
pub use scheduler::{
    check_admission, effective_priority, normalize_runtime_key, select_best_worker,
    select_preemption_victim, worker_matches_requirements, worker_matches_tags, DrrScheduler,
    FairnessConfig, PriorityCounts, QueuedTaskCandidate, RunningTaskCandidate, RunningTaskSlot,
    ScheduleOutcome, SelectedDispatch, TaskPriority, WorkerNodeDescriptor, WorkerSlot,
};
pub use state_coord::{
    authorize_state_read, authorize_state_read_any, authorize_state_write,
    authorize_state_write_any, build_hydrated_state_preview, build_state_searchable_text,
    can_acquire_lease, derive_auto_summary, evaluate_state_write, exclusive_state_lease_key,
    format_swarm_discovery_directive, sanitize_fts5_query, sanitize_pg_or_tsquery,
    validate_lease_owner, validate_state_key_and_namespace, validate_state_summary,
    validate_state_tags, ConflictPolicy, LeaseRecord, StateAcl, StateConflictDecision, StateScope,
    StateSearchQuery, StateWriteEvaluationInput, DEFAULT_STATE_HYDRATE_BYTES,
    DEFAULT_STATE_SEARCH_LIMIT, DEFAULT_SWARM_DISCOVERY_MAX_CHARS, MAX_STATE_HYDRATE_BYTES,
    MAX_STATE_HYDRATE_TOP_K, MAX_STATE_SEARCHABLE_BYTES, MAX_STATE_SEARCH_LIMIT,
    MAX_STATE_SUMMARY_CHARS, MAX_STATE_TAGS, MAX_STATE_TAG_LEN, MAX_SWARM_AUTO_STEERS_PER_TASK,
};
pub use task_fsm::{TaskRecord, TaskState, TaskTransitionTrigger};
pub use tool::{
    canonicalize_json_value, compute_canonical_mcp_tool_digest, evaluate_taint_policy,
    evaluate_taint_policy_with_grant, verify_definition_pin, TaintState, ToolKind,
    ToolReplayPolicy, ToolSideEffectClass, ToolSpec, ToolTrustLevel,
};
pub use tool_ops::{
    merge_batch_taints, search_authorized_tools, validate_readonly_tool_batch, BatchToolItem,
    BatchValidationConfig, ToolSearchMatch, ToolSearchQuery, ValidatedToolBatch,
};
pub use verification::{
    aggregate_cascade_summaries, build_surgical_repair_directive, decide_verification_verdict,
    evaluate_atomic_claim_verdicts, evaluate_deterministic_check, normalize_model_family,
    rank_cross_family_judge_models, rank_cross_family_judge_models_with_tpm,
    select_cross_family_judge_candidates, select_cross_family_judge_model,
    select_top_evidence_slices, verify_claim_deterministically,
    verify_claim_deterministically_with_options, AtomicClaimVerdict, ClaimEntailmentStatus,
    DeterministicCheckStatus, DeterministicClaimCheck, EvidenceSourceSlice,
    SurgicalRepairDirective, VerificationCascadeSummary, VerificationCheckOutcome,
    VerificationCheckSpec, VerificationFailureAction, VerificationPolicy, VerificationVerdict,
};
pub use watchdog::{
    normalize_semantic_text, semantic_signature, simhash64, simhash_similarity,
    trigram_jaccard_similarity, CallFingerprint, LoopIntervention, SelfHealingConfig,
    SpiralPattern, TaskWatchdogState, TrajectoryObservation, UsageSource, WatchdogConfig,
    WatchdogOperationKind, WatchdogVerdict,
};
pub use worker_card::{
    compile_worker_card, compute_worker_card_digest, export_a2a_agent_card,
    parse_tool_scope_to_capability, validate_worker_card, ActionRiskClass, CompiledWorkerPolicy,
    MemoryNamespaceMount, MountAccess, PinnedMcpTool, RequiredCheckSpec, TrustTier,
    WorkerCardManifest, WorkerCardStatus, WorkspaceMountSpec, WORKER_CARD_DIGEST_DOMAIN,
    WORKER_CARD_SCHEMA_VERSION,
};
pub use workspace_coord::{
    check_enforcement_tier, normalize_workspace_rel_path, validate_storm_commit,
    workspace_lease_resource_key, ConflictKind, SandboxEnforcementTier, WorkspaceConflictDetail,
    WorkspaceEnforcementPolicy, WorkspaceFileVersion, WorkspaceId, WorkspacePatchOp,
    WorkspaceReadEntry, DEFAULT_WORKSPACE_RESERVATION_TTL_SECS,
};
