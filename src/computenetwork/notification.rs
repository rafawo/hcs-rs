// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

#![allow(non_upper_case_globals)]

//! The notifications HCN sends, and the callbacks that get them.

use core::ffi::c_void;
use core::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Mutex;

use windows_sys::Win32::System::HostComputeNetwork::*;
use windows_sys::core::{HRESULT, PCWSTR};
use winerror_rs::{HResult, Result};
use winutils_rs::wide;

use super::{HcnRegisterServiceCallback, HcnUnregisterServiceCallback};
use crate::sync::Registry;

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

/// Every live notification callback.
static LIVE: Registry<NotificationFn> = Registry::new();

pub(super) type Unregister = unsafe fn(*const c_void) -> Result<HRESULT>;

/// A registered HCN notification callback, from [`register_service_callback`]
/// or [`GuestNetworkService::register_callback`](super::GuestNetworkService::register_callback). Dropping it unregisters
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
    pub(super) fn register<F>(
        callback: F,
        unregister: Unregister,
        register: impl FnOnce(*const c_void, *mut *mut c_void) -> Result<HRESULT>,
    ) -> Result<Self>
    where
        F: FnMut(&Notification) + Send + 'static,
    {
        let key = LIVE.insert(Mutex::new(Box::new(callback)));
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
                LIVE.remove(key);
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
        LIVE.remove(self.key);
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

pub(super) unsafe extern "system" fn notification_callback(
    notification_type: u32,
    context: *const c_void,
    status: HRESULT,
    data: PCWSTR,
) {
    let Some(callback) = LIVE.get(context as usize) else {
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
