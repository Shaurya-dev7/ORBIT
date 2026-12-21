use orbit_core::{
    normalize_semantic_text, semantic_signature, LoopIntervention, SelfHealingConfig,
    SpiralPattern, TaskWatchdogState, TrajectoryObservation, WatchdogOperationKind,
};
use proptest::prelude::*;

fn tool_obs(target: &str, err: Option<&str>, action_sig: Option<&str>) -> TrajectoryObservation {
    TrajectoryObservation {
        call_kind: WatchdogOperationKind::Tool,
        target: target.to_string(),
        provider: Some("groq".to_string()),
        structural_key: format!("tool:{target}"),
        content_digest: format!("digest:{target}:{}", action_sig.unwrap_or("ok")),
        normalized_action_sig: action_sig.map(str::to_string),
        normalized_error_sig: err.map(str::to_string),
        had_tool_calls: false,
        truncated_or_context_overflow: false,
        current_max_tokens: None,
        normalized_text: None,
        state_digest: None,
    }
}

fn llm_obs(
    target: &str,
    provider: &str,
    had_tool_calls: bool,
    truncated: bool,
    max_tokens: Option<u32>,
    digest: &str,
) -> TrajectoryObservation {
    TrajectoryObservation {
        call_kind: WatchdogOperationKind::Llm,
        target: target.to_string(),
        provider: Some(provider.to_string()),
        structural_key: format!("llm:{target}"),
        content_digest: digest.to_string(),
        normalized_action_sig: Some(semantic_signature("llm", target, digest)),
        normalized_error_sig: None,
        had_tool_calls,
        truncated_or_context_overflow: truncated,
        current_max_tokens: max_tokens,
        normalized_text: None,
        state_digest: None,
    }
}

#[test]
fn semantic_normalizer_collapses_volatile_runtime_noise_and_preserves_meaning() {
    let a = "  Error at 2026-12-19T15:34:51.123Z for 550e8400-e29b-41d4-a716-446655440000 \
             req_abc123 call_xyz9 chatcmpl-9981 msg_42 in 123ms (1.45s) on line 42: ENOENT /src/main.rs";
    let b = "error   at 2025-01-02T01:02:03Z for 11111111-2222-3333-4444-555555555555 \
             req_zzz999 call_1111 chatcmpl-0002 msg_99 in 987ms (0.12s) on line 910: enoent /src/main.rs";

    assert_eq!(normalize_semantic_text(a), normalize_semantic_text(b));
    assert_eq!(
        semantic_signature("read_file", "/src/main.rs", a),
        semantic_signature("read_file", "/src/main.rs", b)
    );

    // Genuinely different file paths or error types produce distinct signatures.
    assert_ne!(
        semantic_signature("read_file", "/src/main.rs", a),
        semantic_signature("read_file", "/src/lib.rs", a)
    );
    assert_ne!(
        semantic_signature("read_file", "/src/main.rs", "ENOENT"),
        semantic_signature("read_file", "/src/main.rs", "EACCES")
    );
}

#[test]
fn two_step_grace_window_allows_natural_self_recovery() {
    let cfg = SelfHealingConfig::default();
    let mut state = TaskWatchdogState::default();
    let err_sig = semantic_signature("run_test", "cargo test", "assertion failed line 10");

    // Errors #1 and #2 stay inside the 2-step grace window.
    assert_eq!(
        state.evaluate_observation(tool_obs("run_test", Some(&err_sig), Some("a1")), &cfg),
        LoopIntervention::None
    );
    assert_eq!(
        state.evaluate_observation(tool_obs("run_test", Some(&err_sig), Some("a2")), &cfg),
        LoopIntervention::None
    );
    assert_eq!(state.total_interventions(), 0);

    // Agent self-recovers on step #3 -> zero interventions ever fired!
    let recovered = state.mark_progress_and_check_recovery();
    assert!(!recovered);
    assert_eq!(state.total_interventions(), 0);

    // If it instead hits a 3rd repeating error, Tier 1 fires.
    assert_eq!(
        state.evaluate_observation(tool_obs("run_test", Some(&err_sig), Some("a3")), &cfg),
        LoopIntervention::None
    );
    assert_eq!(
        state.evaluate_observation(tool_obs("run_test", Some(&err_sig), Some("a4")), &cfg),
        LoopIntervention::None
    );
    match state.evaluate_observation(tool_obs("run_test", Some(&err_sig), Some("a5")), &cfg) {
        LoopIntervention::InjectSteeringNudge { pattern, tier, .. } => {
            assert_eq!(pattern, SpiralPattern::RepeatingErrorCycle);
            assert_eq!(tier, 1);
        }
        other => panic!("expected Tier 1 nudge on 3rd error, got {other:?}"),
    }
}

