// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Named pipes.

use core::fmt;
use core::future::poll_fn;
use core::ptr;
use core::task::{Context, Poll, ready};
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::sync::Arc;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    ERROR_NO_DATA, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, ERROR_SEM_TIMEOUT, GENERIC_READ,
    GENERIC_WRITE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, OPEN_EXISTING,
    PIPE_ACCESS_DUPLEX, SECURITY_ANONYMOUS, SECURITY_SQOS_PRESENT,
};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeInfo, PIPE_READMODE_BYTE,
    PIPE_READMODE_MESSAGE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_TYPE_MESSAGE,
    PIPE_UNLIMITED_INSTANCES, PIPE_WAIT, SetNamedPipeHandleState, WaitNamedPipeW,
};
use winutils_rs::security::SecurityDescriptor;

use super::{failed, on_pool, stream};
use crate::computecore::pipe::{Handle, Pipe, Request, duplex, os_error};
use crate::computecore::{PipeReader, PipeWriter, block_on, block_on_until};

/// How much Windows keeps for a reader before a writer has to wait.
const BUFFER_SIZE: u32 = 64 * 1024;

fn wide_path(path: &str) -> io::Result<Vec<u16>> {
    if path.contains('\0') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "a pipe's path can't have a NUL character",
        ));
    }
    Ok(path.encode_utf16().chain([0]).collect())
}

/// How to create a named pipe. [`NamedPipeListener::bind`] uses the defaults.
#[derive(Debug, Clone, Default)]
#[must_use = "options do nothing until `listen` is called"]
pub struct NamedPipeOptions {
    security: Option<String>,
    message_mode: bool,
}

impl NamedPipeOptions {
    /// The defaults: a byte stream that the pipe's creator, administrators
    /// and the system can use.
    pub fn new() -> Self {
        Self::default()
    }

    /// Who may connect, as a security descriptor in SDDL. For example,
    /// `D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GRGW;;;AU)` also lets every signed-in
    /// user connect.
    ///
    /// Accounts in a container are not the host's. A pipe that is mapped into
    /// a container needs a descriptor that lets the container's user in.
    ///
    /// The listener itself needs `GA` on the pipe for its next connections.
    pub fn security_descriptor(mut self, sddl: &str) -> Self {
        self.security = Some(sddl.to_owned());
        self
    }

    /// Makes the pipe carry messages, which allows either end to stop writing
    /// and still read: see [`NamedPipeStream::close_write`]. Streams still
    /// read bytes, regardless of where a message ends.
    pub fn message_mode(mut self, enable: bool) -> Self {
        self.message_mode = enable;
        self
    }

    /// Creates the pipe, such as `\\.\pipe\service`, and starts to listen.
    /// Fails if a pipe with this name exists. Only programs on this machine
    /// can connect.
    pub fn listen(self, path: &str) -> io::Result<NamedPipeListener> {
        let error = |error: io::Error| failed(&format!("could not create {path}"), &error);
        let security = self
            .security
            .as_deref()
            .map(SecurityDescriptor::from_sddl)
            .transpose()
            .map_err(|error| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("invalid security descriptor: {error:#}"),
                )
            })?;
        let mut listener = NamedPipeListener {
            path: wide_path(path)?,
            security,
            message_mode: self.message_mode,
            waiting: None,
        };
        listener.waiting = Some(listener.wait_for_client(true).map_err(error)?);
        Ok(listener)
    }
}

/// A named pipe that clients connect to. Dropping it stops listening and
/// leaves the accepted streams open.
pub struct NamedPipeListener {
    path: Vec<u16>,
    security: Option<SecurityDescriptor>,
    message_mode: bool,
    /// The pipe instance the next client gets, waiting for it. Always there,
    /// unless creating it failed.
    waiting: Option<Arc<Request>>,
}

impl NamedPipeListener {
    /// Creates a pipe with the default [`NamedPipeOptions`] and starts to
    /// listen.
    pub fn bind(path: &str) -> io::Result<Self> {
        NamedPipeOptions::new().listen(path)
    }

