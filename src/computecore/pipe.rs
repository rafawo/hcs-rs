// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! [`PipeReader`] and [`PipeWriter`]: the ends of a process's standard
//! pipes, for blocking and async I/O.
//!
//! HCS opens these pipes for overlapped I/O, which `std::fs::File` doesn't
//! support. Here, every request goes to the kernel with a buffer the request
//! itself owns, and the Windows thread pool reports its completion. A request
//! is reference counted and holds itself alive while the kernel has it, so
//! dropping a reader, a writer or a future at any point is safe.

use core::cell::UnsafeCell;
use core::ffi::c_void;
use core::fmt;
use core::future::poll_fn;
use core::mem::ManuallyDrop;
use core::ptr;
use core::task::{Context, Poll, Waker, ready};
use std::io::{self, Read, Write};
use std::os::windows::io::{AsRawHandle, OwnedHandle};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex, MutexGuard};

use windows_sys::Win32::Foundation::{
    ERROR_BROKEN_PIPE, ERROR_HANDLE_EOF, ERROR_IO_PENDING, ERROR_MORE_DATA, HANDLE,
};
#[cfg(feature = "sockets")]
use windows_sys::Win32::Networking::WinSock::{
    SD_SEND, SOCKET, WSABUF, WSAGetLastError, WSAGetOverlappedResult, WSARecv, WSASend, shutdown,
};
use windows_sys::Win32::Storage::FileSystem::{ReadFile, WriteFile};
use windows_sys::Win32::System::IO::{CancelIoEx, OVERLAPPED};
use windows_sys::Win32::System::Threading::{
    CancelThreadpoolIo, CloseThreadpoolIo, CreateThreadpoolIo, PTP_CALLBACK_INSTANCE, PTP_IO,
    StartThreadpoolIo,
};

use super::future::block_on;
use crate::sync::lock;

const BUFFER_SIZE: usize = 64 * 1024;

/// What a [`Pipe`] owns.
pub(crate) enum Handle {
    File(OwnedHandle),
    #[cfg(feature = "sockets")]
    Socket(std::os::windows::io::OwnedSocket),
}

impl Handle {
    pub(crate) fn raw(&self) -> HANDLE {
        match self {
            Self::File(handle) => handle.as_raw_handle(),
            #[cfg(feature = "sockets")]
            Self::Socket(socket) => {
                std::os::windows::io::AsRawSocket::as_raw_socket(socket) as HANDLE
            }
        }
    }
}

/// A handle bound to the Windows thread pool, which gets its completions.
pub(crate) struct Pipe {
    pub(crate) handle: ManuallyDrop<Handle>,
    pool: PTP_IO,
    /// Whether an empty write means the end of the data.
    #[cfg(feature = "sockets")]
    pub(crate) message_mode: bool,
}

impl Pipe {
    /// Gives the handle back if it can't be bound, such as when it wasn't
    /// opened for overlapped I/O.
    pub(crate) fn bind(handle: Handle) -> Result<Self, (io::Error, Handle)> {
        // SAFETY: the handle is open, and `completed` doesn't use the
        // context.
        let pool = unsafe {
            CreateThreadpoolIo(handle.raw(), Some(completed), ptr::null_mut(), ptr::null())
        };
        if pool == 0 {
            return Err((io::Error::last_os_error(), handle));
        }
        Ok(Self {
            handle: ManuallyDrop::new(handle),
            pool,
            #[cfg(feature = "sockets")]
            message_mode: false,
        })
    }
}

#[cfg(feature = "sockets")]
impl fmt::Debug for Pipe {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.handle.raw().fmt(f)
    }
}

impl Drop for Pipe {
    fn drop(&mut self) {
        // SAFETY: every request holds a reference to this, so none is in
        // flight. The handle is closed once, before its pool object, which
        // the thread pool frees after any callback that is still returning.
        unsafe {
            ManuallyDrop::drop(&mut self.handle);
            CloseThreadpoolIo(self.pool);
        }
    }
}

