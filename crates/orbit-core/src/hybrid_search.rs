//! Pure, zero-I/O Hybrid Memory Retrieval math (`BM25 + Vector RRF`, `orbit-core`).
//!
//! Provides deterministic `f32` little-endian embedding encoding/decoding, 1-bit sign
//! binary quantization + Hamming distance pre-filtering, cosine similarity, and
//! Reciprocal Rank Fusion (`k = 60`).

use std::collections::BTreeMap;

pub const MAX_EMBEDDING_DIM: usize = 4096;
pub const DEFAULT_RRF_K: f64 = 60.0;

/// Returns `true` when `vec` has dimension in `1..=MAX_EMBEDDING_DIM` and all elements are finite.
#[must_use]
pub fn validate_embedding(vec: &[f32]) -> bool {
    !vec.is_empty() && vec.len() <= MAX_EMBEDDING_DIM && vec.iter().all(|v| v.is_finite())
}

/// Encodes an `f32` slice into compact little-endian bytes.
#[must_use]
pub fn encode_embedding_f32_le(vec: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(vec.len() * 4);
    for &v in vec {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

/// Decodes little-endian `f32` bytes, validating finite values and dimension bounds `1..=4096`.
#[must_use]
pub fn decode_embedding_f32_le(bytes: &[u8]) -> Option<Vec<f32>> {
    if bytes.is_empty() || !bytes.len().is_multiple_of(4) {
        return None;
    }
    let dim = bytes.len() / 4;
    if dim == 0 || dim > MAX_EMBEDDING_DIM {
        return None;
    }
    let mut out = Vec::with_capacity(dim);
    for &chunk in bytes.as_chunks::<4>().0 {
        let v = f32::from_le_bytes(chunk);
        if !v.is_finite() {
            return None;
        }
        out.push(v);
    }
    Some(out)
}

/// 1-bit sign binary quantization (`v >= 0.0` -> `1`, `v < 0.0` -> `0`) packed into `u64` words.
#[must_use]
pub fn binary_quantize_sign(vec: &[f32]) -> Vec<u64> {
    let words = vec.len().div_ceil(64);
    let mut out = vec![0u64; words];
    for (idx, &v) in vec.iter().enumerate() {
        if v >= 0.0 {
            out[idx / 64] |= 1u64 << (idx % 64);
        }
    }
    out
}

/// Computes bitwise Hamming distance between two binary-quantized sign vectors.
#[must_use]
pub fn hamming_distance(a: &[u64], b: &[u64]) -> u32 {
    let mut dist: u32 = a
        .iter()
        .zip(b.iter())
        .map(|(x, y)| (x ^ y).count_ones())
        .sum();
    let len_diff = a.len().abs_diff(b.len());
    if len_diff > 0 {
        dist = dist.saturating_add((len_diff as u32).saturating_mul(64));
    }
    dist
}

/// Computes cosine similarity in `[-1.0, 1.0]`, returning `0.0` on dimension mismatch or zero norm.
#[must_use]
pub fn cosine_similarity(a: &[f32], b: &[f32]) -> f64 {
    if a.is_empty() || a.len() != b.len() {
        return 0.0;
    }
    let mut dot = 0.0f64;
    let mut norm_a = 0.0f64;
    let mut norm_b = 0.0f64;
    for (&x, &y) in a.iter().zip(b.iter()) {
        let xf = f64::from(x);
        let yf = f64::from(y);
        if !xf.is_finite() || !yf.is_finite() {
            return 0.0;
        }
        dot += xf * yf;
        norm_a += xf * xf;
        norm_b += yf * yf;
    }
    let denom = norm_a.sqrt() * norm_b.sqrt();
    if denom <= 0.0 || !denom.is_finite() {
        0.0
    } else {
        (dot / denom).clamp(-1.0, 1.0)
    }
}

/// Fuses lexical and vector rank lists via Reciprocal Rank Fusion:
/// `score(id) = sum(1.0 / (k + rank))` with deterministic descending sort.
#[must_use]
pub fn fuse_rrf(
    lexical_ranks: &[(String, usize)],
    vector_ranks: &[(String, usize)],
    k: f64,
) -> Vec<(String, f64)> {
    let k_eff = if k.is_finite() && k > 0.0 {
        k
    } else {
        DEFAULT_RRF_K
    };
    let mut scores: BTreeMap<String, f64> = BTreeMap::new();
    for (id, rank) in lexical_ranks {
        let r = (*rank).max(1) as f64;
        *scores.entry(id.clone()).or_insert(0.0) += 1.0 / (k_eff + r);
    }
    for (id, rank) in vector_ranks {
        let r = (*rank).max(1) as f64;
        *scores.entry(id.clone()).or_insert(0.0) += 1.0 / (k_eff + r);
    }
    let mut fused: Vec<(String, f64)> = scores.into_iter().collect();
    fused.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    fused
}
