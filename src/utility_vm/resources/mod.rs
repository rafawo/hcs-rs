// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! What the containers and the caller add to a running utility VM: disks,
//! shares, network adapters and devices. [`Resources`] remembers how to take
//! back what it added.
//!
//! What isn't chosen by the caller is picked here. Something that the caller
//! attached is registered with its path on the host (or its namespace), which
//! is how containers find it.

mod disks;
mod network;
mod shares;
mod sharing;

use std::path::{Path, PathBuf};
use std::sync::{Arc, MutexGuard};

use serde_json::Value;
use winerror_rs::{Result, codes};

use super::{Machine, socket_service_path};
use crate::Guid;
use crate::computecore::{OperationFuture, block_on, grant_vm_access, revoke_vm_access};
use crate::error::invalid;
use crate::json::{to_json, to_value};
use crate::schema;
use crate::schema::hvsocket::HvSocketServiceConfig;
use crate::schema::requests::ModifyRequestType;
use crate::schema::requests::guest::{GuestModifySettingRequest, ModifyResourceType};
use crate::schema::requests::system::ModifySettingRequest;
use crate::sync::lock;
use disks::{Disks, Pmem};
use shares::ShareNames;
use sharing::Key;

pub use disks::DiskSlot;
pub(super) use disks::{DiskOptions, PmemOptions};
pub(super) use shares::{ShareOptions, image_share, read_only_share};
pub(super) use sharing::Sharing;

/// The places and names that are in use in a VM.
#[derive(Debug)]
pub(super) struct Devices {
    disks: Disks,
    pmem: Pmem,
    share_names: ShareNames,
}

impl Devices {
    /// With the devices that the VM is created with.
    pub(super) fn new(devices: &schema::virtual_machines::Devices) -> Self {
        Self {
            disks: Disks::new(&devices.scsi),
            pmem: devices
                .virtual_pmem
                .as_ref()
                .map(Pmem::new)
                .unwrap_or_default(),
            share_names: ShareNames::new(devices),
        }
    }
}

pub(super) fn guest_request(
    request_type: ModifyRequestType,
    resource_type: ModifyResourceType,
    settings: Value,
) -> Value {
    to_value(&GuestModifySettingRequest {
        resource_type,
        request_type,
        settings,
    })
}

/// A request that only the guest handles.
fn in_guest(
    request_type: ModifyRequestType,
    resource_type: ModifyResourceType,
    settings: Value,
) -> ModifySettingRequest {
    ModifySettingRequest {
        guest_request: guest_request(request_type, resource_type, settings),
        ..ModifySettingRequest::default()
    }
}

/// A request to add `settings`, or to remove what they identify.
fn on_host(
    request_type: ModifyRequestType,
    resource_path: &str,
    settings: Value,
) -> ModifySettingRequest {
    ModifySettingRequest {
        resource_path: resource_path.to_owned(),
        request_type,
        settings,
        ..ModifySettingRequest::default()
    }
}

/// One thing that was added to the VM, and how to take it back.
#[derive(Debug)]
enum Undo {
    Request(ModifySettingRequest),
    /// Stops using what containers share, which the last one removes.
    Shared(Key),
    /// Lets others add it again, now that it is removed.
    Removed(Key),
    /// Frees the disk's place on the SCSI controller.
    Disk(DiskSlot),
    /// Frees the device of persistent memory.
    Pmem(u8),
    /// Frees the share's name.
    ShareName(String),
    Access(PathBuf),
}

/// Everything a container added to its VM. Dropping it removes it all,
/// ignoring errors.
#[derive(Debug)]
pub(crate) struct Resources {
    pub(super) machine: Arc<Machine>,
    undo: Vec<Undo>,
    /// The change that is being made, and how much of `undo` is from before it.
    change: Option<(OperationFuture, usize)>,
}

impl Resources {
    pub(crate) fn new(machine: Arc<Machine>) -> Self {
        Self {
            machine,
            undo: Vec::new(),
            change: None,
        }
    }

    pub(crate) fn machine(&self) -> &Machine {
        &self.machine
    }

    async fn modify(&self, request: &ModifySettingRequest) -> Result<()> {
        let request = to_json(request);
        self.machine.system.modify_async(&request).await
    }

    /// Changes the VM with `add`, which `remove` takes back, last first.
    pub(super) async fn change(
        &mut self,
        add: &ModifySettingRequest,
        remove: impl IntoIterator<Item = ModifySettingRequest>,
    ) -> Result<()> {
        let add = to_json(add);
        let system = &self.machine.system;
        let change = OperationFuture::start(|operation| system.modify_with(operation, &add, None))?;
        // Now, and not after the answer: if the caller stops waiting for it,
        // the VM changes all the same.
        self.change = Some((change, self.undo.len()));
        self.undo.extend(remove.into_iter().map(Undo::Request));
        self.finish_change().await
    }