enum State {
    /// The buffer belongs to the request's owner.
    Idle,
    /// The kernel has the buffer and the `OVERLAPPED`.
    Pending(Option<Waker>),
    /// The buffer is the owner's again: a Win32 error code and the number of
    /// bytes transferred.
    Done(u32, usize),
}

/// One read or write at a time, on its own buffer. The `OVERLAPPED` comes
/// first, so the kernel's pointer to it is a pointer to the request.
#[repr(C)]
pub(crate) struct Request {
    overlapped: UnsafeCell<OVERLAPPED>,
    buffer: UnsafeCell<Vec<u8>>,
    state: Mutex<State>,
    pub(crate) pipe: Arc<Pipe>,
}

// SAFETY: `overlapped` and `buffer` are only touched by the single owner
// while the state isn't `Pending`, and only by the kernel while it is. The
// rest is thread-safe.
unsafe impl Send for Request {}
// SAFETY: as above.
unsafe impl Sync for Request {}

#[derive(Clone, Copy)]
enum Direction {
    Read,
    Write,
}

impl Request {
    pub(crate) fn new(pipe: Arc<Pipe>) -> Arc<Self> {
        Arc::new(Self {
            overlapped: UnsafeCell::new(OVERLAPPED::default()),
            buffer: UnsafeCell::new(Vec::new()),
            state: Mutex::new(State::Idle),
            pipe,
        })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }

    /// Sends the request to the kernel: a read into the whole buffer, or a
    /// write of all of it. Its result comes from [`poll`](Self::poll), even
    /// if it fails at once. The state must be `Idle`.
    fn start(self: &Arc<Self>, direction: Direction) {
        // SAFETY: the calls below follow `start_with`'s rules.
        self.start_with(|handle, buffer, overlapped| unsafe {
            let (data, len) = (buffer.as_mut_ptr(), buffer.len() as u32);
            #[cfg(feature = "sockets")]
            if let Handle::Socket(_) = &*self.pipe.handle {
                let buffer = WSABUF { len, buf: data };
                let socket = handle as SOCKET;
                let result = match direction {
                    Direction::Read => WSARecv(
                        socket,
                        &buffer,
                        1,
                        ptr::null_mut(),
                        &mut 0,
                        overlapped,
                        None,
                    ),
                    Direction::Write => {
                        WSASend(socket, &buffer, 1, ptr::null_mut(), 0, overlapped, None)
                    }
                };
                return result == 0;
            }
            let ok = match direction {
                Direction::Read => ReadFile(handle, data, len, ptr::null_mut(), overlapped),
                Direction::Write => WriteFile(handle, data, len, ptr::null_mut(), overlapped),
            };
            ok != 0
        });
    }

    /// Sends the request to the kernel with `call`, which must make one
    /// overlapped call on the handle with the `OVERLAPPED` it gets, use no
    /// memory after it returns but that and the buffer, and return whether
    /// the call succeeded, with the last error set if not. The state must be
    /// `Idle`.
    pub(crate) fn start_with(
        self: &Arc<Self>,
        call: impl FnOnce(HANDLE, &mut Vec<u8>, *mut OVERLAPPED) -> bool,
    ) {
        *self.state() = State::Pending(None);
        // The kernel's reference, taken back in `completed` or below.
        let raw = Arc::into_raw(Arc::clone(self));
        // SAFETY: the state was `Idle`, so this is the only access to the
        // buffer and the `OVERLAPPED`. Both stay alive and in place until
        // the kernel is done, because of the reference above. The handle is
        // open and bound to `pool`.
        let error = unsafe {
            let handle = self.pipe.handle.raw();
            let overlapped = raw.cast_mut().cast::<OVERLAPPED>();
            *overlapped = OVERLAPPED::default();
            let buffer = &mut *self.buffer.get();
            StartThreadpoolIo(self.pipe.pool);
            if call(handle, buffer, overlapped) {
                // It is done, and `completed` is still called.
                return;
            }
            windows_sys::Win32::Foundation::GetLastError()
        };
        // ERROR_MORE_DATA is a warning, so its completion is reported too.
        if error == ERROR_IO_PENDING || error == ERROR_MORE_DATA {
            return;
        }
        // SAFETY: the kernel refused the request, so `completed` won't be
        // called for it and its reference is ours again.
        unsafe {
            CancelThreadpoolIo(self.pipe.pool);
            drop(Arc::from_raw(raw));
        }
        *self.state() = State::Done(error, 0);
    }

