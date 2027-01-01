// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Talking with the agent in a utility VM without HCS in between: the
//! protocol that hcsshim calls the bridge, over Hyper-V sockets.
//!
//! HCS normally keeps the connection to the agent. A VM that is created with
//! [`external_guest_connection`] leaves it to this program, as hcsshim does.
//! HCS then only manages the VM, and what happens in it goes through a
//! [`GuestConnection`].
//!
//! ```no_run
//! # fn main() -> hcs_rs::Result<()> {
//! use std::path::Path;
//! use std::time::Duration;
//!
//! use hcs_rs::guest::GuestListener;
//! use hcs_rs::utility_vm::UtilityVm;
//!
//! let vm = UtilityVm::linux("vm", Path::new(r"C:\linux\kernel"), Path::new(r"C:\linux\initrd.img"))
//!     .external_guest_connection()
//!     .create()?;
//! // The guest connects while it starts.
//! let mut listener = GuestListener::bind(&vm)?;
//! vm.start()?;
//! let guest = listener.accept(Some(Duration::from_secs(60)))?;
//! let output = guest.command("uname").arg("-a").output()?;
//! println!("{}", String::from_utf8_lossy(&output.stdout));
//! # Ok(())
//! # }
//! ```
//!
//! [`external_guest_connection`]: crate::utility_vm::UtilityVmBuilder::external_guest_connection

mod bridge;
mod process;
#[cfg(test)]
mod tests;

use core::fmt;
use core::future::pending;
use core::pin::Pin;
use std::io::{self, Read};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use windows_sys::Win32::Foundation::SYSTEMTIME;
use windows_sys::Win32::Security::Cryptography::{
    BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom,
};
use windows_sys::Win32::System::Time::{
    GetTimeZoneInformation, TIME_ZONE_ID_INVALID, TIME_ZONE_INFORMATION,
};
use winerror_rs::{Error, HResult, Result, codes};
use winutils_rs::guid::Guid;
use winutils_rs::wide;

use self::bridge::{Bridge, Call, Exit, KIND_MASK, VM};
use crate::computecore::{ComputeSystem, block_on, block_on_until};
use crate::container::system::stopping;
use crate::container::{Child, Command, Runner, oci};
use crate::error::{check_nt, invalid, unexpected};
use crate::json::{from_json, from_value, to_json, to_value};
use crate::schema::requests::ModifyRequestType;
use crate::schema::requests::guest::{GuestModifySettingRequest, ModifyResourceType};
use crate::schema::requests::system::{PropertyQuery, PropertyType};
use crate::schema::responses::system::Properties;
use crate::schema::virtual_machines::resources::{
    HvSocketAddress, SystemTime, TimeZoneInformation,
};
use crate::sockets::{HvSocketAddr, HvSocketListener, HvSocketStream};
use crate::sync::{lock, race};
#[cfg(feature = "confidential")]
use crate::utility_vm::confidential::{SecurityPolicy, fragment_request};
use crate::utility_vm::{Guest, UtilityVm};

pub(crate) use process::{GuestProcess, Pipes};

/// The port that a Linux guest's agent connects to.
const LINUX_PORT: u32 = 0x4000_0000;

/// The host, for a Windows guest that uses Hyper-V sockets.
const WINDOWS_HOST: Guid = Guid::from_u128(0x894cc2d6_9d79_424f_93fe_42969ae6d8d1);

/// The service that a Windows guest's agent connects to.
const WINDOWS_SERVICE: Guid = Guid::from_u128(0xacef5661_84a1_4e44_856b_6245e69f4620);

/// The service that a confidential Windows guest's agent connects to.
const CONFIDENTIAL_WINDOWS_SERVICE: Guid = Guid::from_u128(0xae8da506_a019_4553_a52b_902bc0fa0411);

/// The port where a Linux guest's `init -e 1` reads random data.
const ENTROPY_PORT: u32 = 1;
const ENTROPY_LEN: usize = 512;

/// The port where a Linux guest's `vsockexec -e 109` writes the agent's log.
const LOG_PORT: u32 = 109;

/// Waits for `future`, forever if `timeout` is `None`. `what` says what
/// didn't happen in time.
fn wait_for<T>(
    future: impl Future<Output = Result<T>>,
    timeout: Option<Duration>,
    what: &str,
) -> Result<T> {
    let deadline = timeout.and_then(|timeout| Instant::now().checked_add(timeout));
    let timed_out = || Err(Error::with_detail(codes::HCS_E_OPERATION_TIMEOUT, what));
    block_on_until(future, deadline).unwrap_or_else(timed_out)
}

