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

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, MutexGuard, PoisonError};

use serde::Serialize;
use serde_json::Value;
use winerror_rs::{Error, Result, codes};

use super::Machine;
use crate::computecore::{block_on, grant_vm_access, revoke_vm_access};
use crate::schema;
use crate::schema::requests::ModifyRequestType;
use crate::schema::requests::guest::{GuestModifySettingRequest, ModifyResourceType};
use crate::schema::requests::system::ModifySettingRequest;
use crate::schema::utils::Guid;
use disks::{Disks, Pmem};
use shares::ShareNames;

pub use disks::DiskSlot;
pub(super) use disks::{DiskOptions, PmemOptions};
pub(super) use shares::{ShareOptions, image_share, read_only_share};

/// What is in use in a VM.
#[derive(Debug)]
pub(super) struct Devices {
    disks: Disks,
    pmem: Pmem,
    share_names: ShareNames,
    shared: HashMap<Key, Shared>,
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
            shared: HashMap::new(),
        }
    }
}

fn invalid(detail: String) -> Error {
    Error::with_detail(codes::E_INVALIDARG, detail)
}

pub(super) fn value(document: &impl Serialize) -> Value {
    serde_json::to_value(document).expect("schema documents serialize")
}

pub(super) fn guest_request(
    request_type: ModifyRequestType,
    resource_type: ModifyResourceType,
    settings: Value,
) -> Value {
    value(&GuestModifySettingRequest {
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

fn not_mounted(host: &Path) -> Error {
    let host = host.display();
    invalid(format!("{host} was attached without a path in the guest"))
}

/// One thing that was added to the VM, and how to take it back.
#[derive(Debug)]
pub(super) enum Undo {
    Request(ModifySettingRequest),
    /// Stops using what containers share, which the last one removes.
    Shared(Key),
    /// Frees the disk's place on the SCSI controller.
    Disk(DiskSlot),
    /// Frees the device of persistent memory.
    Pmem(u8),
    /// Frees the share's name.
    ShareName(String),
    Access(PathBuf),
}

/// What several containers in a VM can use at once.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) enum Key {
    /// A network namespace and its adapters.
    Namespace(Guid),
    /// A disk, layer or folder, by its path on the host.
    Host(PathBuf),
}

#[derive(Debug, Default)]
struct Shared {
    /// How many containers use it, and the caller if they attached it.
    users: u32,
    /// Whether the caller attached it.
    by_caller: bool,
    /// Removes it, last first.
    undo: Vec<Undo>,
    /// Where a disk or folder is in the guest.
    path: Option<String>,
}

/// Everything a container added to its VM. Dropping it removes it all,
/// ignoring errors.
#[derive(Debug)]
pub(crate) struct Resources {
    pub(super) machine: Arc<Machine>,
    pub(super) undo: Vec<Undo>,
}

impl Resources {
    pub(crate) fn new(machine: Arc<Machine>) -> Self {
        Self {
            machine,
            undo: Vec::new(),
        }
    }

    pub(crate) fn machine(&self) -> &Machine {
        &self.machine
    }

    pub(super) async fn modify(&self, request: &ModifySettingRequest) -> Result<()> {
        let request = serde_json::to_string(request).expect("requests serialize");
        self.machine.system.modify_async(&request).await
    }

    /// Adds `settings` to the VM. `removal` is what identifies them later.
    async fn add(&mut self, path: String, settings: Value, removal: Value) -> Result<()> {
        let mut request = ModifySettingRequest {
            resource_path: path,
            settings,
            ..ModifySettingRequest::default()
        };
        self.modify(&request).await?;
        request.request_type = ModifyRequestType::Remove;
        request.settings = removal;
        self.undo.push(Undo::Request(request));
        Ok(())
    }

    /// Has the guest add `settings`. `removal` is what identifies them
    /// later.
    async fn add_in_guest(
        &mut self,
        resource: ModifyResourceType,
        settings: Value,
        removal: Value,
    ) -> Result<()> {
        self.modify(&in_guest(
            ModifyRequestType::Add,
            resource.clone(),
            settings,
        ))
        .await?;
        let removal = in_guest(ModifyRequestType::Remove, resource, removal);
        self.undo.push(Undo::Request(removal));
        Ok(())
    }

    /// Lets the VM open a file, until this is undone.
    fn grant_access(&mut self, path: &Path) -> Result<()> {
        grant_vm_access(&self.machine.id, path)?;
        self.undo.push(Undo::Access(path.to_owned()));
        Ok(())
    }

    /// Starts using something shared. The first user, who gets `true`, has to
    /// add it and pass what removes it to [`finish_sharing`](Self::finish_sharing).
    fn start_sharing(&mut self, key: &Key) -> bool {
        let mut devices = self.machine.devices();
        let users = &mut devices.shared.entry(key.clone()).or_default().users;
        *users += 1;
        let first = *users == 1;
        drop(devices);
        self.undo.push(Undo::Shared(key.clone()));
        first
    }

    /// Everything since `first` in what this has to undo belongs to `key`
    /// from now on.
    fn finish_sharing(&mut self, key: &Key, first: usize, path: Option<String>) {
        if let Some(shared) = self.machine.devices().shared.get_mut(key) {
            shared.undo = self.undo.split_off(first);
            shared.path = path;
        }
    }

    /// Starts attaching something for the caller, which nothing may use yet.
    /// Finish it with [`finish_sharing`](Self::finish_sharing).
    fn start_attaching(&mut self, key: &Key) -> Result<()> {
        if !self.start_sharing(key) {
            let what = match key {
                Key::Namespace(id) => format!("the namespace {id}"),
                Key::Host(path) => path.display().to_string(),
            };
            return Err(invalid(format!("{what} is already attached to the VM")));
        }
        if let Some(shared) = self.machine.devices().shared.get_mut(key) {
            shared.by_caller = true;
        }
        Ok(())
    }

    /// Uses the disk or folder `host` if the caller attached it. Returns its
    /// path in the guest.
    fn use_attached(&mut self, host: &Path) -> Result<Option<String>> {
        let key = Key::Host(host.to_owned());
        let path = match self.machine.devices().shared.get_mut(&key) {
            Some(shared) if shared.by_caller => {
                shared.users += 1;
                shared.path.clone()
            }
            _ => return Ok(None),
        };
        self.undo.push(Undo::Shared(key));
        path.map(Some).ok_or_else(|| not_mounted(host))
    }

    /// Removes everything, last first, even if something fails. Returns the
    /// first error. Nothing has to be removed from a VM that stopped.
    pub(crate) async fn release(&mut self) -> Result<()> {
        let mut result = Ok(());
        while let Some(undo) = self.undo.pop() {
            let undone = match undo {
                Undo::Shared(key) => {
                    let unused = self.machine.stop_using(&key);
                    self.undo.extend(unused);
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
        self.devices.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Returns what removes `key`, if this was its last user.
    fn stop_using(&self, key: &Key) -> Vec<Undo> {
        let all = &mut self.devices().shared;
        let Some(shared) = all.get_mut(key) else {
            return Vec::new();
        };
        shared.users -= 1;
        if shared.users > 0 {
            return Vec::new();
        }
        all.remove(key)
            .map(|shared| shared.undo)
            .unwrap_or_default()
    }
}
