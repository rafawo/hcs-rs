// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Overlapped I/O: what the kernel works on while the program goes on.
//!
//! A [`Request`] owns the memory that the kernel uses. [`PENDING`] keeps it
//! alive until the kernel is done with it, so its owner can drop it at any time.
//!
//! The kernel reports to a completion port that a request is done. It reports
//! every request on the same pipe or socket, also those that somebody else makes
//! with another handle to it: a duplicate, one that a child process inherited,
//! or one in another program. So a report here is no more than a hint to look at
//! the request in its place, if there is one. What came of it is in its own
//! `OVERLAPPED`.

use core::cell::UnsafeCell;
use core::fmt;
use core::ptr;
use core::task::{Context, Poll, Waker};
use std::collections::BTreeMap;
use std::io;
use std::os::windows::io::{AsRawHandle, OwnedHandle};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex, MutexGuard};

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_IO_INCOMPLETE, ERROR_IO_PENDING, ERROR_MORE_DATA, GetLastError, HANDLE,
    INVALID_HANDLE_VALUE, STATUS_PENDING,
};
#[cfg(feature = "sockets")]
use windows_sys::Win32::Networking::WinSock::{WSAGetLastError, WSAGetOverlappedResult};
use windows_sys::Win32::Storage::FileSystem::SetFileCompletionNotificationModes;
use windows_sys::Win32::System::IO::{
    CancelIoEx, CreateIoCompletionPort, GetOverlappedResult, GetQueuedCompletionStatus, OVERLAPPED,
};
use windows_sys::Win32::System::Threading::INFINITE;
use windows_sys::Win32::System::WindowsProgramming::FILE_SKIP_COMPLETION_PORT_ON_SUCCESS;

#[cfg(feature = "sockets")]
use super::socket::Socket;
use crate::sync::lock;

/// What requests are made on.
pub(crate) enum Handle {
    File(OwnedHandle),
    #[cfg(feature = "sockets")]
    Socket(Socket),
}

impl Handle {
    pub(crate) fn raw(&self) -> HANDLE {
        match self {
            Self::File(handle) => handle.as_raw_handle(),
            #[cfg(feature = "sockets")]
            Self::Socket(socket) => socket.raw() as HANDLE,
        }
    }

    /// Has the kernel report here what becomes of the requests on this. Gives
    /// the handle back if that can't be, such as when it wasn't opened for
    /// overlapped I/O, or reports to somebody else.
    pub(crate) fn bind(self) -> Result<Arc<Self>, (io::Error, Self)> {
        let port = match port() {
            Ok(port) => port,
            Err(error) => return Err((error, self)),
        };
        // SAFETY: both handles are open.
        let bound = unsafe { !CreateIoCompletionPort(self.raw(), port, 0, 0).is_null() };
        if !bound {
            return Err((io::Error::last_os_error(), self));
        }
        // What is done at once needs no report. If this fails, there is one,
        // which finds nothing to look at.
        // SAFETY: the handle is open.
        unsafe {
            SetFileCompletionNotificationModes(
                self.raw(),
                FILE_SKIP_COMPLETION_PORT_ON_SUCCESS as u8,
            );
        }
        Ok(Arc::new(self))
    }
}

impl fmt::Debug for Handle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.raw().fmt(f)
    }
}

/// The requests that the kernel has, by the address of their `OVERLAPPED`.
static PENDING: Mutex<BTreeMap<usize, Arc<Request>>> = Mutex::new(BTreeMap::new());

enum State {
    /// The buffer belongs to the request's owner.
    Idle,
    /// The kernel has the buffer and the `OVERLAPPED`.
    Pending(Option<Waker>),
    /// The buffer is the owner's again: a Win32 error code and the number of
    /// bytes transferred.
    Done(u32, usize),
}

/// One read, write or other call at a time, with its own buffer.
pub(crate) struct Request {
    overlapped: UnsafeCell<OVERLAPPED>,
    buffer: UnsafeCell<Vec<u8>>,
    state: Mutex<State>,
    handle: Arc<Handle>,
}

// SAFETY: `overlapped` and `buffer` are only touched by the single owner
// while the state isn't `Pending`, and only by the kernel while it is, apart from
// looking whether it is done. The rest is thread-safe.
unsafe impl Send for Request {}
// SAFETY: as above.
unsafe impl Sync for Request {}

impl Request {
    pub(crate) fn new(handle: Arc<Handle>) -> Arc<Self> {
        Arc::new(Self {
            overlapped: UnsafeCell::new(OVERLAPPED::default()),
            buffer: UnsafeCell::new(Vec::new()),
            state: Mutex::new(State::Idle),
            handle,
        })
    }

