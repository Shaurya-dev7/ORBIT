//! Portable Tier 2 Wasmtime sandbox with hard memory, fuel, and wall-time quotas.

use std::sync::Arc;
use std::time::{Duration, Instant};

use orbit_core::{
    validate_sandbox_policy, CoreError, IsolationTier, SandboxExecutionMetrics,
    DEFAULT_WASM_MAX_FUEL,
};
use wasmtime::{Config, Engine, Module, Store, StoreLimits, StoreLimitsBuilder, Trap};

use crate::{SandboxError, SandboxExecRequest, SandboxExecResult, SandboxExecutor, SandboxPayload};

/// Hardened Wasmtime executor enforcing memory limits, deterministic fuel, and epoch timeouts.
#[derive(Clone)]
pub struct WasmSandboxExecutor {
    engine: Arc<Engine>,
}

impl WasmSandboxExecutor {
    pub fn new() -> Result<Self, SandboxError> {
        let mut cfg = Config::new();
        cfg.consume_fuel(true);
        cfg.epoch_interruption(true);
        let engine = Engine::new(&cfg).map_err(|e| CoreError::SandboxUnavailable {
            reason: format!("failed to initialize Wasmtime engine: {e}"),
        })?;
        Ok(Self {
            engine: Arc::new(engine),
        })
    }

    pub fn execute_sync(
        &self,
        request: SandboxExecRequest,
    ) -> Result<SandboxExecResult, SandboxError> {
        validate_sandbox_policy(&request.policy, &request.active_caps, request.now)?;
        let SandboxPayload::Wasm {
            wasm_bytes,
            input_json,
        } = request.payload
        else {
            return Err(CoreError::SandboxPolicyViolation {
                reason: "WasmSandboxExecutor received non-Wasm payload".to_string(),
            }
            .into());
        };

        let quota = &request.policy.quota;
        let max_fuel = quota.max_wasm_fuel.unwrap_or(DEFAULT_WASM_MAX_FUEL);

        let module = Module::new(&self.engine, &wasm_bytes).map_err(|e| {
            CoreError::SandboxExecutionFailed {
                reason: format!("invalid Wasm module: {e}"),
            }
        })?;

        let limits = StoreLimitsBuilder::new()
            .memory_size(quota.max_memory_bytes as usize)
            .instances(1)
            .tables(2)
            .memories(1)
            .build();
        let mut store: Store<StoreLimits> = Store::new(&self.engine, limits);
        store.limiter(|lim| lim);
        store
            .set_fuel(max_fuel)
            .map_err(|e| CoreError::SandboxExecutionFailed {
                reason: format!("failed to set Wasm fuel: {e}"),
            })?;

        // Epoch ticker: 10ms per tick.
        let tick_ms: u64 = 10;
        let deadline_ticks = (quota.max_wall_time_ms / tick_ms).max(1);
        store.set_epoch_deadline(deadline_ticks);
        store.epoch_deadline_trap();

        let ticker_stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let ticker_stop_bg = Arc::clone(&ticker_stop);
        let engine_bg = Arc::clone(&self.engine);
        let ticker_handle = std::thread::spawn(move || {
            while !ticker_stop_bg.load(std::sync::atomic::Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(tick_ms));
                engine_bg.increment_epoch();
            }
        });

