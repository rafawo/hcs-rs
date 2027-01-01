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

use core::fmt;
use std::io;
use std::sync::Arc;
use std::sync::atomic::AtomicU32;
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

use self::bridge::{Bridge, Call, VM};
use crate::computecore::{block_on, block_on_until};
use crate::container::{Child, Command};
use crate::error::unexpected;
use crate::json::{from_json, to_json, to_value};
use crate::schema::requests::system::{PropertyQuery, PropertyType};
use crate::schema::responses::system::Properties;
use crate::schema::virtual_machines::resources::{SystemTime, TimeZoneInformation};
use crate::sockets::{HvSocketAddr, HvSocketListener, HvSocketStream};
use crate::sync::Promise;
#[cfg(feature = "confidential")]
use crate::utility_vm::confidential::{SecurityPolicy, fragment_request};
use crate::utility_vm::{Guest, UtilityVm};

pub(crate) use process::GuestProcess;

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
    listener: HvSocketListener,
    /// What the guest connects to before its agent runs.
    entropy: Option<HvSocketListener>,
    log: Option<(HvSocketListener, Box<dyn io::Write + Send>)>,
    os: Guest,
    time_zone: Option<TimeZoneInformation>,
}

impl fmt::Debug for GuestListener {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GuestListener")
            .field("addr", &self.listener.addr())
            .field("os", &self.os)
            .finish_non_exhaustive()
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
    if status < 0 {
        return Err(HResult::from_nt(status).into());
    }
    Ok(())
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

impl GuestListener {
    /// Listens for the agent in `vm`. Call it before the VM starts.
    ///
    /// For a confidential Linux VM it does what
    /// [`bind_with_log`](Self::bind_with_log) does, without keeping the log.
    pub fn bind(vm: &UtilityVm) -> Result<Self> {
        if vm.machine.confidential && vm.machine.guest == Guest::Linux {
            return Self::bind_with_log(vm, io::sink());
        }
        Self::listen(vm)
    }

