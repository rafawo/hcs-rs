// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Live migration of utility VMs.

use core::future::Future;
use core::mem;
use core::pin::pin;
use std::os::windows::io::AsSocket;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use winerror_rs::{Error, Result, codes};

use super::{UtilityVm, UtilityVmBuilder};
use crate::Guid;
use crate::computecore::{
    ComputeSystem, EventKind, EventOptions, LIVE_MIGRATION_SOCKET, Operation, block_on,
    drop_on_pool, on_pool, sleep, to_the_end,
};
use crate::container::system;
use crate::error::from_document;
use crate::json::{from_json, from_value, to_json};
use crate::schema::migration::{
    CompatibilityInfo, MigrationCancelOptions, MigrationEvent, MigrationFinalOperation,
    MigrationFinalizedOptions, MigrationInitializeOptions, MigrationMemoryTransport,
    MigrationNetworkSettings, MigrationOrigin, MigrationResult, MigrationStartOptions,
    MigrationTransferOptions, OperationSystemMigrationNotificationInfo, StartOptions,
};
use crate::schema::responses::system::{Properties, State};
use crate::sync::{Promise, lock, race};

/// The name of the query for what the source needs of its host.
const COMPATIBILITY: &str = "CompatibilityInfo";

/// How long the event about the end of a transfer can take once HCS has answered
/// the call. Without it, the transfer failed.
const EVENT: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 30 });

/// How long HCS's answer can take once an event says that the transfer failed. The
/// answer has a better error, but often comes only when Windows ends the VM, five
/// minutes later.
const ANSWER: Duration = Duration::from_secs(1);

/// Why a VM whose migration failed once it was paused can't go on.
const STRANDED: &str = "the VM's live migration failed at the end, and Windows can't go on \
                        with it: save the VM, and start it from there";

/// What is known of a VM's live migration.
#[derive(Debug, Clone, Copy)]
pub(super) struct Migration {
    /// Whether the VM is the destination. Once that is finished, it can only be
    /// the source of another one.
    arriving: bool,
    step: Step,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    /// There is no migration.
    None,
    /// Not all of the VM was sent or received, or it couldn't go on here.
    Open,
    /// The transfer failed when the source was paused already. Windows can't go on
    /// with the VM, and only saves it.
    Stranded,
    /// As [`Stranded`](Self::Stranded), and HCS knows that the migration is over.
    Savable,
    /// All of it was sent or received.
    Transferred,
    /// [`UtilityVm::finish_migration`] ended it, or is about to.
    Finished,
}

impl Migration {
    pub(super) fn new(arriving: bool) -> Self {
        let step = if arriving { Step::Open } else { Step::None };
        Self { arriving, step }
    }

    /// Which side of it the VM is.
    fn origin(self) -> MigrationOrigin {
        match self.arriving {
            true => MigrationOrigin::Destination,
            false => MigrationOrigin::Source,
        }
    }

    /// Fails while a migration isn't over. If the VM is paused or resumed then, Windows
    /// gets stuck, and can't even end the VM any more.
    fn require_over(self) -> Result<()> {
        let why = match self.step {
            Step::None | Step::Finished => return Ok(()),
            Step::Open | Step::Transferred => "the VM's live migration isn't finished",
            Step::Stranded | Step::Savable => STRANDED,
        };
        Err(Error::with_detail(codes::HCS_E_INVALID_STATE, why))
    }

    /// Notes how sending or receiving the VM ended.
    fn transferred(&mut self, worked: bool, stranded: bool) {
        self.step = match worked {
            true => Step::Transferred,
            false if stranded && !self.arriving => Step::Stranded,
            false => Step::Open,
        };
    }

    /// Notes that [`UtilityVm::finish_migration`] is about to end it. Returns
    /// what was known before, for the case that this fails.
    /// `can_cancel` says whether Windows can end one that isn't complete.
    fn finish(&mut self, can_cancel: bool) -> Result<Self> {
        let why = match self.step {
            Step::Transferred => None,
            Step::Open | Step::Stranded if can_cancel => None,
            Step::Open => Some(
                "the VM hasn't moved, and the Host Compute Service of this version of Windows \
                 crashes if such a migration is finished: close the VM instead",
            ),
            Step::Stranded | Step::Savable => Some(STRANDED),
            Step::None => Some("the VM has no live migration"),
            Step::Finished => Some("the migration was finished before"),
        };
        if let Some(why) = why {
            return Err(Error::with_detail(codes::HCS_E_INVALID_STATE, why));
        }
        let finished = Self {
            arriving: false,
            step: Step::Finished,
        };
        Ok(mem::replace(self, finished))
    }

