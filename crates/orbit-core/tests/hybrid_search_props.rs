//! Unit & property tests for pure Hybrid Memory Retrieval (`BM25 + Vector RRF`, `orbit-core`).

use orbit_core::{
    binary_quantize_sign, cosine_similarity, decode_embedding_f32_le, encode_embedding_f32_le,
    fuse_rrf, hamming_distance, validate_embedding, DEFAULT_RRF_K, MAX_EMBEDDING_DIM,
};
use proptest::prelude::*;

#[test]
fn hybrid_rrf_boosts_dual_matches_and_validates_dimensions() {
    let lex = vec![("doc_both".to_string(), 1), ("doc_lex_only".to_string(), 2)];
    let vec_r = vec![("doc_vec_only".to_string(), 1), ("doc_both".to_string(), 2)];
    let fused = fuse_rrf(&lex, &vec_r, DEFAULT_RRF_K);
    assert_eq!(fused[0].0, "doc_both");
    assert!(fused[0].1 > fused[1].1);

    // Dimension mismatch & invalid float safety
    assert_eq!(cosine_similarity(&[1.0, 0.0], &[1.0, 0.0, 0.0]), 0.0);
    assert_eq!(cosine_similarity(&[0.0, 0.0], &[1.0, 0.0]), 0.0);
    assert!(!validate_embedding(&[]));
    assert!(!validate_embedding(&[f32::NAN, 1.0]));
    assert!(!validate_embedding(&vec![0.1; MAX_EMBEDDING_DIM + 1]));
    assert!(decode_embedding_f32_le(&[1, 2, 3]).is_none());
}

#[test]
fn binary_quantization_prefilter_and_cosine_rank_paraphrases_accurately() {
    let query = vec![0.9, 0.4, -0.2, 0.1];
    let match_vec = vec![0.88, 0.42, -0.18, 0.12];
    let far_vec = vec![-0.9, -0.4, 0.2, -0.1];

    let q_bits = binary_quantize_sign(&query);
    let m_bits = binary_quantize_sign(&match_vec);
    let f_bits = binary_quantize_sign(&far_vec);

    assert!(hamming_distance(&q_bits, &m_bits) < hamming_distance(&q_bits, &f_bits));
    assert!(cosine_similarity(&query, &match_vec) > 0.99);
    assert!(cosine_similarity(&query, &far_vec) < -0.99);
}

proptest! {
    #[test]
    fn prop_f32_le_roundtrip_and_cosine_bounds(
        v1 in prop::collection::vec(-100.0f32..100.0f32, 1..64),
    ) {
        prop_assume!(validate_embedding(&v1));
        let bytes = encode_embedding_f32_le(&v1);
        let decoded = decode_embedding_f32_le(&bytes).expect("valid encoded embedding");
        prop_assert_eq!(decoded, v1.clone());
        let self_sim = cosine_similarity(&v1, &v1);
        if v1.iter().any(|&x| x != 0.0) {
            prop_assert!((self_sim - 1.0).abs() < 1e-6);
        } else {
            prop_assert_eq!(self_sim, 0.0);
        }
    }
}
