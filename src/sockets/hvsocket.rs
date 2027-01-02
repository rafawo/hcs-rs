// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Hyper-V sockets (`AF_HYPERV`).

use core::fmt;
use core::future::poll_fn;
use core::ptr;
use core::task::{Context, Poll, ready};
use std::io;
use std::os::windows::io::{
    AsRawSocket, AsSocket, BorrowedSocket, FromRawSocket, OwnedSocket, RawSocket,
};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::Networking::WinSock::{
    AF_HYPERV, AcceptEx, INVALID_SOCKET, SO_UPDATE_ACCEPT_CONTEXT, SOCK_STREAM, SOCKADDR, SOCKET,
    SOL_SOCKET, WSA_FLAG_NO_HANDLE_INHERIT, WSA_FLAG_OVERLAPPED, WSADATA, WSASocketW, WSAStartup,
    bind, connect, getpeername, listen, setsockopt,
};
use windows_sys::Win32::System::Hypervisor::{
    HV_PROTOCOL_RAW, HVSOCKET_CONNECT_TIMEOUT, HVSOCKET_CONNECT_TIMEOUT_MAX,
    HVSOCKET_CONNECTED_SUSPEND, SOCKADDR_HV,
};
use windows_sys::core::GUID;
use winutils_rs::guid::Guid;

use super::{accept_within, bound, failed, stream};
use crate::computecore::pipe::{Ending, Pipe, duplex, os_error};
use crate::computecore::request::{Handle, Request};
use crate::computecore::socket::Socket;
use crate::computecore::{PipeReader, PipeWriter, block_on, on_pool};
use crate::ffi::{from_raw_guid, timeout_ms};

/// Special values of [`HvSocketAddr::vm_id`]. Any other is the ID of a VM.
pub mod vm_id {
    use winutils_rs::guid::Guid;

    /// To listen for connections from anywhere.
    pub const WILDCARD: Guid = Guid::from_u128(0);
    /// This same machine or container.
    pub const LOOPBACK: Guid = Guid::from_u128(0xe0e16197_dd56_4a10_9195_5ee7a155a838);
    /// To listen for connections from this machine's VMs.
    pub const CHILDREN: Guid = Guid::from_u128(0x90db8b89_0d35_4f79_8ce9_49ea0ac8b7cd);
    /// The host: of the VM for a VM or a container that runs on one, and the
    /// machine for a container that runs directly on it.
    pub const PARENT: Guid = Guid::from_u128(0xa42e7cda_d03f_480c_9cc2_a4de20abb878);
    /// The machine a container runs on: the utility VM if it has one, or else
    /// the host.
    pub const SILO_HOST: Guid = Guid::from_u128(0x36bd0c5c_7276_4223_88ba_7d03b654c568);
}

/// The service ID that a Linux guest sees as `AF_VSOCK` port `port`.
pub const fn vsock_service_id(port: u32) -> Guid {
    Guid::from_u128(((port as u128) << 96) | 0xfacb_11e6_bd58_6400_6a79_86d3)
}

/// The address of a Hyper-V socket: a VM and a service in it.
///
/// The host must know the service before a VM can use it: list it in the
/// VM's `HvSocketSystemConfig` document, or under the registry key
/// `HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Virtualization\GuestCommunicationServices`.
/// [`UtilityVm::set_socket_service`] does the first for a running VM. The
/// [module's documentation](super) has an example.
///
/// [`UtilityVm::set_socket_service`]: crate::utility_vm::UtilityVm::set_socket_service
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HvSocketAddr {
    /// The VM's runtime ID, or one of the values in [`vm_id`].
    pub vm_id: Guid,
    /// The service, which both ends agree on. See [`vsock_service_id`] for
    /// Linux guests.
    pub service_id: Guid,
}

impl HvSocketAddr {
    /// The address of a service in a VM.
    pub const fn new(vm_id: Guid, service_id: Guid) -> Self {
        Self { vm_id, service_id }
    }

