//! OWASP-compliant Argon2id password hashing helper for operator/self-hosted credentials.
//!
//! ORBIT Cloud customer passwords are stored exclusively in Neon Managed Better Auth;
//! high-entropy random `orb_...` API keys use constant-time SHA-256 hashing.

use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::{Algorithm, Argon2, Params, Version};

pub const MIN_ARGON2_MEMORY_KIB: u32 = 19_456; // 19 MiB (OWASP 2026 minimum)
pub const MIN_ARGON2_TIME_COST: u32 = 2;
pub const MIN_ARGON2_PARALLELISM: u32 = 1;

#[derive(Debug, Clone, Copy)]
pub struct Argon2Policy {
    pub memory_kib: u32,
    pub time_cost: u32,
    pub parallelism: u32,
}

impl Default for Argon2Policy {
    fn default() -> Self {
        Self {
            memory_kib: MIN_ARGON2_MEMORY_KIB,
            time_cost: MIN_ARGON2_TIME_COST,
            parallelism: MIN_ARGON2_PARALLELISM,
        }
    }
}

impl Argon2Policy {
    pub fn validate(self) -> Result<(), String> {
        if self.memory_kib < MIN_ARGON2_MEMORY_KIB {
            return Err(format!(
                "Argon2id memory_kib {} is below OWASP minimum {}",
                self.memory_kib, MIN_ARGON2_MEMORY_KIB
            ));
        }
        if self.time_cost < MIN_ARGON2_TIME_COST {
            return Err(format!(
                "Argon2id time_cost {} is below OWASP minimum {}",
                self.time_cost, MIN_ARGON2_TIME_COST
            ));
        }
        if self.parallelism < MIN_ARGON2_PARALLELISM {
            return Err("Argon2id parallelism must be >= 1".to_string());
        }
        Ok(())
    }
}

/// Hashes a human-chosen password using Argon2id (0x13) with a unique >= 16-byte CSPRNG salt.
pub fn hash_password_argon2id(password: &str, policy: Argon2Policy) -> Result<String, String> {
    if password.is_empty() {
        return Err("Password must not be empty".to_string());
    }
    policy.validate()?;

    let mut salt_bytes = [0u8; 16];
    getrandom::fill(&mut salt_bytes).map_err(|e| format!("CSPRNG salt error: {e}"))?;
    let salt =
        SaltString::encode_b64(&salt_bytes).map_err(|e| format!("Salt encode error: {e}"))?;

    let params = Params::new(
        policy.memory_kib,
        policy.time_cost,
        policy.parallelism,
        Some(32),
    )
    .map_err(|e| format!("Argon2 params error: {e}"))?;
    let argon2 = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let hash = argon2
        .hash_password(password.as_bytes(), &salt)
        .map_err(|e| format!("Argon2 hash error: {e}"))?;
    Ok(hash.to_string())
}

/// Verifies a password against an Argon2id PHC string in constant time.
pub fn verify_password_argon2id(password: &str, phc_hash: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(phc_hash) else {
        return false;
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn argon2id_enforces_owasp_minimums_and_verifies_constant_time() {
        let weak_mem = Argon2Policy {
            memory_kib: 4096,
            time_cost: 2,
            parallelism: 1,
        };
        assert!(hash_password_argon2id("correct-horse-battery", weak_mem).is_err());

        let weak_time = Argon2Policy {
            memory_kib: MIN_ARGON2_MEMORY_KIB,
            time_cost: 1,
            parallelism: 1,
        };
        assert!(hash_password_argon2id("correct-horse-battery", weak_time).is_err());

        let h1 = hash_password_argon2id("correct-horse-battery", Argon2Policy::default())
            .expect("hash 1");
        let h2 = hash_password_argon2id("correct-horse-battery", Argon2Policy::default())
            .expect("hash 2");
        assert!(h1.starts_with("$argon2id$v=19$"));
        assert_ne!(
            h1, h2,
            "unique CSPRNG salt must produce distinct PHC strings"
        );
        assert!(verify_password_argon2id("correct-horse-battery", &h1));
        assert!(!verify_password_argon2id("wrong-password", &h1));
    }
}
