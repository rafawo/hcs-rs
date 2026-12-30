// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Container networking: the
//! [Host Compute Network (HCN) API](https://learn.microsoft.com/windows-server/networking/technologies/hcn/hcn-top).
//!
//! HCN manages virtual networks, the endpoints that attach containers and
//! VMs to them, network namespaces, load balancers and guest network
//! services. Each one is identified by a GUID and opened as an owned handle
//! that closes on drop. Settings and queries are JSON documents from the
//! [HCN schema](https://learn.microsoft.com/virtualization/api/hcn/hns_schema).
//!
//! With the `schema` feature, `create_from`, `list`, `document` and other
//! calls take and return the types of `netschema` instead. For example, a
//! container gets on a NAT network with an endpoint in its namespace:
//!
//! ```no_run
//! # #[cfg(feature = "schema")]
//! # fn main() -> winerror_rs::Result<()> {
//! use hcs_rs::computenetwork::{Namespace, Network};
//! use hcs_rs::netschema::{
//!     EndpointPolicy, HostComputeEndpoint, HostComputeNamespace, HostComputeNetwork, Protocol,
//! };
//!
//! let network = HostComputeNetwork::nat("web", "172.30.0.0/24", "172.30.0.1");
//! let network = Network::create_from(&network)?;
//!
//! // Port 8080 of the host goes to port 80 of the container.
//! let mut endpoint = HostComputeEndpoint::new("web-1");
//! endpoint.policies.push(EndpointPolicy::port_mapping(Protocol::TCP, 8080, 80));
//! let endpoint = network.add_endpoint(&endpoint)?;
//!
//! let namespace = Namespace::create_from(&HostComputeNamespace::default())?;
//! namespace.add_endpoint(&endpoint.id()?)?;
//! // Give `namespace.id()?` to the container's builder, as its
//! // `network_namespace`. Everything stays until it is deleted.
//! # Ok(())
//! # }
//! # #[cfg(not(feature = "schema"))]
//! # fn main() {}
//! ```
//!
//! Every error carries the HCN error record, if there is one, as its detail.
//! computenetwork.dll is loaded on first use.

#![allow(non_upper_case_globals)]

#[cfg(feature = "schema")]
mod typed;

use core::ffi::c_void;
use core::fmt;
use std::collections::BTreeMap;
use std::ops::RangeInclusive;
use std::os::windows::io::{AsHandle, AsRawHandle, BorrowedHandle, RawHandle};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::HostComputeNetwork::*;
use windows_sys::core::{GUID, HRESULT, PCWSTR, PWSTR};
use winerror_rs::{HResult, Result};
use winutils_rs::guid::Guid;
use winutils_rs::wide;

use crate::dll::{Dll, dll_functions};
use crate::ffi::{CoTaskString, WideArg};
use crate::handle::{Borrowed, RawHcsHandle};

/// The result of an HCN call.
pub type HcnResult<T> = winerror_rs::Result<T>;

static COMPUTENETWORK: Dll = Dll::new(
    "computenetwork.dll",
    "the Windows Containers or Hyper-V feature (Windows 10 1809 / Server 2019 or later)",
);