    /// What it is made on.
    pub(crate) fn handle(&self) -> &Arc<Handle> {
        &self.handle
    }

    fn state(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }

    /// The buffer, for its owner.
    ///
    /// # Safety
    ///
    /// The state must be `Idle`, and stay so for as long as the caller has this.
    /// Nobody else may have it meanwhile.
    #[allow(
        clippy::mut_from_ref,
        reason = "the caller makes sure that it is the only one"
    )]
    pub(super) unsafe fn buffer(&self) -> &mut Vec<u8> {
        // SAFETY: as the caller promises.
        unsafe { &mut *self.buffer.get() }
    }

    /// Sends the request to the kernel with `call`. What comes of it is the
    /// result of [`poll`](Self::poll), also if the call fails.
    ///
    /// # Panics
    ///
    /// If the state isn't `Idle`.
    ///
    /// # Safety
    ///
    /// `call` must make one overlapped call on the handle with the `OVERLAPPED`
    /// that it gets, which uses no memory after it returns but that and the
    /// buffer. It returns whether the call succeeded, with the last error set if
    /// not.
    pub(crate) unsafe fn start(
        self: &Arc<Self>,
        call: impl FnOnce(HANDLE, &mut Vec<u8>, *mut OVERLAPPED) -> bool,
    ) {
        let previous = core::mem::replace(&mut *self.state(), State::Pending(None));
        assert!(matches!(previous, State::Idle), "one call at a time");
        let overlapped = self.overlapped.get();
        // SAFETY: the state was `Idle`, so this is the only access.
        unsafe {
            *overlapped = OVERLAPPED {
                Internal: STATUS_PENDING as usize,
                ..OVERLAPPED::default()
            };
        }
        // From now on, both stay alive and in place until the kernel is done.
        lock(&PENDING).insert(overlapped as usize, Arc::clone(self));
        // SAFETY: as above, for the buffer. The handle is open.
        let (succeeded, error) = unsafe {
            let succeeded = call(self.handle.raw(), &mut *self.buffer.get(), overlapped);
            (succeeded, GetLastError())
        };
        let result = match error {
            // `ERROR_MORE_DATA` comes with the data that there was room for.
            _ if succeeded => self.result(),
            ERROR_MORE_DATA => self.result(),
            ERROR_IO_PENDING => None,
            // The kernel refused it, and says nothing more about it.
            error => Some((error, 0)),
        };
        let Some((error, transferred)) = result else {
            return;
        };
        // Unless there was a report already, which takes care of the rest.
        if lock(&PENDING).remove(&(overlapped as usize)).is_some() {
            *self.state() = State::Done(error, transferred);
        }
    }

    /// The outcome of a request that the kernel got: a Win32 error code, which is
    /// Winsock's for a socket, and the number of bytes transferred. `None` while
    /// the kernel has it.
    fn result(&self) -> Option<(u32, usize)> {
        let (handle, overlapped) = (self.handle.raw(), self.overlapped.get());
        let mut transferred = 0;
        // SAFETY: the handle is open, and the `OVERLAPPED` is the one of a request
        // on it. The kernel writes what this reads in the right order.
        let error = unsafe {
            match &*self.handle {
                Handle::File(_) => {
                    match GetOverlappedResult(handle, overlapped, &mut transferred, 0) {
                        0 => GetLastError(),
                        _ => 0,
                    }
                }
                // Win32's translation of an error would be another: for a
                // connection that was reset, it is `ERROR_NETNAME_DELETED`.
                #[cfg(feature = "sockets")]
                Handle::Socket(socket) => {
                    let mut flags = 0;
                    match WSAGetOverlappedResult(
                        socket.raw(),
                        overlapped,
                        &mut transferred,
                        0,
                        &mut flags,
                    ) {
                        0 => WSAGetLastError() as u32,
                        _ => 0,
                    }
                }
            }
        };
        (error != ERROR_IO_INCOMPLETE).then_some((error, transferred as usize))
    }

    /// Waits for the request the kernel has, if any. `Ready(None)` means
    /// there was none; otherwise its result, after which it is idle.
    pub(crate) fn poll(&self, context: &mut Context<'_>) -> Poll<Option<(u32, usize)>> {
        // Dropped after the lock is released: it may own anything.
        let _replaced;
        let mut state = self.state();
        match &mut *state {
            State::Idle => Poll::Ready(None),
            State::Pending(waker) => {
                _replaced = waker.replace(context.waker().clone());
                Poll::Pending
            }
            State::Done(error, transferred) => {
                let result = (*error, *transferred);
                *state = State::Idle;
                Poll::Ready(Some(result))
            }
        }
    }

    /// Whether the kernel has it.
    pub(super) fn is_pending(&self) -> bool {
        matches!(*self.state(), State::Pending(_))
    }

    /// For when nobody waits for the request any more.
    pub(super) fn forget_waker(&self) {
        let waker = match &mut *self.state() {
            State::Pending(waker) => waker.take(),
            _ => None,
        };
        // Only now that the lock is released: it may own this request.
        drop(waker);
    }

    /// [Cancels](Self::cancel) the request, for which nobody waits any more.
    pub(super) fn abandon(&self) {
        self.forget_waker();
        self.cancel();
        // Mostly, the kernel has given up already. Then the handle can close at
        // once, and not only when that was reported.
        report(self.overlapped.get() as usize);
    }

    /// Asks the kernel to give up on the request, if it has it. That is still
    /// reported then.
    pub(crate) fn cancel(&self) {
        if self.is_pending() {
            // SAFETY: the handle is open. The pointer only identifies the
            // request; if it just completed, nothing is found.
            unsafe { CancelIoEx(self.handle.raw(), self.overlapped.get()) };
        }
    }

    /// Gives a request that the kernel is done with back to its owner.
    fn finish(&self, error: u32, transferred: usize) {
        let previous = core::mem::replace(&mut *self.state(), State::Done(error, transferred));
        if let State::Pending(Some(waker)) = previous {
            // A panic must not end the thread that reports.
            let _ = catch_unwind(AssertUnwindSafe(|| waker.wake()));
        }
    }
}

