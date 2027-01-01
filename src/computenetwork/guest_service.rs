// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Guest network services, and the host ports that guests reserve.

use core::ffi::c_void;
use core::fmt;
use std::ops::RangeInclusive;

use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::HostComputeNetwork::*;
use windows_sys::core::{HRESULT, PWSTR};
use winerror_rs::Result;
use winutils_rs::guid::Guid;

use super::notification::{Notification, NotificationCallback, notification_callback};
use super::{
    HcnCloseGuestNetworkService, HcnCreateGuestNetworkService, HcnDeleteGuestNetworkService,
    HcnEnumerateGuestNetworkPortReservations, HcnFreeGuestNetworkPortReservations,
    HcnModifyGuestNetworkService, HcnRegisterGuestNetworkServiceCallback,
    HcnReleaseGuestNetworkServicePortReservationHandle, HcnReserveGuestNetworkServicePort,
    HcnReserveGuestNetworkServicePortRange, HcnUnregisterGuestNetworkServiceCallback, call_checked,
    hcn_handle,
};
use crate::ffi::{WideArg, check, from_raw_guid, raw_guid};
use crate::handle::{Borrowed, RawHcsHandle};

hcn_handle!(
    /// A guest network service, which lets a VM's guest reserve host ports.
    /// Closed on drop; the service stays until it is deleted. HCN has no
    /// function that opens or lists one, so after that it can only be deleted.
    ///
    /// **Not tested**: Microsoft doesn't describe the settings.
    GuestNetworkService, "guest network service",
    settings: "a document that Microsoft doesn't describe",
    close: HcnCloseGuestNetworkService, modify: HcnModifyGuestNetworkService,
    delete: HcnDeleteGuestNetworkService
);

impl GuestNetworkService {
    /// Creates the guest network service `id`. `settings` is a document that
    /// Microsoft doesn't describe.
    pub fn create(id: Guid, settings: &str) -> Result<Self> {
        let settings = WideArg::new(settings)?;
        // SAFETY: `id` is a valid GUID, `settings` is NUL-terminated, and the
        // outputs receive the handle and the error record.
        Self::opened(|handle, record| unsafe {
            HcnCreateGuestNetworkService(raw_guid(&id), settings.as_ptr(), handle, record)
        })
    }

    /// Reserves `port` for `protocol`, until the reservation is dropped.
    /// Windows Server 2025 has this, Windows Server 2022 doesn't.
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
        check(hresult)?;
        Ok(PortReservation { handle })
    }

    /// Reserves `count` consecutive ports for TCP and UDP, until the
    /// reservation is dropped, and returns the range it got. No other
    /// reservation can share them. Windows Server 2025 has this, Windows
    /// Server 2022 doesn't.
    pub fn reserve_port_range(&self, count: u16) -> Result<(PortReservation, RangeInclusive<u16>)> {
        let mut range = HCN_PORT_RANGE_RESERVATION::default();
        let mut handle = core::ptr::null_mut();
        // SAFETY: the service handle is open and the outputs are valid.
        let hresult = unsafe {
            HcnReserveGuestNetworkServicePortRange(self.handle, count, &mut range, &mut handle)
        }?;
        check(hresult)?;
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
#[non_exhaustive]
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
#[must_use = "dropping it releases the ports"]
pub struct PortReservation {
    /// Null once it was released.
    handle: HANDLE,
}

// SAFETY: nothing ties a reservation to the thread that made it.
unsafe impl Send for PortReservation {}
// SAFETY: `&self` exposes nothing.
unsafe impl Sync for PortReservation {}

impl PortReservation {
    /// Releases the ports, as dropping it does.
    pub fn close(mut self) -> Result<()> {
        self.release()
    }

    fn release(&mut self) -> Result<()> {
        let handle = core::mem::replace(&mut self.handle, core::ptr::null_mut());
        if handle.is_null() {
            return Ok(());
        }
        // SAFETY: the handle is a reservation owned by `self`, released once.
        check(unsafe { HcnReleaseGuestNetworkServicePortReservationHandle(handle) }?)
    }
}

impl Drop for PortReservation {
    fn drop(&mut self) {
        let _ = self.release();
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

/// The ports of this computer that are taken: those that guests reserved, and
/// those of the computer itself, whose owner is the partition
/// `e0e16197-dd56-4a10-9195-5ee7a155a838`. Windows Server 2025 has this,
/// Windows Server 2022 doesn't.
pub fn guest_network_port_reservations() -> Result<Vec<PortRangeEntry>> {
    let mut count = 0u32;
    let mut entries = core::ptr::null_mut();
    // SAFETY: the outputs receive a count and an array HCN allocates.
    check(unsafe { HcnEnumerateGuestNetworkPortReservations(&mut count, &mut entries) }?)?;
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