/// Waits for the agent in a VM to connect.
pub struct GuestListener {
    agent: Incoming,
    /// Where the guest gets random data before its agent runs.
    entropy: Option<HvSocketListener>,
    /// Only what waits for the VM's exit keeps its handle open.
    system: Weak<ComputeSystem>,
    /// Gets what this accepts.
    last: Arc<LastConnection>,
    time_zone: Option<TimeZoneInformation>,
}

impl fmt::Debug for GuestListener {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GuestListener")
            .field("addr", &self.agent.addr)
            .field("os", &self.agent.os)
            .finish_non_exhaustive()
    }
}

/// The next connection of an agent.
struct Incoming {
    addr: HvSocketAddr,
    os: Guest,
    /// Closed while an agent is connected.
    listener: Option<HvSocketListener>,
    /// A connection whose agent hasn't answered yet.
    starting: Option<Pin<Box<dyn Future<Output = Result<GuestConnection>> + Send>>>,
}

impl Incoming {
    fn new(addr: HvSocketAddr, os: Guest) -> Result<Self> {
        Ok(Self {
            addr,
            os,
            listener: Some(HvSocketListener::bind_lasting(addr)?),
            starting: None,
        })
    }

    /// Resolves when the agent has connected and answered. `config` is for one
    /// that wasn't connected before. Dropping the future loses nothing.
    async fn connected(&mut self, config: Option<Value>) -> Result<GuestConnection> {
        // How a connection fails that ended while it waited here.
        const LOST: [HResult; 4] = [
            codes::HCS_E_CONNECTION_CLOSED,
            codes::WSAECONNABORTED,
            codes::WSAECONNRESET,
            codes::WSAENOTCONN,
        ];
        loop {
            match self.next(config.clone()).await {
                // The agent makes another one.
                Err(error) if LOST.contains(&error.code()) => {}
                result => return result,
            }
        }
    }

    async fn next(&mut self, config: Option<Value>) -> Result<GuestConnection> {
        let starting = match &mut self.starting {
            Some(starting) => starting,
            None => {
                let listener = match &mut self.listener {
                    Some(listener) => listener,
                    None => self
                        .listener
                        .insert(HvSocketListener::bind_lasting(self.addr)?),
                };
                let stream = listener.accept_async().await?;
                let starting = GuestConnection::new(stream, self.os, config);
                self.starting.insert(Box::pin(starting))
            }
        };
        let result = starting.await;
        self.starting = None;
        if result.is_ok() {
            // Other programs in the VM may be able to connect too. The first of
            // them would be taken for the agent the next time.
            self.listener = None;
        }
        result
    }
}