/// How many threads may work on reports at the same time. Windows would give nobody
/// else a report while so many do, and one can be busy for as long as it wants. There
/// are only as many as [`take_reports`] starts, so this is a number that they never
/// reach.
const THREADS: u32 = 1 << 20;

/// The completion port that all handles report to. It is never closed.
fn port() -> io::Result<HANDLE> {
    static PORT: Mutex<Option<usize>> = Mutex::new(None);
    let mut known = lock(&PORT);
    if let Some(port) = *known {
        return Ok(port as HANDLE);
    }
    // SAFETY: this creates a new port.
    let port = unsafe { CreateIoCompletionPort(INVALID_HANDLE_VALUE, ptr::null_mut(), 0, THREADS) };
    if port.is_null() {
        return Err(io::Error::last_os_error());
    }
    let address = port as usize;
    if let Err(error) = take_reports(address) {
        // SAFETY: nobody else has it.
        unsafe { CloseHandle(port) };
        return Err(error);
    }
    *known = Some(address);
    Ok(port)
}

/// Starts a thread that takes reports from the port.
///
/// Whoever it wakes may do anything, such as wait for another request. Another thread
/// takes the next report then, so there is always one that waits for it: the last one
/// that stops waiting starts the next.
fn take_reports(port: usize) -> io::Result<()> {
    static WAITING: Mutex<u32> = Mutex::new(0);

    let take = move || {
        loop {
            {
                let mut waiting = lock(&WAITING);
                // Two that wait are enough. This one ends if it comes back as the third.
                if *waiting == 2 {
                    return;
                }
                *waiting += 1;
            }
            let (mut transferred, mut key, mut overlapped) = (0, 0, ptr::null_mut());
            // SAFETY: the port stays open, and the rest is writable.
            let succeeded = unsafe {
                GetQueuedCompletionStatus(
                    port as HANDLE,
                    &mut transferred,
                    &mut key,
                    &mut overlapped,
                    INFINITE,
                )
            };
            let was_last = {
                let mut waiting = lock(&WAITING);
                *waiting -= 1;
                *waiting == 0
            };
            if was_last {
                // If that isn't possible, this one has to do.
                let _ = take_reports(port);
            }
            if succeeded == 0 && overlapped.is_null() {
                // Only if something else closed the port.
                return;
            }
            report(overlapped as usize);
        }
    };
    let thread = std::thread::Builder::new().name("hcs-rs I/O".to_owned());
    thread.spawn(take).map(drop)
}

/// Looks whether the request with its `OVERLAPPED` at `address` is done. There
/// may be none, and it may be another one than the kernel means.
fn report(address: usize) {
    let (request, (error, transferred)) = {
        let mut pending = lock(&PENDING);
        let Some(result) = pending.get(&address).and_then(|request| request.result()) else {
            return;
        };
        let Some(request) = pending.remove(&address) else {
            return;
        };
        (request, result)
    };
    request.finish(error, transferred);
}

