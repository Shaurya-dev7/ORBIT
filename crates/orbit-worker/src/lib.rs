//! ORBIT OS Process Supervisor, Cross-Platform Local IPC, and Phase 1 Scheduler.

pub mod io_slots;
pub mod ipc;
pub mod scheduler;
pub mod supervisor;

pub use io_slots::{IoSlotPool, IoWaitPermitError};
pub use ipc::{
    connect_ipc, default_ipc_address, read_frame, write_frame, IpcError, IpcListener, IpcStream,
};
pub use scheduler::{SchedulerConfig, SchedulerSnapshot};
pub use supervisor::{RemoteDispatcher, Supervisor, SupervisorConfig, SupervisorHandle};