dll_functions! {
    COMPUTENETWORK from windows_sys::Win32::System::HostComputeNetwork;

    fn HcnCloseEndpoint(endpoint: *const c_void) -> HRESULT;
    fn HcnCloseGuestNetworkService(guestnetworkservice: *const c_void) -> HRESULT;
    fn HcnCloseLoadBalancer(loadbalancer: *const c_void) -> HRESULT;
    fn HcnCloseNamespace(namespace: *const c_void) -> HRESULT;
    fn HcnCloseNetwork(network: *const c_void) -> HRESULT;
    fn HcnCreateEndpoint(network: *const c_void, id: *const GUID, settings: PCWSTR, endpoint: *mut *mut c_void, errorrecord: *mut PWSTR) -> HRESULT;
    fn HcnCreateGuestNetworkService(id: *const GUID, settings: PCWSTR, guestnetworkservice: *mut *mut c_void, errorrecord: *mut PWSTR) -> HRESULT;
    fn HcnCreateLoadBalancer(id: *const GUID, settings: PCWSTR, loadbalancer: *mut *mut c_void, errorrecord: *mut PWSTR) -> HRESULT;
    fn HcnCreateNamespace(id: *const GUID, settings: PCWSTR, namespace: *mut *mut c_void, errorrecord: *mut PWSTR) -> HRESULT;
    fn HcnCreateNetwork(id: *const GUID, settings: PCWSTR, network: *mut *mut c_void, errorrecord: *mut PWSTR) -> HRESULT;
    fn HcnDeleteEndpoint(id: *const GUID, errorrecord: *mut PWSTR) -> HRESULT;
    fn HcnDeleteGuestNetworkService(id: *const GUID, errorrecord: *mut PWSTR) -> HRESULT;
    fn HcnDeleteLoadBalancer(id: *const GUID, errorrecord: *mut PWSTR) -> HRESULT;
    fn HcnDeleteNamespace(id: *const GUID, errorrecord: *mut PWSTR) -> HRESULT;
    fn HcnDeleteNetwork(id: *const GUID, errorrecord: *mut PWSTR) -> HRESULT;
    fn HcnEnumerateEndpoints(query: PCWSTR, endpoints: *mut PWSTR, errorrecord: *mut PWSTR) -> HRESULT;
    fn HcnEnumerateGuestNetworkPortReservations(returncount: *mut u32, portentries: *mut *mut HCN_PORT_RANGE_ENTRY) -> HRESULT;
    fn HcnEnumerateLoadBalancers(query: PCWSTR, loadbalancer: *mut PWSTR, errorrecord: *mut PWSTR) -> HRESULT;
    fn HcnEnumerateNamespaces(query: PCWSTR, namespaces: *mut PWSTR, errorrecord: *mut PWSTR) -> HRESULT;
    fn HcnEnumerateNetworks(query: PCWSTR, networks: *mut PWSTR, errorrecord: *mut PWSTR) -> HRESULT;
    fn HcnFreeGuestNetworkPortReservations(portentries: *mut HCN_PORT_RANGE_ENTRY);
    fn HcnModifyEndpoint(endpoint: *const c_void, settings: PCWSTR, errorrecord: *mut PWSTR) -> HRESULT;
    fn HcnModifyGuestNetworkService(guestnetworkservice: *const c_void, settings: PCWSTR, errorrecord: *mut PWSTR) -> HRESULT;
    fn HcnModifyLoadBalancer(loadbalancer: *const c_void, settings: PCWSTR, errorrecord: *mut PWSTR) -> HRESULT;
    fn HcnModifyNamespace(namespace: *const c_void, settings: PCWSTR, errorrecord: *mut PWSTR) -> HRESULT;
    fn HcnModifyNetwork(network: *const c_void, settings: PCWSTR, errorrecord: *mut PWSTR) -> HRESULT;
    fn HcnOpenEndpoint(id: *const GUID, endpoint: *mut *mut c_void, errorrecord: *mut PWSTR) -> HRESULT;
    fn HcnOpenLoadBalancer(id: *const GUID, loadbalancer: *mut *mut c_void, errorrecord: *mut PWSTR) -> HRESULT;
    fn HcnOpenNamespace(id: *const GUID, namespace: *mut *mut c_void, errorrecord: *mut PWSTR) -> HRESULT;
    fn HcnOpenNetwork(id: *const GUID, network: *mut *mut c_void, errorrecord: *mut PWSTR) -> HRESULT;
    fn HcnQueryEndpointAddresses(endpoint: *const c_void, query: PCWSTR, addresses: *mut PWSTR, errorrecord: *mut PWSTR) -> HRESULT;
    fn HcnQueryEndpointProperties(endpoint: *const c_void, query: PCWSTR, properties: *mut PWSTR, errorrecord: *mut PWSTR) -> HRESULT;
    fn HcnQueryEndpointStats(endpoint: *const c_void, query: PCWSTR, stats: *mut PWSTR, errorrecord: *mut PWSTR) -> HRESULT;
    fn HcnQueryLoadBalancerProperties(loadbalancer: *const c_void, query: PCWSTR, properties: *mut PWSTR, errorrecord: *mut PWSTR) -> HRESULT;
    fn HcnQueryNamespaceProperties(namespace: *const c_void, query: PCWSTR, properties: *mut PWSTR, errorrecord: *mut PWSTR) -> HRESULT;
    fn HcnQueryNetworkProperties(network: *const c_void, query: PCWSTR, properties: *mut PWSTR, errorrecord: *mut PWSTR) -> HRESULT;
    fn HcnRegisterGuestNetworkServiceCallback(guestnetworkservice: *const c_void, callback: HCN_NOTIFICATION_CALLBACK, context: *const c_void, callbackhandle: *mut *mut c_void) -> HRESULT;
    fn HcnRegisterServiceCallback(callback: HCN_NOTIFICATION_CALLBACK, context: *const c_void, callbackhandle: *mut *mut c_void) -> HRESULT;
    fn HcnReleaseGuestNetworkServicePortReservationHandle(portreservationhandle: HANDLE) -> HRESULT;
    fn HcnReserveGuestNetworkServicePort(guestnetworkservice: *const c_void, protocol: HCN_PORT_PROTOCOL, access: HCN_PORT_ACCESS, port: u16, portreservationhandle: *mut HANDLE) -> HRESULT;
    fn HcnReserveGuestNetworkServicePortRange(guestnetworkservice: *const c_void, portcount: u16, portrangereservation: *mut HCN_PORT_RANGE_RESERVATION, portreservationhandle: *mut HANDLE) -> HRESULT;
    fn HcnUnregisterGuestNetworkServiceCallback(callbackhandle: *const c_void) -> HRESULT;
    fn HcnUnregisterServiceCallback(callbackhandle: *const c_void) -> HRESULT;
}