/// Random data from Windows.
fn random(buffer: &mut [u8]) -> Result<()> {
    // SAFETY: the buffer has the length passed. The system's own generator
    // needs no handle.
    let status = unsafe {
        BCryptGenRandom(
            core::ptr::null_mut(),
            buffer.as_mut_ptr(),
            buffer.len() as u32,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    };
    check_nt(status, || "could not get random data".to_owned())
}

/// The host's time zone.
fn host_time_zone() -> Result<TimeZoneInformation> {
    let mut zone = TIME_ZONE_INFORMATION::default();
    // SAFETY: `zone` is writable.
    if unsafe { GetTimeZoneInformation(&mut zone) } == TIME_ZONE_ID_INVALID {
        return Err(Error::from_last_error());
    }
    let date = |date: SYSTEMTIME| SystemTime {
        year: date.wYear,
        month: date.wMonth,
        day_of_week: date.wDayOfWeek,
        day: date.wDay,
        hour: date.wHour,
        minute: date.wMinute,
        second: date.wSecond,
        milliseconds: date.wMilliseconds,
    };
    Ok(TimeZoneInformation {
        bias: zone.Bias,
        standard_name: wide::from_wide_lossy(&zone.StandardName),
        standard_date: date(zone.StandardDate),
        standard_bias: zone.StandardBias,
        daylight_name: wide::from_wide_lossy(&zone.DaylightName),
        daylight_date: date(zone.DaylightDate),
        daylight_bias: zone.DaylightBias,
    })
}

/// Gives the guest the random data that `/init` asks for, if it does.
async fn give_entropy(listener: &mut HvSocketListener) -> Result<()> {
    let (_, mut writer) = listener.accept_async().await?.into_split();
    let mut data = [0; ENTROPY_LEN];
    random(&mut data)?;
    writer.write_all_async(&data).await?;
    Ok(writer.finish_async().await?)
}

/// Writes what the agent logs to `log`, until the VM `system` stops. `listener`
/// is for its first connection.
fn keep_log(listener: HvSocketListener, mut log: impl io::Write, system: &Weak<ComputeSystem>) {
    let addr = listener.addr();
    let mut listener = Ok(listener);
    let mut buffer = vec![0; 16 * 1024];
    loop {
        // It only listens until this is done, as `Incoming` does.
        let next = async move { listener?.accept_async().await };
        let stopped = async {
            vm_stopped(system).await;
            None
        };
        match block_on(race(stopped, async { Some(next.await) })) {
            None => return,
            Some(Ok(mut stream)) => {
                while let Ok(len @ 1..) = stream.read(&mut buffer) {
                    // The agent stops if nobody reads its log, so an error of
                    // the writer doesn't end this.
                    let _ = log.write_all(&buffer[..len]);
                }
            }
            Some(Err(_)) => std::thread::sleep(Duration::from_secs(1)),
        }
        listener = HvSocketListener::bind_lasting(addr);
    }
}

/// Resolves when the VM `system` stops, to an error that says so.
async fn vm_stopped(system: &Weak<ComputeSystem>) -> Error {
    let ended = match system.upgrade() {
        Some(system) => system.wait_for_exit_async().await,
        // Dropping the VM stops it.
        None => Ok("it was closed".to_owned()),
    };
    match ended {
        Ok(document) => {
            let detail = format!("the VM stopped: {document}");
            Error::with_detail(codes::HCS_E_SYSTEM_ALREADY_STOPPED, detail)
        }
        // Then only the agent can tell how the VM is.
        Err(_) => pending().await,
    }
}

impl GuestListener {
    /// Listens for the agent in `vm`. Call it before the VM starts.
    ///
    /// If the agent sends its log, and no listener reads it yet, this one does
    /// what [`bind_with_log`](Self::bind_with_log) does, and throws the log
    /// away.
    pub fn bind(vm: &UtilityVm) -> Result<Self> {
        if vm.machine.unread_log.load(Ordering::Relaxed) {
            return Self::bind_with_log(vm, io::sink());
        }
        Self::listen(vm)
    }

    /// Listens for the agent in `vm`, and writes what the agent logs to `log`.
    /// It also gives the VM random data while it starts.
    ///
    /// The VM must be one whose agent sends its log: one with
    /// [`guest_log`](crate::utility_vm::UtilityVmBuilder::guest_log), or any
    /// confidential Linux VM. For others this fails.
    ///
    /// A thread reads the log until the VM stops, also after the listener is
    /// dropped, because the agent stops if nobody does. So if `log` returns an
    /// error, that part of the log is lost, and the thread goes on. Only one
    /// listener can read the log of a VM.
    pub fn bind_with_log(vm: &UtilityVm, log: impl io::Write + Send + 'static) -> Result<Self> {
        let unread = &vm.machine.unread_log;
        if !unread.load(Ordering::Relaxed) {
            let detail = "the VM's agent doesn't send its log, or a listener already reads it";
            return Err(invalid(detail));
        }
        let mut listener = Self::listen(vm)?;
        let vm_id = listener.agent.addr.vm_id;
        let listen = |port| HvSocketListener::bind_lasting(HvSocketAddr::vsock(vm_id, port));
        listener.entropy = Some(listen(ENTROPY_PORT)?);
        let (first, system) = (listen(LOG_PORT)?, Weak::clone(&listener.system));
        std::thread::Builder::new()
            .name("hcs-rs guest log".to_owned())
            .spawn(move || keep_log(first, log, &system))?;
        unread.store(false, Ordering::Relaxed);
        Ok(listener)
    }

    fn listen(vm: &UtilityVm) -> Result<Self> {
        let id = vm.socket_id()?;
        let os = vm.machine.guest;
        let addr = match os {
            Guest::Linux => HvSocketAddr::vsock(id, LINUX_PORT),
            Guest::Windows if vm.machine.confidential => {
                HvSocketAddr::new(id, CONFIDENTIAL_WINDOWS_SERVICE)
            }
            Guest::Windows => HvSocketAddr::new(id, WINDOWS_SERVICE),
        };
        Ok(Self {
            agent: Incoming::new(addr, os)?,
            entropy: None,
            system: Arc::downgrade(&vm.machine.system),
            last: Arc::clone(&vm.machine.agent),
            time_zone: None,
        })
    }

    /// Sets the time zone that a Windows guest gets, instead of the host's.
    /// Call it before [`accept`](Self::accept). Linux guests stay in UTC.
    pub fn set_time_zone(&mut self, time_zone: TimeZoneInformation) {
        self.time_zone = Some(time_zone);
    }

    /// Waits for the VM to start and its agent to connect, forever if
    /// `timeout` is `None`. It fails with `HCS_E_OPERATION_TIMEOUT` if the
    /// timeout passes first. Nothing is lost then, and a later call goes on
    /// waiting. It fails with `HCS_E_SYSTEM_ALREADY_STOPPED` if the VM stops,
    /// and the error has what HCS says about that.
    pub fn accept(&mut self, timeout: Option<Duration>) -> Result<GuestConnection> {
        wait_for(self.accept_async(), timeout, "the guest didn't connect")
    }

    /// Resolves when the VM's agent has connected, as
    /// [`accept`](Self::accept) describes. Dropping the future loses nothing
    /// either.
    pub async fn accept_async(&mut self) -> Result<GuestConnection> {
        let mut config = json!({ "SystemType": "Container" });
        if self.agent.os == Guest::Windows {
            let time_zone = match &self.time_zone {
                Some(time_zone) => time_zone.clone(),
                None => host_time_zone()?,
            };
            config["TimeZoneInformation"] = to_value(&time_zone);
        }
        self.connected(Some(config)).await
    }

    /// Waits as [`accept`](Self::accept) does, for an agent that was connected
    /// before: in a VM that was restored, cloned or migrated, or after the
    /// connection was lost or [closed](GuestConnection::close). A
    /// [pause](UtilityVm::pause) doesn't end it.
    ///
    /// The processes in a VM that was restored, cloned or migrated lost their
    /// streams. A Linux process that prints more to a pipe then ends, or stops
    /// until it is killed. So does the first process of a container, and a
    /// process of the VM itself, if its output is
    /// [`Null`](crate::container::Stdio::Null). To let one go on, redirect the
    /// output in its command, such as `sh -c "server > /dev/null 2>&1"`.
    ///
    /// While this waits, a program in a Linux VM that may use vsock sockets
    /// could connect in the agent's place, also one in a container.
    pub fn accept_again(&mut self, timeout: Option<Duration>) -> Result<GuestConnection> {
        let connection = self.accept_again_async();
        wait_for(connection, timeout, "the guest didn't connect again")
    }

    /// Resolves when the agent has connected, as
    /// [`accept_again`](Self::accept_again) describes.
    pub async fn accept_again_async(&mut self) -> Result<GuestConnection> {
        self.connected(None).await
    }

    async fn connected(&mut self, config: Option<Value>) -> Result<GuestConnection> {
        let stopped = async { Err(vm_stopped(&self.system).await) };
        let entropy = async {
            if let Some(listener) = &mut self.entropy {
                // The guest goes on without it.
                let _ = give_entropy(listener).await;
            }
            pending().await
        };
        let guest = race(stopped, race(entropy, self.agent.connected(config))).await?;
        self.last.set(&guest);
        Ok(guest)
    }
}

/// What a guest's agent can do.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
#[non_exhaustive]
pub struct GuestCapabilities {
    /// Whether it needs a request to create the VM's own system container.
    pub send_host_create_message: bool,
    /// Whether it needs a request to start that container.
    pub send_host_start_message: bool,
    /// Whether it wants to be told the VM's own Hyper-V socket addresses after
    /// that. This crate tells every Windows guest.
    pub hv_socket_config_on_startup: bool,
    /// Whether it takes notifications about the life of the VM. This crate
    /// sends none.
    pub send_lifecycle_notifications: bool,
    /// Whether it takes requests that change the settings of its services. See
    /// [`GuestConnection::request`].
    pub modify_service_settings_supported: bool,
    /// The versions of the HCS schema it knows.
    pub supported_schema_versions: Vec<crate::schema::Version>,
    /// `Linux`, or empty for Windows.
    pub runtime_os_type: String,
    /// What the kind of guest defines itself, such as
    /// `{"DumpStacksSupported": true}`.
    pub guest_defined_capabilities: Value,
}

struct Inner {
    bridge: Bridge,
    os: Guest,
    vm_id: Guid,
    /// The next port for a process's standard streams.
    next_port: AtomicU32,
}

/// A connection to the agent in a VM. Clones share it, and it closes when
/// they, and the containers and processes from it, are dropped. That doesn't
/// stop anything in the VM, unless it is a confidential Windows VM. The agent
/// of one connects only once, and Windows crashes when that connection ends, so
/// keep a clone for as long as the VM runs.
///
/// [`UtilityVm::disk`] and the methods like it use the last connection that was
/// accepted, and don't keep it open.
///
/// Requests have no timeout. In async code, a runtime's timeout can drop the
/// future of one. The guest still does what it was asked to. In blocking code,
/// [`close`](Self::close) ends them from another thread.
#[derive(Clone)]
pub struct GuestConnection {
    inner: Arc<Inner>,
    capabilities: Arc<GuestCapabilities>,
}

impl fmt::Debug for GuestConnection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GuestConnection")
            .field("vm_id", &self.inner.vm_id)
            .field("capabilities", &self.capabilities)
            .finish_non_exhaustive()
    }
}

