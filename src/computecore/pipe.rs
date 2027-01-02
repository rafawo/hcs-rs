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
//! support. Here, every read and write is a [`Request`], which the kernel can
//! keep for as long as it takes. So dropping a reader, a writer or a future at
//! any point is safe.

use core::fmt;
use core::future::poll_fn;
#[cfg(feature = "sockets")]
use core::pin::Pin;
use core::ptr;
use core::task::{Context, Poll, ready};
use std::io::{self, Read, Write};
use std::os::windows::io::{AsRawHandle, OwnedHandle};
use std::sync::Arc;
#[cfg(feature = "sockets")]
use std::sync::Mutex;

use windows_sys::Win32::Foundation::{
    ERROR_BROKEN_PIPE, ERROR_HANDLE_EOF, ERROR_MORE_DATA, ERROR_PIPE_NOT_CONNECTED, HANDLE,
};
#[cfg(feature = "sockets")]
use windows_sys::Win32::Networking::WinSock::{WSABUF, WSARecv, WSASend};
#[cfg(feature = "sockets")]
use windows_sys::Win32::Storage::FileSystem::FlushFileBuffers;
use windows_sys::Win32::Storage::FileSystem::{ReadFile, WriteFile};

#[cfg(feature = "sockets")]
use super::blocking::on_pool;
use super::blocking::submit;
use super::future::block_on;
use super::request::{Handle, Request};
#[cfg(feature = "sockets")]
use super::socket::{Reading, Received};
use crate::sync::detach;

const BUFFER_SIZE: usize = 64 * 1024;

/// How many reads in a row can find data. The next one waits, although there may be
/// more: otherwise, whoever reads from a program that never pauses could do nothing
/// else, such as notice that a time limit is over.
const READS_IN_A_ROW: u8 = 64;

/// What the two ends of a connection share. Its handle closes once both are gone,
/// and the kernel is done with their requests.
pub(crate) struct Pipe {
    pub(super) handle: Arc<Handle>,
    #[cfg(feature = "sockets")]
    pub(super) reading: Mutex<Reading>,
}

impl Pipe {
    pub(crate) fn new(handle: Arc<Handle>) -> Arc<Self> {
        Arc::new(Self {
            handle,
            #[cfg(feature = "sockets")]
            reading: Mutex::new(Reading::Direct),
        })
    }

    pub(crate) fn raw(&self) -> HANDLE {
        self.handle.raw()
    }
}

impl fmt::Debug for Pipe {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.handle.fmt(f)
    }
}

/// Waits until the other end has read everything, or is gone.
#[cfg(feature = "sockets")]
fn flush(handle: &Handle) -> io::Result<()> {
    // SAFETY: the handle is open.
    match unsafe { FlushFileBuffers(handle.raw()) } {
        0 => Err(io::Error::last_os_error()),
        _ => Ok(()),
    }
}

/// Starts to read up to `size` bytes into the buffer. The request must be idle.
pub(super) fn start_read(request: &Arc<Request>, size: usize) {
    let call = |handle: HANDLE, buffer: &mut Vec<u8>, overlapped| {
        buffer.resize(size, 0);
        let (data, len) = (buffer.as_mut_ptr(), buffer.len() as u32);
        // SAFETY: the handle is open, and the request keeps the buffer and the
        // `OVERLAPPED`.
        unsafe {
            match &**request.handle() {
                Handle::File(_) => ReadFile(handle, data, len, ptr::null_mut(), overlapped) != 0,
                #[cfg(feature = "sockets")]
                Handle::Socket(socket) => {
                    let (socket, buffer) = (socket.raw(), WSABUF { len, buf: data });
                    let received = ptr::null_mut();
                    WSARecv(socket, &buffer, 1, received, &mut 0, overlapped, None) == 0
                }
            }
        }
    };
    // SAFETY: the request is idle, and this makes one call as described.
    unsafe { request.start(call) };
}

/// Starts to write what is in the buffer. The request must be idle.
fn start_write(request: &Arc<Request>) {
    let call = |handle: HANDLE, buffer: &mut Vec<u8>, overlapped| {
        let (data, len) = (buffer.as_mut_ptr(), buffer.len() as u32);
        // SAFETY: as for reading.
        unsafe {
            match &**request.handle() {
                Handle::File(_) => WriteFile(handle, data, len, ptr::null_mut(), overlapped) != 0,
                #[cfg(feature = "sockets")]
                Handle::Socket(socket) => {
                    let (socket, buffer) = (socket.raw(), WSABUF { len, buf: data });
                    WSASend(socket, &buffer, 1, ptr::null_mut(), 0, overlapped, None) == 0
                }
            }
        }
    };
    // SAFETY: as for reading.
    unsafe { request.start(call) };
}