#[test]
fn detects_all_five_stuck_signatures_and_avoids_false_positives() {
    let cfg = SelfHealingConfig::default();

    // 1. IdenticalConsecutive (positive & negative)
    let mut s1 = TaskWatchdogState::default();
    assert_eq!(
        s1.evaluate_observation(llm_obs("m", "groq", true, false, None, "d1"), &cfg),
        LoopIntervention::None
    );
    assert_eq!(
        s1.evaluate_observation(llm_obs("m", "groq", true, false, None, "d2"), &cfg),
        LoopIntervention::None
    );
    // Repeat d3 three times -> triggers IdenticalConsecutive
    assert_eq!(
        s1.evaluate_observation(llm_obs("m", "groq", true, false, None, "d3"), &cfg),
        LoopIntervention::None
    );
    assert_eq!(
        s1.evaluate_observation(llm_obs("m", "groq", true, false, None, "d3"), &cfg),
        LoopIntervention::None
    );
    assert!(matches!(
        s1.evaluate_observation(llm_obs("m", "groq", true, false, None, "d3"), &cfg),
        LoopIntervention::InjectSteeringNudge {
            pattern: SpiralPattern::IdenticalConsecutive,
            ..
        }
    ));

    // 2. OscillatingLoop (A-B-A-B)
    let mut s2 = TaskWatchdogState::default();
    assert_eq!(
        s2.evaluate_observation(tool_obs("read_a", None, Some("1")), &cfg),
        LoopIntervention::None
    );
    assert_eq!(
        s2.evaluate_observation(tool_obs("write_b", None, Some("2")), &cfg),
        LoopIntervention::None
    );
    assert_eq!(
        s2.evaluate_observation(tool_obs("read_a", None, Some("3")), &cfg),
        LoopIntervention::None
    );
    assert!(matches!(
        s2.evaluate_observation(tool_obs("write_b", None, Some("4")), &cfg),
        LoopIntervention::InjectSteeringNudge {
            pattern: SpiralPattern::OscillatingLoop,
            ..
        }
    ));

    // 3. ProgressFreeMonologue (positive & negative when tool calls occur)
    let mut s3 = TaskWatchdogState::default();
    assert_eq!(
        s3.evaluate_observation(llm_obs("m", "groq", false, false, None, "m1"), &cfg),
        LoopIntervention::None
    );
    assert_eq!(
        s3.evaluate_observation(llm_obs("m", "groq", false, false, None, "m2"), &cfg),
        LoopIntervention::None
    );
    // Reset by tool call!
    assert_eq!(
        s3.evaluate_observation(llm_obs("m", "groq", true, false, None, "m3"), &cfg),
        LoopIntervention::None
    );
    assert_eq!(
        s3.evaluate_observation(llm_obs("m", "groq", false, false, None, "m4"), &cfg),
        LoopIntervention::None
    );
    assert_eq!(
        s3.evaluate_observation(llm_obs("m", "groq", false, false, None, "m5"), &cfg),
        LoopIntervention::None
    );
    assert!(matches!(
        s3.evaluate_observation(llm_obs("m", "groq", false, false, None, "m6"), &cfg),
        LoopIntervention::InjectSteeringNudge {
            pattern: SpiralPattern::ProgressFreeMonologue,
            ..
        }
    ));

    // 4. ContextOrTruncationThrash
    let mut s4 = TaskWatchdogState::default();
    assert_eq!(
        s4.evaluate_observation(llm_obs("m", "groq", true, true, Some(2048), "t1"), &cfg),
        LoopIntervention::None
    );
    assert!(matches!(
        s4.evaluate_observation(llm_obs("m", "groq", true, true, Some(2048), "t2"), &cfg),
        LoopIntervention::AutoBoostMaxTokens {
            pattern: SpiralPattern::ContextOrTruncationThrash,
            suggested_max_tokens: 4096,
            ..
        }
    ));
}