    /// Waits for the request the kernel has, if any. `Ready(None)` means
    /// there was none; otherwise its result, after which it is idle.
    pub(crate) fn poll(&self, context: &mut Context<'_>) -> Poll<Option<(u32, usize)>> {
        let mut state = self.state();
        match &mut *state {
            State::Idle => Poll::Ready(None),
            State::Pending(waker) => {
                *waker = Some(context.waker().clone());
                Poll::Pending
            }
            State::Done(error, transferred) => {
                let result = (*error, *transferred);
                *state = State::Idle;
                Poll::Ready(Some(result))
            }
        }
    }

    /// Asks the kernel to give up on the request, if it has it. Its
    /// completion still comes, and frees it.
    pub(crate) fn cancel(&self) {
        if matches!(*self.state(), State::Pending(_)) {
            // SAFETY: the handle is open. The pointer only identifies the
            // request; if it just completed, nothing is found.
            unsafe { CancelIoEx(self.pipe.handle.raw(), self.overlapped.get()) };
        }
    }

    /// Winsock's error for a request on a socket that the kernel finished with
    /// `error`. The thread pool has Win32's translation of it, which says
    /// `ERROR_NETNAME_DELETED` for a connection that was reset.
    #[cfg(feature = "sockets")]
    fn winsock_error(&self, error: u32) -> u32 {
        let (mut transferred, mut flags) = (0, 0);
        // SAFETY: the socket is open. The kernel is done with the `OVERLAPPED`,
        // and nobody else uses it while the state is `Pending`.
        let succeeded = unsafe {
            WSAGetOverlappedResult(
                self.pipe.handle.raw() as SOCKET,
                self.overlapped.get(),
                &mut transferred,
                0,
                &mut flags,
            )
        };
        if succeeded != 0 {
            return error;
        }
        // SAFETY: it only reads the thread's last error.
        unsafe { WSAGetLastError() as u32 }
    }
}

/// The thread pool's callback for every finished request.
unsafe extern "system" fn completed(
    _instance: PTP_CALLBACK_INSTANCE,
    _context: *mut c_void,
    overlapped: *mut c_void,
    error: u32,
    transferred: usize,
    _pool: PTP_IO,
) {
    // SAFETY: `overlapped` is the pointer to a `Request` that `start` gave
    // the kernel, with a reference that is taken back here, once.
    let request = unsafe { Arc::from_raw(overlapped.cast_const().cast::<Request>()) };
    #[cfg(feature = "sockets")]
    let error = match &*request.pipe.handle {
        Handle::Socket(_) if error != 0 => request.winsock_error(error),
        _ => error,
    };
    let previous = core::mem::replace(&mut *request.state(), State::Done(error, transferred));
    if let State::Pending(Some(waker)) = previous {
        // A panic must not leave this function, which Windows calls.
        let _ = catch_unwind(AssertUnwindSafe(|| waker.wake()));
    }
}

/// A handle that is bound to the thread pool when it is first used.
enum End {
    Unused(OwnedHandle),
    Bound(Arc<Request>),
    /// Closed, or being bound.
    Closed,
}

