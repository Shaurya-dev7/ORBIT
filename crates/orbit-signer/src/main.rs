//! Standalone `orbit-signer` daemon binary holding Ed25519 receipt signing keys
//! outside the `orbitd` kernel process boundary.

use std::path::PathBuf;

use clap::Parser;
use orbit_signer::{run_signer_daemon, SignerDaemonConfig};

#[derive(Debug, Parser)]
#[command(name = "orbit-signer", about = "ORBIT isolated receipt signer daemon")]
struct Args {
    /// Named pipe (Windows) or Unix socket path (Linux/macOS) to bind.
    #[arg(long, env = "ORBIT_SIGNER_ENDPOINT")]
    endpoint: String,
    /// Protected keystore file path holding encrypted/0600 Ed25519 receipt keys.
    #[arg(long, env = "ORBIT_SIGNER_KEYSTORE")]
    keystore: PathBuf,
}

#[tokio::main]
async fn main() {
    let args = Args::parse();
    if let Err(err) = run_signer_daemon(SignerDaemonConfig {
        endpoint: args.endpoint,
        keystore_path: args.keystore,
    })
    .await
    {
        eprintln!("orbit-signer error: {err}");
        std::process::exit(1);
    }
}
