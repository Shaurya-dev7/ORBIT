//! Private offline Ed25519 license issuer CLI for ORBIT.
//! NEVER ship this binary to customer containers (`deploy/Dockerfile.prod`).

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand, ValueEnum};
use ed25519_dalek::SigningKey;
use orbit_core::{
    decode_license_claims_unverified, parse_seed_hex, parse_verifying_key_hex,
    sign_license_claims_with_seed, verify_license_with_context, LicenseClaims, LicenseEvalContext,
    LicenseTier, DEFAULT_LICENSE_KID,
};
use time::format_description::well_known::Rfc3339;
use time::{Duration, OffsetDateTime};
use uuid::Uuid;
use zeroize::Zeroizing;

#[derive(Parser)]
#[command(
    name = "orbit-keygen",
    version,
    about = "Private offline Ed25519 license issuer CLI for ORBIT (never ship to customers)"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Generate a fresh 32-byte Ed25519 signing seed file and print its public verifying key.
    GenerateKeypair {
        /// Output path for the 64-char hex secret seed.
        #[arg(long)]
        out_seed: PathBuf,
        /// Overwrite existing seed file if it already exists.
        #[arg(long, default_value_t = false)]
        force: bool,
    },
    /// Issue a signed offline `orb_lic_v1...` license token.
    Issue {
        /// Path to a file containing the 64-char hex Ed25519 secret seed.
        #[arg(long, conflicts_with = "seed_env")]
        seed_file: Option<PathBuf>,
        /// Environment variable name holding the 64-char hex Ed25519 secret seed.
        #[arg(long, default_value = "ORBIT_MASTER_SIGNING_SEED")]
        seed_env: String,
        /// Key identifier for rotation (e.g. k1, k2).
        #[arg(long, default_value = DEFAULT_LICENSE_KID)]
        kid: String,
        /// Customer organization / subject name.
        #[arg(long)]
        subject: String,
        /// License tier.
        #[arg(long)]
        tier: TierArg,
        /// Validity period in days.
        #[arg(long, conflicts_with_all = ["hours", "perpetual"])]
        days: Option<u32>,
        /// Validity period in hours (useful for short demos).
        #[arg(long, conflicts_with_all = ["days", "perpetual"])]
        hours: Option<u32>,
        /// Issue a perpetual license without an expiration timestamp.
        #[arg(long, default_value_t = false)]
        perpetual: bool,
        /// Renewal grace period in hours after `expires_at` (default 0).
        #[arg(long, default_value_t = 0)]
        grace_hours: u32,
        /// Optional maximum tenant count.
        #[arg(long)]
        max_tenants: Option<usize>,
        /// Optional maximum concurrent task count.
        #[arg(long)]
        max_concurrent_tasks: Option<usize>,
        /// Comma-separated feature flags (e.g. oidc_rbac,multi_region).
        #[arg(long)]
        features: Option<String>,
        /// Optional deployment binding (`ORBIT_DEPLOYMENT_ID` match).
        #[arg(long)]
        deployment_binding: Option<String>,
        /// Optional maximum ORBIT semver ceiling (e.g. 1.99.99).
        #[arg(long)]
        max_orbit_version: Option<String>,
        /// Optional output `.lic` file path to write the signed token.
        #[arg(long)]
        out_file: Option<PathBuf>,
    },
    /// Verify a signed `orb_lic_v1...` token against a 64-char hex public key.
    Verify {
        /// License token (`orb_lic_v1...`).
        token: String,
        /// 64-character hex Ed25519 verifying key.
        #[arg(long)]
        public_key_hex: String,
        /// Optional `ORBIT_DEPLOYMENT_ID` to test deployment binding.
        #[arg(long)]
        deployment_id: Option<String>,
    },
    /// Decode and print claims JSON without verifying signature (support debugging).
    Inspect {
        /// License token (`orb_lic_v1...`).
        token: String,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum TierArg {
    Startup,
    Enterprise,
}

impl From<TierArg> for LicenseTier {
    fn from(value: TierArg) -> Self {
        match value {
            TierArg::Startup => LicenseTier::Startup,
            TierArg::Enterprise => LicenseTier::Enterprise,
        }
    }
}

fn write_secret_seed_file(path: &Path, hex_seed: &str, force: bool) -> Result<()> {
    if path.exists() && !force {
        bail!(
            "refusing to overwrite existing seed file '{}' (pass --force to overwrite)",
            path.display()
        );
    }
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)
            .with_context(|| format!("failed to open seed file '{}'", path.display()))?;
        f.write_all(format!("{hex_seed}\n").as_bytes())
            .with_context(|| format!("failed to write seed file '{}'", path.display()))?;
    }
    #[cfg(not(unix))]
    {
        fs::write(path, format!("{hex_seed}\n"))
            .with_context(|| format!("failed to write seed file '{}'", path.display()))?;
    }
    Ok(())
}