    /// Waits for the next client.
    pub fn accept(&mut self) -> io::Result<NamedPipeStream> {
        block_on(self.accept_async())
    }

    /// Waits for the next client, but for `timeout` at most: `None` means
    /// there was none.
    pub fn accept_timeout(&mut self, timeout: Duration) -> io::Result<Option<NamedPipeStream>> {
        block_on_until(self.accept_async(), Instant::now().checked_add(timeout)).transpose()
    }

    /// Waits for the next client. Dropping the future loses no client.
    pub async fn accept_async(&mut self) -> io::Result<NamedPipeStream> {
        poll_fn(|context| self.poll_accept(context)).await
    }

    fn poll_accept(&mut self, context: &mut Context<'_>) -> Poll<io::Result<NamedPipeStream>> {
        let request = match &self.waiting {
            Some(request) => request,
            None => self.waiting.insert(self.wait_for_client(false)?),
        };
        let result = ready!(request.poll(context));
        let pipe = Arc::clone(&request.pipe);
        // The next instance comes before this client is served, so others
        // find the pipe. If that fails, the next call tries again.
        self.waiting = self.wait_for_client(false).ok();
        match result {
            // With ERROR_NO_DATA the client has already left, but what it
            // wrote can still be read.
            None | Some((0 | ERROR_PIPE_CONNECTED | ERROR_NO_DATA, _)) => {
                Poll::Ready(Ok(NamedPipeStream::new(pipe)))
            }
            Some((error, _)) => Poll::Ready(Err(os_error(error))),
        }
    }

    /// Creates an instance of the pipe that waits for a client.
    fn wait_for_client(&self, first: bool) -> io::Result<Arc<Request>> {
        let attributes = self.security.as_ref().map(|security| SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: security.as_ptr(),
            bInheritHandle: 0,
        });
        // SAFETY: the path is NUL-terminated, and the security descriptor
        // lives as long as `self`.
        let handle = unsafe {
            CreateNamedPipeW(
                self.path.as_ptr(),
                PIPE_ACCESS_DUPLEX
                    | FILE_FLAG_OVERLAPPED
                    | if first {
                        FILE_FLAG_FIRST_PIPE_INSTANCE
                    } else {
                        0
                    },
                PIPE_WAIT
                    | PIPE_REJECT_REMOTE_CLIENTS
                    | if self.message_mode {
                        PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE
                    } else {
                        PIPE_TYPE_BYTE | PIPE_READMODE_BYTE
                    },
                PIPE_UNLIMITED_INSTANCES,
                BUFFER_SIZE,
                BUFFER_SIZE,
                0,
                attributes.as_ref().map_or(ptr::null(), ptr::from_ref),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the handle is new and owned by nobody else.
        let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
        let request = Request::new(bind(handle, self.message_mode)?);
        // SAFETY: the call only uses the `OVERLAPPED`.
        request.start_with(|handle, _, overlapped| unsafe {
            ConnectNamedPipe(handle, overlapped) != 0
        });
        Ok(request)
    }
}

impl Drop for NamedPipeListener {
    fn drop(&mut self) {
        if let Some(request) = &self.waiting {
            request.cancel();
        }
    }
}

impl fmt::Debug for NamedPipeListener {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let path = String::from_utf16_lossy(&self.path[..self.path.len() - 1]);
        f.debug_struct("NamedPipeListener")
            .field("path", &path)
            .finish_non_exhaustive()
    }
}

fn bind(handle: OwnedHandle, message_mode: bool) -> io::Result<Arc<Pipe>> {
    let mut pipe = Pipe::bind(Handle::File(handle)).map_err(|(error, _)| error)?;
    pipe.message_mode = message_mode;
    Ok(Arc::new(pipe))
}

/// One end of a connected named pipe. Dropping it closes the connection; the
/// other end can still read what was written.
#[derive(Debug)]
pub struct NamedPipeStream {
    pipe: Arc<Pipe>,
    reader: PipeReader,
    writer: PipeWriter,
}

impl NamedPipeStream {
    fn new(pipe: Arc<Pipe>) -> Self {
        let (reader, writer) = duplex(Arc::clone(&pipe));
        Self {
            pipe,
            reader,
            writer,
        }
    }

