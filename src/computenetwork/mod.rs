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
//! VMs to them, network namespaces, load balancers, routes and guest network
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
//! # fn main() -> hcs_rs::Result<()> {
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
//! namespace.add_endpoint(endpoint.id()?)?;
//! // Give `namespace.id()?` to the container's builder, as its
//! // `network_namespace`. Everything stays until it is deleted.
//! # Ok(())
//! # }
//! # #[cfg(not(feature = "schema"))]
//! # fn main() {}
//! ```
//!
//! Every call blocks until HCN has done it, which can take seconds for a new
//! network, and none has an `*_async` form. In async code, make these calls on
//! another thread.
//!
//! Every error carries the HCN error record, if there is one, as its detail. A
//! call that returns a record has failed, even if HCN reports a success.
//! computenetwork.dll is loaded on first use.

mod guest_service;
mod notification;
#[cfg(feature = "schema")]
mod typed;

use core::ffi::c_void;
use core::fmt;

use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::HostComputeNetwork::*;
use windows_sys::core::{GUID, HRESULT, PCWSTR, PWSTR};
use winerror_rs::{Error, Result, codes};
use winutils_rs::guid::Guid;

use crate::dll::{Dll, dll_functions};
use crate::ffi::{CoTaskString, WideArg, check_with_detail, raw_guid};
use crate::handle::{Borrowed, RawHcsHandle};

pub use self::guest_service::{
    GuestNetworkService, PortAccess, PortProtocol, PortRangeEntry, PortReservation,
    guest_network_port_reservations,
};
pub use self::notification::{
    Notification, NotificationCallback, NotificationKind, register_service_callback,
};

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

dll_functions! {
    undeclared from COMPUTENETWORK;

    fn HcnCloseSdnRoute(route: *const c_void) -> HRESULT;
    fn HcnCreateSdnRoute(id: *const GUID, settings: PCWSTR, route: *mut *mut c_void, errorrecord: *mut PWSTR) -> HRESULT;
    fn HcnDeleteSdnRoute(id: *const GUID, errorrecord: *mut PWSTR) -> HRESULT;
    fn HcnEnumerateSdnRoutes(query: PCWSTR, routes: *mut PWSTR, errorrecord: *mut PWSTR) -> HRESULT;
    fn HcnModifySdnRoute(route: *const c_void, settings: PCWSTR, errorrecord: *mut PWSTR) -> HRESULT;
    fn HcnOpenSdnRoute(id: *const GUID, route: *mut *mut c_void, errorrecord: *mut PWSTR) -> HRESULT;
    fn HcnQuerySdnRouteProperties(route: *const c_void, query: PCWSTR, properties: *mut PWSTR, errorrecord: *mut PWSTR) -> HRESULT;
}

/// The query used when the caller gives none: a `HostComputeQuery` for
/// schema 2.0 with no filter.
const DEFAULT_QUERY: &str = r#"{"SchemaVersion":{"Major":2,"Minor":0},"Flags":0}"#;

/// Calls an HCN function that fills a result string and an error record.
fn query_string(call: impl FnOnce(*mut PWSTR, *mut PWSTR) -> Result<HRESULT>) -> Result<String> {
    let mut result = CoTaskString::new();
    call_checked(|record| call(&mut result.0, record))?;
    Ok(result.take())
}

/// Calls an HCN function that fills only an error record.
fn call_checked(call: impl FnOnce(*mut PWSTR) -> Result<HRESULT>) -> Result<()> {
    let mut error_record = CoTaskString::new();
    let hresult = call(&mut error_record.0)?;
    check_with_detail(hresult, || error_record.take())?;
    // As in hcsshim, a record is an error also if the HRESULT is a success.
    match error_record.take() {
        record if record.is_empty() => Ok(()),
        record => Err(Error::with_detail(codes::E_FAIL, record)),
    }
}

