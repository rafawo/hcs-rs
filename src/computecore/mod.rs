// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Compute systems, processes and operations: the
//! [computecore API](https://learn.microsoft.com/virtualization/api/hcs/reference/apioverview).
//!
//! ```no_run
//! # fn main() -> hcs_rs::Result<()> {
//! use hcs_rs::computecore::{self, ComputeSystem};
//!
//! println!("{}", computecore::service_properties(None)?);
//! println!("{}", ComputeSystem::enumerate(None)?);
//!
//! // Only virtual machines can be paused.
//! let machine = ComputeSystem::open("my-virtual-machine")?;
//! machine.pause(None)?;
//! machine.resume(None)?;
//! # Ok(())
//! # }
//! ```
//!
//! # Async
//!
//! Every call that takes an [`Operation`] also has an `*_async` form, and
//! [`Process::wait_for_exit_async`] and [`ComputeSystem::wait_for_exit_async`]
//! resolve on exit. They work with any async runtime, and don't block its
//! threads. Some calls only return once Windows has done most of the work,
//! which can wait for a program or for the agent in a VM. So the `*_async`
//! functions make their calls on threads of their own:
//!
//! - Dropping the future doesn't stop a call that has begun, and the handle
//!   stays open until the call returns. If a Linux VM is paused, many calls for
//!   its containers only return when it goes on.
//! - The call has the rights of this process, also if the thread that awaits it
//!   impersonates somebody. The blocking functions make their calls on the
//!   caller's thread.
//! - Somebody else's handle, as in [`ComputeSystem::borrow_raw`], can close as
//!   soon as the future is gone. So that future makes the call itself, which
//!   can block the thread that polls it.
//!
//! The functions of this module, and opening a system or a process, only have
//! a blocking form, as in Windows. A process's standard pipes are
//! [`PipeReader`] and [`PipeWriter`], which block by default and implement the
//! futures-io traits with the `async` feature and tokio's with the `tokio`
//! feature.
//!
//! # Windows versions
//!
//! Every function loads computecore.dll and looks itself up on first use, so
//! a program using this crate starts on any Windows build. A function the
//! running Windows doesn't have fails with `ERROR_PROC_NOT_FOUND`, and a host
//! without computecore.dll fails with `ERROR_MOD_NOT_FOUND`, also after the
//! Windows feature that has it was turned on: the program has to start again.
//! Functions marked "Added in Windows Server 2022" also exist in Windows 11.

#[cfg(feature = "containers")]
mod background;
mod blocking;
mod event;
mod ffi;
mod future;
mod object;
mod operation;
pub(crate) mod pipe;
mod process;
pub(crate) mod request;
mod service;
#[cfg(feature = "sockets")]
pub(crate) mod socket;
mod system;
mod timer;

#[cfg(feature = "containers")]
pub(crate) use background::{Held, to_the_end};
#[cfg(any(feature = "containers", feature = "sockets"))]
pub(crate) use blocking::on_pool;
#[cfg(feature = "containers")]
pub(crate) use blocking::{drop_on_pool, run_blocking};
pub use event::{Event, EventKind, EventOptions};
pub use future::OperationFuture;
#[cfg(any(test, feature = "containers", feature = "sockets"))]
pub(crate) use future::{block_on, block_on_until};
pub use operation::{Operation, OperationType, ProcessInfo, ResourceType};
pub use pipe::{PipeReader, PipeWriter};
#[cfg(feature = "containers")]
pub(crate) use process::GONE;
pub use process::Process;
pub use service::{
    create_empty_guest_state_file, create_empty_runtime_state_file, grant_vm_access,
    grant_vm_group_access, modify_service_settings, processor_compatibility_from_saved_state,
    revoke_vm_access, revoke_vm_group_access, service_properties, submit_wer_report,
};
#[cfg(feature = "containers")]
pub(crate) use service::{grant_access, revoke_access};
pub use system::ComputeSystem;
#[cfg(feature = "containers")]
pub(crate) use timer::sleep;

pub use crate::handle::{Borrowed, RawHcsHandle};

/// Where [`Operation::add_socket`] puts the connection to the other host of
/// a live migration.
pub const LIVE_MIGRATION_SOCKET: &str = "hcs:/VirtualMachine/LiveMigrationSocket";