#[test]
fn full_tier1_to_tier4_escalation_and_selective_signature_masking() {
    let cfg = SelfHealingConfig::default();
    let mut state = TaskWatchdogState::default();
    let err_sig = semantic_signature("http_post", "https://api", "422");
    let bad_action = "http_post::bad_payload";
    let other_action = "http_post::good_payload";

    // Grace window (2 errors)
    assert_eq!(
        state.evaluate_observation(
            tool_obs("http_post", Some(&err_sig), Some(bad_action)),
            &cfg
        ),
        LoopIntervention::None
    );
    assert_eq!(
        state.evaluate_observation(
            tool_obs("http_post", Some(&err_sig), Some(bad_action)),
            &cfg
        ),
        LoopIntervention::None
    );

    // Tier 1: Steering nudge
    let t1 = state.evaluate_observation(
        tool_obs("http_post", Some(&err_sig), Some(bad_action)),
        &cfg,
    );
    assert!(matches!(
        t1,
        LoopIntervention::InjectSteeringNudge { tier: 1, .. }
    ));

    // Tier 2: Selective signature suppression
    let t2 = state.evaluate_observation(
        tool_obs("http_post", Some(&err_sig), Some(bad_action)),
        &cfg,
    );
    match t2 {
        LoopIntervention::SuppressSignatureAndNudge {
            tier,
            blocked_signature,
            ttl_turns,
            ..
        } => {
            assert_eq!(tier, 2);
            assert_eq!(blocked_signature, bad_action);
            assert_eq!(ttl_turns, 2);
        }
        other => panic!("expected Tier 2 suppression, got {other:?}"),
    }
    assert!(state.is_signature_suppressed(bad_action));
    assert!(!state.is_signature_suppressed(other_action));

    // Tier 3: Cross-provider escalation
    let t3 = state.evaluate_observation(
        tool_obs("http_post", Some(&err_sig), Some(bad_action)),
        &cfg,
    );
    match t3 {
        LoopIntervention::CrossProviderFreshEyes {
            tier,
            exclude_provider,
            ..
        } => {
            assert_eq!(tier, 3);
            assert_eq!(exclude_provider, "groq");
        }
        other => panic!("expected Tier 3 cross-provider, got {other:?}"),
    }

    // Tier 4: PauseTask once max_total_interventions (3) is exhausted
    let t4 = state.evaluate_observation(
        tool_obs("http_post", Some(&err_sig), Some(bad_action)),
        &cfg,
    );
    assert!(matches!(t4, LoopIntervention::PauseTask { tier: 4, .. }));
}

#[test]
fn truncation_boost_doubles_and_caps_at_16384() {
    let cfg = SelfHealingConfig::default();
    let mut state = TaskWatchdogState::default();

    assert_eq!(
        state.evaluate_observation(llm_obs("m", "nvidia", true, true, Some(12_000), "a1"), &cfg),
        LoopIntervention::None
    );
    match state.evaluate_observation(llm_obs("m", "nvidia", true, true, Some(12_000), "a2"), &cfg) {
        LoopIntervention::AutoBoostMaxTokens {
            suggested_max_tokens,
            tier,
            ..
        } => {
            assert_eq!(tier, 2);
            assert_eq!(suggested_max_tokens, 16_384);
        }
        other => panic!("expected capped AutoBoostMaxTokens, got {other:?}"),
    }
}

#[test]
fn cadence_adaptive_interval_relaxes_and_resets_and_reports_recovery() {
    let cfg = SelfHealingConfig::default();
    let mut state = TaskWatchdogState::default();
    assert_eq!(state.active_cadence_interval(), 2);

    // Normal unhealed progress relaxes cadence: 2 -> 4 -> 6 -> 8 (capped)
    assert!(!state.mark_progress_and_check_recovery());
    assert_eq!(state.active_cadence_interval(), 4);
    assert!(!state.mark_progress_and_check_recovery());
    assert_eq!(state.active_cadence_interval(), 6);
    assert!(!state.mark_progress_and_check_recovery());
    assert_eq!(state.active_cadence_interval(), 8);
    assert!(!state.mark_progress_and_check_recovery());
    assert_eq!(state.active_cadence_interval(), 8);

    // Trigger an anomaly -> cadence immediately resets to base (2)
    let err_sig = semantic_signature("tool", "arg", "err");
    for _ in 0..3 {
        let _ = state.evaluate_observation(tool_obs("tool", Some(&err_sig), Some("sig")), &cfg);
    }
    assert_eq!(state.active_cadence_interval(), 2);

    // Genuine forward progress after healing returns true once, then false!
    assert!(state.mark_progress_and_check_recovery());
    assert!(!state.mark_progress_and_check_recovery());
}