    /// What is known if [`UtilityVm::finish_migration`] failed, from what was known
    /// before.
    fn not_finished(self) -> Self {
        let step = match self.step {
            // A destination that can't go on ends by itself. The Host Compute Service
            // crashes if this is tried again meanwhile.
            Step::Transferred if self.arriving => Step::Open,
            step => step,
        };
        Self { step, ..self }
    }
}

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
    /// What the source was prepared with. The destination gets the same, since some
    /// options need both sides.
    #[serde(default)]
    pub options: MigrationInitializeOptions,
}

impl MigrationInfo {
    /// For a program that makes the source's calls itself. It can set the options
    /// afterwards.
    pub fn new(compatibility: CompatibilityInfo, session: u32) -> Self {
        Self {
            compatibility,
            session,
            options: MigrationInitializeOptions::default(),
        }
    }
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

/// The `chosen` options, and what every migration needs.
fn options(
    origin: MigrationOrigin,
    chosen: MigrationInitializeOptions,
) -> MigrationInitializeOptions {
    let transport = chosen.memory_transport.clone();
    MigrationInitializeOptions {
        origin: Some(origin),
        memory_transport: transport.or(Some(MigrationMemoryTransport::TCP)),
        ..chosen
    }
}

/// What the events of a VM say about a transfer.
struct Transfer {
    /// How it ended.
    end: Promise<Result<()>>,
    /// Whether the source was paused, to send the rest of it.
    paused: AtomicBool,
    /// Whether the VM has ended, or the Host Compute Service.
    gone: AtomicBool,
}

impl Transfer {
    fn new() -> Self {
        Self {
            end: Promise::new(),
            paused: AtomicBool::new(false),
            gone: AtomicBool::new(false),
        }
    }

    /// Calls this for the events of the VM `id`, until the returned handle closes.
    fn watch(self: Arc<Self>, id: &str) -> Result<ComputeSystem> {
        let mut system = ComputeSystem::open(id)?;
        system.set_callback(EventOptions::LIVE_MIGRATION, move |event| {
            self.note(event.kind(), event.data().unwrap_or_default());
        })?;
        Ok(system)
    }

    fn note(&self, kind: EventKind, data: &str) {
        let code = match kind {
            EventKind::LiveMigration => {
                // Some events come without data.
                let info: OperationSystemMigrationNotificationInfo =
                    serde_json::from_str(data).unwrap_or_default();
                let worked = info.result == Some(MigrationResult::Success);
                match info.event {
                    Some(MigrationEvent::BlackoutStarted) => {
                        return self.paused.store(true, Ordering::Relaxed);
                    }
                    Some(MigrationEvent::MigrationDone) if worked => return self.end.set(Ok(())),
                    Some(MigrationEvent::MigrationDone | MigrationEvent::MigrationFailed) => {
                        codes::E_FAIL
                    }
                    _ => return,
                }
            }
            EventKind::SystemExited => codes::HCS_E_SYSTEM_ALREADY_STOPPED,
            EventKind::ServiceDisconnect => codes::HCS_E_SERVICE_DISCONNECT,
            _ => return,
        };
        if kind != EventKind::LiveMigration {
            self.gone.store(true, Ordering::Relaxed);
        }
        self.end.set(Err(Error::with_detail(code, data)));
    }

