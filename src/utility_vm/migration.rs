// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Live migration of utility VMs.

use std::os::windows::io::AsSocket;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use serde::{Deserialize, Serialize};
use winerror_rs::{Error, Result, codes};

use super::{UtilityVm, UtilityVmBuilder};
use crate::Guid;
use crate::computecore::{ComputeSystem, LIVE_MIGRATION_SOCKET, OperationFuture, block_on};
use crate::error::from_document;
use crate::json::{from_json, from_value, to_json};
use crate::schema::migration::{
    CompatibilityInfo, MigrationCancelOptions, MigrationFinalOperation, MigrationFinalizedOptions,
    MigrationInitializeOptions, MigrationMemoryTransport, MigrationNetworkSettings,
    MigrationOrigin, MigrationStartOptions, MigrationTransferOptions, StartOptions,
};
use crate::schema::responses::system::Properties;
use crate::sync::{Promise, detach};

/// The name of the query for what the source needs of its host.
const COMPATIBILITY: &str = "CompatibilityInfo";

/// What both sides of a live migration have to know, from
/// [`UtilityVm::prepare_migration`]. It serializes, to get to the other host.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct MigrationInfo {
    /// What the VM needs of its host.
    pub compatibility: CompatibilityInfo,
    /// The number that both sides give their connection. It is random, so that
    /// migrations at the same time have different ones.
    pub session: u32,
}

/// Reads HCS's answer to the query [`COMPATIBILITY`].
fn compatibility(answer: &str) -> Result<CompatibilityInfo> {
    const WHAT: &str = "what the VM needs of its host";
    let mut properties: Properties = from_json(answer, WHAT)?;
    let answer = properties.property_responses.remove(COMPATIBILITY);
    let answer = answer.unwrap_or_default();
    match answer.error {
        Some(error) => Err(Error::with_detail(
            from_document(error.error),
            to_json(&error),
        )),
        None => from_value(answer.response, WHAT),
    }
}

fn options(origin: MigrationOrigin) -> MigrationInitializeOptions {
    MigrationInitializeOptions {
        origin: Some(origin),
        memory_transport: Some(MigrationMemoryTransport::TCP),
        ..MigrationInitializeOptions::default()
    }
}

fn start_options(info: &MigrationInfo) -> MigrationStartOptions {
    MigrationStartOptions {
        network_settings: Some(MigrationNetworkSettings {
            session_id: Some(info.session),
        }),
    }
}

impl UtilityVmBuilder {
    /// Leaves out what a VM can't be [migrated](UtilityVm::prepare_migration)
    /// with: the device that shares the host's folders with a Linux VM.
    /// Sharing one fails then.
    pub fn migratable(mut self) -> Self {
        self.machine.devices.plan9 = None;
        self
    }

    /// Makes the VM the destination of a live migration, with what
    /// [`UtilityVm::prepare_migration`] returned for the source. Describe
    /// the VM as the source is, with the disks that were attached to it; only
    /// its ID, and the paths on this host, can differ. Call
    /// [`UtilityVm::receive`] instead of [`UtilityVm::start`].
    pub fn migrated_from(mut self, source: &MigrationInfo) -> Self {
        self.machine.migration_options = Some(MigrationInitializeOptions {
            compatibility_data: Some(source.compatibility.clone()),
            ..options(MigrationOrigin::Destination)
        });
        self
    }
}