    /// Listens for the agent in a Linux `vm`, and writes the agent's log to
    /// `log` from a thread of its own. It also gives the VM random data
    /// while it starts.
    ///
    /// The VM has to ask for both: its kernel's command line ends with
    /// `-- -e 1 /bin/vsockexec -e 109 /bin/gcs` and the agent's options.
    /// That's always so for a confidential VM.
    pub fn bind_with_log(vm: &UtilityVm, log: impl io::Write + Send + 'static) -> Result<Self> {
        let mut listener = Self::listen(vm)?;
        let id = listener.listener.addr().vm_id;
        let listen = |port| HvSocketListener::bind(HvSocketAddr::vsock(id, port));
        listener.entropy = Some(listen(ENTROPY_PORT)?);
        listener.log = Some((listen(LOG_PORT)?, Box::new(log)));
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
        let listener = HvSocketListener::bind(addr)?;
        Ok(Self {
            listener,
            entropy: None,
            log: None,
            os,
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
    /// timeout passes first.
    pub fn accept(&mut self, timeout: Option<Duration>) -> Result<GuestConnection> {
        wait_for(self.accept_async(), timeout, "the guest didn't connect")
    }

    /// Resolves when the VM's agent has connected.
    pub async fn accept_async(&mut self) -> Result<GuestConnection> {
        // The guest connects to each in turn. What is done isn't repeated if
        // the caller gives up and tries again.
        if let Some(listener) = &mut self.entropy {
            let mut stream = listener.accept_async().await?;
            let mut data = [0; ENTROPY_LEN];
            random(&mut data)?;
            io::Write::write_all(&mut stream, &data)?;
            stream.close_write_async().await?;
            self.entropy = None;
        }
        if let Some((listener, _)) = &mut self.log {
            let mut stream = listener.accept_async().await?;
            if let Some((_, mut log)) = self.log.take() {
                // It ends when the VM does.
                std::thread::Builder::new()
                    .name("hcs-rs guest log".to_owned())
                    .spawn(move || io::copy(&mut stream, &mut log))?;
            }
        }
        let stream = self.listener.accept_async().await?;
        let mut config = json!({ "SystemType": "Container" });
        if self.os == Guest::Windows {
            let time_zone = match &self.time_zone {
                Some(time_zone) => time_zone.clone(),
                None => host_time_zone()?,
            };
            config["TimeZoneInformation"] = to_value(&time_zone);
        }
        GuestConnection::new(stream, self.os, Some(config)).await
    }

    /// Waits as [`accept`](Self::accept) does, for the agent of a VM that
    /// already ran, elsewhere or with another connection, such as after a
    /// live migration.
    pub fn accept_again(&mut self, timeout: Option<Duration>) -> Result<GuestConnection> {
        let connection = self.accept_again_async();
        wait_for(connection, timeout, "the guest didn't connect again")
    }

    /// Resolves when the agent has connected, as
    /// [`accept_again`](Self::accept_again) describes.
    pub async fn accept_again_async(&mut self) -> Result<GuestConnection> {
        let stream = self.listener.accept_async().await?;
        GuestConnection::new(stream, self.os, None).await
    }
}

/// The value, or the default one for `null`, which Go writes for an empty
/// list.
fn null_or<'de, D, T>(deserializer: D) -> core::result::Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Option::deserialize(deserializer).map(Option::unwrap_or_default)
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
    /// Whether it takes Hyper-V socket settings when a container starts.
    pub hv_socket_config_on_startup: bool,
    /// The versions of the HCS schema it knows.
    #[serde(deserialize_with = "null_or")]
    pub supported_schema_versions: Vec<crate::schema::Version>,
    /// `linux`, or empty for Windows.
    pub runtime_os_type: String,
    /// What the kind of guest defines itself.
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
/// stop anything in the VM.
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

impl GuestConnection {
    /// `config` is for an agent that wasn't connected before.
    async fn new(stream: HvSocketStream, os: Guest, config: Option<Value>) -> Result<Self> {
        let vm_id = stream.peer_addr().vm_id;
        let (reader, writer) = stream.into_split();
        let bridge = Bridge::new(reader, writer)?;
        let capabilities = bridge.negotiate().await?;
        let capabilities: GuestCapabilities =
            serde_json::from_value(capabilities).map_err(|error| {
                let detail = format!("the guest's capabilities aren't valid: {error}");
                unexpected(detail)
            })?;
        let first = config.is_some();
        let config = config.filter(|_| capabilities.send_host_create_message);
        if let Some(config) = config {
            let request = json!({ "ContainerConfig": config.to_string() });
            bridge.call(Call::Create, VM, request).await?;
            if capabilities.send_host_start_message {
                bridge.call(Call::Start, VM, json!({})).await?;
            }
        }
        if first && os == Guest::Windows {
            // Lets containers in the VM use Hyper-V sockets.
            let request = json!({
                "ResourceType": "HvSocket",
                "RequestType": "Update",
                "Settings": { "LocalAddress": vm_id, "ParentAddress": WINDOWS_HOST },
            });
            let request = json!({ "Request": request });
            bridge.call(Call::Modify, VM, request).await?;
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
        match self.inner.os {
            Guest::Windows => {
                Command::in_guest(self, VM, program, false).user(r"NT AUTHORITY\SYSTEM")
            }
            Guest::Linux => Command::in_guest(self, VM, program, true),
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
        self.inner.modify(VM, request).await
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
        let container = self.open_container(id)?;
        let request = json!({ "ContainerConfig": document.to_string() });
        self.inner.bridge.call(Call::Create, id, request).await?;
        Ok(container)
    }

    /// A container that is already in the VM. This doesn't check that it
    /// exists.
    pub fn open_container(&self, id: &str) -> Result<GuestContainer> {
        Ok(GuestContainer {
            guest: self.clone(),
            id: id.to_owned(),
            exit: self.inner.bridge.container_exit(id)?,
        })
    }

    /// Makes a Linux guest forget a container that exited.
    pub fn delete_container_state(&self, id: &str) -> Result<()> {
        block_on(self.delete_container_state_async(id))
    }

    /// Makes the guest forget a container as
    /// [`delete_container_state`](Self::delete_container_state) does.
    pub async fn delete_container_state_async(&self, id: &str) -> Result<()> {
        let request = self.inner.bridge.call(Call::DeleteState, id, json!({}));
        request.await.map(drop)
    }

    /// What the agent's threads are doing, to find out why it hangs. Only
    /// for a Linux guest.
    pub fn dump_stacks(&self) -> Result<String> {
        block_on(self.dump_stacks_async())
    }

    /// What the threads are doing, as [`dump_stacks`](Self::dump_stacks)
    /// returns.
    pub async fn dump_stacks_async(&self) -> Result<String> {
        let request = self.inner.bridge.call(Call::DumpStacks, VM, json!({}));
        let response = request.await?;
        let stacks = response["GuestStacks"].as_str().unwrap_or_default();
        Ok(stacks.to_owned())
    }

    /// Finds the running process `id` of the VM itself, to wait for it or
    /// stop it. It has no pipes.
    pub fn open_process(&self, id: u32) -> Result<Child> {
        let process = GuestProcess::open(&self.inner, VM, id)?;
        Ok(Child::from_guest(process, None, None, None))
    }
}

impl Inner {
    async fn modify(&self, id: &str, request: &Value) -> Result<()> {
        let request = json!({ "Request": request });
        self.bridge.call(Call::Modify, id, request).await.map(drop)
    }
}

/// A container in a VM, through its [`GuestConnection`]. Dropping it doesn't
/// stop it.
#[derive(Debug, Clone)]
pub struct GuestContainer {
    guest: GuestConnection,
    id: String,
    exit: Promise<()>,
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

    /// Starts the container.
    pub fn start(&self) -> Result<()> {
        block_on(self.start_async())
    }

    /// Starts the container as [`start`](Self::start) does. In a Linux
    /// container nothing runs until [`init`](Self::init) does.
    pub async fn start_async(&self) -> Result<()> {
        self.call(Call::Start).await
    }

    /// The process that a Linux container's document describes. Start it
    /// before any other.
    pub fn init(&self) -> Command<'_> {
        Command::linux_init_in_guest(&self.guest, &self.id)
    }

    /// Prepares to run `program` in the container. In a Linux container it
    /// gets only the environment that is set on the command.
    pub fn command(&self, program: &str) -> Command<'_> {
        match self.guest.inner.os {
            Guest::Windows => Command::in_guest(&self.guest, &self.id, program, false),
            Guest::Linux => Command::in_guest_container(&self.guest, &self.id, program),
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
        let response = bridge.call(Call::Properties, &self.id, request).await?;
        // A document in a string.
        let Some(document) = response["Properties"].as_str() else {
            return Err(unexpected("the guest returned no properties"));
        };
        from_json(document, "the guest's properties")
    }

    /// Asks the container to shut down. It may take a while, or never do it.
    pub fn shutdown(&self) -> Result<()> {
        block_on(self.shutdown_async())
    }

    /// Asks the container to shut down as [`shutdown`](Self::shutdown) does.
    pub async fn shutdown_async(&self) -> Result<()> {
        self.call(Call::Shutdown).await
    }

    /// Stops the container at once.
    pub fn terminate(&self) -> Result<()> {
        block_on(self.terminate_async())
    }

    /// Stops the container at once.
    pub async fn terminate_async(&self) -> Result<()> {
        self.call(Call::Terminate).await
    }

    /// Waits until the container exits, or the connection closes, forever if
    /// `timeout` is `None`. It fails with `HCS_E_OPERATION_TIMEOUT` if the
    /// timeout passes first.
    ///
    /// Linux's agent reports the exit only once the output of the
    /// [`init`](Self::init) process was read to its end or its pipes were
    /// dropped.
    pub fn wait(&self, timeout: Option<Duration>) -> Result<()> {
        let exited = async {
            self.wait_async().await;
            Ok(())
        };
        wait_for(exited, timeout, "the container still runs")
    }

    /// Resolves when the container exits, or the connection closes.
    pub async fn wait_async(&self) {
        self.exit.wait().await;
    }

    /// Finds the container's running process `id`, to wait for it or stop
    /// it. It has no pipes.
    pub fn open_process(&self, id: u32) -> Result<Child> {
        let process = GuestProcess::open(&self.guest.inner, &self.id, id)?;
        Ok(Child::from_guest(process, None, None, None))
    }
}