fn load_seed_bytes(seed_file: Option<&PathBuf>, seed_env: &str) -> Result<Zeroizing<[u8; 32]>> {
    let raw_hex = if let Some(path) = seed_file {
        Zeroizing::new(
            fs::read_to_string(path)
                .with_context(|| format!("failed to read seed file '{}'", path.display()))?,
        )
    } else {
        Zeroizing::new(
            std::env::var(seed_env)
                .with_context(|| format!("missing --seed-file or env var '{seed_env}'"))?,
        )
    };
    let parsed = parse_seed_hex(&raw_hex).map_err(|e| anyhow::anyhow!("{e}"))?;
    Ok(Zeroizing::new(parsed))
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Commands::GenerateKeypair { out_seed, force } => {
            let mut seed = Zeroizing::new([0u8; 32]);
            getrandom::fill(seed.as_mut())
                .map_err(|e| anyhow::anyhow!("OS CSPRNG failure: {e}"))?;
            let hex_seed = Zeroizing::new(hex::encode(*seed));
            write_secret_seed_file(&out_seed, &hex_seed, force)?;

            let signing_key = SigningKey::from_bytes(&seed);
            let pk_bytes = signing_key.verifying_key().to_bytes();
            let pk_hex = hex::encode(pk_bytes);
            let rust_bytes = pk_bytes
                .iter()
                .map(|b| format!("0x{b:02x}"))
                .collect::<Vec<_>>()
                .join(", ");

            println!("ORBIT_BUILD_LICENSE_PUBKEY_HEX={pk_hex}");
            println!("RUST_PUBLIC_KEY_BYTES=[{rust_bytes}]");
            println!("SEED_FILE={}", out_seed.display());
            println!("WARNING: Back up the seed file offline and NEVER commit it to Git.");
        }
        Commands::Issue {
            seed_file,
            seed_env,
            kid,
            subject,
            tier,
            days,
            hours,
            perpetual,
            grace_hours,
            max_tenants,
            max_concurrent_tasks,
            features,
            deployment_binding,
            max_orbit_version,
            out_file,
        } => {
            let seed = load_seed_bytes(seed_file.as_ref(), &seed_env)?;
            let now = OffsetDateTime::now_utc();
            let expires_at = if perpetual {
                None
            } else if let Some(d) = days {
                Some(now + Duration::days(i64::from(d)))
            } else if let Some(h) = hours {
                Some(now + Duration::hours(i64::from(h)))
            } else {
                bail!("must specify --days <u32>, --hours <u32>, or --perpetual");
            };

            let parsed_features = features
                .map(|csv| {
                    csv.split(',')
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();

            let license_id = format!("lic_{}", Uuid::now_v7().simple());
            let claims = LicenseClaims {
                license_id: license_id.clone(),
                tier: tier.into(),
                subject: subject.clone(),
                kid,
                issued_at: now,
                not_before: Some(now),
                expires_at,
                grace_hours,
                max_orbit_version,
                deployment_binding: deployment_binding.clone(),
                max_tenants,
                max_concurrent_tasks,
                features: parsed_features,
            };

            let (token, pk_bytes) = sign_license_claims_with_seed(&claims, &seed)
                .map_err(|e| anyhow::anyhow!("{e}"))?;

            // Self-verify with strict verification + policy context before outputting.
            let mut ctx = LicenseEvalContext::new(now, env!("CARGO_PKG_VERSION"));
            ctx.deployment_id = deployment_binding;
            verify_license_with_context(&token, &pk_bytes, &ctx)
                .map_err(|e| anyhow::anyhow!("self-verification failed: {e}"))?;

            if let Some(ref out_path) = out_file {
                if let Some(parent) = out_path.parent() {
                    if !parent.as_os_str().is_empty() {
                        fs::create_dir_all(parent)?;
                    }
                }
                fs::write(out_path, format!("{token}\n"))?;
            }

            println!("license_id:  {license_id}");
            println!("subject:     {subject}");
            println!("tier:        {}", claims.tier);
            println!(
                "issued_at:   {}",
                now.format(&Rfc3339).unwrap_or_else(|_| now.to_string())
            );
            println!(
                "expires_at:  {}",
                expires_at
                    .map(|dt| dt.format(&Rfc3339).unwrap_or_else(|_| dt.to_string()))
                    .unwrap_or_else(|| "perpetual".to_string())
            );
            println!("token:       {token}");
        }
        Commands::Verify {
            token,
            public_key_hex,
            deployment_id,
        } => {
            let pk =
                parse_verifying_key_hex(&public_key_hex).map_err(|e| anyhow::anyhow!("{e}"))?;
            let mut ctx =
                LicenseEvalContext::new(OffsetDateTime::now_utc(), env!("CARGO_PKG_VERSION"));
            ctx.deployment_id = deployment_id;
            let status = verify_license_with_context(&token, &pk, &ctx)
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            println!("{}", serde_json::to_string_pretty(&status)?);
        }
        Commands::Inspect { token } => {
            let claims =
                decode_license_claims_unverified(&token).map_err(|e| anyhow::anyhow!("{e}"))?;
            println!("{}", serde_json::to_string_pretty(&claims)?);
        }
    }
    Ok(())
}