    /// Waits for the change that is being made, if any. There is nothing to
    /// undo if it fails.
    async fn finish_change(&mut self) -> Result<()> {
        let Some((change, before)) = &mut self.change else {
            return Ok(());
        };
        let (result, before) = (change.await, *before);
        self.change = None;
        if result.is_err() {
            self.undo.truncate(before);
        }
        result.map(drop)
    }

    /// Adds `settings` to the VM. `removal` is what identifies them later.
    async fn add(&mut self, path: &str, settings: Value, removal: Value) -> Result<()> {
        let add = on_host(ModifyRequestType::Add, path, settings);
        let remove = on_host(ModifyRequestType::Remove, path, removal);
        self.change(&add, [remove]).await
    }

    /// Has the guest add `settings`. `removal` is what identifies them
    /// later.
    async fn add_in_guest(
        &mut self,
        resource: ModifyResourceType,
        settings: Value,
        removal: Value,
    ) -> Result<()> {
        let add = in_guest(ModifyRequestType::Add, resource.clone(), settings);
        let remove = in_guest(ModifyRequestType::Remove, resource, removal);
        self.change(&add, [remove]).await
    }

    /// Lets the guest use a Hyper-V socket service as `config` says.
    pub(crate) async fn socket_service(
        &mut self,
        service: Guid,
        config: &HvSocketServiceConfig,
    ) -> Result<()> {
        let path = socket_service_path(service);
        let update = on_host(ModifyRequestType::Update, &path, to_value(config));
        let remove = on_host(ModifyRequestType::Remove, &path, Value::Null);
        self.change(&update, [remove]).await
    }

    /// Lets the VM open a file, until this is undone.
    fn grant_access(&mut self, path: &Path) -> Result<()> {
        grant_vm_access(&self.machine.id, path)?;
        self.undo.push(Undo::Access(path.to_owned()));
        Ok(())
    }

    /// Starts using something shared. The first user, who gets `true`, has to
    /// add it and call [`finish_sharing`](Self::finish_sharing).
    async fn start_sharing(&mut self, key: &Key) -> bool {
        let first = self.machine.sharing.start_using(key, false).await;
        self.undo.push(Undo::Shared(key.clone()));
        first
    }

    /// Everything since `first` in what this has to undo belongs to `key`
    /// from now on.
    fn finish_sharing(&mut self, key: &Key, first: usize, path: Option<String>) {
        let undo = self.undo.split_off(first);
        self.machine.sharing.added(key, path, undo);
    }

    /// Starts attaching something for the caller, which nothing may use yet.
    /// Finish it with [`finish_sharing`](Self::finish_sharing).
    async fn start_attaching(&mut self, key: &Key) -> Result<()> {
        let first = self.machine.sharing.start_using(key, true).await;
        self.undo.push(Undo::Shared(key.clone()));
        match first {
            true => Ok(()),
            false => Err(invalid(format!("{key} is already attached to the VM"))),
        }
    }

    /// Uses the disk or folder `host` if the caller attached it. Returns its
    /// path in the guest.
    async fn use_attached(&mut self, host: &Path) -> Result<Option<String>> {
        let key = Key::host(host);
        if !self.machine.sharing.start_using_attached(&key).await {
            return Ok(None);
        }
        self.undo.push(Undo::Shared(key.clone()));
        self.shared_path(&key).map(Some)
    }

    /// The path in the guest of something shared that this uses.
    fn shared_path(&self, key: &Key) -> Result<String> {
        self.machine
            .sharing
            .path(key)
            .ok_or_else(|| invalid(format!("{key} was attached without a path in the guest")))
    }

    /// Removes everything, last first, even if something fails. Returns the
    /// first error. Nothing has to be removed from a VM that stopped.
    pub(crate) async fn release(&mut self) -> Result<()> {
        // The caller stopped waiting for this one, and for its error.
        let _ = self.finish_change().await;
        let mut result = Ok(());
        while let Some(undo) = self.undo.pop() {
            let undone = match undo {
                Undo::Shared(key) => {
                    if let Some(undo) = self.machine.sharing.stop_using(&key) {
                        self.undo.push(Undo::Removed(key));
                        self.undo.extend(undo);
                    }
                    Ok(())
                }
                Undo::Removed(key) => {
                    self.machine.sharing.removed(&key);
                    Ok(())
                }
                Undo::Request(request) => self.modify(&request).await,
                Undo::Disk(slot) => {
                    self.machine.devices().disks.free(slot);
                    Ok(())
                }
                Undo::Pmem(device) => {
                    self.machine.devices().pmem.free(device);
                    Ok(())
                }
                Undo::ShareName(name) => {
                    self.machine.devices().share_names.free(&name);
                    Ok(())
                }
                Undo::Access(path) => revoke_vm_access(&self.machine.id, &path),
            };
            match undone {
                Err(error) if error.code() == codes::HCS_E_SYSTEM_ALREADY_STOPPED => {}
                undone => result = result.and(undone),
            }
        }
        result
    }
}

impl Drop for Resources {
    fn drop(&mut self) {
        let _ = block_on(self.release());
    }
}

impl Machine {
    fn devices(&self) -> MutexGuard<'_, Devices> {
        lock(&self.devices)
    }
}