/// Live migration, which moves a running VM to another host while its
/// programs keep running. Needs a Windows version that has it, such as
/// Windows Server 2025. It is only tested with Linux VMs, and hcsshim only
/// moves those.
///
/// The VM must be [`migratable`](UtilityVmBuilder::migratable). The two hosts
/// connect over TCP, and also have to pass on the source's [`MigrationInfo`],
/// which serializes, and whether the transfer worked:
///
/// | Source | Destination |
/// | --- | --- |
/// | [`prepare_migration`](Self::prepare_migration) | |
/// | | create the VM with [`migrated_from`](UtilityVmBuilder::migrated_from) |
/// | [`send`](Self::send) | [`receive`](Self::receive), at the same time |
/// | [`finish_migration(Stop)`](Self::finish_migration) | [`finish_migration(Resume)`](Self::finish_migration) |
///
/// Only the VM's memory and state are sent. What else it has:
///
/// - **Disks:** The destination has to be created with all of them, also with
///   those that were attached while the source ran, at the same controller and
///   LUN. HCS doesn't copy their contents.
/// - **Networks and PCI devices:** Detach them before, and attach them again on
///   the destination.
/// - **The agent's connection:** HCS doesn't connect to the agent again on the
///   destination. To run commands there, create both VMs with an external guest
///   connection (see the `guest` module). The agent connects again as soon as
///   the VM runs there.
///
/// # When it fails
///
/// Windows Server 2025 can't cancel a migration, so
/// [`prepare_migration`](Self::prepare_migration) has no way back. Connect the
/// two hosts and create the destination as far as that goes before. What is left
/// then depends on how far the migration got:
///
/// - **Before [`send`](Self::send):** The source runs on, for as long as it
///   likes, and can still move. If the destination fails, another one works with
///   the same [`MigrationInfo`].
/// - **After a [`send`](Self::send) that failed:** The source's programs run on
///   for five minutes, and then Windows ends the VM. Until then it can't be sent
///   again, saved, paused or resumed.
///
///   If the VM itself came to this host by a migration, the Host Compute Service
///   crashes when the VM ends, whoever ends it. Other VMs run on, but every
///   handle to a compute system fails with `HCS_E_SERVICE_DISCONNECT` from then
///   on: [open](crate::computecore::ComputeSystem::open) them again.
/// - **If the connection ends in the middle:** Neither [`send`](Self::send) nor
///   [`receive`](Self::receive) returns, until its own VM is
///   [terminated](Self::terminate).
/// - **After a transfer that worked on both sides:** If the destination can't go
///   on, take the source back: [`finish_migration(Stop)`](Self::finish_migration)
///   there, and [`finish_migration(Resume)`](Self::finish_migration) here. Its
///   programs go on, but nothing can use its Hyper-V sockets any more, so the
///   agent is lost, until it moves again.
///
/// The destination of a transfer that failed has stopped, and can only be
/// [closed](Self::close).
///
/// # Example
///
/// This is the destination's side:
///
/// ```no_run
/// use std::net::TcpStream;
/// use std::path::Path;
/// use std::time::Duration;
///
/// use hcs_rs::computecore::grant_vm_access;
/// use hcs_rs::guest::{GuestConnection, GuestListener};
/// use hcs_rs::schema::migration::MigrationFinalOperation;
/// use hcs_rs::schema::virtual_machines::resources::storage::Attachment;
/// use hcs_rs::utility_vm::{MigrationInfo, UtilityVm};
///
/// fn take_over(
///     source: &TcpStream,
///     info: &MigrationInfo,
/// ) -> hcs_rs::Result<(UtilityVm, GuestConnection)> {
///     let (kernel, initrd) = (Path::new(r"C:\linux\kernel"), Path::new(r"C:\linux\initrd.img"));
///     // A disk that the source attached with `lun(1)`.
///     let data = r"\\storage\vms\data.vhdx";
///     grant_vm_access("moved", Path::new(data))?;
///     let vm = UtilityVm::linux("moved", kernel, initrd)
///         .external_guest_connection()
///         .migratable()
///         .migrated_from(info)
///         .configure(|vm| {
///             let data = Attachment { path: data.to_owned(), ..Attachment::default() };
///             for controller in vm.devices.scsi.values_mut() {
///                 controller.attachments.insert(1, data.clone());
///             }
///         })
///         .create()?;
///     // Before the agent connects.
///     let mut listener = GuestListener::bind(&vm)?;
///     vm.receive(source, info)?;
///     // Now the source has to stop.
///     vm.finish_migration(MigrationFinalOperation::Resume)?;
///     let guest = listener.accept_again(Some(Duration::from_secs(60)))?;
///     Ok((vm, guest))
/// }
/// ```
impl UtilityVm {
    /// Prepares the running VM to move, and returns what the destination
    /// needs to know about it. Call this once. Don't attach or detach anything
    /// after it, since the destination has to have the same.
    ///
    /// **Windows Server 2025 has no way back from this.** The VM runs on, but it
    /// can only move or be closed, which takes 30 seconds then.
    pub fn prepare_migration(&self) -> Result<MigrationInfo> {
        block_on(self.prepare_migration_async())
    }