    /// The address of an `AF_VSOCK` port in a Linux VM.
    pub const fn vsock(vm_id: Guid, port: u32) -> Self {
        Self::new(vm_id, vsock_service_id(port))
    }

    fn to_raw(self) -> SOCKADDR_HV {
        SOCKADDR_HV {
            Family: AF_HYPERV,
            Reserved: 0,
            VmId: GUID::from_u128(self.vm_id.to_u128()),
            ServiceId: GUID::from_u128(self.service_id.to_u128()),
        }
    }

    fn from_raw(raw: &SOCKADDR_HV) -> Self {
        Self::new(from_raw_guid(&raw.VmId), from_raw_guid(&raw.ServiceId))
    }
}

impl fmt::Display for HvSocketAddr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.vm_id, self.service_id)
    }
}

const ADDRESS_LEN: i32 = size_of::<SOCKADDR_HV>() as i32;

/// A pause of the VM ends a socket's connection, unless it is `lasting`.
fn new_socket(lasting: bool) -> io::Result<OwnedSocket> {
    static STARTED: OnceLock<i32> = OnceLock::new();
    // SAFETY: the version is 2.2 and the data is writable. Winsock stays
    // loaded for the life of the program.
    let started = *STARTED.get_or_init(|| unsafe {
        let mut data: WSADATA = core::mem::zeroed();
        WSAStartup(0x0202, &mut data)
    });
    if started != 0 {
        return Err(io::Error::from_raw_os_error(started));
    }
    // SAFETY: the pointer is optional.
    let socket = unsafe {
        WSASocketW(
            AF_HYPERV.into(),
            SOCK_STREAM,
            HV_PROTOCOL_RAW as i32,
            ptr::null(),
            0,
            WSA_FLAG_OVERLAPPED | WSA_FLAG_NO_HANDLE_INHERIT,
        )
    };
    if socket == INVALID_SOCKET {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the socket is new and owned by nobody else.
    let socket = unsafe { OwnedSocket::from_raw_socket(socket as RawSocket) };
    if lasting {
        // Without it, the connection works until the VM is paused.
        let _ = set_option(&socket, HVSOCKET_CONNECTED_SUSPEND, 1);
    }
    Ok(socket)
}

fn raw(socket: &OwnedSocket) -> SOCKET {
    socket.as_raw_socket() as SOCKET
}

/// Turns the result of a Winsock call into an error if it failed.
fn check(result: i32) -> io::Result<()> {
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Sets an option that only Hyper-V sockets have.
fn set_option(socket: &OwnedSocket, option: u32, value: u32) -> io::Result<()> {
    // SAFETY: the socket is open, and the value has the size passed.
    check(unsafe {
        setsockopt(
            raw(socket),
            HV_PROTOCOL_RAW as i32,
            option as i32,
            (&raw const value).cast(),
            size_of::<u32>() as i32,
        )
    })
}

/// A Hyper-V socket that listens for connections.
///
/// A connection ends when its VM is paused, by any program, as it also is to
/// save it.
pub struct HvSocketListener {
    addr: HvSocketAddr,
    socket: Arc<Handle>,
    /// Whether a connection stays when its VM is paused.
    lasting: bool,
    /// The accept in progress, with the socket for the connection.
    waiting: Option<(Arc<Request>, OwnedSocket)>,
}

/// How many connections wait to be accepted: as many as Windows allows. This is
/// `SOMAXCONN` of Winsock 2. The one in windows-sys is of Winsock 1, and only 5.
const BACKLOG: i32 = i32::MAX;

/// `AcceptEx` needs 16 bytes more than each address.
const ACCEPT_ADDRESS_LEN: usize = size_of::<SOCKADDR_HV>() + 16;

impl HvSocketListener {
    /// Listens for connections to a service. The VM in the address is who may
    /// connect: a VM's ID, or [`vm_id::WILDCARD`], [`vm_id::CHILDREN`],
    /// [`vm_id::PARENT`] or [`vm_id::LOOPBACK`].
    pub fn bind(addr: HvSocketAddr) -> io::Result<Self> {
        Self::new(addr, false)
    }

    /// Listens as [`bind`](Self::bind) does, for connections that stay when
    /// their VM is paused.
    #[cfg(feature = "guest")]
    pub(crate) fn bind_lasting(addr: HvSocketAddr) -> io::Result<Self> {
        Self::new(addr, true)
    }

    fn new(addr: HvSocketAddr, lasting: bool) -> io::Result<Self> {
        let listening = || -> io::Result<Arc<Handle>> {
            let socket = new_socket(lasting)?;
            let address = addr.to_raw();
            // SAFETY: the socket is open and the address has the size passed.
            unsafe {
                let address = (&raw const address).cast::<SOCKADDR>();
                check(bind(raw(&socket), address, ADDRESS_LEN))?;
                check(listen(raw(&socket), BACKLOG))?;
            }
            bound(Handle::Socket(Socket::new(socket)?))
        };
        let socket = listening().map_err(|error| {
            failed(
                error,
                format_args!("could not listen on Hyper-V socket {addr}"),
            )
        })?;
        Ok(Self {
            addr,
            socket,
            lasting,
            waiting: None,
        })
    }

    /// The address passed to [`bind`](Self::bind).
    pub fn addr(&self) -> HvSocketAddr {
        self.addr
    }

    /// Waits for the next connection, forever if `timeout` is `None`. It fails
    /// with [`TimedOut`](io::ErrorKind::TimedOut) if the timeout passes first. A
    /// connection that comes later is for the next call.
    ///
    /// A VM that fails to start never connects.
    pub fn accept(&mut self, timeout: Option<Duration>) -> io::Result<HvSocketStream> {
        accept_within(timeout, self.accept_async())
    }

    /// Waits for the next connection. Dropping the future loses none.
    pub async fn accept_async(&mut self) -> io::Result<HvSocketStream> {
        poll_fn(|context| self.poll_accept(context)).await
    }

    fn poll_accept(&mut self, context: &mut Context<'_>) -> Poll<io::Result<HvSocketStream>> {
        let (request, _) = match &self.waiting {
            Some(waiting) => waiting,
            None => self.waiting.insert(self.start_accept()?),
        };
        let result = ready!(request.poll(context));
        let Some((_, socket)) = self.waiting.take() else {
            unreachable!("it was just polled");
        };
        if let Some((error @ 1.., _)) = result {
            return Poll::Ready(Err(os_error(error)));
        }
        Poll::Ready(self.accepted(socket))
    }

    /// Starts to accept the next connection before anyone waits for it.
    #[cfg(feature = "guest")]
    pub(crate) fn prepare(&mut self) -> io::Result<()> {
        if self.waiting.is_none() {
            self.waiting = Some(self.start_accept()?);
        }
        Ok(())
    }

    /// Ends the accept in progress. Its result still comes, and is a connection
    /// if there was one before this.
    pub(crate) fn cancel(&self) {
        if let Some((request, _)) = &self.waiting {
            request.cancel();
        }
    }

    fn start_accept(&self) -> io::Result<(Arc<Request>, OwnedSocket)> {
        let socket = new_socket(self.lasting)?;
        let accepting = raw(&socket);
        let request = Request::new(Arc::clone(&self.socket));
        let accept = |listening: HANDLE, buffer: &mut Vec<u8>, overlapped| {
            buffer.resize(2 * ACCEPT_ADDRESS_LEN, 0);
            let mut received = 0;
            // SAFETY: both sockets are open, and the buffer has room for both
            // addresses.
            unsafe {
                AcceptEx(
                    listening as SOCKET,
                    accepting,
                    buffer.as_mut_ptr().cast(),
                    0,
                    ACCEPT_ADDRESS_LEN as u32,
                    ACCEPT_ADDRESS_LEN as u32,
                    &mut received,
                    overlapped,
                ) != 0
            }
        };
        // SAFETY: the request is new, and this makes one call as described.
        unsafe { request.start(accept) };
        Ok((request, socket))
    }

    fn accepted(&self, socket: OwnedSocket) -> io::Result<HvSocketStream> {
        let listening = self.socket.raw() as SOCKET;
        let mut peer = SOCKADDR_HV::default();
        let mut len = ADDRESS_LEN;
        // SAFETY: the sockets are open, and the pointers are to values of the
        // sizes passed.
        unsafe {
            // Gives the socket the state of a connected one, which
            // `getpeername` and `shutdown` need.
            check(setsockopt(
                raw(&socket),
                SOL_SOCKET,
                SO_UPDATE_ACCEPT_CONTEXT,
                (&raw const listening).cast(),
                size_of::<SOCKET>() as i32,
            ))?;
            check(getpeername(
                raw(&socket),
                (&raw mut peer).cast::<SOCKADDR>(),
                &mut len,
            ))?;
        }
        HvSocketStream::new(socket, HvSocketAddr::from_raw(&peer))
    }
}

impl Drop for HvSocketListener {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl AsRawSocket for HvSocketListener {
    /// The socket that listens, for calls such as `setsockopt`. Accepting with
    /// it is up to the listener.
    fn as_raw_socket(&self) -> RawSocket {
        self.socket.raw() as RawSocket
    }
}

impl AsSocket for HvSocketListener {
    fn as_socket(&self) -> BorrowedSocket<'_> {
        // SAFETY: the listener keeps the socket open.
        unsafe { BorrowedSocket::borrow_raw(self.as_raw_socket()) }
    }
}

impl fmt::Debug for HvSocketListener {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HvSocketListener")
            .field("addr", &self.addr)
            .finish_non_exhaustive()
    }
}

/// A connection between a host and a VM, or within one. Dropping it closes
/// the connection, after an async write in progress is done, however long the
/// other end takes to read.
///
/// The other end still gets everything that was written. But if it sends more than
/// was read here, Windows may end the connection, and it loses what it hasn't read
/// by then, as with TCP. So read to the end of its data first, if that matters.
///
/// It also ends when the VM is paused, by any program, as it also is to save it.
/// Connect again after that.
#[derive(Debug)]
pub struct HvSocketStream {
    peer: HvSocketAddr,
    pipe: Arc<Pipe>,
    reader: PipeReader,
    writer: PipeWriter,
}

impl HvSocketStream {
    fn new(socket: OwnedSocket, peer: HvSocketAddr) -> io::Result<Self> {
        let pipe = Pipe::new(bound(Handle::Socket(Socket::new(socket)?))?);
        let (reader, writer) = duplex(Arc::clone(&pipe), Ending::Close);
        Ok(Self {
            peer,
            pipe,
            reader,
            writer,
        })
    }

    /// Connects to a service in a VM. Windows gives up after 5 minutes, also if
    /// `timeout` is longer or `None`.
    ///
    /// If nothing listens there, a connection within this machine fails at once.
    /// A Linux guest doesn't answer. So while a program in it may still be
    /// starting, use a short timeout, such as a second, and try again.
    pub fn connect(addr: HvSocketAddr, timeout: Option<Duration>) -> io::Result<Self> {
        let connected = || -> io::Result<OwnedSocket> {
            let socket = new_socket(false)?;
            let timeout = timeout_ms(timeout).clamp(1, HVSOCKET_CONNECT_TIMEOUT_MAX);
            set_option(&socket, HVSOCKET_CONNECT_TIMEOUT, timeout)?;
            let address = addr.to_raw();
            // SAFETY: the socket is open and the address has the size passed.
            check(unsafe {
                let address = (&raw const address).cast::<SOCKADDR>();
                connect(raw(&socket), address, ADDRESS_LEN)
            })?;
            Ok(socket)
        };
        let socket = connected().map_err(|error| {
            failed(
                error,
                format_args!("could not connect to Hyper-V socket {addr}"),
            )
        })?;
        Self::new(socket, addr)
    }

    /// Connects as [`connect`](Self::connect) does. Dropping the future
    /// doesn't end the attempt, which is what `timeout` is for.
    pub async fn connect_async(addr: HvSocketAddr, timeout: Option<Duration>) -> io::Result<Self> {
        on_pool(move || Self::connect(addr, timeout)).await
    }

    /// The connection without its two halves.
    #[cfg(feature = "guest")]
    pub(crate) fn into_pipe(self) -> Arc<Pipe> {
        self.pipe
    }

    /// The other end's address. For an accepted connection, the service is
    /// one Windows chose.
    pub fn peer_addr(&self) -> HvSocketAddr {
        self.peer
    }

    /// Stops writing, so the other end reads the end of the data. This end
    /// can still read.
    ///
    /// **Avoid this while the other end still has something to send.** Rather say how
    /// long a message is, or mark its end, and drop the whole stream when
    /// everything is done. After this, Windows Server 2022 and 2025 have two bugs
    /// with VMs:
    ///
    /// - If a program in a VM closes its socket before all that it sent has been
    ///   taken here, its VM can't stop any more, not even by terminating it, until
    ///   the host restarts. So from now on, up to 64 pieces of 4 KiB are read ahead.
    ///   That is enough for short answers, but not for one that a program sends in
    ///   hundreds of small pieces.
    /// - Of an answer from a Windows VM that is longer than 16 KiB, the rest can get
    ///   lost. Up to 6 in 1,000 connections end like that, with an error.
    ///
    /// A program of your own in the VM avoids both if it waits a moment before it
    /// closes its socket, such as 100 milliseconds, or on Windows sets `SO_LINGER`.
    ///
    /// Connections within the computer, such as to [`vm_id::LOOPBACK`], don't have
    /// these. But if several of them do this at the same time, and get their answers
    /// in many pieces, Windows Server 2022 can freeze completely, often within a
    /// second.
    ///
    /// If the stream is dropped after this, its socket stays open until the other
    /// end closes too, or has sent more than what is read ahead.
    pub fn close_write(&mut self) -> io::Result<()> {
        block_on(self.close_write_async())
    }

    /// Stops writing as [`close_write`](Self::close_write) does.
    pub async fn close_write_async(&mut self) -> io::Result<()> {
        poll_fn(|context| self.writer.poll_finish(context)).await
    }
}

stream!(HvSocketStream);

impl AsRawSocket for HvSocketStream {
    /// The socket, for calls such as `getsockopt`. Reading or writing with it
    /// is up to the stream.
    fn as_raw_socket(&self) -> RawSocket {
        self.pipe.raw() as RawSocket
    }
}

impl AsSocket for HvSocketStream {
    fn as_socket(&self) -> BorrowedSocket<'_> {
        // SAFETY: the stream keeps the socket open.
        unsafe { BorrowedSocket::borrow_raw(self.as_raw_socket()) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_match_the_windows_headers() {
        use windows_sys::Win32::System::Hypervisor as hv;

        let same = |ours: Guid, theirs: GUID| {
            let theirs = SOCKADDR_HV {
                VmId: theirs,
                ..SOCKADDR_HV::default()
            };
            assert_eq!(ours, HvSocketAddr::from_raw(&theirs).vm_id);
        };
        same(vm_id::WILDCARD, hv::HV_GUID_ZERO);
        same(vm_id::LOOPBACK, hv::HV_GUID_LOOPBACK);
        same(vm_id::CHILDREN, hv::HV_GUID_CHILDREN);
        same(vm_id::PARENT, hv::HV_GUID_PARENT);
        same(vm_id::SILO_HOST, hv::HV_GUID_SILOHOST);
        same(vsock_service_id(0), hv::HV_GUID_VSOCK_TEMPLATE);

        let addr = HvSocketAddr::vsock(vm_id::PARENT, 1024);
        assert_eq!(HvSocketAddr::from_raw(&addr.to_raw()), addr);
        assert_eq!(
            addr.to_string().to_lowercase(),
            "a42e7cda-d03f-480c-9cc2-a4de20abb878:00000400-facb-11e6-bd58-64006a7986d3"
        );
    }
}