/// The query used when the caller gives none: a `HostComputeQuery` for
/// schema 2.0 with no filter.
const DEFAULT_QUERY: &str = r#"{"SchemaVersion":{"Major":2,"Minor":0},"Flags":0}"#;

fn raw_guid(id: &Guid) -> *const GUID {
    // `Guid` is `#[repr(C)]` with the same fields as `GUID`.
    (id as *const Guid).cast()
}

fn from_raw_guid(id: &GUID) -> Guid {
    Guid::from_fields(id.data1, id.data2, id.data3, id.data4)
}

/// Turns an HRESULT and the HCN error record that came with it into a
/// `Result`. On failure the record, if any, becomes the error's detail.
fn check(hresult: HRESULT, error_record: &CoTaskString) -> Result<()> {
    match HResult(hresult).ok() {
        Ok(()) => Ok(()),
        Err(error) => {
            let record = error_record.take();
            Err(if record.is_empty() {
                error
            } else {
                error.set_detail(record)
            })
        }
    }
}

/// Calls an HCN function that fills a result string and an error record.
fn query_string(call: impl FnOnce(*mut PWSTR, *mut PWSTR) -> Result<HRESULT>) -> Result<String> {
    let mut result = CoTaskString::new();
    let mut error_record = CoTaskString::new();
    let hresult = call(&mut result.0, &mut error_record.0)?;
    check(hresult, &error_record)?;
    Ok(result.take())
}

/// Calls an HCN function that fills only an error record.
fn call_checked(call: impl FnOnce(*mut PWSTR) -> Result<HRESULT>) -> Result<()> {
    let mut error_record = CoTaskString::new();
    let hresult = call(&mut error_record.0)?;
    check(hresult, &error_record)
}

/// Defines an owned HCN handle type: modify, properties, delete, close on
/// drop, and the raw handle conversions.
macro_rules! hcn_object {
    (
        $(#[$doc:meta])*
        $name:ident, $what:literal,
        close: $close:ident, modify: $modify:ident, query: $query:ident, delete: $delete:ident
    ) => {
        $(#[$doc])*
        pub struct $name {
            handle: *mut c_void,
        }

        // SAFETY: HCN handles are RPC context handles that can be used from
        // any thread.
        unsafe impl Send for $name {}
        // SAFETY: as above; every `&self` method is a thread-safe HCN call.
        unsafe impl Sync for $name {}

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.debug_struct(stringify!($name)).field("handle", &self.handle).finish()
            }
        }

        impl $name {
            #[doc = concat!("Changes the ", $what, " with a settings document.")]
            pub fn modify(&self, settings: &str) -> Result<()> {
                let settings = WideArg::new(settings);
                // SAFETY: the handle is open, `settings` is NUL-terminated,
                // and the error record is an output.
                call_checked(|record| unsafe { $modify(self.handle, settings.as_ptr(), record) })
            }

            #[doc = concat!("The ", $what, "'s properties, as a JSON document. `query` is a")]
            /// `HostComputeQuery` document; `None` asks for the default
            /// properties.
            pub fn properties(&self, query: Option<&str>) -> Result<String> {
                let query = WideArg::new(query.unwrap_or(DEFAULT_QUERY));
                // SAFETY: the handle is open, `query` is NUL-terminated, and
                // the outputs receive strings HCN allocates.
                query_string(|result, record| unsafe { $query(self.handle, query.as_ptr(), result, record) })
            }

            #[doc = concat!("Deletes the ", $what, " `id`. Open handles to it stop working.")]
            pub fn delete(id: &Guid) -> Result<()> {
                // SAFETY: `id` is a valid GUID and the error record is an
                // output.
                call_checked(|record| unsafe { $delete(raw_guid(id), record) })
            }

            /// Gives up ownership of the handle. Nothing closes it; close it
            #[doc = concat!("later with `", stringify!($close), "`.")]
            pub fn into_raw(self) -> RawHcsHandle {
                core::mem::ManuallyDrop::new(self).handle
            }

            #[doc = concat!("Takes ownership of ", $what, " handle.")]
            ///
            /// # Safety
            ///
            /// `handle` must be an open HCN handle of this kind that nobody
            /// else owns. It is closed on drop.
            pub unsafe fn from_raw(handle: RawHcsHandle) -> Self {
                Self { handle }
            }

            /// The raw handle, for a call this crate doesn't wrap. `self`
            /// keeps owning it.
            pub fn as_raw(&self) -> RawHcsHandle {
                self.handle
            }

            #[doc = concat!("A view of ", $what, " handle the caller doesn't own.")]
            ///
            /// # Safety
            ///
            /// `handle` must be an open HCN handle of this kind that stays
            /// open for `'a`.
            pub unsafe fn borrow_raw<'a>(handle: RawHcsHandle) -> Borrowed<'a, Self> {
                Borrowed::new(Self { handle })
            }

            fn opened(open: impl FnOnce(*mut *mut c_void, *mut PWSTR) -> Result<HRESULT>) -> Result<Self> {
                let mut handle = core::ptr::null_mut();
                call_checked(|record| open(&mut handle, record))?;
                Ok(Self { handle })
            }
        }

        impl Drop for $name {
            fn drop(&mut self) {
                // SAFETY: the handle is open and owned by `self`.
                let _ = unsafe { $close(self.handle) };
            }
        }
    };
}

