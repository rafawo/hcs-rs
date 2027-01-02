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

mod access;
mod disks;
mod folders;
mod network;
mod shares;
mod sharing;

use std::fmt;
use std::path::Path;
use std::pin::Pin;
use std::sync::{Arc, MutexGuard};
use std::time::Duration;

use serde_json::Value;
use winerror_rs::{Error, Result, codes};

use super::{CLOSE_TIMEOUT, Guest, Machine, socket_service_path};
use crate::Guid;
use crate::computecore::{Held, drop_on_pool, run_blocking};
use crate::container::Command;
use crate::container::system::{stopping, within};
use crate::error::invalid;
#[cfg(feature = "guest")]
use crate::guest::GuestConnection;
use crate::json::{to_json, to_value};
use crate::schema;
use crate::schema::hvsocket::HvSocketServiceConfig;
use crate::schema::requests::ModifyRequestType;
use crate::schema::requests::guest::{GuestModifySettingRequest, ModifyResourceType};
use crate::schema::requests::system::ModifySettingRequest;
use crate::schema::virtual_machines::resources::storage::VirtualSmbShareOptions;
use crate::sync::lock;
use disks::{Disks, Pmem};
use folders::Folders;
use shares::ShareNames;
use sharing::Key;

pub(super) use access::Access;
pub use disks::DiskSlot;
pub(super) use disks::{DiskOptions, PmemOptions};
pub(super) use shares::{ShareOptions, image_share, make_savable, read_only_share};
pub(super) use sharing::Sharing;

/// The places and names that are in use in a VM.
#[derive(Debug)]
pub(super) struct Devices {
    disks: Disks,
    pmem: Pmem,
    share_names: ShareNames,
    /// How a Windows VM's own files are shared.
    own_share: VirtualSmbShareOptions,
    folders: Folders,
}

impl Devices {
    /// With the devices that the VM is created with.
    pub(super) fn new(devices: &schema::virtual_machines::Devices) -> Self {
        let mut shares = devices.virtual_smb.iter().flat_map(|smb| &smb.shares);
        Self {
            disks: Disks::new(&devices.scsi),
            pmem: devices
                .virtual_pmem
                .as_ref()
                .map(Pmem::new)
                .unwrap_or_default(),
            share_names: ShareNames::new(devices),
            own_share: shares
                .next()
                .map(|share| share.options.clone())
                .unwrap_or_default(),
            folders: Folders::default(),
        }
    }