/// The connection that a VM's agent made last, for what the crate itself asks
/// the agent. This doesn't keep it open.
#[derive(Debug, Default)]
pub(crate) struct LastConnection(Mutex<Option<(Weak<Inner>, Arc<GuestCapabilities>)>>);

impl LastConnection {
    fn set(&self, guest: &GuestConnection) {
        let inner = Arc::downgrade(&guest.inner);
        *lock(&self.0) = Some((inner, Arc::clone(&guest.capabilities)));
    }

    /// Fails if there is none, or if it has closed.
    pub(crate) fn get(&self) -> Result<GuestConnection> {
        let last = lock(&self.0).clone();
        let guest = last.and_then(|(inner, capabilities)| {
            let inner = inner.upgrade()?;
            Some(GuestConnection {
                inner,
                capabilities,
            })
        });
        let guest = guest.ok_or_else(|| {
            let detail = "the guest's agent is needed for this, and the VM has no open \
                          `GuestConnection`: accept one with a `GuestListener`, and keep it";
            Error::with_detail(codes::HCS_E_CONNECTION_CLOSED, detail)
        })?;
        guest.inner.bridge.check()?;
        Ok(guest)
    }
}

impl GuestConnection {
    /// `config` is for an agent that wasn't connected before.
    async fn new(stream: HvSocketStream, os: Guest, config: Option<Value>) -> Result<Self> {
        let vm_id = stream.peer_addr().vm_id;
        let (reader, writer) = stream.into_split();
        let bridge = Bridge::new(reader, writer)?;
        let capabilities = bridge.negotiate().await?;
        let capabilities: GuestCapabilities = from_value(capabilities, "the guest's capabilities")?;
        let config = config.filter(|_| capabilities.send_host_create_message);
        if let Some(config) = config {
            let request = json!({ "ContainerConfig": config.to_string() });
            bridge.call(Call::CREATE, VM, request).await?;
            if capabilities.send_host_start_message {
                bridge.call(Call::START, VM, json!({})).await?;
            }
        }
        if os == Guest::Windows {
            // Lets containers in the VM use Hyper-V sockets. A restored VM has
            // another ID than the one that its agent knows.
            let request = GuestModifySettingRequest {
                resource_type: ModifyResourceType::HvSocket,
                request_type: ModifyRequestType::Update,
                settings: to_value(&HvSocketAddress {
                    local_address: vm_id,
                    parent_address: WINDOWS_HOST,
                }),
            };
            let request = json!({ "Request": request });
            bridge.call(Call::MODIFY, VM, request).await?;
        }
        // Processes from an earlier connection may still use some ports.
        let offset = Guid::new()?.to_u128() as u32 % 0x1000_0000;
        Ok(Self {
            inner: Arc::new(Inner {
                bridge,
                os,
                vm_id,
                next_port: AtomicU32::new(LINUX_PORT + 1 + offset),
            }),
            capabilities: Arc::new(capabilities),
        })
    }