/// Defines `create`, `open` and `enumerate` for an HCN object that is
/// created on its own.
macro_rules! hcn_top_level {
    ($name:ident, $what:literal, create: $create:ident, open: $open:ident, enumerate: $enumerate:ident) => {
        impl $name {
            #[doc = concat!("Creates the ", $what, " `id` from a settings document.")]
            pub fn create(id: &Guid, settings: &str) -> Result<Self> {
                let settings = WideArg::new(settings);
                // SAFETY: `id` is a valid GUID, `settings` is NUL-terminated,
                // and the outputs receive the handle and the error record.
                Self::opened(|handle, record| unsafe {
                    $create(raw_guid(id), settings.as_ptr(), handle, record)
                })
            }

            #[doc = concat!("Opens the existing ", $what, " `id`.")]
            pub fn open(id: &Guid) -> Result<Self> {
                // SAFETY: as in `create`.
                Self::opened(|handle, record| unsafe { $open(raw_guid(id), handle, record) })
            }

            #[doc = concat!("The IDs of the ", $what, "s that match `query`, a `HostComputeQuery`")]
            /// document, as a JSON array. `None` lists them all.
            pub fn enumerate(query: Option<&str>) -> Result<String> {
                let query = WideArg::new(query.unwrap_or(DEFAULT_QUERY));
                // SAFETY: `query` is NUL-terminated and the outputs receive
                // strings HCN allocates.
                query_string(|result, record| unsafe { $enumerate(query.as_ptr(), result, record) })
            }
        }
    };
}

hcn_object!(
    /// A virtual network. Closed on drop; the network stays until it is
    /// deleted.
    Network, "network",
    close: HcnCloseNetwork, modify: HcnModifyNetwork, query: HcnQueryNetworkProperties, delete: HcnDeleteNetwork
);
hcn_top_level!(Network, "network", create: HcnCreateNetwork, open: HcnOpenNetwork, enumerate: HcnEnumerateNetworks);

impl Network {
    /// Creates the endpoint `id` on this network from a `HostComputeEndpoint`
    /// settings document.
    pub fn create_endpoint(&self, id: &Guid, settings: &str) -> Result<Endpoint> {
        let settings = WideArg::new(settings);
        // SAFETY: the network handle is open, `id` is a valid GUID,
        // `settings` is NUL-terminated, and the outputs receive the handle and
        // the error record.
        Endpoint::opened(|handle, record| unsafe {
            HcnCreateEndpoint(self.handle, raw_guid(id), settings.as_ptr(), handle, record)
        })
    }
}

hcn_object!(
    /// A network endpoint: the virtual NIC a container or VM attaches with.
    /// Closed on drop; the endpoint stays until it is deleted.
    Endpoint, "endpoint",
    close: HcnCloseEndpoint, modify: HcnModifyEndpoint, query: HcnQueryEndpointProperties, delete: HcnDeleteEndpoint
);

impl Endpoint {
    /// Opens the existing endpoint `id`.
    pub fn open(id: &Guid) -> Result<Self> {
        // SAFETY: `id` is a valid GUID and the outputs receive the handle and
        // the error record.
        Self::opened(|handle, record| unsafe { HcnOpenEndpoint(raw_guid(id), handle, record) })
    }