/// Defines an owned HCN handle type: modify, delete, close on drop, and the
/// raw handle conversions. `settings` says what `modify` takes.
macro_rules! hcn_handle {
    (
        $(#[$doc:meta])*
        $name:ident, $what:literal, settings: $settings:literal,
        close: $close:ident, modify: $modify:ident, delete: $delete:ident
    ) => {
        $(#[$doc])*
        pub struct $name {
            handle: *mut c_void,
            /// Whether to close the handle.
            owned: bool,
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
            #[doc = concat!("Changes the ", $what, ". `settings` is ", $settings, ".")]
            pub fn modify(&self, settings: &str) -> Result<()> {
                let settings = WideArg::new(settings)?;
                // SAFETY: the handle is open, `settings` is NUL-terminated,
                // and the error record is an output.
                call_checked(|record| unsafe { $modify(self.handle, settings.as_ptr(), record) })
            }

            #[doc = concat!("Deletes the ", $what, " `id`. Open handles to it stop working.")]
            pub fn delete(id: Guid) -> Result<()> {
                // SAFETY: `id` is a valid GUID and the error record is an
                // output.
                call_checked(|record| unsafe { $delete(raw_guid(&id), record) })
            }

            /// Gives up ownership of the handle. Nothing closes it; close it
            #[doc = concat!("later with `", stringify!($close), "`.")]
            pub fn into_raw(mut self) -> RawHcsHandle {
                self.owned = false;
                self.handle
            }

            #[doc = concat!("Takes ownership of a raw ", $what, " handle.")]
            ///
            /// # Safety
            ///
            /// `handle` must be an open HCN handle of this kind that nobody
            /// else owns. It is closed on drop.
            pub unsafe fn from_raw(handle: RawHcsHandle) -> Self {
                Self { handle, owned: true }
            }

            /// The raw handle, for a call this crate doesn't wrap. `self`
            /// keeps owning it.
            pub fn as_raw(&self) -> RawHcsHandle {
                self.handle
            }

            #[doc = concat!("A view of a raw ", $what, " handle the caller doesn't own.")]
            ///
            /// # Safety
            ///
            /// `handle` must be an open HCN handle of this kind that stays
            /// open for `'a`.
            pub unsafe fn borrow_raw<'a>(handle: RawHcsHandle) -> Borrowed<'a, Self> {
                Borrowed::new(Self { handle, owned: false })
            }

            fn opened(open: impl FnOnce(*mut *mut c_void, *mut PWSTR) -> Result<HRESULT>) -> Result<Self> {
                let mut handle = core::ptr::null_mut();
                let result = call_checked(|record| open(&mut handle, record));
                // Closes a handle that came with an error.
                let object = Self { handle, owned: !handle.is_null() };
                result.map(|()| object)
            }
        }

        impl Drop for $name {
            fn drop(&mut self) {
                if self.owned {
                    // SAFETY: the handle is open and owned by `self`.
                    let _ = unsafe { $close(self.handle) };
                }
            }
        }
    };
}
use hcn_handle;

/// Defines an HCN handle type as [`hcn_handle`] does, with `properties`,
/// `open` and `enumerate`.
macro_rules! hcn_object {
    (
        $(#[$doc:meta])*
        $name:ident, $what:literal, settings: $settings:literal,
        open: $open:ident, enumerate: $enumerate:ident, close: $close:ident,
        modify: $modify:ident, query: $query:ident, delete: $delete:ident
    ) => {
        hcn_handle!(
            $(#[$doc])*
            $name, $what, settings: $settings,
            close: $close, modify: $modify, delete: $delete
        );

        impl $name {
            #[doc = concat!("The ", $what, "'s properties, as a JSON document. `query` is a")]
            /// `HostComputeQuery` document; `None` asks for the default
            /// properties.
            pub fn properties(&self, query: Option<&str>) -> Result<String> {
                let query = WideArg::new(query.unwrap_or(DEFAULT_QUERY))?;
                // SAFETY: the handle is open, `query` is NUL-terminated, and
                // the outputs receive strings HCN allocates.
                query_string(|result, record| unsafe { $query(self.handle, query.as_ptr(), result, record) })
            }

            #[doc = concat!("Opens the existing ", $what, " `id`.")]
            pub fn open(id: Guid) -> Result<Self> {
                // SAFETY: `id` is a valid GUID, and the outputs receive the
                // handle and the error record.
                Self::opened(|handle, record| unsafe { $open(raw_guid(&id), handle, record) })
            }

            #[doc = concat!("The IDs of the ", $what, "s that match `query`, a `HostComputeQuery`")]
            /// document, as a JSON array. `None` lists them all.
            pub fn enumerate(query: Option<&str>) -> Result<String> {
                let query = WideArg::new(query.unwrap_or(DEFAULT_QUERY))?;
                // SAFETY: `query` is NUL-terminated and the outputs receive
                // strings HCN allocates.
                query_string(|result, record| unsafe { $enumerate(query.as_ptr(), result, record) })
            }
        }
    };
}

/// Defines `create` for an HCN object that is created on its own.
macro_rules! hcn_create {
    ($name:ident, $what:literal, $create:ident) => {
        impl $name {
            #[doc = concat!("Creates the ", $what, " `id` from a settings document.")]
            pub fn create(id: Guid, settings: &str) -> Result<Self> {
                let settings = WideArg::new(settings)?;
                // SAFETY: `id` is a valid GUID, `settings` is NUL-terminated,
                // and the outputs receive the handle and the error record.
                Self::opened(|handle, record| unsafe {
                    $create(raw_guid(&id), settings.as_ptr(), handle, record)
                })
            }
        }
    };
}

hcn_object!(
    /// A virtual network. Closed on drop; the network stays until it is
    /// deleted.
    Network, "network", settings: "a `ModifyRequest` document",
    open: HcnOpenNetwork, enumerate: HcnEnumerateNetworks, close: HcnCloseNetwork,
    modify: HcnModifyNetwork, query: HcnQueryNetworkProperties, delete: HcnDeleteNetwork
);
hcn_create!(Network, "network", HcnCreateNetwork);

impl Network {
    /// Creates the endpoint `id` on this network from a `HostComputeEndpoint`
    /// settings document.
    pub fn create_endpoint(&self, id: Guid, settings: &str) -> Result<Endpoint> {
        let settings = WideArg::new(settings)?;
        // SAFETY: the network handle is open, `id` is a valid GUID,
        // `settings` is NUL-terminated, and the outputs receive the handle and
        // the error record.
        Endpoint::opened(|handle, record| unsafe {
            HcnCreateEndpoint(
                self.handle,
                raw_guid(&id),
                settings.as_ptr(),
                handle,
                record,
            )
        })
    }
}

hcn_object!(
    /// A network endpoint: the virtual NIC a container or VM attaches with.
    /// Closed on drop; the endpoint stays until it is deleted.
    Endpoint, "endpoint", settings: "a `ModifyRequest` document",
    open: HcnOpenEndpoint, enumerate: HcnEnumerateEndpoints, close: HcnCloseEndpoint,
    modify: HcnModifyEndpoint, query: HcnQueryEndpointProperties, delete: HcnDeleteEndpoint
);

impl Endpoint {
    /// The endpoint's IP addresses, as a JSON document. `query` selects
    /// which, if given. Windows Server 2025 has this, Windows Server 2022
    /// doesn't.
    pub fn addresses(&self, query: Option<&str>) -> Result<String> {
        let query = WideArg::new(query.unwrap_or(DEFAULT_QUERY))?;
        // SAFETY: the handle is open, `query` is NUL-terminated, and the
        // outputs receive strings HCN allocates.
        query_string(|result, record| unsafe {
            HcnQueryEndpointAddresses(self.handle, query.as_ptr(), result, record)
        })
    }

    /// The endpoint's traffic counters, as a JSON document. Windows Server 2025
    /// has this, Windows Server 2022 doesn't.
    pub fn stats(&self, query: Option<&str>) -> Result<String> {
        let query = WideArg::new(query.unwrap_or(DEFAULT_QUERY))?;
        // SAFETY: as in `addresses`.
        query_string(|result, record| unsafe {
            HcnQueryEndpointStats(self.handle, query.as_ptr(), result, record)
        })
    }
}

hcn_object!(
    /// A network namespace (compartment) that endpoints are added to.
    /// Closed on drop; the namespace stays until it is deleted.
    Namespace, "namespace", settings: "a `ModifyRequest` document",
    open: HcnOpenNamespace, enumerate: HcnEnumerateNamespaces, close: HcnCloseNamespace,
    modify: HcnModifyNamespace, query: HcnQueryNamespaceProperties, delete: HcnDeleteNamespace
);
hcn_create!(Namespace, "namespace", HcnCreateNamespace);

hcn_object!(
    /// A load balancer across endpoints. Closed on drop; it stays until it
    /// is deleted.
    ///
    /// **Not tested**, apart from listing load balancers.
    LoadBalancer, "load balancer", settings: "its whole new `HostComputeLoadBalancer` document",
    open: HcnOpenLoadBalancer, enumerate: HcnEnumerateLoadBalancers, close: HcnCloseLoadBalancer,
    modify: HcnModifyLoadBalancer, query: HcnQueryLoadBalancerProperties, delete: HcnDeleteLoadBalancer
);
hcn_create!(LoadBalancer, "load balancer", HcnCreateLoadBalancer);

hcn_object!(
    /// A route of a software-defined network (SDN): where endpoints send the
    /// traffic for a range of addresses. Closed on drop; it stays until it is
    /// deleted.
    ///
    /// Microsoft doesn't document these functions, but its Go library
    /// [hcsshim](https://github.com/microsoft/hcsshim) has them. It says that
    /// HCN can't change a route, and deletes it and creates it again instead.
    /// **Not tested**, apart from listing routes.
    SdnRoute, "route", settings: "a document that Microsoft doesn't describe",
    open: HcnOpenSdnRoute, enumerate: HcnEnumerateSdnRoutes, close: HcnCloseSdnRoute,
    modify: HcnModifySdnRoute, query: HcnQuerySdnRouteProperties, delete: HcnDeleteSdnRoute
);
hcn_create!(SdnRoute, "route", HcnCreateSdnRoute);

#[cfg(test)]
mod tests {
    use windows_sys::Win32::System::Com::CoTaskMemAlloc;
    use winutils_rs::wide;

    use super::*;

    #[test]
    fn versions_are_as_documented() {
        let newer = [
            ("HcnEnumerateGuestNetworkPortReservations", Some(26100)),
            ("HcnFreeGuestNetworkPortReservations", Some(26100)),
            ("HcnQueryEndpointAddresses", Some(26100)),
            ("HcnQueryEndpointStats", Some(26100)),
            (
                "HcnReleaseGuestNetworkServicePortReservationHandle",
                Some(26100),
            ),
            ("HcnReserveGuestNetworkServicePort", Some(26100)),
            ("HcnReserveGuestNetworkServicePortRange", Some(26100)),
        ];
        COMPUTENETWORK.check_versions(&[DECLARED, UNDECLARED], &newer);
    }

    /// The result of an HCN function that returns `hresult` and `record`.
    fn checked(hresult: HRESULT, record: &str) -> Result<()> {
        let record = wide::to_wide(record);
        call_checked(|out| {
            // SAFETY: the new string has room for `record`, and `out` takes it.
            unsafe {
                *out = CoTaskMemAlloc(size_of_val(&*record)).cast();
                out.read()
                    .copy_from_nonoverlapping(record.as_ptr(), record.len());
            }
            Ok(hresult)
        })
    }

    #[test]
    fn an_error_record_is_an_error() {
        checked(0, "").unwrap();
        for (hresult, code) in [
            (0, codes::E_FAIL),
            (codes::E_ACCESSDENIED.0, codes::E_ACCESSDENIED),
        ] {
            let error = checked(hresult, "one rule was left out").unwrap_err();
            assert_eq!(error.code(), code);
            assert_eq!(error.detail(), Some("one rule was left out"));
        }
    }
}