impl End {
    fn request(&mut self) -> io::Result<&Arc<Request>> {
        if let Self::Unused(_) = self {
            if let Self::Unused(handle) = core::mem::replace(self, Self::Closed) {
                match Pipe::bind(Handle::File(handle)) {
                    Ok(pipe) => *self = Self::Bound(Request::new(Arc::new(pipe))),
                    Err((error, handle)) => {
                        // Binding gives back what it got, which is a file.
                        #[allow(irrefutable_let_patterns)]
                        if let Handle::File(handle) = handle {
                            *self = Self::Unused(handle);
                        }
                        return Err(error);
                    }
                }
            }
        }
        match self {
            Self::Bound(request) => Ok(request),
            _ => Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "the pipe is closed",
            )),
        }
    }

    fn debug(&self, name: &str, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let handle = match self {
            Self::Unused(handle) => Some(handle.as_raw_handle()),
            Self::Bound(request) => Some(request.pipe.handle.raw()),
            Self::Closed => None,
        };
        f.debug_struct(name).field("handle", &handle).finish()
    }
}

pub(crate) fn os_error(code: u32) -> io::Error {
    io::Error::from_raw_os_error(code as i32)
}

/// The read end of a pipe, such as a process's standard output.
///
/// It implements [`std::io::Read`], which blocks. With the `async` feature it
/// implements `futures_io::AsyncRead`, and with the `tokio` feature
/// `tokio::io::AsyncRead`; neither needs a particular runtime. Reads return 0
/// bytes once every write end is closed and all data was read. This end is
/// closed then too.
///
/// Data that arrived but wasn't read yet is lost on drop.
pub struct PipeReader {
    end: End,
    /// The part of the buffer that was read but not returned yet.
    start: usize,
    filled: usize,
    /// Whether the end was read.
    ended: bool,
}

impl PipeReader {
    /// Takes the data that is ready, or waits for more.
    pub(crate) fn poll_read_into(
        &mut self,
        context: &mut Context<'_>,
        out: &mut [u8],
    ) -> Poll<io::Result<usize>> {
        if out.is_empty() || self.ended {
            return Poll::Ready(Ok(0));
        }
        let request = self.end.request()?;
        if self.start == self.filled {
            let result = match ready!(request.poll(context)) {
                Some(result) => result,
                None => {
                    // SAFETY: the request is idle, so the buffer is ours.
                    unsafe { (*request.buffer.get()).resize(BUFFER_SIZE, 0) };
                    request.start(Direction::Read);
                    match ready!(request.poll(context)) {
                        Some(result) => result,
                        None => unreachable!("a started request is not idle"),
                    }
                }
            };
            match result {
                // The rest of a long message comes with the next read.
                (0 | ERROR_MORE_DATA, transferred) => {
                    self.ended = transferred == 0;
                    self.start = 0;
                    self.filled = transferred;
                }
                (ERROR_BROKEN_PIPE | ERROR_HANDLE_EOF, _) => self.ended = true,
                (error, _) => return Poll::Ready(Err(os_error(error))),
            }
            if self.ended {
                // Some writers wait for this end to close.
                self.end = End::Closed;
                return Poll::Ready(Ok(0));
            }
        }
        // SAFETY: the request is idle: a new one only starts above, once
        // everything was returned.
        let buffer = unsafe { &*request.buffer.get() };
        let data = &buffer[self.start..self.filled];
        let len = data.len().min(out.len());
        out[..len].copy_from_slice(&data[..len]);
        self.start += len;
        Poll::Ready(Ok(len))
    }
}

impl Drop for PipeReader {
    fn drop(&mut self) {
        if let End::Bound(request) = &self.end {
            request.cancel();
        }
    }
}

/// The write end of a pipe, such as a process's standard input.
///
/// It implements [`std::io::Write`], which blocks until the data is written.
/// With the `async` feature it implements `futures_io::AsyncWrite`, and with
/// the `tokio` feature `tokio::io::AsyncWrite`; neither needs a particular
/// runtime. An async write is ready once Windows has the data, and an error
/// in writing it comes from the next write, flush or close.
///
/// Dropping a writer closes the pipe, after an async write in progress is
/// done. That doesn't end the standard input of a process that HCS started, as
/// HCS has a handle to the pipe too: see [`Process::close_stdin`].
///
/// [`Process::close_stdin`]: super::Process::close_stdin
pub struct PipeWriter {
    end: End,
    /// Whether the empty write that ends the data was started.
    #[cfg(feature = "sockets")]
    ending: bool,
}