    /// What the agent can do.
    pub fn capabilities(&self) -> &GuestCapabilities {
        &self.capabilities
    }

    /// Prepares to run `program` in the VM itself, as
    /// [`UtilityVm::command`] does.
    pub fn command(&self, program: &str) -> Command<'_> {
        let runner = Runner::Agent(self, VM);
        match self.inner.os {
            Guest::Windows => Command::windows_on(runner, program).user(r"NT AUTHORITY\SYSTEM"),
            Guest::Linux => Command::linux_on(runner, program),
        }
    }

    /// Asks for a change in the VM, such as mounting a disk that HCS
    /// attached. `request` is a `ResourceType`, a `RequestType` and
    /// `Settings`, as in the `GuestRequest` part of a change through HCS.
    pub fn modify(&self, request: &Value) -> Result<()> {
        block_on(self.modify_async(request))
    }

    /// Asks for a change as [`modify`](Self::modify) does.
    pub async fn modify_async(&self, request: &Value) -> Result<()> {
        self.start_modify(request).await
    }

    /// Asks for a change now. Only the answer comes later, and waiting for it
    /// doesn't keep the connection open.
    pub(crate) fn start_modify(&self, request: &Value) -> impl Future<Output = Result<()>> + use<> {
        self.inner.modify(VM, request)
    }

    /// Sends a request that this crate has no method for, and returns the
    /// response. `call` is the number for what it asks, as in hcsshim's
    /// `internal/gcs/prot`, such as `0x0020_0101` to change the settings of a
    /// service in a Windows guest. `container` is the ID of the container that
    /// it is about, or `None` for the VM itself. `body` is an object. The IDs
    /// that every request has are added to it.
    pub fn request(&self, call: u32, container: Option<&str>, body: &Value) -> Result<Value> {
        block_on(self.request_async(call, container, body))
    }

    /// Sends a request as [`request`](Self::request) does.
    pub async fn request_async(
        &self,
        call: u32,
        container: Option<&str>,
        body: &Value,
    ) -> Result<Value> {
        // The guest would take it for another kind of message, and close the
        // connection if it can't read it.
        if call & KIND_MASK != 0 || !body.is_object() {
            let detail = "a request has a number below 0x10000000, and an object as its body";
            return Err(invalid(detail));
        }
        let bridge = &self.inner.bridge;
        let container = container.unwrap_or(VM);
        bridge.call(Call(call), container, body.clone()).await
    }

    /// Gives the agent of a confidential VM the policy that the VM was
    /// created with. Call it before anything else. The agent takes only one,
    /// and refuses it if the processor vouches for another one.
    ///
    /// An ordinary VM's agent takes one too, without any proof that the
    /// policy is the right one.
    #[cfg(feature = "confidential")]
    pub fn set_security_policy(&self, policy: &SecurityPolicy) -> Result<()> {
        block_on(self.set_security_policy_async(policy))
    }

    /// Gives the agent its policy as
    /// [`set_security_policy`](Self::set_security_policy) does.
    #[cfg(feature = "confidential")]
    pub async fn set_security_policy_async(&self, policy: &SecurityPolicy) -> Result<()> {
        self.modify_async(&policy.request()).await
    }

    /// Gives the agent of a confidential VM an addition to its policy: a
    /// signed file (COSE_Sign1) from someone whom the policy trusts.
    /// `media_type` says what it is, such as `application/cose-x509+rego`
    /// for a policy fragment.
    ///
    /// **Not tested**, see [`confidential`](crate::utility_vm::confidential).
    #[cfg(feature = "confidential")]
    pub fn add_policy_fragment(&self, fragment: &[u8], media_type: &str) -> Result<()> {
        block_on(self.add_policy_fragment_async(fragment, media_type))
    }

    /// Adds to the policy as
    /// [`add_policy_fragment`](Self::add_policy_fragment) does.
    #[cfg(feature = "confidential")]
    pub async fn add_policy_fragment_async(&self, fragment: &[u8], media_type: &str) -> Result<()> {
        let request = fragment_request(fragment, media_type);
        self.modify_async(&request).await
    }

    /// Creates the container `id` from a document: hcsshim's
    /// `VMHostedContainerSettingsV2` for Linux, and a `HostedSystem` for
    /// Windows. What it uses must be in the VM already.
    ///
    /// A confidential Windows VM takes
    /// `{"Spec": .., "CWCOWHostedSystem": ..}`: the container's OCI runtime
    /// specification, and the `HostedSystem` that says the same. Its first
    /// process must have the command line, folder and user of the
    /// specification.
    pub fn create_container(&self, id: &str, document: &Value) -> Result<GuestContainer> {
        block_on(self.create_container_async(id, document))
    }

    /// Creates a container as [`create_container`](Self::create_container)
    /// does.
    pub async fn create_container_async(
        &self,
        id: &str,
        document: &Value,
    ) -> Result<GuestContainer> {
        let request = json!({ "ContainerConfig": document.to_string() });
        self.inner.bridge.call(Call::CREATE, id, request).await?;
        let mut container = self.open_container(id)?;
        if let Some(process) = document.pointer("/OciSpecification/process") {
            container.process = process.clone();
        }
        Ok(container)
    }

    /// A container that is already in the VM. This doesn't check that it
    /// exists.
    ///
    /// If it has exited, waiting for it returns at once. But the guest reports
    /// an exit only once, so nobody knows here of one that an earlier
    /// connection was told.
    pub fn open_container(&self, id: &str) -> Result<GuestContainer> {
        Ok(GuestContainer {
            guest: self.clone(),
            id: id.to_owned(),
            process: oci::process(),
            exit: self.inner.bridge.container_exit(id)?,
        })
    }

    /// Makes the guest forget a container that exited. It must have
    /// `DeleteContainerStateSupported` in its
    /// [`guest_defined_capabilities`](GuestCapabilities::guest_defined_capabilities),
    /// as Linux's agent does.
    pub fn delete_container_state(&self, id: &str) -> Result<()> {
        block_on(self.delete_container_state_async(id))
    }

    /// Makes the guest forget a container as
    /// [`delete_container_state`](Self::delete_container_state) does.
    pub async fn delete_container_state_async(&self, id: &str) -> Result<()> {
        let request = self.inner.bridge.call(Call::DELETE_STATE, id, json!({}));
        request.await.map(drop)
    }

    /// What the agent's threads are doing, to find out why it hangs. The guest
    /// must have `DumpStacksSupported` in its
    /// [`guest_defined_capabilities`](GuestCapabilities::guest_defined_capabilities),
    /// as Linux's agent does.
    pub fn dump_stacks(&self) -> Result<String> {
        block_on(self.dump_stacks_async())
    }

    /// What the threads are doing, as [`dump_stacks`](Self::dump_stacks)
    /// returns.
    pub async fn dump_stacks_async(&self) -> Result<String> {
        let request = self.inner.bridge.call(Call::DUMP_STACKS, VM, json!({}));
        let response = request.await?;
        let stacks = response["GuestStacks"].as_str().unwrap_or_default();
        Ok(stacks.to_owned())
    }

    /// Finds the running process `id` of the VM itself, to wait for it or
    /// stop it. It has no pipes.
    pub fn open_process(&self, id: u32) -> Result<Child> {
        let process = GuestProcess::open(&self.inner, VM, id)?;
        Ok(Child::from_guest(process, Pipes::default()))
    }

    /// Closes the connection, also for its clones, as dropping all of them
    /// does. Everything that waits for the guest fails with
    /// `HCS_E_CONNECTION_CLOSED`, and so does what comes later.
    /// [`GuestListener::accept_again`] gets a new connection.
    pub fn close(&self) {
        self.inner.bridge.close();
    }
}