    /// Prepares the VM as [`prepare_migration`](Self::prepare_migration)
    /// does. Don't drop the future before it is done: the VM may be prepared all
    /// the same, and nothing else says how to move it.
    pub async fn prepare_migration_async(&self) -> Result<MigrationInfo> {
        // An older HCS doesn't know the query either, and doesn't say so.
        ComputeSystem::require_live_migration()?;
        let query = format!(r#"{{"Queries":{{"{COMPATIBILITY}":null}}}}"#);
        let answer = self.system().properties_async(Some(&query)).await?;
        let info = MigrationInfo {
            compatibility: compatibility(&answer)?,
            // The last part of a new GUID is random.
            session: Guid::new()?.to_u128() as u32,
        };
        self.system()
            .initialize_live_migration_on_source_async(Some(&to_json(&options(
                MigrationOrigin::Source,
            ))))
            .await?;
        Ok(info)
    }

    /// Sends the VM over `connection`, which must stay open until this is
    /// done. `info` is what [`prepare_migration`](Self::prepare_migration)
    /// returned. The VM is paused when this returns, unless it
    /// [failed](Self#when-it-fails).
    pub fn send(&self, connection: &impl AsSocket, info: &MigrationInfo) -> Result<()> {
        block_on(self.send_async(connection, info))
    }

    /// Sends the VM as [`send`](Self::send) does.
    pub async fn send_async(&self, connection: &impl AsSocket, info: &MigrationInfo) -> Result<()> {
        let system = self.system();
        let options = to_json(&start_options(info));
        system
            .start_live_migration_on_source_async(connection.as_socket(), Some(&options))
            .await?;
        self.transfer(MigrationOrigin::Source).await
    }

    /// Starts a VM that was created with
    /// [`migrated_from`](UtilityVmBuilder::migrated_from) by receiving the
    /// source over `connection`, which must stay open until this is done.
    /// `info` is the same as the source's.
    pub fn receive(&self, connection: &impl AsSocket, info: &MigrationInfo) -> Result<()> {
        block_on(self.receive_async(connection, info))
    }

    /// Receives the VM as [`receive`](Self::receive) does.
    pub async fn receive_async(
        &self,
        connection: &impl AsSocket,
        info: &MigrationInfo,
    ) -> Result<()> {
        let system = self.system();
        let options = to_json(&StartOptions {
            destination_migration_options: Some(start_options(info)),
        });
        OperationFuture::start(|operation| {
            operation.add_socket(LIVE_MIGRATION_SOCKET, connection.as_socket())?;
            system.start_with(operation, Some(&options))
        })?
        .await?;
        self.transfer(MigrationOrigin::Destination).await
    }

    async fn transfer(&self, origin: MigrationOrigin) -> Result<()> {
        let options = to_json(&MigrationTransferOptions {
            origin: Some(origin),
        });
        let system = self.system();
        let transfer = OperationFuture::start(|operation| {
            system.start_live_migration_transfer_with(operation, Some(&options))
        })?;
        // It goes on if nobody waits for it, and how it ends decides what
        // `finish_migration` can do.
        let transferred = Arc::clone(&self.machine.transferred);
        let result = Promise::new();
        let over = result.clone();
        detach(async move {
            let transfer = transfer.await.map(drop);
            transferred.store(transfer.is_ok(), Ordering::Relaxed);
            over.set(transfer);
        });
        result.wait().await
    }

    /// Ends the migration on this side, after a transfer that worked on both
    /// sides: stop the VM on the source, then resume it on the destination. It
    /// can move on from there. To take the source back instead, do it the other
    /// way around, with the [limits](Self#when-it-fails) that this has.
    ///
    /// Without such a transfer, this fails with `HCS_E_INVALID_STATE` on Windows
    /// Server 2025, where the Host Compute Service would crash. A Windows
    /// version that can [cancel](Self::cancel_migration) migrations is asked.
    pub fn finish_migration(&self, end: MigrationFinalOperation) -> Result<()> {
        block_on(self.finish_migration_async(end))
    }

    /// Ends the migration as [`finish_migration`](Self::finish_migration)
    /// does.
    pub async fn finish_migration_async(&self, end: MigrationFinalOperation) -> Result<()> {
        let machine = &self.machine;
        let transferred = machine.transferred.swap(false, Ordering::Relaxed);
        if !transferred && !ComputeSystem::can_cancel_live_migration() {
            return Err(Error::with_detail(
                codes::HCS_E_INVALID_STATE,
                "the VM wasn't transferred, and the Host Compute Service of this version of \
                 Windows crashes if such a migration is finished: close the VM instead",
            ));
        }
        let options = MigrationFinalizedOptions {
            origin: Some(self.origin()),
            finalized_operation: Some(end),
        };
        let options = to_json(&options);
        // Afterwards, it can only be the source of another migration.
        let arriving = machine.arriving.swap(false, Ordering::Relaxed);
        let system = self.system();
        system
            .finalize_live_migration_async(Some(&options))
            .await
            .inspect_err(|_| {
                machine.transferred.fetch_or(transferred, Ordering::Relaxed);
                machine.arriving.fetch_or(arriving, Ordering::Relaxed);
            })
    }

    /// Gives up the migration, also while its transfer runs. Then
    /// [finish](Self::finish_migration) it on the source, which resumes the VM,
    /// and [close](Self::close) the destination.
    ///
    /// **Not tested**, as not even Windows Server 2025 can do it. There, this
    /// fails with `ERROR_PROC_NOT_FOUND`. It is based on hcsshim.
    pub fn cancel_migration(&self) -> Result<()> {
        block_on(self.cancel_migration_async())
    }

    /// Gives up the migration as [`cancel_migration`](Self::cancel_migration)
    /// does.
    pub async fn cancel_migration_async(&self) -> Result<()> {
        let options = to_json(&MigrationCancelOptions {
            origin: Some(self.origin()),
        });
        let system = self.system();
        system.cancel_live_migration_async(Some(&options)).await
    }

    /// Which side of the migration this is.
    fn origin(&self) -> MigrationOrigin {
        match self.machine.arriving.load(Ordering::Relaxed) {
            true => MigrationOrigin::Destination,
            false => MigrationOrigin::Source,
        }
    }
}

#[cfg(test)]
mod tests {
    use winerror_rs::codes;

    use super::*;

    #[test]
    fn says_why_there_is_no_information() {
        let read = |response: &str| {
            compatibility(&format!(
                r#"{{"PropertyResponses":{{"CompatibilityInfo":{response}}}}}"#
            ))
        };
        let info = read(r#"{"Response":{"Data":"AQID"}}"#).unwrap();
        assert_eq!(info.data, Some(vec![1, 2, 3]));
        let refused = r#"{"Error":{"Error":-2147024846,"ErrorMessage":"Too old."}}"#;
        let error = read(refused).unwrap_err();
        assert_eq!(error.code(), codes::ERROR_NOT_SUPPORTED);
        assert!(error.detail().unwrap().contains("Too old."), "{error:?}");
        for nothing in ["{}", r#"{"Response":{"Data":7}}"#] {
            let error = read(nothing).unwrap_err();
            assert_eq!(error.code(), codes::E_UNEXPECTED, "{error:?}");
        }
    }
}