impl PipeWriter {
    /// Starts writing a copy of `data`, once the previous write is done.
    fn poll_write_from(
        &mut self,
        context: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        ready!(self.poll_written(context))?;
        if data.is_empty() {
            return Poll::Ready(Ok(0));
        }
        let request = self.end.request()?;
        let len = data.len().min(BUFFER_SIZE);
        // SAFETY: `poll_written` was ready, so the request is idle and the
        // buffer is ours.
        let buffer = unsafe { &mut *request.buffer.get() };
        buffer.clear();
        buffer.extend_from_slice(&data[..len]);
        request.start(Direction::Write);
        Poll::Ready(Ok(len))
    }

    /// Waits for the write in progress, if any.
    fn poll_written(&mut self, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        let End::Bound(request) = &self.end else {
            return Poll::Ready(Ok(()));
        };
        Poll::Ready(match ready!(request.poll(context)) {
            Some((0, transferred)) => {
                // SAFETY: the request is idle, so the buffer is ours.
                let len = unsafe { (*request.buffer.get()).len() };
                if transferred == len {
                    Ok(())
                } else {
                    Err(io::ErrorKind::WriteZero.into())
                }
            }
            Some((error, _)) => Err(os_error(error)),
            None => Ok(()),
        })
    }

    /// Waits for the write in progress, then ends the data and closes the
    /// pipe, like [`finish`](Self::finish).
    pub(crate) fn poll_finish(&mut self, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        #[allow(unused_mut)]
        let mut result = ready!(self.poll_written(context));
        #[cfg(feature = "sockets")]
        if let (End::Bound(request), true) = (&self.end, result.is_ok()) {
            if let Handle::Socket(_) = &*request.pipe.handle {
                // SAFETY: the socket is open.
                if unsafe { shutdown(request.pipe.handle.raw() as SOCKET, SD_SEND) } != 0 {
                    result = Err(io::Error::last_os_error());
                }
            } else if request.pipe.message_mode && !self.ending {
                self.ending = true;
                // SAFETY: `poll_written` was ready, so the request is idle
                // and the buffer is ours.
                unsafe { (*request.buffer.get()).clear() };
                request.start(Direction::Write);
                result = ready!(self.poll_written(context));
            }
        }
        self.end = End::Closed;
        Poll::Ready(result)
    }
}

impl Read for PipeReader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        block_on(poll_fn(|context| self.poll_read_into(context, buffer)))
    }
}

impl Write for PipeWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let len = block_on(poll_fn(|context| self.poll_write_from(context, data)))?;
        self.flush()?;
        Ok(len)
    }

    fn flush(&mut self) -> io::Result<()> {
        block_on(poll_fn(|context| self.poll_written(context)))
    }
}

impl From<OwnedHandle> for PipeReader {
    /// Takes the read end of a pipe that was opened for overlapped I/O.
    /// Reads fail if it wasn't, or if its file object is already bound to a
    /// completion port. They hang if it has
    /// `FILE_SKIP_COMPLETION_PORT_ON_SUCCESS` set.
    fn from(handle: OwnedHandle) -> Self {
        Self {
            end: End::Unused(handle),
            start: 0,
            filled: 0,
            ended: false,
        }
    }
}

impl From<OwnedHandle> for PipeWriter {
    /// Takes the write end of a pipe that was opened for overlapped I/O.
    /// Writes fail if it wasn't, or if its file object is already bound to a
    /// completion port. They hang if it has
    /// `FILE_SKIP_COMPLETION_PORT_ON_SUCCESS` set.
    fn from(handle: OwnedHandle) -> Self {
        Self {
            end: End::Unused(handle),
            #[cfg(feature = "sockets")]
            ending: false,
        }
    }
}

impl PipeReader {
    /// The handle, if nothing was read yet. Otherwise the reader is given
    /// back: its handle is tied to the thread pool, and it may hold data.
    pub fn into_handle(mut self) -> Result<OwnedHandle, Self> {
        match core::mem::replace(&mut self.end, End::Closed) {
            End::Unused(handle) => Ok(handle),
            end => {
                self.end = end;
                Err(self)
            }
        }
    }
}