    /// The IDs of the endpoints that match `query`, a `HostComputeQuery`
    /// document, as a JSON array. `None` lists them all.
    pub fn enumerate(query: Option<&str>) -> Result<String> {
        let query = WideArg::new(query.unwrap_or(DEFAULT_QUERY));
        // SAFETY: `query` is NUL-terminated and the outputs receive strings
        // HCN allocates.
        query_string(|result, record| unsafe {
            HcnEnumerateEndpoints(query.as_ptr(), result, record)
        })
    }

    /// The endpoint's IP addresses, as a JSON document. `query` selects
    /// which, if given.
    pub fn addresses(&self, query: Option<&str>) -> Result<String> {
        let query = WideArg::new(query.unwrap_or(DEFAULT_QUERY));
        // SAFETY: the handle is open, `query` is NUL-terminated, and the
        // outputs receive strings HCN allocates.
        query_string(|result, record| unsafe {
            HcnQueryEndpointAddresses(self.handle, query.as_ptr(), result, record)
        })
    }

    /// The endpoint's traffic counters, as a JSON document.
    pub fn stats(&self, query: Option<&str>) -> Result<String> {
        let query = WideArg::new(query.unwrap_or(DEFAULT_QUERY));
        // SAFETY: as in `addresses`.
        query_string(|result, record| unsafe {
            HcnQueryEndpointStats(self.handle, query.as_ptr(), result, record)
        })
    }
}

hcn_object!(
    /// A network namespace (compartment) that endpoints are added to.
    /// Closed on drop; the namespace stays until it is deleted.
    Namespace, "namespace",
    close: HcnCloseNamespace, modify: HcnModifyNamespace, query: HcnQueryNamespaceProperties, delete: HcnDeleteNamespace
);
hcn_top_level!(Namespace, "namespace", create: HcnCreateNamespace, open: HcnOpenNamespace, enumerate: HcnEnumerateNamespaces);

hcn_object!(
    /// A load balancer across endpoints. Closed on drop; it stays until it
    /// is deleted.
    LoadBalancer, "load balancer",
    close: HcnCloseLoadBalancer, modify: HcnModifyLoadBalancer, query: HcnQueryLoadBalancerProperties, delete: HcnDeleteLoadBalancer
);
hcn_top_level!(
    LoadBalancer, "load balancer",
    create: HcnCreateLoadBalancer, open: HcnOpenLoadBalancer, enumerate: HcnEnumerateLoadBalancers
);

/// A guest network service, which lets a VM's guest reserve host ports.
/// Closed on drop; the service stays until it is deleted.
pub struct GuestNetworkService {
    handle: *mut c_void,
}

// SAFETY: as for the other HCN handles.
unsafe impl Send for GuestNetworkService {}
// SAFETY: as for the other HCN handles.
unsafe impl Sync for GuestNetworkService {}

impl fmt::Debug for GuestNetworkService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GuestNetworkService")
            .field("handle", &self.handle)
            .finish()
    }
}

impl GuestNetworkService {
    /// Creates the guest network service `id` from a settings document.
    pub fn create(id: &Guid, settings: &str) -> Result<Self> {
        let settings = WideArg::new(settings);
        let mut handle = core::ptr::null_mut();
        // SAFETY: `id` is a valid GUID, `settings` is NUL-terminated, and the
        // outputs receive the handle and the error record.
        call_checked(|record| unsafe {
            HcnCreateGuestNetworkService(raw_guid(id), settings.as_ptr(), &mut handle, record)
        })?;
        Ok(Self { handle })
    }

    /// Changes the service with a settings document.
    pub fn modify(&self, settings: &str) -> Result<()> {
        let settings = WideArg::new(settings);
        // SAFETY: the handle is open and `settings` is NUL-terminated.
        call_checked(|record| unsafe {
            HcnModifyGuestNetworkService(self.handle, settings.as_ptr(), record)
        })
    }

    /// Deletes the guest network service `id`.
    pub fn delete(id: &Guid) -> Result<()> {
        // SAFETY: `id` is a valid GUID and the error record is an output.
        call_checked(|record| unsafe { HcnDeleteGuestNetworkService(raw_guid(id), record) })
    }

    /// Reserves `port` for `protocol`, until the reservation is dropped.
    pub fn reserve_port(
        &self,
        protocol: PortProtocol,
        access: PortAccess,
        port: u16,
    ) -> Result<PortReservation> {
        let mut handle = core::ptr::null_mut();
        // SAFETY: the service handle is open and `handle` receives the
        // reservation.
        let hresult = unsafe {
            HcnReserveGuestNetworkServicePort(
                self.handle,
                protocol.to_raw(),
                access.to_raw(),
                port,
                &mut handle,
            )
        }?;
        HResult(hresult).ok()?;
        Ok(PortReservation { handle })
    }

