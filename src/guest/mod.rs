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
//! # fn main() -> winerror_rs::Result<()> {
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
//! let guest = listener.accept(Duration::from_secs(60))?;
//! let output = guest.command("uname").arg("-a").output()?;
//! println!("{}", String::from_utf8_lossy(&output.stdout));
//! # Ok(())
//! # }
//! ```
//!
//! [`external_guest_connection`]: crate::utility_vm::UtilityVmBuilder::external_guest_connection

mod bridge;
mod process;
mod promise;

use core::fmt;
use std::sync::Arc;
use std::sync::atomic::AtomicU32;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use winerror_rs::{Error, Result, codes};
use winutils_rs::guid::Guid;

use self::bridge::{Bridge, Call, VM};
use self::promise::Promise;
use crate::computecore::{block_on, block_on_until};
use crate::container::{Child, Command};
use crate::schema::responses::system::Properties;
use crate::sockets::{HvSocketAddr, HvSocketListener, HvSocketStream};
use crate::utility_vm::{Guest, UtilityVm};

pub(crate) use process::GuestProcess;

/// The port that a Linux guest's agent connects to.
const LINUX_PORT: u32 = 0x4000_0000;

/// The host, for a Windows guest that uses Hyper-V sockets.
const WINDOWS_HOST: Guid = Guid::from_u128(0x894cc2d6_9d79_424f_93fe_42969ae6d8d1);

/// The service that a Windows guest's agent connects to.
const WINDOWS_SERVICE: Guid = Guid::from_u128(0xacef5661_84a1_4e44_856b_6245e69f4620);

fn timed_out(what: &str) -> Error {
    Error::with_detail(codes::HCS_E_OPERATION_TIMEOUT, what)
}

/// Waits for the agent in a VM to connect.
#[derive(Debug)]
pub struct GuestListener {
    listener: HvSocketListener,
    os: Guest,
}

impl GuestListener {
    /// Listens for the agent in `vm`. Call it before the VM starts.
    pub fn bind(vm: &UtilityVm) -> Result<Self> {
        let properties = vm.system().properties(None)?;
        let properties: Properties = serde_json::from_str(&properties).map_err(|error| {
            let detail = format!("HCS returned invalid properties: {error}: {properties}");
            Error::with_detail(codes::E_UNEXPECTED, detail)
        })?;
        let id = properties.runtime_id;
        let os = vm.machine.guest;
        let addr = match os {
            Guest::Linux => HvSocketAddr::vsock(id, LINUX_PORT),
            Guest::Windows => HvSocketAddr::new(id, WINDOWS_SERVICE),
        };
        let listener = HvSocketListener::bind(addr)?;
        Ok(Self { listener, os })
    }

    /// Waits for the VM to start and its agent to connect.
    pub fn accept(&mut self, timeout: Duration) -> Result<GuestConnection> {
        let deadline = Instant::now().checked_add(timeout);
        block_on_until(self.accept_async(), deadline)
            .unwrap_or_else(|| Err(timed_out("the guest didn't connect")))
    }

    /// Resolves when the VM's agent has connected.
    pub async fn accept_async(&mut self) -> Result<GuestConnection> {
        let stream = self.listener.accept_async().await?;
        GuestConnection::new(stream, self.os, true).await
    }

    /// Waits for the agent of a VM that already ran, elsewhere or with
    /// another connection, such as after a live migration.
    pub fn accept_again(&mut self, timeout: Duration) -> Result<GuestConnection> {
        let deadline = Instant::now().checked_add(timeout);
        block_on_until(self.accept_again_async(), deadline)
            .unwrap_or_else(|| Err(timed_out("the guest didn't connect")))
    }

    /// Resolves when the agent has connected, as
    /// [`accept_again`](Self::accept_again) describes.
    pub async fn accept_again_async(&mut self) -> Result<GuestConnection> {
        let stream = self.listener.accept_async().await?;
        GuestConnection::new(stream, self.os, false).await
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
    async fn new(stream: HvSocketStream, os: Guest, first: bool) -> Result<Self> {
        let vm_id = stream.peer_addr().vm_id;
        let (reader, writer) = stream.into_split();
        let bridge = Bridge::new(reader, writer)?;
        let capabilities = bridge.negotiate().await?;
        let capabilities: GuestCapabilities =
            serde_json::from_value(capabilities).map_err(|error| {
                let detail = format!("the guest's capabilities aren't valid: {error}");
                Error::with_detail(codes::E_UNEXPECTED, detail)
            })?;
        if first && capabilities.send_host_create_message {
            let config = json!({ "SystemType": "Container" }).to_string();
            let request = json!({ "ContainerConfig": config });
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
        let request = self.inner.bridge.call(Call::DeleteState, id, json!({}));
        block_on(request).map(drop)
    }

    /// What the agent's threads are doing, to find out why it hangs. Only
    /// for a Linux guest.
    pub fn dump_stacks(&self) -> Result<String> {
        let response = block_on(self.inner.bridge.call(Call::DumpStacks, VM, json!({})))?;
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
        block_on(self.guest.inner.modify(&self.id, request))
    }

    /// The properties of the types in `types`, such as `Statistics`, as a
    /// `Properties` document.
    pub fn properties(&self, types: &[&str]) -> Result<Value> {
        let query = json!({ "PropertyTypes": types }).to_string();
        let request = json!({ "Query": query });
        let bridge = &self.guest.inner.bridge;
        let mut response = block_on(bridge.call(Call::Properties, &self.id, request))?;
        // A document in a string.
        match response["Properties"].take() {
            Value::String(text) => serde_json::from_str(&text).map_err(|error| {
                let detail = format!("the guest's properties aren't valid: {error}: {text}");
                Error::with_detail(codes::E_UNEXPECTED, detail)
            }),
            properties => Ok(properties),
        }
    }

    /// Asks the container to shut down. It may take a while, or never do it.
    pub fn shutdown(&self) -> Result<()> {
        block_on(self.call(Call::Shutdown))
    }

    /// Stops the container at once.
    pub fn terminate(&self) -> Result<()> {
        block_on(self.call(Call::Terminate))
    }

    /// Waits until the container exits, or the connection closes. It fails
    /// with `HCS_E_OPERATION_TIMEOUT` if the timeout passes first.
    ///
    /// Linux's agent reports the exit only once the output of the
    /// [`init`](Self::init) process was read to its end or its pipes were
    /// dropped.
    pub fn wait(&self, timeout: Duration) -> Result<()> {
        let deadline = Instant::now().checked_add(timeout);
        block_on_until(self.wait_async(), deadline)
            .ok_or_else(|| timed_out("the container still runs"))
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