impl Inner {
    /// Asks for a change now, and returns the answer, which comes later.
    fn modify(&self, id: &str, request: &Value) -> impl Future<Output = Result<()>> + use<> {
        let request = json!({ "Request": request });
        let asked = self.bridge.send(Call::MODIFY, id, request);
        async { asked?.wait().await.map(drop) }
    }
}

/// A container in a VM, through its [`GuestConnection`]. Dropping it doesn't
/// stop it.
#[derive(Clone)]
pub struct GuestContainer {
    guest: GuestConnection,
    id: String,
    /// How a Linux container's first process is described, as far as it is known.
    process: Value,
    exit: Exit,
}

impl fmt::Debug for GuestContainer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Not the process's environment, which often has secrets.
        f.debug_struct("GuestContainer")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl GuestContainer {
    /// The container's ID.
    pub fn id(&self) -> &str {
        &self.id
    }

    async fn call(&self, call: Call) -> Result<()> {
        let bridge = &self.guest.inner.bridge;
        bridge.call(call, &self.id, json!({})).await.map(drop)
    }

    /// Stops the container with `call`, if it still runs.
    async fn stop(&self, call: Call) -> Result<()> {
        match stopping(self.call(call).await) {
            Err(_) if self.exit.is_set() => self.exit.wait().await,
            result => result,
        }
    }

    /// Starts the container.
    pub fn start(&self) -> Result<()> {
        block_on(self.start_async())
    }

    /// Starts the container as [`start`](Self::start) does. In a Linux
    /// container nothing runs until [`init`](Self::init) does.
    pub async fn start_async(&self) -> Result<()> {
        self.call(Call::START).await
    }

    /// The process that a Linux container's document describes. Start it
    /// before any other.
    pub fn init(&self) -> Command<'_> {
        Command::init_on(Runner::Agent(&self.guest, &self.id), &self.process)
    }

    /// Prepares to run `program` in the container.
    ///
    /// In a Linux container it starts as the first process does, with the same
    /// user, capabilities, environment and folder. That is only known of a
    /// container that [`create_container`](GuestConnection::create_container)
    /// returned. In any other one it runs as root in `/`, as
    /// [`Command::in_linux_container`] describes.
    pub fn command(&self, program: &str) -> Command<'_> {
        let runner = Runner::Agent(&self.guest, &self.id);
        match self.guest.inner.os {
            Guest::Windows => Command::windows_on(runner, program),
            Guest::Linux => Command::exec_on(runner, program, self.process.clone()),
        }
    }

    /// Changes the running container. `request` is what
    /// [`GuestConnection::modify`] takes.
    pub fn modify(&self, request: &Value) -> Result<()> {
        block_on(self.modify_async(request))
    }

    /// Changes the container as [`modify`](Self::modify) does.
    pub async fn modify_async(&self, request: &Value) -> Result<()> {
        self.guest.inner.modify(&self.id, request).await
    }

    /// The container's properties that `types` names. With
    /// [`PropertyType::Statistics`], what it used is in
    /// [`lcow_metrics`](Properties::lcow_metrics) for a Linux container, and
    /// in [`statistics`](Properties::statistics) for a Windows container.
    pub fn properties(&self, types: &[PropertyType]) -> Result<Properties> {
        block_on(self.properties_async(types))
    }

    /// The properties, as [`properties`](Self::properties) returns.
    pub async fn properties_async(&self, types: &[PropertyType]) -> Result<Properties> {
        let query = to_json(&PropertyQuery {
            property_types: types.to_vec(),
            ..PropertyQuery::default()
        });
        let request = json!({ "Query": query });
        let bridge = &self.guest.inner.bridge;
        let response = bridge.call(Call::PROPERTIES, &self.id, request).await?;
        // A document in a string.
        let Some(document) = response["Properties"].as_str() else {
            return Err(unexpected("the guest returned no properties"));
        };
        from_json(document, "the guest's properties")
    }

    /// Asks the container to shut down. It may take a while, or never do it.
    /// Does nothing if it already exited.
    pub fn shutdown(&self) -> Result<()> {
        block_on(self.shutdown_async())
    }

    /// Asks the container to shut down as [`shutdown`](Self::shutdown) does.
    pub async fn shutdown_async(&self) -> Result<()> {
        self.stop(Call::SHUTDOWN).await
    }

    /// Stops the container at once. Does nothing if it already exited.
    pub fn terminate(&self) -> Result<()> {
        block_on(self.terminate_async())
    }

    /// Stops the container as [`terminate`](Self::terminate) does.
    pub async fn terminate_async(&self) -> Result<()> {
        self.stop(Call::TERMINATE).await
    }

    /// Waits until the container exits, forever if `timeout` is `None`. It
    /// fails with `HCS_E_OPERATION_TIMEOUT` if the timeout passes first, and
    /// with `HCS_E_CONNECTION_CLOSED` if the connection closes first, when the
    /// container may still run.
    ///
    /// Linux's agent reports the exit only once the piped output of the
    /// [`init`](Self::init) process was read to its end. Keep reading it, or
    /// drop it. It reports no exit of a container whose `init` process was never
    /// started, even after [`terminate`](Self::terminate).
    pub fn wait(&self, timeout: Option<Duration>) -> Result<()> {
        wait_for(self.wait_async(), timeout, "the container still runs")
    }

    /// Resolves when the container exits, as [`wait`](Self::wait) describes.
    pub async fn wait_async(&self) -> Result<()> {
        self.exit.wait().await
    }

    /// Finds the container's running process `id`, to wait for it or stop
    /// it. It has no pipes.
    pub fn open_process(&self, id: u32) -> Result<Child> {
        let process = GuestProcess::open(&self.guest.inner, &self.id, id)?;
        Ok(Child::from_guest(process, Pipes::default()))
    }
}