    /// Whether a transfer that failed has left a paused VM behind.
    fn stranded(&self) -> bool {
        self.paused.load(Ordering::Relaxed) && !self.gone.load(Ordering::Relaxed)
    }
}

/// How the transfer ended, from HCS's `answer` to the call and from its `event`.
///
/// The answer isn't enough. The source also gets a success if the destination failed
/// at the end, and the destination gets one if the source gave up. If the source then
/// finishes the migration, the Host Compute Service crashes.
async fn end(
    answer: impl Future<Output = Result<()>>,
    event: impl Future<Output = Result<()>>,
) -> Result<()> {
    enum First {
        Answer(Result<()>),
        Event(Result<()>),
    }
    let (mut answer, mut event) = (pin!(answer), pin!(event));
    let first = race(async { First::Answer(answer.as_mut().await) }, async {
        First::Event(event.as_mut().await)
    });
    match first.await {
        First::Answer(Ok(())) => {
            let missing = async {
                sleep(EVENT).await;
                let why = "not all of the VM was transferred";
                Err(Error::with_detail(codes::E_FAIL, why))
            };
            race(event, missing).await
        }
        First::Answer(Err(error)) => Err(error),
        First::Event(Ok(())) => answer.await,
        First::Event(Err(error)) => {
            let late = async {
                sleep(ANSWER).await;
                Ok(())
            };
            race(answer, late).await?;
            Err(error)
        }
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
    ///
    /// Windows only finds out about other differences, such as in the number of
    /// processors, when the VM goes on here. Then that fails, or even crashes the
    /// Host Compute Service of Windows Server 2025, and the source has to be
    /// [taken back](UtilityVm#when-it-fails).
    ///
    /// The VM gets the source's options. For others, [change](Self::configure)
    /// the machine's `migration_options` after this. If only one side compresses or
    /// traces, the migration fails.
    pub fn migrated_from(mut self, source: &MigrationInfo) -> Self {
        let chosen = MigrationInitializeOptions {
            compatibility_data: Some(source.compatibility.clone()),
            ..source.options.clone()
        };
        self.machine.migration_options = Some(options(MigrationOrigin::Destination, chosen));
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
/// which serializes, and whether each step worked:
///
/// | Source | Destination |
/// | --- | --- |
/// | [`prepare_migration`](Self::prepare_migration) | |
/// | | create the VM with [`migrated_from`](UtilityVmBuilder::migrated_from) |
/// | [`send`](Self::send) | [`receive`](Self::receive), at the same time |
/// | | [`finish_migration(Resume)`](Self::finish_migration) |
/// | [`finish_migration(Stop)`](Self::finish_migration) | |
///
/// After the transfer, the VM is paused on both hosts. The source only stops once
/// the VM runs on the destination, since that can still fail. Never let both of them
/// run, as they have the same disks.
///
/// **Use a network that you trust**, such as one that only the hosts are on, or
/// IPsec. Windows takes the connection as it is. It doesn't encrypt what it sends,
/// which has all of the VM's memory with its passwords and keys, and it doesn't
/// check who is at the other end. So whoever connects to the destination first
/// decides what runs there, with its disks.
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
/// - **The programs' output:** It is [lost](Self#what-the-programs-in-it-lose),
///   which can crash a Linux VM.
///
/// # Progress
///
/// [`send`](Self::send) and [`receive`](Self::receive) only return at the end. To
/// see what happens until then, open the VM once more, and give that handle a
/// callback. It gets a [`MigrationEvent`] for each step:
///
/// ```no_run
/// # fn main() -> hcs_rs::Result<()> {
/// use hcs_rs::computecore::{ComputeSystem, EventOptions};
///
/// let mut events = ComputeSystem::open("moved")?;
/// events.set_callback(EventOptions::LIVE_MIGRATION, |event| {
///     // Such as {"Event":"BlackoutStarted"}, when the VM is paused.
///     println!("{}", event.data().unwrap_or_default());
/// })?;
/// // Keep `events` until the migration is finished.
/// # Ok(())
/// # }
/// ```
///
/// [`MigrationEvent`]: crate::schema::migration::MigrationEvent
///
/// # When it fails
///
/// Windows Server 2025 can't cancel a migration, so
/// [`prepare_migration`](Self::prepare_migration) has no way back. Connect the
/// two hosts and create the destination as far as that goes before. What is left
/// of the source then depends on how far the migration got:
///
/// - **Before [`send`](Self::send):** It runs on, for as long as it likes, and
///   can still move. If the destination fails, another one works with the same
///   [`MigrationInfo`].
/// - **[`send`](Self::send) failed while the source ran:** Its programs run on for
///   five minutes, and then Windows ends the VM. Until then it can't be sent
///   again or saved, so only its programs can save what they have.
///
///   If the VM itself came to this host by a migration, the Host Compute Service
///   crashes when the VM ends, whoever ends it. Containers without a VM then end
///   too, and other VMs [run on](super#if-the-host-compute-service-ends).
/// - **[`send`](Self::send) failed at the end, when the source was paused:** It
///   can't go on, but it isn't lost. [Save](Self::save) it, [close](Self::close)
///   it, and start it again with
///   [`restored_from`](UtilityVmBuilder::restored_from). Its programs go on after
///   about a second. In the two cases above, saving fails at once.
/// - **[`send`](Self::send) worked, but the destination can't go on:** Close the
///   destination, and take the source back, with
///   [`finish_migration(Resume)`](Self::finish_migration). Its programs go on, but
///   nothing can use its Hyper-V sockets, so the agent is lost. It is there again
///   after the VM has moved, or was saved and started from the file. Do that soon:
///   until then, a Linux VM crashes as soon as a process ends that its agent
///   started.
///
/// [`receive`](Self::receive) doesn't notice that the source failed, or that the
/// connection is gone. So tell the other host if [`send`](Self::send) fails, and
/// [terminate](Self::terminate) the destination there. Otherwise it waits for five
/// minutes. After a failure, it can only be [closed](Self::close).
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
///     vm.finish_migration(MigrationFinalOperation::Resume)?;
///     // Now tell the source to stop.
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
        let options = MigrationInitializeOptions::default();
        self.prepare_migration_with_async(&options).await
    }

    /// Prepares the VM as [`prepare_migration`](Self::prepare_migration)
    /// does, with `options` of your own, such as for compressing its memory, or for
    /// how long it may be paused at the end. This sets their `origin`, and their
    /// `memory_transport` if they have none.
    pub fn prepare_migration_with(
        &self,
        options: &MigrationInitializeOptions,
    ) -> Result<MigrationInfo> {
        block_on(self.prepare_migration_with_async(options))
    }

    /// Prepares the VM as [`prepare_migration_with`](Self::prepare_migration_with)
    /// does. Don't drop the future before it is done, as for
    /// [`prepare_migration_async`](Self::prepare_migration_async).
    pub async fn prepare_migration_with_async(
        &self,
        options: &MigrationInitializeOptions,
    ) -> Result<MigrationInfo> {
        // An older HCS doesn't know the query either, and doesn't say so.
        ComputeSystem::require_live_migration()?;
        self.require_no_migration()?;
        let query = format!(r#"{{"Queries":{{"{COMPATIBILITY}":null}}}}"#);
        let answer = self.system().properties_async(Some(&query)).await?;
        // The last part of a new GUID is random.
        let session = Guid::new()?.to_u128() as u32;
        let mut info = MigrationInfo::new(compatibility(&answer)?, session);
        info.options = options.clone();
        let options = to_json(&self::options(MigrationOrigin::Source, options.clone()));
        let migration = &self.machine.migration;
        // HCS may do it even if nobody waits for it.
        let before = mem::replace(&mut lock(migration).step, Step::Open);
        let system = self.system();
        let prepared = system.initialize_live_migration_on_source_async(Some(&options));
        if let Err(error) = prepared.await {
            lock(migration).step = before;
            return Err(error);
        }
        Ok(info)
    }

    /// Sends the VM over `connection`, which nothing else can use meanwhile.
    /// `info` is what [`prepare_migration`](Self::prepare_migration) returned.
    /// The VM is paused when this returns, unless it
    /// [failed](Self#when-it-fails). That shows after about a second, or after two
    /// minutes if the destination ended before the transfer began.
    pub fn send(&self, connection: &impl AsSocket, info: &MigrationInfo) -> Result<()> {
        block_on(self.send_async(connection, info))
    }

    /// Sends the VM as [`send`](Self::send) does. Dropping the future doesn't
    /// stop that.
    pub async fn send_async(&self, connection: &impl AsSocket, info: &MigrationInfo) -> Result<()> {
        let options = to_json(&start_options(info));
        self.transfer(
            MigrationOrigin::Source,
            connection,
            move |system, operation| {
                system.start_live_migration_on_source_with(operation, Some(&options))
            },
        )
        .await
    }

    /// Starts a VM that was created with
    /// [`migrated_from`](UtilityVmBuilder::migrated_from) by receiving the
    /// source over `connection`, which nothing else can use meanwhile. `info`
    /// is the same as the source's.
    pub fn receive(&self, connection: &impl AsSocket, info: &MigrationInfo) -> Result<()> {
        block_on(self.receive_async(connection, info))
    }

    /// Receives the VM as [`receive`](Self::receive) does. Dropping the future
    /// doesn't stop that.
    pub async fn receive_async(
        &self,
        connection: &impl AsSocket,
        info: &MigrationInfo,
    ) -> Result<()> {
        let options = to_json(&StartOptions {
            destination_migration_options: Some(start_options(info)),
        });
        self.transfer(
            MigrationOrigin::Destination,
            connection,
            move |system, operation| system.start_with(operation, Some(&options)),
        )
        .await
    }

    /// Sends or receives the VM over `connection`, which `start` starts to use.
    async fn transfer(
        &self,
        origin: MigrationOrigin,
        connection: &impl AsSocket,
        start: impl FnOnce(&ComputeSystem, &Operation) -> Result<()> + Send + 'static,
    ) -> Result<()> {
        let connection = Arc::new(connection.as_socket().try_clone_to_owned()?);
        let options = to_json(&MigrationTransferOptions {
            origin: Some(origin),
        });
        let (machine, id) = (&self.machine, self.id().to_owned());
        let (system, migration) = (Arc::clone(&machine.system), Arc::clone(&machine.migration));
        // It goes on if nobody waits for it: Windows has no way back, and how it
        // ends decides what `finish_migration` can do.
        let over = to_the_end(async move {
            let transfer = Arc::new(Transfer::new());
            let watched = Arc::clone(&transfer);
            let events = on_pool(move || watched.watch(&id)).await?;
            let socket = Arc::clone(&connection);
            let started = system.call_async(move |system, operation| {
                operation.add_socket(LIVE_MIGRATION_SOCKET, socket.as_socket())?;
                start(system, operation)
            });
            let transferred = match started.await {
                Ok(_) => {
                    let answer = system.start_live_migration_transfer_async(Some(&options));
                    let ended = end(answer, transfer.end.wait()).await;
                    lock(&migration).transferred(ended.is_ok(), transfer.stranded());
                    ended
                }
                Err(error) => Err(error),
            };
            drop_on_pool(events).await;
            drop(connection);
            transferred
        });
        over.await
    }

    /// Fails while a live migration of the VM isn't over.
    pub(super) fn require_no_migration(&self) -> Result<()> {
        lock(&self.machine.migration).require_over()
    }

    /// Lets HCS save the VM if its migration failed once it was paused. Fails while
    /// another migration isn't over.
    pub(super) async fn allow_save(&self) -> Result<()> {
        let migration = Arc::clone(&self.machine.migration);
        let now = *lock(&migration);
        match now.step {
            Step::Stranded => {}
            Step::Savable => return Ok(()),
            _ => return now.require_over(),
        }
        // This fails, since Windows can't resume the VM. But it ends the migration, and
        // leaves the VM paused like any other.
        let finish = self.finalize(MigrationOrigin::Source, MigrationFinalOperation::Resume);
        let system = Arc::clone(&self.machine.system);
        let over = to_the_end(async move {
            let finished = finish.await;
            let state = system::properties(&system, None).await?.state;
            lock(&migration).step = match (finished, state) {
                (Ok(()), _) => Step::Finished,
                (Err(_), Some(State::Paused)) => Step::Savable,
                (Err(error), _) => return Err(error),
            };
            Ok(())
        });
        over.await
    }

    /// Ends the migration on the side `origin`.
    fn finalize(
        &self,
        origin: MigrationOrigin,
        end: MigrationFinalOperation,
    ) -> impl Future<Output = Result<()>> + Send + use<> {
        let options = to_json(&MigrationFinalizedOptions {
            origin: Some(origin),
            finalized_operation: Some(end),
        });
        let finish = self.system().call_async(move |system, operation| {
            system.finalize_live_migration_with(operation, Some(&options))
        });
        async move { finish.await.map(drop) }
    }

    /// Ends the migration on this side, after a transfer that worked: resume the
    /// VM on the destination, and then stop it on the source. It can move on from
    /// there. If the destination fails, resume the source instead, with the
    /// [limits](Self#when-it-fails) that this has.
    ///
    /// Without such a transfer, this fails with `HCS_E_INVALID_STATE` on Windows
    /// Server 2025, where the Host Compute Service would crash. A Windows
    /// version that can [cancel](Self::cancel_migration) migrations is asked.
    pub fn finish_migration(&self, end: MigrationFinalOperation) -> Result<()> {
        block_on(self.finish_migration_async(end))
    }

    /// Ends the migration as [`finish_migration`](Self::finish_migration)
    /// does, also if the future is dropped.
    pub async fn finish_migration_async(&self, end: MigrationFinalOperation) -> Result<()> {
        let migration = Arc::clone(&self.machine.migration);
        let before = lock(&migration).finish(ComputeSystem::can_cancel_live_migration())?;
        let finish = self.finalize(before.origin(), end);
        // It goes on if nobody waits for it, like the transfer.
        let over = to_the_end(async move {
            let finished = finish.await;
            if finished.is_err() {
                *lock(&migration) = before.not_finished();
            }
            finished
        });
        over.await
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
        let migration = *lock(&self.machine.migration);
        let options = to_json(&MigrationCancelOptions {
            origin: Some(migration.origin()),
        });
        let system = self.system();
        system.cancel_live_migration_async(Some(&options)).await
    }
}

#[cfg(test)]
mod tests {
    use core::future::{pending, ready};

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

    #[test]
    fn options_are_the_callers() {
        let chosen = MigrationInitializeOptions {
            origin: Some(MigrationOrigin::Destination),
            checksum_verification: Some(true),
            ..MigrationInitializeOptions::default()
        };
        let options = options(MigrationOrigin::Source, chosen);
        assert_eq!(options.origin, Some(MigrationOrigin::Source));
        assert_eq!(
            options.memory_transport,
            Some(MigrationMemoryTransport::TCP)
        );
        assert_eq!(options.checksum_verification, Some(true));
    }

    /// How a transfer with these events ended, if it did, and whether the VM is
    /// stranded if it failed.
    fn after(events: &[(EventKind, &str)]) -> (Option<Result<()>>, bool) {
        let transfer = Transfer::new();
        for (kind, data) in events {
            transfer.note(*kind, data);
        }
        let end = async { Some(transfer.end.wait().await) };
        let end = block_on(race(end, async { None }));
        (end, transfer.stranded())
    }

    #[test]
    fn events_say_how_a_transfer_ended() {
        const MIGRATION: EventKind = EventKind::LiveMigration;
        const PAUSED: &str = r#"{"Event":"BlackoutStarted"}"#;
        const SENT: &str = r#"{"Event":"OfflineDone","Result":"Success"}"#;
        for other in ["", PAUSED, SENT] {
            assert!(after(&[(MIGRATION, other)]).0.is_none(), "{other}");
        }
        let done = r#"{"Origin":"Destination","Event":"MigrationDone","Result":"Success"}"#;
        let (end, _) = after(&[(MIGRATION, PAUSED), (MIGRATION, SENT), (MIGRATION, done)]);
        end.unwrap().unwrap();
        for failed in [
            r#"{"Event":"MigrationDone","Result":"DestinationMigrationFailed"}"#,
            r#"{"Event":"MigrationFailed","Result":"Invalid"}"#,
            r#"{"Event":"MigrationDone"}"#,
        ] {
            const SETUP: &str = r#"{"Event":"SetupDone"}"#;
            let (end, stranded) = after(&[(MIGRATION, SETUP), (MIGRATION, failed)]);
            assert_eq!(end.unwrap().unwrap_err().detail(), Some(failed));
            assert!(!stranded);
            // The first one counts.
            let (end, stranded) = after(&[
                (MIGRATION, PAUSED),
                (MIGRATION, failed),
                (MIGRATION, r#"{"Event":"MigrationDone","Result":"Invalid"}"#),
            ]);
            assert_eq!(end.unwrap().unwrap_err().detail(), Some(failed));
            assert!(stranded);
        }
        let (end, stranded) = after(&[
            (MIGRATION, PAUSED),
            (EventKind::SystemExited, r#"{"Status":0}"#),
        ]);
        let error = end.unwrap().unwrap_err();
        assert_eq!(error.code(), codes::HCS_E_SYSTEM_ALREADY_STOPPED);
        assert!(!stranded);
    }

    #[test]
    fn a_transfer_needs_the_answer_and_the_event() {
        let fine = || ready(Ok(()));
        let failed = |code| ready(Err(Error::new(code)));
        let code = |result: Result<()>| result.map_err(|error| error.code());
        let (why, event) = (codes::ERROR_NOT_SUPPORTED, codes::E_FAIL);

        assert_eq!(code(block_on(end(fine(), fine()))), Ok(()));
        // The other side failed.
        assert_eq!(code(block_on(end(fine(), failed(event)))), Err(event));
        // Nothing says that the other side is done.
        assert_eq!(code(block_on(end(fine(), pending()))), Err(codes::E_FAIL));
        // The answer says why, if it doesn't take too long.
        assert_eq!(code(block_on(end(failed(why), failed(event)))), Err(why));
        assert_eq!(code(block_on(end(failed(why), pending()))), Err(why));
        assert_eq!(code(block_on(end(pending(), failed(event)))), Err(event));
        let soon = async {
            sleep(Duration::from_millis(50)).await;
            Err(Error::new(why))
        };
        assert_eq!(code(block_on(end(soon, failed(event)))), Err(why));
        // The event comes first.
        let soon = async {
            sleep(Duration::from_millis(50)).await;
            Err(Error::new(why))
        };
        assert_eq!(code(block_on(end(soon, fine()))), Err(why));
    }

    /// The Host Compute Service crashes if this lets a wrong call through.
    #[test]
    fn nothing_else_works_while_a_vm_moves() {
        let refused = |migration: Migration, why: &str| {
            let error = migration.require_over().unwrap_err();
            assert_eq!(error.code(), codes::HCS_E_INVALID_STATE);
            assert!(error.detail().unwrap().contains(why), "{error:?}");
        };
        let mut migration = Migration::new(false);
        migration.require_over().unwrap();
        let error = migration.finish(true).unwrap_err();
        assert!(error.detail().unwrap().contains("no live migration"));

        migration.step = Step::Open;
        refused(migration, "isn't finished");
        migration.transferred(true, false);
        refused(migration, "isn't finished");
        migration.finish(false).unwrap();
        migration.require_over().unwrap();

        // The destination failed at the end.
        migration.transferred(false, true);
        refused(migration, "save the VM");
        let error = migration.finish(false).unwrap_err();
        assert!(error.detail().unwrap().contains("save the VM"), "{error:?}");
        let mut other = migration;
        assert!(other.finish(true).is_ok());
        // It failed before that, or this is the destination.
        for (arriving, stranded) in [(false, false), (true, true)] {
            let mut migration = Migration::new(arriving);
            migration.transferred(false, stranded);
            refused(migration, "isn't finished");
        }
    }

    #[test]
    fn a_migration_is_finished_once() {
        let refused = |migration: &mut Migration, why: &str| {
            let error = migration.finish(false).unwrap_err();
            assert_eq!(error.code(), codes::HCS_E_INVALID_STATE);
            assert!(error.detail().unwrap().contains(why), "{error:?}");
        };
        let mut migration = Migration::new(true);
        refused(&mut migration, "hasn't moved");
        // A version of Windows that can cancel one can also end it like this.
        let mut other = migration;
        assert!(other.finish(true).is_ok());

        migration.step = Step::Transferred;
        let before = migration.finish(false).unwrap();
        assert_eq!(before.origin(), MigrationOrigin::Destination);
        refused(&mut migration, "finished before");
        // If it can't go on here, it can only be closed.
        refused(&mut before.not_finished(), "hasn't moved");

        // The VM has arrived, and can only be sent on.
        migration.step = Step::Transferred;
        let before = migration.finish(false).unwrap();
        assert_eq!(before.origin(), MigrationOrigin::Source);
        // The source can try again.
        assert!(before.not_finished().finish(false).is_ok());
    }
}