    /// Connects to a pipe, such as `\\.\pipe\service`. If the server is busy
    /// with other clients, waits for `timeout` at most. Fails at once if
    /// there is no such pipe.
    ///
    /// The server can't act as this program's user.
    pub fn connect(path: &str, timeout: Duration) -> io::Result<Self> {
        let (handle, message_mode) = open(&wide_path(path)?, timeout)
            .map_err(|error| failed(&format!("could not connect to {path}"), &error))?;
        Ok(Self::new(bind(handle, message_mode)?))
    }

    /// Connects as [`connect`](Self::connect) does.
    pub async fn connect_async(path: &str, timeout: Duration) -> io::Result<Self> {
        let path = path.to_owned();
        on_pool(move || Self::connect(&path, timeout)).await
    }

    /// Stops writing, so the other end reads the end of the data, and can
    /// still read. Only a pipe in
    /// [message mode](NamedPipeOptions::message_mode) can do this; for others
    /// it fails with [`Unsupported`](io::ErrorKind::Unsupported), and
    /// dropping the stream ends the data.
    ///
    /// The end is an empty message, which this crate, hcsshim and Docker
    /// take as such.
    pub fn close_write(&mut self) -> io::Result<()> {
        block_on(self.close_write_async())
    }

    /// Stops writing as [`close_write`](Self::close_write) does.
    pub async fn close_write_async(&mut self) -> io::Result<()> {
        if !self.pipe.message_mode {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "only a pipe in message mode can stop writing and still read",
            ));
        }
        poll_fn(|context| self.poll_close_write(context)).await
    }
}

stream!(NamedPipeStream);

impl AsRawHandle for NamedPipeStream {
    /// The pipe's handle, for calls such as `GetNamedPipeClientProcessId`.
    /// Reading or writing with it is up to the stream.
    fn as_raw_handle(&self) -> RawHandle {
        self.pipe.handle.raw()
    }
}

/// Opens the client end of a pipe. Also returns whether it is in message
/// mode.
fn open(path: &[u16], timeout: Duration) -> io::Result<(OwnedHandle, bool)> {
    let start = Instant::now();
    let handle = loop {
        // SAFETY: the path is NUL-terminated.
        let handle = unsafe {
            CreateFileW(
                path.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_ANONYMOUS,
                ptr::null_mut(),
            )
        };
        if handle != INVALID_HANDLE_VALUE {
            // SAFETY: the handle is new and owned by nobody else.
            break unsafe { OwnedHandle::from_raw_handle(handle) };
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(ERROR_PIPE_BUSY as i32) {
            return Err(error);
        }
        let left = timeout.saturating_sub(start.elapsed());
        // 0 would mean the server's default.
        let left_ms = i32::try_from(left.as_millis()).unwrap_or(i32::MAX).max(1) as u32;
        // SAFETY: the path is NUL-terminated.
        let free = unsafe { WaitNamedPipeW(path.as_ptr(), left_ms) } != 0;
        let timed_out = io::Error::last_os_error().raw_os_error() == Some(ERROR_SEM_TIMEOUT as i32);
        if left.is_zero() || (!free && timed_out) {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "the server is busy with other clients",
            ));
        }
        // Another client may be faster, so try until there is no time left.
    };
    let mut flags = 0;
    // SAFETY: the handle is open and `flags` is writable; the rest is
    // optional.
    let ok = unsafe {
        GetNamedPipeInfo(
            handle.as_raw_handle(),
            &mut flags,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let message_mode = flags & PIPE_TYPE_MESSAGE != 0;
    if message_mode {
        // Clients start out reading bytes, across messages. That would lose
        // the empty message that ends the data when it is right behind some.
        // SAFETY: the handle is open and the mode is readable; the rest is
        // optional.
        let ok = unsafe {
            SetNamedPipeHandleState(
                handle.as_raw_handle(),
                &PIPE_READMODE_MESSAGE,
                ptr::null(),
                ptr::null(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok((handle, message_mode))
}
