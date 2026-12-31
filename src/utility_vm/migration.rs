// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Live migration of utility VMs.

use std::os::windows::io::{AsSocket, BorrowedSocket};

use winerror_rs::Result;

use super::{UtilityVm, UtilityVmBuilder};
use crate::computecore::{LIVE_MIGRATION_SOCKET, Operation, OperationFuture, block_on};
use crate::error::unexpected;
use crate::json::to_json;
use crate::schema::migration::{
    CompatibilityInfo, MigrationFinalOperation, MigrationFinalizedOptions,
    MigrationInitializeOptions, MigrationMemoryTransport, MigrationNetworkSettings,
    MigrationOrigin, MigrationStartOptions, MigrationTransferOptions, StartOptions,
};
use crate::schema::responses::system::Properties;

/// Both sides must name the same one. Each migration has its own connection,
/// so there is only one.
const SESSION: u32 = 1;

fn options(origin: MigrationOrigin) -> MigrationInitializeOptions {
    MigrationInitializeOptions {
        origin: Some(origin),
        memory_transport: Some(MigrationMemoryTransport::TCP),
        ..MigrationInitializeOptions::default()
    }
}

fn session() -> MigrationStartOptions {
    MigrationStartOptions {
        network_settings: Some(MigrationNetworkSettings {
            session_id: Some(SESSION),
        }),
    }
}

/// Starts `call` on an operation that has `socket`.
fn with_socket(
    socket: BorrowedSocket<'_>,
    call: impl FnOnce(&Operation) -> Result<()>,
) -> Result<OperationFuture> {
    OperationFuture::start(|operation| {
        operation.add_socket(LIVE_MIGRATION_SOCKET, socket)?;
        call(operation)
    })
}

impl UtilityVmBuilder {
    /// Leaves out what a VM can't be [migrated](UtilityVm::prepare_migration)
    /// with: the device that shares the host's folders with Linux
    /// containers.
    pub fn migratable(mut self) -> Self {
        self.machine.devices.plan9 = None;
        self
    }

    /// Makes the VM the destination of a live migration, with what
    /// [`UtilityVm::prepare_migration`] returned for the source. Describe
    /// the VM as the source was; only its ID, and the paths on this host,
    /// can differ. Call [`UtilityVm::receive`] instead of
    /// [`UtilityVm::start`].
    pub fn migrated_from(mut self, source: CompatibilityInfo) -> Self {
        self.machine.migration_options = Some(MigrationInitializeOptions {
            compatibility_data: Some(source),
            ..options(MigrationOrigin::Destination)
        });
        self
    }
}

/// Live migration, which moves a running VM to another host while its
/// programs keep running. Needs a Windows version that has it, such as
/// Windows Server 2025.
///
/// The VM must be [`migratable`](UtilityVmBuilder::migratable). The two hosts
/// connect over TCP, and also have to pass on the source's
/// [`CompatibilityInfo`], which serializes, and whether the transfer worked:
///
/// | Source | Destination |
/// | --- | --- |
/// | [`prepare_migration`](Self::prepare_migration) | |
/// | | create the VM with [`migrated_from`](UtilityVmBuilder::migrated_from) |
/// | [`send`](Self::send) | [`receive`](Self::receive), at the same time |
/// | [`finish_migration(Stop)`](Self::finish_migration) | [`finish_migration(Resume)`](Self::finish_migration) |
///
/// HCS doesn't connect to the guest's agent again on the destination. To run
/// commands there, create both VMs with an external guest connection (see
/// the `guest` module), and accept the agent's connection again.
impl UtilityVm {
    /// Prepares the running VM to move, and returns what the destination
    /// needs to know about it. Until the migration is
    /// [finished](Self::finish_migration), HCS refuses other changes.
    pub fn prepare_migration(&self) -> Result<CompatibilityInfo> {
        block_on(self.prepare_migration_async())
    }

    /// Prepares the VM as [`prepare_migration`](Self::prepare_migration)
    /// does.
    pub async fn prepare_migration_async(&self) -> Result<CompatibilityInfo> {
        const QUERY: &str = "CompatibilityInfo";
        let query = format!(r#"{{"Queries":{{"{QUERY}":null}}}}"#);
        let properties = self.system().properties_async(Some(&query)).await?;
        let info = serde_json::from_str::<Properties>(&properties)
            .ok()
            .and_then(|mut properties| properties.property_responses.remove(QUERY))
            .and_then(|response| serde_json::from_value(response.response?).ok())
            .ok_or_else(|| unexpected("HCS returned no compatibility information"))?;
        self.system()
            .initialize_live_migration_on_source_async(Some(&to_json(&options(
                MigrationOrigin::Source,
            ))))
            .await?;
        Ok(info)
    }

    /// Sends the VM over `connection`, which must stay open until this is
    /// done. The VM is paused when it returns.
    pub fn send(&self, connection: &impl AsSocket) -> Result<()> {
        block_on(self.send_async(connection))
    }

    /// Sends the VM as [`send`](Self::send) does.
    pub async fn send_async(&self, connection: &impl AsSocket) -> Result<()> {
        let system = self.system();
        let options = to_json(&session());
        with_socket(connection.as_socket(), |operation| {
            system.start_live_migration_on_source_with(operation, Some(&options))
        })?
        .await?;
        self.transfer(MigrationOrigin::Source).await
    }

    /// Starts a VM that was created with
    /// [`migrated_from`](UtilityVmBuilder::migrated_from) by receiving the
    /// source over `connection`, which must stay open until this is done.
    pub fn receive(&self, connection: &impl AsSocket) -> Result<()> {
        block_on(self.receive_async(connection))
    }

    /// Receives the VM as [`receive`](Self::receive) does.
    pub async fn receive_async(&self, connection: &impl AsSocket) -> Result<()> {
        let system = self.system();
        let options = to_json(&StartOptions {
            destination_migration_options: Some(session()),
        });
        with_socket(connection.as_socket(), |operation| {
            system.start_with(operation, Some(&options))
        })?
        .await?;
        self.transfer(MigrationOrigin::Destination).await
    }

    async fn transfer(&self, origin: MigrationOrigin) -> Result<()> {
        let options = MigrationTransferOptions {
            origin: Some(origin),
        };
        self.system()
            .start_live_migration_transfer_async(Some(&to_json(&options)))
            .await
    }

    /// Ends the migration on this side. After a transfer that worked on both
    /// sides, stop the VM on the source, then resume it on the destination.
    /// After one that failed, do it the other way around.
    pub fn finish_migration(&self, end: MigrationFinalOperation) -> Result<()> {
        block_on(self.finish_migration_async(end))
    }

    /// Ends the migration as [`finish_migration`](Self::finish_migration)
    /// does.
    pub async fn finish_migration_async(&self, end: MigrationFinalOperation) -> Result<()> {
        let origin = match self.machine.destination {
            true => MigrationOrigin::Destination,
            false => MigrationOrigin::Source,
        };
        let options = MigrationFinalizedOptions {
            origin: Some(origin),
            finalized_operation: Some(end),
        };
        self.system()
            .finalize_live_migration_async(Some(&to_json(&options)))
            .await
    }
}
