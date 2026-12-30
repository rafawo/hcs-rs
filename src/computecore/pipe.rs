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
use core::mem::ManuallyDrop;
use core::ptr;
use core::task::{Context, Poll, Waker, ready};
use std::io::{self, Read, Write};
use std::os::windows::io::{AsRawHandle, OwnedHandle};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::Wake;
use std::thread::Thread;

use windows_sys::Win32::Foundation::{
    ERROR_BROKEN_PIPE, ERROR_HANDLE_EOF, ERROR_IO_PENDING, ERROR_MORE_DATA,
};
use windows_sys::Win32::Storage::FileSystem::{ReadFile, WriteFile};
use windows_sys::Win32::System::IO::{CancelIoEx, OVERLAPPED};
use windows_sys::Win32::System::Threading::{
    CancelThreadpoolIo, CloseThreadpoolIo, CreateThreadpoolIo, PTP_CALLBACK_INSTANCE, PTP_IO,
    StartThreadpoolIo,
};

const BUFFER_SIZE: usize = 64 * 1024;

/// A handle bound to the Windows thread pool, which gets its completions.
struct Pipe {
    handle: ManuallyDrop<OwnedHandle>,
    pool: PTP_IO,
}

impl Pipe {
    /// Gives the handle back if it can't be bound, such as when it wasn't
    /// opened for overlapped I/O.
    fn bind(handle: OwnedHandle) -> Result<Self, (io::Error, OwnedHandle)> {
        // SAFETY: the handle is open, and `completed` doesn't use the
        // context.
        let pool = unsafe {
            CreateThreadpoolIo(
                handle.as_raw_handle(),
                Some(completed),
                ptr::null_mut(),
                ptr::null(),
            )
        };
        if pool == 0 {
            return Err((io::Error::last_os_error(), handle));
        }
        Ok(Self {
            handle: ManuallyDrop::new(handle),
            pool,
        })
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
struct Request {
    overlapped: UnsafeCell<OVERLAPPED>,
    buffer: UnsafeCell<Vec<u8>>,
    state: Mutex<State>,
    pipe: Arc<Pipe>,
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
    fn new(pipe: Arc<Pipe>) -> Arc<Self> {
        Arc::new(Self {
            overlapped: UnsafeCell::new(OVERLAPPED::default()),
            buffer: UnsafeCell::new(Vec::new()),
            state: Mutex::new(State::Idle),
            pipe,
        })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Sends the request to the kernel: a read into the whole buffer, or a
    /// write of all of it. Its result comes from [`poll`](Self::poll), even
    /// if it fails at once. The state must be `Idle`.
    fn start(self: &Arc<Self>, direction: Direction) {
        *self.state() = State::Pending(None);
        // The kernel's reference, taken back in `completed` or below.
        let raw = Arc::into_raw(Arc::clone(self));
        // SAFETY: the state was `Idle`, so this is the only access to the
        // buffer and the `OVERLAPPED`. Both stay alive and in place until
        // the kernel is done, because of the reference above. The handle is
        // open and bound to `pool`.
        let error = unsafe {
            let handle = self.pipe.handle.as_raw_handle();
            let overlapped = raw.cast_mut().cast::<OVERLAPPED>();
            *overlapped = OVERLAPPED::default();
            let buffer = &mut *self.buffer.get();
            let (data, len) = (buffer.as_mut_ptr(), buffer.len() as u32);
            StartThreadpoolIo(self.pipe.pool);
            let ok = match direction {
                Direction::Read => ReadFile(handle, data, len, ptr::null_mut(), overlapped),
                Direction::Write => WriteFile(handle, data, len, ptr::null_mut(), overlapped),
            };
            if ok != 0 {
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
    fn poll(&self, context: &mut Context<'_>) -> Poll<Option<(u32, usize)>> {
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
    fn cancel(&self) {
        if matches!(*self.state(), State::Pending(_)) {
            // SAFETY: the handle is open. The pointer only identifies the
            // request; if it just completed, nothing is found.
            unsafe { CancelIoEx(self.pipe.handle.as_raw_handle(), self.overlapped.get()) };
        }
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
    let previous = core::mem::replace(&mut *request.state(), State::Done(error, transferred));
    if let State::Pending(Some(waker)) = previous {
        waker.wake();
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
                match Pipe::bind(handle) {
                    Ok(pipe) => *self = Self::Bound(Request::new(Arc::new(pipe))),
                    Err((error, handle)) => {
                        *self = Self::Unused(handle);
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
            Self::Bound(request) => Some(request.pipe.handle.as_raw_handle()),
            Self::Closed => None,
        };
        f.debug_struct(name).field("handle", &handle).finish()
    }
}

/// Blocks this thread until `poll` is ready.
fn block_on<T>(mut poll: impl FnMut(&mut Context<'_>) -> Poll<T>) -> T {
    struct Unpark(Thread);
    impl Wake for Unpark {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }
    let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
    let mut context = Context::from_waker(&waker);
    loop {
        if let Poll::Ready(value) = poll(&mut context) {
            return value;
        }
        std::thread::park();
    }
}

fn os_error(code: u32) -> io::Error {
    io::Error::from_raw_os_error(code as i32)
}

/// The read end of a pipe, such as a process's standard output.
///
/// It implements [`std::io::Read`], which blocks. With the `async` feature it
/// implements `futures_io::AsyncRead`, and with the `tokio` feature
/// `tokio::io::AsyncRead`; neither needs a particular runtime. Reads return 0
/// bytes once every write end is closed and all data was read.
///
/// Data that arrived but wasn't read yet is lost on drop.
pub struct PipeReader {
    end: End,
    /// The part of the buffer that was read but not returned yet.
    start: usize,
    filled: usize,
}

impl PipeReader {
    /// Takes the data that is ready, or waits for more.
    fn poll_read_into(
        &mut self,
        context: &mut Context<'_>,
        out: &mut [u8],
    ) -> Poll<io::Result<usize>> {
        if out.is_empty() {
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
                    self.start = 0;
                    self.filled = transferred;
                }
                (ERROR_BROKEN_PIPE | ERROR_HANDLE_EOF, _) => return Poll::Ready(Ok(0)),
                (error, _) => return Poll::Ready(Err(os_error(error))),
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
/// done.
pub struct PipeWriter {
    end: End,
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

    /// Waits for the write in progress, then closes the pipe.
    #[cfg(any(feature = "async", feature = "tokio"))]
    fn poll_finish(&mut self, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        let result = ready!(self.poll_written(context));
        self.end = End::Closed;
        Poll::Ready(result)
    }
}

impl Read for PipeReader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        block_on(|context| self.poll_read_into(context, buffer))
    }
}

impl Write for PipeWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let len = block_on(|context| self.poll_write_from(context, data))?;
        self.flush()?;
        Ok(len)
    }

    fn flush(&mut self) -> io::Result<()> {
        block_on(|context| self.poll_written(context))
    }
}

impl From<OwnedHandle> for PipeReader {
    /// Takes the read end of a pipe that was opened for overlapped I/O.
    /// Reads fail if it wasn't, or if its file object is already bound to a
    /// completion port.
    fn from(handle: OwnedHandle) -> Self {
        Self {
            end: End::Unused(handle),
            start: 0,
            filled: 0,
        }
    }
}

impl From<OwnedHandle> for PipeWriter {
    /// Takes the write end of a pipe that was opened for overlapped I/O.
    /// Writes fail if it wasn't, or if its file object is already bound to a
    /// completion port.
    fn from(handle: OwnedHandle) -> Self {
        Self {
            end: End::Unused(handle),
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
            end => Err(Self { end }),
        }
    }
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