#[cfg(test)]
pub(super) mod tests {
    use core::future::poll_fn;
    use std::fs::File;
    use std::io::Write;
    use std::os::windows::io::FromRawHandle;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::task::Wake;
    use std::time::{Duration, Instant};

    use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_OVERLAPPED, PIPE_ACCESS_INBOUND};
    use windows_sys::Win32::System::IO::PostQueuedCompletionStatus;
    use windows_sys::Win32::System::Pipes::CreateNamedPipeW;

    use super::super::future::block_on;
    use super::super::pipe::start_read;
    use super::*;

    /// A new pipe for the test `name`: the end to read from, which was opened for
    /// overlapped I/O, and the other one.
    pub(in super::super) fn pipe(name: &str) -> (OwnedHandle, File) {
        let path = format!(r"\\.\pipe\hcs-rs-{name}-{}", std::process::id());
        let wide: Vec<u16> = path.encode_utf16().chain([0]).collect();
        let access = PIPE_ACCESS_INBOUND | FILE_FLAG_OVERLAPPED;
        // SAFETY: the name is NUL-terminated, and the handle is checked and owned
        // by nobody else.
        let reader = unsafe {
            let handle = CreateNamedPipeW(wide.as_ptr(), access, 0, 1, 0, 4096, 0, ptr::null());
            assert_ne!(handle, INVALID_HANDLE_VALUE);
            OwnedHandle::from_raw_handle(handle)
        };
        (reader, File::options().write(true).open(&path).unwrap())
    }

    fn request(reader: OwnedHandle) -> Arc<Request> {
        Request::new(Handle::File(reader).bind().unwrap())
    }

    /// The address of somebody else's `OVERLAPPED` can have been, or become, the
    /// one of a request here.
    #[test]
    fn a_report_is_only_a_hint() {
        let (reader, mut writer) = pipe("hint");
        let request = request(reader);
        let address = request.overlapped.get();
        let report = |address: *mut OVERLAPPED| {
            // SAFETY: nobody looks at what is at the address, unless it is the
            // one of the request.
            let posted = unsafe { PostQueuedCompletionStatus(port().unwrap(), 1, 0, address) };
            assert_ne!(posted, 0);
        };
        for data in [&b"first"[..], b"second"] {
            start_read(&request, 100);
            for address in [address, ptr::dangling_mut(), address] {
                report(address);
            }
            std::thread::sleep(Duration::from_millis(50));
            assert!(request.is_pending());
            writer.write_all(data).unwrap();
            let result = block_on(poll_fn(|context| request.poll(context)));
            assert_eq!(result, Some((0, data.len())));
            // SAFETY: the request is idle.
            assert_eq!(&unsafe { request.buffer() }[..data.len()], data);
            assert!(!lock(&PENDING).contains_key(&(address as usize)));
            report(address);
        }
    }

    /// Whoever wakes up can be busy for long, without ever waiting for anything.
    #[test]
    fn a_busy_waker_holds_up_nobody() {
        const LIMIT: Duration = Duration::from_secs(20);

        #[derive(Default)]
        struct Busy {
            began: AtomicBool,
            is_over: AtomicBool,
        }
        impl Wake for Busy {
            fn wake(self: Arc<Self>) {
                self.began.store(true, Ordering::Release);
                let start = Instant::now();
                while !self.is_over.load(Ordering::Acquire) && start.elapsed() < LIMIT {
                    core::hint::spin_loop();
                }
            }
        }

        let [(reader, mut writer), (other_reader, mut other_writer)] = ["busy", "other"].map(pipe);
        let [first, second] = [reader, other_reader].map(request);
        for request in [&first, &second] {
            start_read(request, 100);
        }
        let busy = Arc::new(Busy::default());
        let waker = Waker::from(Arc::clone(&busy));
        assert!(first.poll(&mut Context::from_waker(&waker)).is_pending());
        writer.write_all(b"1").unwrap();
        while !busy.began.load(Ordering::Acquire) {
            std::thread::yield_now();
        }
        let start = Instant::now();
        other_writer.write_all(b"2").unwrap();
        let result = block_on(poll_fn(|context| second.poll(context)));
        let took = start.elapsed();
        busy.is_over.store(true, Ordering::Release);
        assert_eq!(result, Some((0, 1)));
        assert!(took < LIMIT / 2, "{took:?}");
    }
}
