use orbit_core::{
    is_valid_iban, is_valid_luhn, is_valid_verhoeff, scan_and_transform_text, PiiAction,
    PiiEntityKind, PiiPolicyConfig, PiiRegionPreset, PiiStreamBuffer, PiiTokenVault,
};

#[test]
fn checksum_validators_luhn_verhoeff_and_iban() {
    // Valid Luhn 16-digit card
    assert!(is_valid_luhn("4532015112830366"));
    // Invalid check digit
    assert!(!is_valid_luhn("4532015112830367"));

    // Valid Verhoeff 12-digit Aadhaar-like number (starts >= 2)
    let valid_verhoeff = (0..10)
        .map(|d| format!("23456789012{d}"))
        .find(|s| is_valid_verhoeff(s))
        .expect("one check digit must be valid");
    assert!(is_valid_verhoeff(&valid_verhoeff));
    let bad_last = ((valid_verhoeff.bytes().last().unwrap() - b'0' + 1) % 10).to_string();
    let invalid_verhoeff = format!("{}{}", &valid_verhoeff[..11], bad_last);
    assert!(!is_valid_verhoeff(&invalid_verhoeff));

    // Valid IBAN (Germany standard test IBAN)
    assert!(is_valid_iban("DE89370400440532013000"));
    assert!(!is_valid_iban("DE89370400440532013001"));
}

#[test]
fn pii_scan_mask_tokenize_and_refuse_across_regions() {
    let input =
        "Customer Alice alice@example.com paid with card 4532-0151-1283-0366 and SSN 123-45-6789.";

    // 1. Mask mode (HIPAA preset covers SSN, Email, CreditCard)
    let cfg_mask = PiiPolicyConfig {
        enabled: true,
        preset: PiiRegionPreset::Hipaa,
        action: PiiAction::Mask,
        ..Default::default()
    };
    let mut vault = PiiTokenVault::new();
    let res = scan_and_transform_text(input, &cfg_mask, Some(&mut vault)).unwrap();
    assert!(res.total_redactions >= 3);
    assert!(!res.transformed_text.contains("alice@example.com"));
    assert!(!res.transformed_text.contains("4532-0151-1283-0366"));
    assert!(!res.transformed_text.contains("123-45-6789"));

    // 2. Tokenize + detokenize round-trip
    let cfg_tok = PiiPolicyConfig {
        enabled: true,
        preset: PiiRegionPreset::Hipaa,
        action: PiiAction::Tokenize,
        ..Default::default()
    };
    let mut tok_vault = PiiTokenVault::new();
    let tok_res = scan_and_transform_text(input, &cfg_tok, Some(&mut tok_vault)).unwrap();
    assert!(tok_res.transformed_text.contains("[PII_TOKEN_EMAIL_"));
    assert!(tok_res.transformed_text.contains("[PII_TOKEN_CREDIT_CARD_"));
    assert_eq!(tok_vault.detokenize_text(&tok_res.transformed_text), input);

    // 3. Refuse mode fails closed
    let cfg_refuse = PiiPolicyConfig {
        enabled: true,
        preset: PiiRegionPreset::Hipaa,
        action: PiiAction::Refuse,
        ..Default::default()
    };
    let err = scan_and_transform_text(input, &cfg_refuse, None).unwrap_err();
    assert_eq!(err.code(), "PII_POLICY_BLOCKED");

    // 4. India DPDP preset detects PAN
    let cfg_in = PiiPolicyConfig {
        enabled: true,
        preset: PiiRegionPreset::Dpdp,
        action: PiiAction::Mask,
        ..Default::default()
    };
    let in_res = scan_and_transform_text("PAN: ABCDE1234F", &cfg_in, None).unwrap();
    assert_eq!(in_res.total_redactions, 1);
    assert_eq!(
        in_res.redactions_by_entity.get(&PiiEntityKind::IndianPan),
        Some(&1)
    );
    assert!(!in_res.transformed_text.contains("ABCDE1234F"));
}

#[test]
fn pii_stream_buffer_never_leaks_split_tokens() {
    let cfg = PiiPolicyConfig {
        enabled: true,
        preset: PiiRegionPreset::Gdpr,
        action: PiiAction::Mask,
        ..Default::default()
    };
    let secret_text = "Please charge card 4532015112830366 or email bob@acme.org immediately.";
    let mut buf = PiiStreamBuffer::new();
    let mut assembled = String::new();
    let mut total_redactions = 0usize;

    // Feed 3 bytes at a time to force arbitrary splits inside PII entities
    for chunk in secret_text.as_bytes().chunks(3) {
        let s = std::str::from_utf8(chunk).unwrap();
        let (out, counts) = buf.push_chunk(s, &cfg, None).unwrap();
        assert!(!out.contains("4532015112830366"));
        assert!(!out.contains("bob@acme.org"));
        total_redactions += counts.values().sum::<usize>();
        assembled.push_str(&out);
    }
    let (tail, tail_counts) = buf.flush(&cfg, None).unwrap();
    total_redactions += tail_counts.values().sum::<usize>();
    assembled.push_str(&tail);

    assert!(!assembled.contains("4532015112830366"));
    assert!(!assembled.contains("bob@acme.org"));
    assert!(assembled.contains("[REDACTED_CREDIT_CARD]"));
    assert!(assembled.contains("[REDACTED_EMAIL]"));
    assert!(total_redactions >= 2);
}