        let started = Instant::now();
        let exec_res = (|| -> Result<serde_json::Value, CoreError> {
            let instance = wasmtime::Instance::new(&mut store, &module, &[]).map_err(|e| {
                CoreError::SandboxExecutionFailed {
                    reason: format!("Wasm instantiation failed: {e}"),
                }
            })?;

            // Prefer full JSON ABI (`memory` + `alloc(i32)->i32` + `run(i32, i32)->i64`).
            if let (Some(mem), Some(alloc_fn), Ok(run_json)) = (
                instance.get_memory(&mut store, "memory"),
                instance
                    .get_typed_func::<i32, i32>(&mut store, "alloc")
                    .ok(),
                instance.get_typed_func::<(i32, i32), i64>(&mut store, "run"),
            ) {
                let input_bytes = serde_json::to_vec(&input_json).map_err(|e| {
                    CoreError::SandboxExecutionFailed {
                        reason: format!("failed to serialize input_json: {e}"),
                    }
                })?;
                let in_len = i32::try_from(input_bytes.len()).map_err(|_| {
                    CoreError::SandboxQuotaExceeded {
                        reason: "input payload exceeds Wasm 32-bit address space".to_string(),
                    }
                })?;
                let in_ptr = alloc_fn
                    .call(&mut store, in_len)
                    .map_err(|e| classify_wasm_err(&e))?;
                mem.write(&mut store, in_ptr as usize, &input_bytes)
                    .map_err(|e| CoreError::SandboxQuotaExceeded {
                        reason: format!("Wasm memory write failed: {e}"),
                    })?;

                let packed = run_json
                    .call(&mut store, (in_ptr, in_len))
                    .map_err(|e| classify_wasm_err(&e))?;
                let out_ptr = ((packed as u64) >> 32) as usize;
                let out_len = ((packed as u64) & 0xFFFF_FFFF) as usize;
                if out_len > quota.max_output_bytes {
                    return Err(CoreError::SandboxQuotaExceeded {
                        reason: format!(
                            "Wasm output length {out_len} exceeds max_output_bytes {}",
                            quota.max_output_bytes
                        ),
                    });
                }
                let mut out_buf = vec![0u8; out_len];
                mem.read(&store, out_ptr, &mut out_buf).map_err(|e| {
                    CoreError::SandboxExecutionFailed {
                        reason: format!("Wasm memory read failed: {e}"),
                    }
                })?;
                let parsed: serde_json::Value = serde_json::from_slice(&out_buf).map_err(|e| {
                    CoreError::SandboxExecutionFailed {
                        reason: format!("Wasm guest returned invalid UTF-8 JSON: {e}"),
                    }
                })?;
                return Ok(parsed);
            }

            // Fallback lightweight numeric ABI: `run(i64) -> i64`.
            if let Ok(run_i64) = instance.get_typed_func::<i64, i64>(&mut store, "run") {
                let arg = input_json.as_i64().unwrap_or(0);
                let val = run_i64
                    .call(&mut store, arg)
                    .map_err(|e| classify_wasm_err(&e))?;
                return Ok(serde_json::json!({ "result": val }));
            }

            Err(CoreError::SandboxExecutionFailed {
                reason: "Wasm module must export `run(i32, i32) -> i64` (+ `memory`/`alloc`) or `run(i64) -> i64`".to_string(),
            })
        })();

        ticker_stop.store(true, std::sync::atomic::Ordering::Relaxed);
        let _ = ticker_handle.join();
        let wall_time_ms = started.elapsed().as_millis() as u64;
        let remaining_fuel = store.get_fuel().unwrap_or(0);
        let fuel_consumed = max_fuel.saturating_sub(remaining_fuel);

        match exec_res {
            Ok(output_json) => Ok(SandboxExecResult {
                output_json,
                stdout: String::new(),
                stderr: String::new(),
                metrics: SandboxExecutionMetrics {
                    tier: IsolationTier::Tier2Wasm,
                    wall_time_ms,
                    fuel_consumed: Some(fuel_consumed),
                    timed_out: false,
                    quota_exceeded: false,
                },
            }),
            Err(e) => Err(e.into()),
        }
    }
}

#[async_trait::async_trait]
impl SandboxExecutor for WasmSandboxExecutor {
    fn tier(&self) -> IsolationTier {
        IsolationTier::Tier2Wasm
    }

    async fn execute(
        &self,
        request: SandboxExecRequest,
    ) -> Result<SandboxExecResult, SandboxError> {
        let exec = self.clone();
        tokio::task::spawn_blocking(move || exec.execute_sync(request))
            .await
            .map_err(|e| CoreError::SandboxExecutionFailed {
                reason: format!("Wasm sandbox worker panicked: {e}"),
            })?
    }
}

fn classify_wasm_err(err: &wasmtime::Error) -> CoreError {
    if let Some(trap) = err.downcast_ref::<Trap>() {
        match trap {
            Trap::OutOfFuel => {
                return CoreError::SandboxQuotaExceeded {
                    reason: "Wasm fuel exhausted".to_string(),
                };
            }
            Trap::Interrupt => {
                return CoreError::SandboxQuotaExceeded {
                    reason: "Wasm wall-time epoch deadline exceeded".to_string(),
                };
            }
            Trap::MemoryOutOfBounds | Trap::AllocationTooLarge => {
                return CoreError::SandboxQuotaExceeded {
                    reason: format!("Wasm memory quota exceeded ({trap})"),
                };
            }
            _ => {}
        }
    }
    let msg = err.to_string();
    if msg.contains("fuel") || msg.contains("epoch") || msg.contains("memory") {
        CoreError::SandboxQuotaExceeded { reason: msg }
    } else {
        CoreError::SandboxExecutionFailed { reason: msg }
    }
}