impl PipeWriter {
    /// The handle, if nothing was written yet. Otherwise the writer is given
    /// back: its handle is tied to the thread pool.
    pub fn into_handle(self) -> Result<OwnedHandle, Self> {
        match self.end {
            End::Unused(handle) => Ok(handle),
            end => Err(Self {
                end,
                #[cfg(feature = "sockets")]
                ending: self.ending,
            }),
        }
    }

    /// Waits until Windows has everything written, then closes the pipe, so
    /// the other end reads the end of the data once it has read the rest.
    /// For a process that HCS started, call [`Process::close_stdin`] after this.
    ///
    /// For half of a [`NamedPipeStream`] or an [`HvSocketStream`], this is
    /// their `close_write`.
    ///
    /// [`NamedPipeStream`]: https://docs.rs/hcs-rs/latest/hcs_rs/sockets/struct.NamedPipeStream.html
    /// [`HvSocketStream`]: https://docs.rs/hcs-rs/latest/hcs_rs/sockets/struct.HvSocketStream.html
    /// [`Process::close_stdin`]: super::Process::close_stdin
    pub fn finish(self) -> io::Result<()> {
        block_on(self.finish_async())
    }

    /// Closes the pipe as [`finish`](Self::finish) does.
    pub async fn finish_async(mut self) -> io::Result<()> {
        poll_fn(|context| self.poll_finish(context)).await
    }
}

/// The two halves of a connection, which share its handle.
#[cfg(feature = "sockets")]
pub(crate) fn duplex(pipe: Arc<Pipe>) -> (PipeReader, PipeWriter) {
    let reader = PipeReader {
        end: End::Bound(Request::new(Arc::clone(&pipe))),
        start: 0,
        filled: 0,
        ended: false,
    };
    let writer = PipeWriter {
        end: End::Bound(Request::new(pipe)),
        ending: false,
    };
    (reader, writer)
}

impl fmt::Debug for PipeReader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.end.debug("PipeReader", f)
    }
}

impl fmt::Debug for PipeWriter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.end.debug("PipeWriter", f)
    }
}

#[cfg(feature = "async")]
mod futures_traits {
    use core::pin::Pin;

    use super::*;

    impl futures_io::AsyncRead for PipeReader {
        fn poll_read(
            self: Pin<&mut Self>,
            context: &mut Context<'_>,
            buffer: &mut [u8],
        ) -> Poll<io::Result<usize>> {
            self.get_mut().poll_read_into(context, buffer)
        }
    }

    impl futures_io::AsyncWrite for PipeWriter {
        fn poll_write(
            self: Pin<&mut Self>,
            context: &mut Context<'_>,
            data: &[u8],
        ) -> Poll<io::Result<usize>> {
            self.get_mut().poll_write_from(context, data)
        }

        fn poll_flush(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
            self.get_mut().poll_written(context)
        }

        fn poll_close(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
            self.get_mut().poll_finish(context)
        }
    }
}

#[cfg(feature = "tokio")]
mod tokio_traits {
    use core::pin::Pin;

    use tokio::io::ReadBuf;

    use super::*;

    impl tokio::io::AsyncRead for PipeReader {
        fn poll_read(
            self: Pin<&mut Self>,
            context: &mut Context<'_>,
            buffer: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            let len = ready!(
                self.get_mut()
                    .poll_read_into(context, buffer.initialize_unfilled())
            )?;
            buffer.advance(len);
            Poll::Ready(Ok(()))
        }
    }

    impl tokio::io::AsyncWrite for PipeWriter {
        fn poll_write(
            self: Pin<&mut Self>,
            context: &mut Context<'_>,
            data: &[u8],
        ) -> Poll<io::Result<usize>> {
            self.get_mut().poll_write_from(context, data)
        }

        fn poll_flush(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
            self.get_mut().poll_written(context)
        }

        fn poll_shutdown(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
            self.get_mut().poll_finish(context)
        }
    }
}
