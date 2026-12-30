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
use std::os::windows::io::{AsRawSocket, FromRawSocket, OwnedSocket, RawSocket};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use windows_sys::Win32::Networking::WinSock::{
    AF_HYPERV, AcceptEx, INVALID_SOCKET, SO_UPDATE_ACCEPT_CONTEXT, SOCK_STREAM, SOCKADDR, SOCKET,
    SOL_SOCKET, SOMAXCONN, WSA_FLAG_NO_HANDLE_INHERIT, WSA_FLAG_OVERLAPPED, WSADATA, WSASocketW,
    WSAStartup, bind, connect, getpeername, listen, setsockopt,
};
use windows_sys::Win32::System::Hypervisor::{
    HV_PROTOCOL_RAW, HVSOCKET_CONNECT_TIMEOUT, HVSOCKET_CONNECT_TIMEOUT_MAX, SOCKADDR_HV,
};
use windows_sys::core::GUID;
use winutils_rs::guid::Guid;

use super::{failed, on_pool, stream};
use crate::computecore::pipe::{Handle, Pipe, Request, duplex, os_error};
use crate::computecore::{PipeReader, PipeWriter, block_on, block_on_until};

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
        let guid = |id: GUID| Guid::from_fields(id.data1, id.data2, id.data3, id.data4);
        Self::new(guid(raw.VmId), guid(raw.ServiceId))
    }
}

impl fmt::Display for HvSocketAddr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.vm_id, self.service_id)
    }
}

const ADDRESS_LEN: i32 = size_of::<SOCKADDR_HV>() as i32;

fn new_socket() -> io::Result<OwnedSocket> {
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
    Ok(unsafe { OwnedSocket::from_raw_socket(socket as RawSocket) })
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

fn bind_to_pool(socket: OwnedSocket) -> io::Result<Arc<Pipe>> {
    Pipe::bind(Handle::Socket(socket))
        .map(Arc::new)
        .map_err(|(error, _)| error)
}

/// A Hyper-V socket that listens for connections.
pub struct HvSocketListener {
    addr: HvSocketAddr,
    pipe: Arc<Pipe>,
    /// The accept in progress, with the socket for the connection.
    waiting: Option<(Arc<Request>, OwnedSocket)>,
}

/// `AcceptEx` needs 16 bytes more than each address.
const ACCEPT_ADDRESS_LEN: usize = size_of::<SOCKADDR_HV>() + 16;

impl HvSocketListener {
    /// Listens for connections to a service. The VM in the address is who may
    /// connect: a VM's ID, or [`vm_id::WILDCARD`], [`vm_id::CHILDREN`],
    /// [`vm_id::PARENT`] or [`vm_id::LOOPBACK`].
    pub fn bind(addr: HvSocketAddr) -> io::Result<Self> {
        let listening = || -> io::Result<Arc<Pipe>> {
            let socket = new_socket()?;
            let address = addr.to_raw();
            // SAFETY: the socket is open and the address has the size passed.
            unsafe {
                let address = (&raw const address).cast::<SOCKADDR>();
                check(bind(raw(&socket), address, ADDRESS_LEN))?;
                check(listen(raw(&socket), SOMAXCONN as i32))?;
            }
            bind_to_pool(socket)
        };
        let pipe = listening().map_err(|error| {
            failed(
                &format!("could not listen on Hyper-V socket {addr}"),
                &error,
            )
        })?;
        Ok(Self {
            addr,
            pipe,
            waiting: None,
        })
    }

    /// The address passed to [`bind`](Self::bind).
    pub fn addr(&self) -> HvSocketAddr {
        self.addr
    }

    /// Waits for the next connection.
    pub fn accept(&mut self) -> io::Result<HvSocketStream> {
        block_on(self.accept_async())
    }

    /// Waits for the next connection, but for `timeout` at most: `None` means
    /// there was none. A VM that fails to start never connects.
    pub fn accept_timeout(&mut self, timeout: Duration) -> io::Result<Option<HvSocketStream>> {
        block_on_until(self.accept_async(), Instant::now().checked_add(timeout)).transpose()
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

    fn start_accept(&self) -> io::Result<(Arc<Request>, OwnedSocket)> {
        let socket = new_socket()?;
        let accepting = raw(&socket);
        let request = Request::new(Arc::clone(&self.pipe));
        request.start_with(|listening, buffer, overlapped| {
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
        });
        Ok((request, socket))
    }

    fn accepted(&self, socket: OwnedSocket) -> io::Result<HvSocketStream> {
        let listening = self.pipe.handle.raw() as SOCKET;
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
        if let Some((request, _)) = &self.waiting {
            request.cancel();
        }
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
/// the connection.
#[derive(Debug)]
pub struct HvSocketStream {
    peer: HvSocketAddr,
    pipe: Arc<Pipe>,
    reader: PipeReader,
    writer: PipeWriter,
}

impl HvSocketStream {
    fn new(socket: OwnedSocket, peer: HvSocketAddr) -> io::Result<Self> {
        let pipe = bind_to_pool(socket)?;
        let (reader, writer) = duplex(Arc::clone(&pipe));
        Ok(Self {
            peer,
            pipe,
            reader,
            writer,
        })
    }

    /// Connects to a service in a VM, and waits for `timeout` at most, up to
    /// 5 minutes. Fails at once if the VM runs but nothing listens there yet,
    /// so try again while a guest is starting.
    pub fn connect(addr: HvSocketAddr, timeout: Duration) -> io::Result<Self> {
        let connected = || -> io::Result<OwnedSocket> {
            let socket = new_socket()?;
            let timeout = timeout
                .as_millis()
                .clamp(1, HVSOCKET_CONNECT_TIMEOUT_MAX.into()) as u32;
            let address = addr.to_raw();
            // SAFETY: the socket is open, and the pointers are to values of
            // the sizes passed.
            unsafe {
                check(setsockopt(
                    raw(&socket),
                    HV_PROTOCOL_RAW as i32,
                    HVSOCKET_CONNECT_TIMEOUT as i32,
                    (&raw const timeout).cast(),
                    size_of::<u32>() as i32,
                ))?;
                let address = (&raw const address).cast::<SOCKADDR>();
                check(connect(raw(&socket), address, ADDRESS_LEN))?;
            }
            Ok(socket)
        };
        let socket = connected().map_err(|error| {
            failed(
                &format!("could not connect to Hyper-V socket {addr}"),
                &error,
            )
        })?;
        Self::new(socket, addr)
    }

    /// Connects as [`connect`](Self::connect) does.
    pub async fn connect_async(addr: HvSocketAddr, timeout: Duration) -> io::Result<Self> {
        on_pool(move || Self::connect(addr, timeout)).await
    }

    /// The other end's address. For an accepted connection, the service is
    /// one Windows chose.
    pub fn peer_addr(&self) -> HvSocketAddr {
        self.peer
    }

    /// Stops writing, so the other end reads the end of the data. This end
    /// can still read.
    pub fn close_write(&mut self) -> io::Result<()> {
        block_on(self.close_write_async())
    }

    /// Stops writing as [`close_write`](Self::close_write) does.
    pub async fn close_write_async(&mut self) -> io::Result<()> {
        poll_fn(|context| self.poll_close_write(context)).await
    }
}

stream!(HvSocketStream);

impl AsRawSocket for HvSocketStream {
    /// The socket, for calls such as `getsockopt`. Reading or writing with it
    /// is up to the stream.
    fn as_raw_socket(&self) -> RawSocket {
        self.pipe.handle.raw() as RawSocket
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