    /// Reserves `count` consecutive ports, until the reservation is
    /// dropped, and returns the range it got.
    pub fn reserve_port_range(&self, count: u16) -> Result<(PortReservation, RangeInclusive<u16>)> {
        let mut range = HCN_PORT_RANGE_RESERVATION::default();
        let mut handle = core::ptr::null_mut();
        // SAFETY: the service handle is open and the outputs are valid.
        let hresult = unsafe {
            HcnReserveGuestNetworkServicePortRange(self.handle, count, &mut range, &mut handle)
        }?;
        HResult(hresult).ok()?;
        Ok((
            PortReservation { handle },
            range.startingPort..=range.endingPort,
        ))
    }

    /// Calls `callback` for the service's notifications until the returned
    /// value is dropped.
    pub fn register_callback<F>(&self, callback: F) -> Result<NotificationCallback>
    where
        F: FnMut(&Notification) + Send + 'static,
    {
        let handle = self.handle;
        NotificationCallback::register(
            callback,
            HcnUnregisterGuestNetworkServiceCallback,
            |context, out| {
                // SAFETY: the service handle is open, `context` is a registry key,
                // and `out` receives the callback handle.
                unsafe {
                    HcnRegisterGuestNetworkServiceCallback(
                        handle,
                        Some(notification_callback),
                        context,
                        out,
                    )
                }
            },
        )
    }

    /// Gives up ownership of the handle. Nothing closes it; close it later
    /// with `HcnCloseGuestNetworkService`.
    pub fn into_raw(self) -> RawHcsHandle {
        core::mem::ManuallyDrop::new(self).handle
    }

    /// Takes ownership of a guest network service handle.
    ///
    /// # Safety
    ///
    /// `handle` must be an open guest network service handle that nobody
    /// else owns. It is closed on drop.
    pub unsafe fn from_raw(handle: RawHcsHandle) -> Self {
        Self { handle }
    }

    /// The raw handle, for a call this crate doesn't wrap.
    pub fn as_raw(&self) -> RawHcsHandle {
        self.handle
    }

    /// A view of a guest network service handle the caller doesn't own.
    ///
    /// # Safety
    ///
    /// `handle` must be an open guest network service handle that stays
    /// open for `'a`.
    pub unsafe fn borrow_raw<'a>(handle: RawHcsHandle) -> Borrowed<'a, Self> {
        Borrowed::new(Self { handle })
    }
}

impl Drop for GuestNetworkService {
    fn drop(&mut self) {
        // SAFETY: the handle is open and owned by `self`.
        let _ = unsafe { HcnCloseGuestNetworkService(self.handle) };
    }
}

/// The protocol of a port reservation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum PortProtocol {
    /// TCP.
    Tcp,
    /// UDP.
    Udp,
    /// TCP and UDP.
    Both,
    /// A value this crate doesn't know.
    Other(i32),
}

impl PortProtocol {
    fn to_raw(self) -> HCN_PORT_PROTOCOL {
        match self {
            Self::Tcp => HCN_PORT_PROTOCOL_TCP,
            Self::Udp => HCN_PORT_PROTOCOL_UDP,
            Self::Both => HCN_PORT_PROTOCOL_BOTH,
            Self::Other(value) => value,
        }
    }

    fn from_raw(value: HCN_PORT_PROTOCOL) -> Self {
        match value {
            HCN_PORT_PROTOCOL_TCP => Self::Tcp,
            HCN_PORT_PROTOCOL_UDP => Self::Udp,
            HCN_PORT_PROTOCOL_BOTH => Self::Both,
            other => Self::Other(other),
        }
    }
}

/// Whether a reserved port can be shared.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PortAccess {
    /// Only this reservation uses the port.
    Exclusive,
    /// Other shared reservations can use the port too.
    Shared,
}

impl PortAccess {
    fn to_raw(self) -> HCN_PORT_ACCESS {
        match self {
            Self::Exclusive => HCN_PORT_ACCESS_EXCLUSIVE,
            Self::Shared => HCN_PORT_ACCESS_SHARED,
        }
    }
}

/// A port reservation from [`GuestNetworkService::reserve_port`] or
/// [`reserve_port_range`](GuestNetworkService::reserve_port_range). Released
/// on drop.
#[derive(Debug)]
pub struct PortReservation {
    handle: HANDLE,
}

// SAFETY: the reservation is a kernel handle, usable from any thread.
unsafe impl Send for PortReservation {}
// SAFETY: as above; `&self` only lends the handle.
unsafe impl Sync for PortReservation {}