proptest! {
    #[test]
    fn prop_interventions_and_cadence_stay_within_bounds(
        steps in prop::collection::vec((0u8..5, any::<bool>()), 1..80)
    ) {
        let cfg = SelfHealingConfig::default();
        let mut state = TaskWatchdogState::default();
        let mut paused = false;

        for (kind, progress) in steps {
            if progress {
                let _ = state.mark_progress_and_check_recovery();
                paused = false;
            } else {
                let obs = match kind {
                    0 => tool_obs("t", Some("err_same"), Some("sig_same")),
                    1 => llm_obs("m", "groq", false, false, None, "mono"),
                    2 => llm_obs("m", "groq", true, true, Some(2048), "trunc"),
                    3 => tool_obs("alt_a", None, Some("a")),
                    _ => tool_obs("alt_b", None, Some("b")),
                };
                let iv = state.evaluate_observation(obs, &cfg);
                if matches!(iv, LoopIntervention::PauseTask { .. }) {
                    paused = true;
                }
            }

            prop_assert!(state.total_interventions() <= cfg.max_total_interventions + 1);
            prop_assert!(state.active_cadence_interval() >= cfg.cadence_base_interval);
            prop_assert!(state.active_cadence_interval() <= cfg.cadence_max_interval);
            let _ = paused;
        }
    }
}

#[test]
fn fuzzy_paraphrase_loop_and_state_digest_stall_detection() {
    let cfg = SelfHealingConfig {
        identical_content_threshold: 3,
        state_stall_turns: 4,
        ..SelfHealingConfig::default()
    };
    let mut state = TaskWatchdogState::default();

    let paraphrases = [
        "check production server logs for timeout error",
        "inspect production server log for timeout errors",
        "check production server log for timeout errors",
    ];
    let mut last_iv = LoopIntervention::None;
    for (idx, p) in paraphrases.iter().enumerate() {
        let mut obs = llm_obs("model-a", "openai", true, false, None, &format!("d-{idx}"));
        obs.normalized_text = Some((*p).to_string());
        last_iv = state.evaluate_observation(obs, &cfg);
    }
    assert!(
        matches!(last_iv, LoopIntervention::InjectSteeringNudge { .. }),
        "expected fuzzy paraphrase loop nudge, got {last_iv:?}"
    );

    // State-digest stall: 4 consecutive turns with identical state_digest triggers healing,
    // while changing state_digest resets the stall counter.
    let mut stall_state = TaskWatchdogState::default();
    for i in 0..3 {
        let mut obs = llm_obs("model-a", "openai", true, false, None, &format!("s-{i}"));
        obs.state_digest = Some("state_v1".to_string());
        assert_eq!(
            stall_state.evaluate_observation(obs, &cfg),
            LoopIntervention::None
        );
    }
    // Changing state_digest resets stall counter
    let mut changed_obs = llm_obs("model-a", "openai", true, false, None, "s-chg");
    changed_obs.state_digest = Some("state_v2".to_string());
    assert_eq!(
        stall_state.evaluate_observation(changed_obs, &cfg),
        LoopIntervention::None
    );
    // Now 3 more identical state_v2 turns (total 4 consecutive state_v2) triggers healing
    let mut stall_iv = LoopIntervention::None;
    for i in 0..3 {
        let mut obs = llm_obs("model-a", "openai", true, false, None, &format!("s2-{i}"));
        obs.state_digest = Some("state_v2".to_string());
        stall_iv = stall_state.evaluate_observation(obs, &cfg);
    }
    assert!(
        matches!(stall_iv, LoopIntervention::InjectSteeringNudge { .. }),
        "expected state_digest stall nudge, got {stall_iv:?}"
    );
}
