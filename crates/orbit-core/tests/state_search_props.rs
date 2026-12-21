use orbit_core::{
    build_state_searchable_text, derive_auto_summary, sanitize_fts5_query, sanitize_pg_or_tsquery,
    validate_state_summary, validate_state_tags, MAX_STATE_SUMMARY_CHARS, MAX_STATE_TAGS,
};
use proptest::prelude::*;

#[test]
fn validate_state_summary_normalizes_newlines_and_enforces_utf8_char_bound() {
    let ok = validate_state_summary(Some("  hello\n\tworld \r\n  "))
        .unwrap()
        .unwrap();
    assert_eq!(ok, "hello world");

    assert_eq!(validate_state_summary(Some("   \n  ")).unwrap(), None);
    assert_eq!(validate_state_summary(None).unwrap(), None);

    let exact = "é".repeat(MAX_STATE_SUMMARY_CHARS);
    assert_eq!(MAX_STATE_SUMMARY_CHARS, 512);
    assert_eq!(
        validate_state_summary(Some(&exact))
            .unwrap()
            .unwrap()
            .chars()
            .count(),
        512
    );

    let too_long = "é".repeat(513);
    assert!(validate_state_summary(Some(&too_long)).is_err());
}

#[test]
fn validate_state_tags_normalizes_dedups_and_rejects_invalid() {
    let tags = validate_state_tags(&[
        "  Auth ".into(),
        "auth".into(),
        "Phase-3.1:core_v2".into(),
        "".into(),
    ])
    .unwrap();
    assert_eq!(tags, vec!["auth", "phase-3.1:core_v2"]);

    assert!(validate_state_tags(&["bad tag".into()]).is_err());
    assert!(validate_state_tags(&["bad/slash".into()]).is_err());
    assert!(validate_state_tags(&["a".repeat(49)]).is_err());

    let too_many: Vec<String> = (0..=MAX_STATE_TAGS).map(|i| format!("t{i}")).collect();
    assert!(validate_state_tags(&too_many).is_err());
}

#[test]
fn derive_auto_summary_and_searchable_text_are_utf8_safe() {
    let json = format!(
        r#"{{"summary": "{}", "extra": "ignored"}}"#,
        "🚀".repeat(300)
    );
    let s = derive_auto_summary(&json, 50);
    assert!(s.chars().count() <= 50);
    assert!(s.ends_with("..."));

    let tags = vec!["incident".into(), "nim".into()];
    let idx = build_state_searchable_text(
        "rate_limit_notes",
        "429 cooldown",
        &tags,
        r#"{"detail": "Upstream returned 503 and 429 on /v1/chat"}"#,
        120,
    );
    assert!(idx.len() <= 120);
    assert!(idx.contains("rate_limit_notes"));
    assert!(idx.contains("incident"));
}

#[test]
fn sanitize_fts5_query_handles_operators_and_punctuation() {
    assert_eq!(
        sanitize_fts5_query("rate-limit: (503) OR *foo/bar* NOT NEAR"),
        Some(
            "\"rate\"* OR \"limit\"* OR \"503\"* OR \"OR\"* OR \"foo\"* OR \"bar\"* OR \"NOT\"* OR \"NEAR\"*"
                .to_string()
        )
    );
    assert_eq!(sanitize_fts5_query("   --- /// *** \"\"\"   "), None);
}

#[test]
fn sanitize_pg_or_tsquery_handles_operators_and_punctuation() {
    assert_eq!(
        sanitize_pg_or_tsquery("arxiv openalex: (github) & benchmark!"),
        Some("arxiv:* | openalex:* | github:* | benchmark:*".to_string())
    );
    assert_eq!(sanitize_pg_or_tsquery("   --- /// *** \"\"\"   "), None);
}

proptest! {
    #[test]
    fn sanitize_fts5_query_never_panics_and_balances_quotes(raw in ".*") {
        if let Some(q) = sanitize_fts5_query(&raw) {
            let quote_count = q.chars().filter(|&c| c == '"').count();
            prop_assert_eq!(quote_count % 2, 0);
            prop_assert!(!q.trim().is_empty());
        }
    }

    #[test]
    fn sanitize_pg_or_tsquery_never_panics_and_emits_safe_tokens(raw in ".*") {
        if let Some(q) = sanitize_pg_or_tsquery(&raw) {
            for part in q.split(" | ") {
                prop_assert!(part.ends_with(":*"));
                let stem = &part[..part.len() - 2];
                prop_assert!(!stem.is_empty());
                prop_assert!(stem.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'));
            }
        }
    }
}