impl AsRawHandle for PortReservation {
    fn as_raw_handle(&self) -> RawHandle {
        self.handle
    }
}

impl AsHandle for PortReservation {
    fn as_handle(&self) -> BorrowedHandle<'_> {
        // SAFETY: the handle is open for as long as `self` lives.
        unsafe { BorrowedHandle::borrow_raw(self.handle) }
    }
}

impl Drop for PortReservation {
    fn drop(&mut self) {
        // SAFETY: the handle is a reservation owned by `self`, released once.
        let _ = unsafe { HcnReleaseGuestNetworkServicePortReservationHandle(self.handle) };
    }
}

/// One entry of [`guest_network_port_reservations`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PortRangeEntry {
    /// The partition that owns the reservation.
    pub owning_partition_id: Guid,
    /// The partition the ports are forwarded to.
    pub target_partition_id: Guid,
    /// The protocol reserved.
    pub protocol: PortProtocol,
    /// The reservation's priority.
    pub priority: u64,
    /// The kind of reservation, as HCN reports it.
    pub reservation_type: u32,
    /// The sharing flags, as HCN reports them.
    pub sharing_flags: u32,
    /// The delivery mode, as HCN reports it.
    pub delivery_mode: u32,
    /// The reserved ports.
    pub ports: RangeInclusive<u16>,
}

/// Every guest network port reservation on the host.
pub fn guest_network_port_reservations() -> Result<Vec<PortRangeEntry>> {
    let mut count = 0u32;
    let mut entries = core::ptr::null_mut();
    // SAFETY: the outputs receive a count and an array HCN allocates.
    HResult(unsafe { HcnEnumerateGuestNetworkPortReservations(&mut count, &mut entries) }?).ok()?;
    if entries.is_null() {
        return Ok(Vec::new());
    }
    // SAFETY: HCN returned `count` entries at `entries`, valid until freed.
    let raw = unsafe { core::slice::from_raw_parts(entries, count as usize) };
    let list = raw
        .iter()
        .map(|entry| PortRangeEntry {
            owning_partition_id: from_raw_guid(&entry.OwningPartitionId),
            target_partition_id: from_raw_guid(&entry.TargetPartitionId),
            protocol: PortProtocol::from_raw(entry.Protocol),
            priority: entry.Priority,
            reservation_type: entry.ReservationType,
            sharing_flags: entry.SharingFlags,
            delivery_mode: entry.DeliveryMode,
            ports: entry.StartingPort..=entry.EndingPort,
        })
        .collect();
    // SAFETY: the array came from HcnEnumerateGuestNetworkPortReservations
    // and is freed once, after it was copied.
    let _ = unsafe { HcnFreeGuestNetworkPortReservations(entries) };
    Ok(list)
}

/// What a [`Notification`] is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum NotificationKind {
    /// A network is about to be created.
    NetworkPreCreate,
    /// A network was created.
    NetworkCreate,
    /// A network is about to be deleted.
    NetworkPreDelete,
    /// A network was deleted.
    NetworkDelete,
    /// A namespace was created.
    NamespaceCreate,
    /// A namespace was deleted.
    NamespaceDelete,
    /// A guest network service was created.
    GuestNetworkServiceCreate,
    /// A guest network service was deleted.
    GuestNetworkServiceDelete,
    /// An endpoint was attached to a network.
    NetworkEndpointAttached,
    /// An endpoint was detached from a network.
    NetworkEndpointDetached,
    /// A guest network service changed state.
    GuestNetworkServiceStateChanged,
    /// A guest network service interface changed state.
    GuestNetworkServiceInterfaceStateChanged,
    /// The connection to the HCN service was lost.
    ServiceDisconnect,
    /// A value this crate doesn't know.
    Other(u32),
}

impl NotificationKind {
    fn from_raw(value: u32) -> Self {
        match value as HCN_NOTIFICATIONS {
            HcnNotificationNetworkPreCreate => Self::NetworkPreCreate,
            HcnNotificationNetworkCreate => Self::NetworkCreate,
            HcnNotificationNetworkPreDelete => Self::NetworkPreDelete,
            HcnNotificationNetworkDelete => Self::NetworkDelete,
            HcnNotificationNamespaceCreate => Self::NamespaceCreate,
            HcnNotificationNamespaceDelete => Self::NamespaceDelete,
            HcnNotificationGuestNetworkServiceCreate => Self::GuestNetworkServiceCreate,
            HcnNotificationGuestNetworkServiceDelete => Self::GuestNetworkServiceDelete,
            HcnNotificationNetworkEndpointAttached => Self::NetworkEndpointAttached,
            HcnNotificationNetworkEndpointDetached => Self::NetworkEndpointDetached,
            HcnNotificationGuestNetworkServiceStateChanged => Self::GuestNetworkServiceStateChanged,
            HcnNotificationGuestNetworkServiceInterfaceStateChanged => {
                Self::GuestNetworkServiceInterfaceStateChanged
            }
            HcnNotificationServiceDisconnect => Self::ServiceDisconnect,
            _ => Self::Other(value),
        }
    }
}