/// A pipe that is still to be connected, or `None` if it never will be.
#[cfg(feature = "guest")]
pub(crate) type Connecting =
    Pin<Box<dyn Future<Output = io::Result<Option<Arc<Pipe>>>> + Send + Sync>>;

/// A handle that is bound when it is first used.
enum End {
    #[cfg(feature = "guest")]
    Connecting(Connecting),
    Unused(OwnedHandle),
    Bound(Arc<Request>, Arc<Pipe>),
    /// Closed, or being bound.
    Closed,
}

impl End {
    fn of(pipe: Arc<Pipe>) -> Self {
        Self::Bound(Request::new(Arc::clone(&pipe.handle)), pipe)
    }

    /// Waits until the pipe is connected, if that is still to come. It is closed
    /// if it never will be.
    #[cfg(feature = "guest")]
    fn poll_connected(&mut self, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        if let Self::Connecting(connected) = self {
            let connected = ready!(connected.as_mut().poll(context));
            *self = Self::Closed;
            if let Some(pipe) = connected? {
                *self = Self::of(pipe);
            }
        }
        Poll::Ready(Ok(()))
    }

    /// Binds the handle if that is still to be done.
    fn bind(&mut self) -> io::Result<(&Arc<Request>, &Arc<Pipe>)> {
        if let Self::Unused(_) = self {
            if let Self::Unused(handle) = core::mem::replace(self, Self::Closed) {
                match Handle::File(handle).bind() {
                    Ok(handle) => *self = Self::of(Pipe::new(handle)),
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
            Self::Bound(request, pipe) => Ok((request, pipe)),
            _ => Err(closed()),
        }
    }

    fn debug(&self, name: &str, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let handle = match self {
            Self::Unused(handle) => Some(handle.as_raw_handle()),
            Self::Bound(_, pipe) => Some(pipe.raw()),
            _ => None,
        };
        f.debug_struct(name).field("handle", &handle).finish()
    }
}

pub(crate) fn os_error(code: u32) -> io::Error {
    io::Error::from_raw_os_error(code as i32)
}

/// The error of using an end that was closed.
fn closed() -> io::Error {
    io::Error::new(io::ErrorKind::BrokenPipe, "the pipe is closed")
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
///
/// Read the output of a process to its end, or call [`discard`](Self::discard)
/// if the rest doesn't matter. A process stops while its pipe is full, which a
/// few KiB do, and HCS doesn't tell it that the pipe was closed, so it stops for
/// good then. In a VM, HCS can't report its exit either, nor end its container,
/// and nobody else gets an answer from the VM's agent after that, until the rest
/// is read or the VM is closed.
pub struct PipeReader {
    end: End,
    /// The part of the buffer that was read but not returned yet.
    start: usize,
    filled: usize,
    /// Whether the end was read.
    ended: bool,
    /// How many reads found data since one had to wait.
    in_a_row: u8,
    discard_on_drop: bool,
}

impl PipeReader {
    fn new(end: End) -> Self {
        Self {
            end,
            start: 0,
            filled: 0,
            ended: false,
            in_a_row: 0,
            discard_on_drop: false,
        }
    }

    /// Lets a drop do what [`discard`](Self::discard) does.
    #[cfg(feature = "containers")]
    pub(crate) fn discard_on_drop(&mut self) {
        self.discard_on_drop = true;
    }

    /// Takes the data that is ready, or waits for more. Now and then, it lets others
    /// have their turn first.
    pub(crate) fn poll_read_into(
        &mut self,
        context: &mut Context<'_>,
        out: &mut [u8],
    ) -> Poll<io::Result<usize>> {
        if self.in_a_row == READS_IN_A_ROW {
            self.in_a_row = 0;
            context.waker().wake_by_ref();
            return Poll::Pending;
        }
        let read = self.poll_read_now(context, out);
        self.in_a_row = if read.is_ready() {
            self.in_a_row + 1
        } else {
            0
        };
        read
    }

    fn poll_read_now(
        &mut self,
        context: &mut Context<'_>,
        out: &mut [u8],
    ) -> Poll<io::Result<usize>> {
        if out.is_empty() || self.ended {
            return Poll::Ready(Ok(0));
        }
        #[cfg(feature = "guest")]
        if let End::Connecting(_) = self.end {
            ready!(self.end.poll_connected(context))?;
            self.ended = matches!(self.end, End::Closed);
            if self.ended {
                return Poll::Ready(Ok(0));
            }
        }
        let result = ready!(self.poll_data(context, out));
        if let Ok(0) = result {
            self.ended = true;
            // Some writers wait for this end to close.
            self.end = End::Closed;
        }
        Poll::Ready(result)
    }

    /// Takes data, or waits for it. At its end, that is nothing.
    fn poll_data(&mut self, context: &mut Context<'_>, out: &mut [u8]) -> Poll<io::Result<usize>> {
        #[cfg_attr(not(feature = "sockets"), allow(unused_variables))]
        let (request, pipe) = self.end.bind()?;
        #[cfg(feature = "sockets")]
        let ahead;
        #[cfg(feature = "sockets")]
        let request = match &*pipe.handle {
            Handle::File(_) => request,
            Handle::Socket(socket) => {
                match ready!(pipe.poll_receive(socket, request, context, out))? {
                    Received::Data(len) => return Poll::Ready(Ok(len)),
                    Received::Ahead(request) => {
                        ahead = request;
                        &ahead
                    }
                }
            }
        };
        if self.start == self.filled {
            let result = match ready!(request.poll(context)) {
                Some(result) => result,
                None => {
                    start_read(request, BUFFER_SIZE);
                    match ready!(request.poll(context)) {
                        Some(result) => result,
                        None => unreachable!("a started request is not idle"),
                    }
                }
            };
            let filled = match result {
                // The rest of a long message comes with the next read.
                (0 | ERROR_MORE_DATA, transferred) => transferred,
                // The last one is from a server that disconnected its client,
                // which for some servers is how to say that they are done.
                (ERROR_BROKEN_PIPE | ERROR_HANDLE_EOF | ERROR_PIPE_NOT_CONNECTED, _) => 0,
                (error, _) => return Poll::Ready(Err(os_error(error))),
            };
            (self.start, self.filled) = (0, filled);
        }
        // SAFETY: the request is idle: a new one only starts above, once
        // everything was returned.
        let data = &unsafe { request.buffer() }[self.start..self.filled];
        let len = data.len().min(out.len());
        out[..len].copy_from_slice(&data[..len]);
        self.start += len;
        #[cfg(feature = "sockets")]
        if len > 0 && self.start == self.filled {
            pipe.read_on();
        }
        Poll::Ready(Ok(len))
    }
}

impl Drop for PipeReader {
    fn drop(&mut self) {
        match &self.end {
            End::Closed => {}
            _ if self.discard_on_drop => {
                // What was read and not returned yet is thrown away too.
                let end = core::mem::replace(&mut self.end, End::Closed);
                Self::new(end).discard();
            }
            #[cfg_attr(not(feature = "sockets"), allow(unused_variables))]
            End::Bound(request, pipe) => {
                #[cfg(feature = "sockets")]
                pipe.stop_reading();
                request.abandon();
            }
            _ => {}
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
    #[cfg(feature = "sockets")]
    ending: Ending,
}

/// What tells the other end that the data is over.
#[cfg(feature = "sockets")]
pub(crate) enum Ending {
    /// The handle closes, or the socket for this direction.
    Close,
    /// Nothing can: the handle has both directions, and stays open for the
    /// other.
    Impossible,
    /// An empty message.
    Message,
    /// An empty message, when this is done: once the other end has read the
    /// rest. One that reads bytes doesn't notice an empty message that is right
    /// behind some.
    Flushing(Pin<Box<dyn Future<Output = io::Result<()>> + Send + Sync>>),
    /// The empty message, which was written.
    Written,
}

impl PipeWriter {
    /// Starts writing a copy of `data`, once the previous write is done.
    fn poll_write_from(
        &mut self,
        context: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        #[cfg(feature = "guest")]
        ready!(self.end.poll_connected(context))?;
        ready!(self.poll_written(context))?;
        if data.is_empty() {
            return Poll::Ready(Ok(0));
        }
        // Also if whoever started to end the data gave up waiting for it.
        #[cfg(feature = "sockets")]
        if let Ending::Flushing(_) | Ending::Written = self.ending {
            return Poll::Ready(Err(closed()));
        }
        let (request, _) = self.end.bind()?;
        let len = data.len().min(BUFFER_SIZE);
        // SAFETY: `poll_written` was ready, so the request is idle.
        let buffer = unsafe { request.buffer() };
        buffer.clear();
        buffer.extend_from_slice(&data[..len]);
        start_write(request);
        Poll::Ready(Ok(len))
    }

    /// Waits for the write in progress, if any.
    fn poll_written(&mut self, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        let End::Bound(request, _) = &self.end else {
            return Poll::Ready(Ok(()));
        };
        Poll::Ready(match ready!(request.poll(context)) {
            Some((0, transferred)) => {
                // SAFETY: the request is idle.
                let len = unsafe { request.buffer() }.len();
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
        #[cfg(feature = "guest")]
        ready!(self.end.poll_connected(context))?;
        #[allow(unused_mut)]
        let mut result = ready!(self.poll_written(context));
        #[cfg(feature = "sockets")]
        while let (End::Bound(request, pipe), Ok(())) = (&self.end, &result) {
            match &mut self.ending {
                Ending::Impossible => {
                    return Poll::Ready(Err(io::Error::new(
                        io::ErrorKind::Unsupported,
                        "only a pipe in message mode can stop writing and still read",
                    )));
                }
                Ending::Close => {
                    if let Handle::Socket(socket) = &*pipe.handle {
                        result = pipe.stop_sending(socket);
                    }
                    break;
                }
                Ending::Message => {
                    // Its thread keeps the pipe open, whatever happens here.
                    let handle = Arc::clone(&pipe.handle);
                    self.ending = Ending::Flushing(Box::pin(on_pool(move || flush(&handle))));
                }
                Ending::Flushing(flushed) => {
                    result = ready!(flushed.as_mut().poll(context));
                    self.ending = Ending::Written;
                    if result.is_ok() {
                        // SAFETY: `poll_written` was ready, so the request is
                        // idle.
                        unsafe { request.buffer() }.clear();
                        start_write(request);
                        result = ready!(self.poll_written(context));
                    }
                }
                Ending::Written => break,
            }
        }
        self.end = End::Closed;
        Poll::Ready(result)
    }

    /// Ends the data as [`finish`](Self::finish) does, if that is possible.
    /// Code that writes to anything can't know whether it is, and shouldn't
    /// fail because of it.
    #[cfg(any(feature = "async", feature = "tokio"))]
    fn poll_close(&mut self, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        #[cfg(feature = "sockets")]
        if let Ending::Impossible = self.ending {
            let result = ready!(self.poll_written(context));
            self.end = End::Closed;
            return Poll::Ready(result);
        }
        self.poll_finish(context)
    }
}

impl Drop for PipeWriter {
    fn drop(&mut self) {
        // The pipe stays open until the write in progress is done.
        if matches!(&self.end, End::Bound(request, _) if request.is_pending()) {
            let mut writer = Self {
                end: core::mem::replace(&mut self.end, End::Closed),
                #[cfg(feature = "sockets")]
                ending: Ending::Close,
            };
            detach(async move {
                let _ = poll_fn(|context| writer.poll_written(context)).await;
            });
        }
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
    /// completion port.
    fn from(handle: OwnedHandle) -> Self {
        Self::new(End::Unused(handle))
    }
}

impl From<OwnedHandle> for PipeWriter {
    /// Takes the write end of a pipe that was opened for overlapped I/O.
    /// Writes fail if it wasn't, or if its file object is already bound to a
    /// completion port.
    fn from(handle: OwnedHandle) -> Self {
        Self {
            end: End::Unused(handle),
            #[cfg(feature = "sockets")]
            ending: Ending::Close,
        }
    }
}

impl PipeReader {
    /// Reads what a pipe brings once it is connected.
    #[cfg(feature = "guest")]
    pub(crate) fn connecting(pipe: Connecting) -> Self {
        Self::new(End::Connecting(pipe))
    }

    /// Reads the rest of the data and throws it away, until the other end
    /// closes. This returns at once: threads of a pool do it in the background.
    ///
    /// Use it when a process may write more than matters, such as after it said
    /// that it is ready. If nobody reads its output, the process stops as soon
    /// as the pipe is full.
    pub fn discard(mut self) {
        // It is done after an error.
        self.discard_on_drop = false;
        let read = poll_fn(move |context| {
            let mut buffer = [0; 4096];
            while let Ok(1..) = ready!(self.poll_read_into(context, &mut buffer)) {}
            Poll::Ready(())
        });
        // Whoever polls this stays with it for as long as there is data.
        if let Err((_, start)) = submit(Box::new(|_| detach(read))) {
            start(Default::default());
        }
    }

    /// The handle, if nothing was read yet. Otherwise the reader is given
    /// back: its handle is tied to a completion port, and it may hold data.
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
    /// Writes to a pipe once it is connected.
    #[cfg(feature = "guest")]
    pub(crate) fn connecting(pipe: Connecting) -> Self {
        Self {
            end: End::Connecting(pipe),
            ending: Ending::Close,
        }
    }

    /// Writes all of `data`. Dropping the future leaves it half written.
    #[cfg(feature = "guest")]
    pub(crate) async fn write_all_async(&mut self, mut data: &[u8]) -> io::Result<()> {
        while !data.is_empty() {
            let len = poll_fn(|context| self.poll_write_from(context, data)).await?;
            data = &data[len..];
        }
        poll_fn(|context| self.poll_written(context)).await
    }

    /// The handle, if nothing was written yet. Otherwise the writer is given
    /// back: its handle is tied to a completion port.
    pub fn into_handle(mut self) -> Result<OwnedHandle, Self> {
        match core::mem::replace(&mut self.end, End::Closed) {
            End::Unused(handle) => Ok(handle),
            end => {
                self.end = end;
                Err(self)
            }
        }
    }

    /// Waits until Windows has everything written, then closes the pipe, so
    /// the other end reads the end of the data once it has read the rest.
    /// For a process that HCS started, call [`Process::close_stdin`] after this.
    ///
    /// For half of a [`NamedPipeStream`] or an [`HvSocketStream`], this is
    /// their `close_write`. A named pipe needs message mode for it, and
    /// otherwise this fails with [`Unsupported`](io::ErrorKind::Unsupported). For a
    /// Hyper-V socket, read what `HvSocketStream::close_write` says first.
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

/// The two halves of a connection, which share its handle. `ending` is how
/// this end says that it has written everything.
#[cfg(feature = "sockets")]
pub(crate) fn duplex(pipe: Arc<Pipe>, ending: Ending) -> (PipeReader, PipeWriter) {
    let reader = PipeReader::new(End::of(Arc::clone(&pipe)));
    let writer = PipeWriter {
        end: End::of(pipe),
        ending,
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
            self.get_mut().poll_close(context)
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
            // No read returns more, and clearing the rest of a large buffer each time
            // would take longer than reading.
            let len = buffer.remaining().min(BUFFER_SIZE);
            let out = buffer.initialize_unfilled_to(len);
            let len = ready!(self.get_mut().poll_read_into(context, out))?;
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
            self.get_mut().poll_close(context)
        }
    }
}

#[cfg(test)]
mod tests {
    use core::task::Waker;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::task::Wake;

    use super::super::request::tests::pipe;
    use super::*;

    #[test]
    fn a_reader_gives_others_a_turn() {
        #[derive(Default)]
        struct Task(AtomicU32);
        impl Wake for Task {
            fn wake(self: Arc<Self>) {
                self.0.fetch_add(1, Ordering::Relaxed);
            }
        }

        let (reader, mut writer) = pipe("turns");
        let mut reader = PipeReader::from(reader);
        let task = Arc::new(Task::default());
        let waker = Waker::from(Arc::clone(&task));
        let mut context = Context::from_waker(&waker);
        writer.write_all(&[7; 2 * READS_IN_A_ROW as usize]).unwrap();
        for turn in 1..=2 {
            for _ in 0..READS_IN_A_ROW {
                let mut byte = [0];
                let read = reader.poll_read_into(&mut context, &mut byte);
                assert!(matches!(read, Poll::Ready(Ok(1))), "{read:?}");
                assert_eq!(byte, [7]);
            }
            // It is polled again at once, although nobody writes any more.
            let read = reader.poll_read_into(&mut context, &mut [0]);
            assert!(read.is_pending());
            assert_eq!(task.0.load(Ordering::Relaxed), turn);
        }
        drop(writer);
        assert_eq!(reader.read(&mut [0]).unwrap(), 0);
    }
}
