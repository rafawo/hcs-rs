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
use crate::ffi::check;
use crate::sync::{Registration, Registry, lock};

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
    /// An endpoint was attached to a network. In Microsoft's header this is for
    /// the callbacks of a network, but no function registers one.
    NetworkEndpointAttached,
    /// An endpoint was detached from a network. This is for the callbacks of a
    /// network, too.
    NetworkEndpointDetached,
    /// A guest network service changed state. This goes to the callbacks of
    /// that service.
    GuestNetworkServiceStateChanged,
    /// A guest network service interface changed state. This goes to the
    /// callbacks of that service.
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
/// or [`GuestNetworkService::register_callback`](super::GuestNetworkService::register_callback).
///
/// Dropping it unregisters the callback. Don't do that while you hold a lock
/// that the callback takes: HCN may wait for a call that is running.
#[must_use = "dropping it unregisters the callback"]
pub struct NotificationCallback {
    /// Null once it was unregistered.
    handle: *mut c_void,
    unregister: Unregister,
    /// Goes after `unregister` was called.
    _callback: Registration<NotificationFn>,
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
        let callback = LIVE.register(Mutex::new(Box::new(callback)));
        let mut handle = core::ptr::null_mut();
        check(register(callback.context(), &mut handle)?)?;
        Ok(Self {
            handle,
            unregister,
            _callback: callback,
        })
    }

    /// Unregisters the callback, as dropping it does.
    pub fn close(mut self) -> Result<()> {
        self.unregister()
    }

    fn unregister(&mut self) -> Result<()> {
        let handle = core::mem::replace(&mut self.handle, core::ptr::null_mut());
        if handle.is_null() {
            return Ok(());
        }
        // SAFETY: the callback handle came from the matching register call
        // and is unregistered once.
        check(unsafe { (self.unregister)(handle) }?)
    }
}

impl Drop for NotificationCallback {
    fn drop(&mut self) {
        let _ = self.unregister();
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
    let Some(callback) = LIVE.get(context) else {
        return;
    };
    let notification = Notification {
        kind: NotificationKind::from_raw(notification_type),
        status: HResult(status),
        // SAFETY: HCN passes null or a NUL-terminated string valid for the
        // call.
        data: (!data.is_null()).then(|| unsafe { wide::from_wide_ptr_lossy(data) }),
    };
    // A panic can come from the callback, or from dropping it if it
    // unregistered itself. It must not leave this function, which Windows calls.
    let _ = catch_unwind(AssertUnwindSafe(|| lock(&callback)(&notification)));
    let _ = catch_unwind(AssertUnwindSafe(|| drop(callback)));
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::{Arc, mpsc};

    use winerror_rs::codes;

    use super::*;

    /// Registers `callback` without HCN, and returns the context that HCN
    /// would get, too.
    fn register(
        callback: impl FnMut(&Notification) + Send + 'static,
        unregister: Unregister,
    ) -> (NotificationCallback, *const c_void) {
        let mut context = core::ptr::null();
        let callback = NotificationCallback::register(callback, unregister, |value, handle| {
            context = value;
            // SAFETY: `handle` is valid for a write, as HCN needs it.
            unsafe { *handle = core::ptr::dangling_mut() };
            Ok(0)
        });
        (callback.unwrap(), context)
    }

    /// Reports a notification the way HCN does.
    fn report(context: *const c_void, kind: HCN_NOTIFICATIONS) {
        // SAFETY: the notification has no data.
        unsafe { notification_callback(kind as u32, context, 0, core::ptr::null()) };
    }

    #[test]
    fn nothing_comes_after_close() {
        static UNREGISTERED: AtomicU32 = AtomicU32::new(0);
        let (sender, receiver) = mpsc::channel();
        let (callback, context) = register(
            move |notification| sender.send(notification.kind()).unwrap(),
            |_| {
                UNREGISTERED.fetch_add(1, Ordering::Relaxed);
                Ok(codes::E_ACCESSDENIED.0)
            },
        );
        report(context, HcnNotificationNetworkCreate);
        let error = callback.close().unwrap_err();
        assert_eq!(error.code(), codes::E_ACCESSDENIED);
        assert_eq!(UNREGISTERED.load(Ordering::Relaxed), 1);
        report(context, HcnNotificationNetworkDelete);
        assert_eq!(receiver.recv(), Ok(NotificationKind::NetworkCreate));
        assert_eq!(receiver.recv(), Err(mpsc::RecvError));
    }

    #[test]
    fn a_callback_can_unregister_itself() {
        struct Panics;
        impl Drop for Panics {
            fn drop(&mut self) {
                panic!("the callback was dropped");
            }
        }

        let own = Arc::new(Mutex::new(None));
        let (inside, captured) = (Arc::clone(&own), Panics);
        let (callback, context) = register(
            move |_| {
                let _ = &captured;
                drop(lock(&inside).take());
            },
            |_| Ok(0),
        );
        *lock(&own) = Some(callback);
        report(context, HcnNotificationNetworkDelete);
        assert!(lock(&own).is_none());
        assert_eq!(Arc::strong_count(&own), 1);
    }
}