/// A notification HCN sent to a [`NotificationCallback`].
#[derive(Debug)]
pub struct Notification {
    kind: NotificationKind,
    status: HResult,
    data: Option<String>,
}

impl Notification {
    /// What the notification is about.
    pub fn kind(&self) -> NotificationKind {
        self.kind
    }

    /// The status HCN reported with it.
    pub fn status(&self) -> Result<()> {
        self.status.ok()
    }

    /// The JSON document that came with it, if any.
    pub fn data(&self) -> Option<&str> {
        self.data.as_deref()
    }
}

type NotificationFn = Mutex<Box<dyn FnMut(&Notification) + Send + 'static>>;

/// Every live notification callback, by the key HCN gets as its context. A
/// notification that arrives after its callback was unregistered finds
/// nothing and is ignored.
static LIVE: Mutex<BTreeMap<usize, Arc<NotificationFn>>> = Mutex::new(BTreeMap::new());
static NEXT_KEY: AtomicUsize = AtomicUsize::new(1);

fn live() -> MutexGuard<'static, BTreeMap<usize, Arc<NotificationFn>>> {
    LIVE.lock().unwrap_or_else(PoisonError::into_inner)
}

type Unregister = unsafe fn(*const c_void) -> Result<HRESULT>;

/// A registered HCN notification callback, from [`register_service_callback`]
/// or [`GuestNetworkService::register_callback`]. Dropping it unregisters
/// the callback.
pub struct NotificationCallback {
    handle: *mut c_void,
    key: usize,
    unregister: Unregister,
}

// SAFETY: the callback handle can be unregistered from any thread, and the
// callback is `Send`.
unsafe impl Send for NotificationCallback {}
// SAFETY: `&self` exposes nothing.
unsafe impl Sync for NotificationCallback {}

impl fmt::Debug for NotificationCallback {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NotificationCallback")
            .field("handle", &self.handle)
            .finish()
    }
}

impl NotificationCallback {
    fn register<F>(
        callback: F,
        unregister: Unregister,
        register: impl FnOnce(*const c_void, *mut *mut c_void) -> Result<HRESULT>,
    ) -> Result<Self>
    where
        F: FnMut(&Notification) + Send + 'static,
    {
        let key = NEXT_KEY.fetch_add(1, Ordering::Relaxed);
        live().insert(key, Arc::new(Mutex::new(Box::new(callback))));
        let mut handle = core::ptr::null_mut();
        let registered =
            register(key as *const c_void, &mut handle).and_then(|hresult| HResult(hresult).ok());
        match registered {
            Ok(()) => Ok(Self {
                handle,
                key,
                unregister,
            }),
            Err(error) => {
                live().remove(&key);
                Err(error)
            }
        }
    }
}

impl Drop for NotificationCallback {
    fn drop(&mut self) {
        // SAFETY: the callback handle came from the matching register call
        // and is unregistered once.
        let _ = unsafe { (self.unregister)(self.handle) };
        live().remove(&self.key);
    }
}

/// Calls `callback` for host-wide HCN notifications, such as networks being
/// created and deleted, until the returned value is dropped. Calls come
/// from HCN threads, one at a time. A panic in the callback is caught.
pub fn register_service_callback<F>(callback: F) -> Result<NotificationCallback>
where
    F: FnMut(&Notification) + Send + 'static,
{
    NotificationCallback::register(callback, HcnUnregisterServiceCallback, |context, out| {
        // SAFETY: `context` is a registry key and `out` receives the callback
        // handle.
        unsafe { HcnRegisterServiceCallback(Some(notification_callback), context, out) }
    })
}

unsafe extern "system" fn notification_callback(
    notification_type: u32,
    context: *const c_void,
    status: HRESULT,
    data: PCWSTR,
) {
    let Some(callback) = live().get(&(context as usize)).cloned() else {
        return;
    };
    let notification = Notification {
        kind: NotificationKind::from_raw(notification_type),
        status: HResult(status),
        // SAFETY: HCN passes null or a NUL-terminated string valid for the
        // call.
        data: (!data.is_null()).then(|| unsafe { wide::from_wide_ptr_lossy(data) }),
    };
    if let Ok(mut callback) = callback.lock() {
        let _ = catch_unwind(AssertUnwindSafe(|| callback(&notification)));
    }
}