    /// Adds to `options` what every share of a VM needs that is savable or has
    /// PCI devices, which the VM's own share shows.
    pub(super) fn share_options(
        &self,
        mut options: VirtualSmbShareOptions,
    ) -> VirtualSmbShareOptions {
        if self.own_share.no_locks {
            make_savable(&mut options);
        }
        options.no_directmap |= self.own_share.no_directmap;
        options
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
pub(super) fn in_guest(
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
pub(super) fn on_host(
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

/// A step that takes something back.
#[derive(Debug)]
enum Undo {
    Request(ModifySettingRequest),
    /// Ends what is left of a Linux container. Without `force`, only one that
    /// was never started.
    Container {
        id: String,
        force: bool,
    },
    /// Lets another container have a namespace's ID in a Linux guest.
    Namespace(Key, String),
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
    /// Frees the folder in the guest.
    Folder(String),
    Access(Access),
}

/// A thing in the VM, such as a disk that the guest has mounted.
#[derive(Debug)]
struct Added {
    /// What it is, for errors.
    what: String,
    /// Removes it, last step first. If a request fails, the rest has to wait:
    /// a disk that is still mounted must not be taken away.
    undo: Vec<Undo>,
    /// How many of the things right before this one it needs, such as the
    /// layers of a container's file system.
    needs: usize,
}

type Answer = Pin<Box<dyn Future<Output = Result<()>> + Send + Sync>>;

/// A request that may not be answered yet.
struct Change {
    answer: Answer,
    /// Which of the added things it is about.
    index: usize,
    /// Whether it removes something.
    removes: bool,
    /// What there is to undo once it has added something, or if it couldn't
    /// remove it.
    undo: Vec<Undo>,
}

impl fmt::Debug for Change {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Change")
            .field("undo", &self.undo)
            .finish_non_exhaustive()
    }
}

/// Everything a container added to its VM. Dropping it removes it all,
/// ignoring errors.
#[derive(Debug)]
pub(crate) struct Resources {
    pub(super) machine: Arc<Machine>,
    added: Vec<Added>,
    /// The last request, until its answer is known. The VM changes even if the
    /// caller stops waiting for it.
    change: Option<Change>,
}

impl Resources {
    pub(crate) fn new(machine: Arc<Machine>) -> Self {
        Self {
            machine,
            added: Vec::new(),
            change: None,
        }
    }

    pub(crate) fn machine(&self) -> &Machine {
        &self.machine
    }

    /// Starts to add a thing. What is added next is a part of it.
    pub(super) fn begin(&mut self, what: impl fmt::Display) {
        self.added.push(Added {
            what: what.to_string(),
            undo: Vec::new(),
            needs: 0,
        });
    }

    /// The thing that is being added.
    fn current(&mut self) -> &mut Added {
        self.added.last_mut().expect("something is being added")
    }

    /// Changes the VM with `add`, which `remove` takes back, last first.
    pub(super) async fn change(
        &mut self,
        add: &ModifySettingRequest,
        remove: impl IntoIterator<Item = ModifySettingRequest>,
    ) -> Result<()> {
        self.change = Some(Change {
            answer: self.machine.request(add),
            index: self.added.len() - 1,
            removes: false,
            undo: remove.into_iter().map(Undo::Request).collect(),
        });
        self.finish_change().await
    }

    /// Waits for the answer to the last request, if it isn't known yet.
    async fn finish_change(&mut self) -> Result<()> {
        let Some(change) = &mut self.change else {
            return Ok(());
        };
        let mut result = (&mut change.answer).await;
        if change.removes {
            // Nothing has to be removed from a VM that stopped.
            result = stopping(result).or_else(|error| {
                let exit = self.machine.system.wait_for_exit(Some(Duration::ZERO));
                exit.map(drop).map_err(|_| error)
            });
        }
        // If the connection to the agent ended first, the guest may have made
        // the change.
        let unknown =
            matches!(&result, Err(error) if error.code() == codes::HCS_E_CONNECTION_CLOSED);
        if unknown || result.is_ok() != change.removes {
            self.added[change.index].undo.append(&mut change.undo);
        }
        self.change = None;
        result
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
        self.begin(format!("the socket service {service}"));
        let path = socket_service_path(service);
        let update = on_host(ModifyRequestType::Update, &path, to_value(config));
        let remove = on_host(ModifyRequestType::Remove, &path, Value::Null);
        self.change(&update, [remove]).await
    }

    /// Remembers that the container `id` exists, which has to go before what it
    /// uses.
    pub(crate) fn container_created(&mut self, id: &str) {
        // Windows's agent knows itself when a container is gone.
        if self.machine.guest == Guest::Linux {
            for added in &mut self.added {
                // The agent never gives a namespace to another one.
                added
                    .undo
                    .retain(|undo| !matches!(undo, Undo::Namespace(..)));
            }
            self.end_later(id, true);
        }
    }

    /// Remembers that creating the container `id` failed. If a Linux agent can't
    /// give it its network, it forgets a container that is there already.
    pub(crate) fn container_failed(&mut self, id: &str, error: &Error) {
        // These are the agent's codes for a step that failed. With any other, such
        // as for a wrong document, an older container may have the ID.
        let by_agent = matches!(error.code(), codes::E_FAIL | codes::ERROR_NOT_FOUND);
        if by_agent && self.machine.guest == Guest::Linux {
            self.end_later(id, false);
        }
    }

    /// Ends the Linux container `id` before anything else is removed.
    fn end_later(&mut self, id: &str, force: bool) {
        self.begin(format!("the container {id}"));
        let id = id.to_owned();
        self.current().undo.push(Undo::Container { id, force });
    }

    /// Reserves the folder `path` in the guest to mount something there.
    fn take_folder(&mut self, path: &str) -> Result<()> {
        let folder = self
            .machine
            .devices()
            .folders
            .take(self.machine.guest, path)?;
        self.current().undo.push(Undo::Folder(folder));
        Ok(())
    }

    /// Lets the VM open a file, until this is undone.
    async fn grant_access(&mut self, path: &Path) -> Result<()> {
        let (vm, path) = (self.machine.id.clone(), path.to_owned());
        let access = run_blocking(move || Access::grant(&vm, &path)).await?;
        self.current().undo.push(Undo::Access(access));
        Ok(())
    }

    /// Starts using something shared. The first user, who gets `true`, has to
    /// add it and call [`finish_sharing`](Self::finish_sharing).
    async fn start_sharing(&mut self, key: &Key) -> Result<bool> {
        let first = self.machine.sharing.start_using(key, false).await?;
        self.begin(key);
        self.current().undo.push(Undo::Shared(key.clone()));
        Ok(first)
    }

    /// Starts attaching something for the caller, which nothing may use yet.
    /// Finish it with [`finish_sharing`](Self::finish_sharing).
    async fn start_attaching(&mut self, key: &Key) -> Result<()> {
        let first = self.machine.sharing.start_using(key, true).await?;
        self.begin(key);
        self.current().undo.push(Undo::Shared(key.clone()));
        match first {
            true => Ok(()),
            false => Err(invalid(format!("{key} is already attached to the VM"))),
        }
    }

    /// Lets others use `key`, now that it is added. `path` is where the guest
    /// has it.
    fn finish_sharing(&mut self, key: &Key, path: Option<String>) {
        let undo = self.current().undo.split_off(1);
        self.machine.sharing.added(key, path, undo);
    }

    /// Uses the disk or folder `host` if the caller attached it, and returns
    /// its path in the guest. If they didn't, what is added next is a part of
    /// it.
    async fn use_attached(&mut self, host: &Path) -> Result<Option<String>> {
        let key = Key::host(host);
        let attached = self.machine.sharing.start_using_attached(&key).await?;
        self.begin(&key);
        if !attached {
            return Ok(None);
        }
        self.current().undo.push(Undo::Shared(key.clone()));
        self.shared_path(&key).map(Some)
    }

    /// The path in the guest of something shared that this uses.
    fn shared_path(&self, key: &Key) -> Result<String> {
        self.machine
            .sharing
            .path(key)
            .ok_or_else(|| invalid(format!("{key} was attached without a path in the guest")))
    }

    /// Removes everything, last first. What can't be removed stays, with what
    /// it needs, and a later call tries again. Returns the first error.
    pub(crate) async fn release(&mut self) -> Result<()> {
        // The caller stopped waiting for this one, and for its error.
        let _ = self.finish_change().await;
        let mut result = Ok(());
        let mut index = self.added.len();
        while index > 0 {
            index -= 1;
            result = result.and(self.remove(index).await);
            let added = &self.added[index];
            if !added.undo.is_empty() {
                index -= added.needs;
            }
        }
        self.added.retain(|added| !added.undo.is_empty());
        result
    }

    /// Leaves in the VM what is still there, such as when its agent doesn't
    /// answer any more.
    pub(crate) fn leave(&mut self) {
        if let Some(change) = self.change.take() {
            // Nobody will know what came of it, so others must not wait for it.
            if let Some(key) = self.shared_key(change.index) {
                self.machine.sharing.lost(&key);
            }
        }
        self.added.clear();
    }

    /// Lets go of the VM, which stops if nobody else uses it.
    pub(crate) async fn let_go(self) {
        let machine = Held::new(Arc::clone(&self.machine));
        if self.added.is_empty() && self.change.is_none() {
            drop(self);
        } else {
            // It tries once more to remove what is left.
            drop_on_pool(self).await;
        }
        Machine::let_go(machine).await;
    }

    /// Removes one thing, up to the first request that fails.
    async fn remove(&mut self, index: usize) -> Result<()> {
        let machine = Arc::clone(&self.machine);
        let mut result = Ok(());
        while let Some(undo) = self.added[index].undo.pop() {
            match undo {
                Undo::Request(request) => {
                    self.change = Some(Change {
                        answer: machine.request(&request),
                        index,
                        removes: true,
                        undo: vec![Undo::Request(request)],
                    });
                    if let Err(error) = self.finish_change().await {
                        self.keep_shared(index);
                        let what = &self.added[index].what;
                        return Err(error.context(format!("{what} stays attached to the VM")));
                    }
                }
                Undo::Container { id, force } => {
                    // If the caller stops waiting, a later call does it again.
                    let again = Undo::Container {
                        id: id.clone(),
                        force,
                    };
                    self.added[index].undo.push(again);
                    machine.end_container(&id, force).await;
                    self.added[index].undo.pop();
                }
                Undo::Namespace(key, id) => machine.sharing.give_path(&key, id),
                Undo::Shared(key) => {
                    if let Some(undo) = machine.sharing.stop_using(&key) {
                        let steps = &mut self.added[index].undo;
                        steps.push(Undo::Removed(key));
                        steps.extend(undo);
                    }
                }
                Undo::Removed(key) => machine.sharing.removed(&key),
                Undo::Disk(slot) => machine.devices().disks.free(slot),
                Undo::Pmem(device) => machine.devices().pmem.free(device),
                Undo::ShareName(name) => machine.devices().share_names.free(&name),
                Undo::Folder(folder) => machine.devices().folders.free(&folder),
                Undo::Access(mut access) => {
                    let taken_back = run_blocking(move || access.take_back()).await;
                    result = result.and(taken_back);
                }
            }
        }
        result
    }

    /// Lets others who wait for something shared go on, if it couldn't be
    /// removed.
    fn keep_shared(&mut self, index: usize) {
        if let Some(key) = self.shared_key(index) {
            let undo = &mut self.added[index].undo;
            self.machine.sharing.kept(&key, undo.split_off(1));
            *undo = vec![Undo::Shared(key)];
        }
    }

    /// The key of a thing that others can use too.
    fn shared_key(&self, index: usize) -> Option<Key> {
        match self.added[index].undo.first() {
            Some(Undo::Shared(key) | Undo::Removed(key)) => Some(key.clone()),
            _ => None,
        }
    }
}

impl Drop for Resources {
    fn drop(&mut self) {
        // A paused VM's agent never answers.
        let _ = within(Some(CLOSE_TIMEOUT), self.release());
        self.leave();
    }
}

/// Something that the caller added to a VM, which runs at least until this is
/// removed.
#[derive(Debug)]
pub(super) struct Addition(Option<Resources>);

impl From<Resources> for Addition {
    fn from(resources: Resources) -> Self {
        Self(Some(resources))
    }
}

impl Addition {
    /// Removes it. If this fails, or stops waiting, it can be called again.
    pub(super) async fn remove(&mut self) -> Result<()> {
        if let Some(resources) = &mut self.0 {
            resources.release().await?;
        }
        if let Some(resources) = self.0.take() {
            resources.let_go().await;
        }
        Ok(())
    }
}

impl Machine {
    /// Drops `machine`. If nothing else uses the VM, that stops it, and this
    /// waits for it without blocking the thread.
    pub(super) async fn let_go(machine: Held<Arc<Self>>) {
        let mut last = Arc::into_inner(machine.take()).map(Held::new);
        while let Some(mut machine) = last {
            let _ = machine.stop().await;
            // Maybe nothing else uses the template either.
            let template = machine.template.take().map(Held::new);
            drop_on_pool(machine.take()).await;
            let template = template.map(Held::take);
            last = template.and_then(Arc::into_inner).map(Held::new);
        }
    }

    pub(super) fn devices(&self) -> MutexGuard<'_, Devices> {
        lock(&self.devices)
    }

    /// This program's connection to the agent, or `None` if HCS has one. It
    /// fails if nobody has.
    #[cfg(feature = "guest")]
    pub(super) fn guest_connection(&self) -> Result<Option<GuestConnection>> {
        match self.hcs_has_agent {
            true => Ok(None),
            false => self.agent.get().map(Some),
        }
    }

    /// Fails if nobody can ask the agent for a change now. Call it before the
    /// host's part of one.
    pub(super) fn require_agent(&self) -> Result<()> {
        #[cfg(feature = "guest")]
        let connected = self.guest_connection().map(drop);
        #[cfg(not(feature = "guest"))]
        let connected = self.require_hcs();
        connected
    }

    /// Fails if HCS can't ask the agent, as it has to for a container.
    fn require_hcs(&self) -> Result<()> {
        match self.hcs_has_agent {
            true => Ok(()),
            false => Err(invalid(
                "HCS isn't connected to this VM's agent: containers need \
                 `GuestConnection::create_container`",
            )),
        }
    }

    /// Ends what is left of the Linux container `id`, which HCS has closed. HCS
    /// doesn't tell the agent. So a container that was never started still has
    /// its first process, which waits to be started and keeps the container's
    /// disks in use, and `runc` still knows all others.
    async fn end_container(&self, id: &str, force: bool) {
        let force = force.then_some("--force");
        let delete = Command::linux(&self.system, "runc").arg("delete");
        let delete = delete.args(force).arg(id);
        // If it fails, so does unmounting the disks, which says why.
        let _ = delete.status_async().await;
    }

    /// Makes a request, which goes on if the answer is dropped.
    fn request(&self, request: &ModifySettingRequest) -> Answer {
        #[cfg(feature = "guest")]
        if !self.hcs_has_agent && !request.guest_request.is_null() {
            let guest = self.agent.get();
            let answer = guest.map(|guest| guest.start_modify(&request.guest_request));
            return Box::pin(async { answer?.await });
        }
        let request = to_json(request);
        let change = self
            .system
            .call_async(move |system, operation| system.modify_with(operation, &request, None));
        Box::pin(async { change.await.map(drop) })
    }
}
