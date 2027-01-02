// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Named pipes and Hyper-V sockets: the byte streams that hosts, containers
//! and VMs talk to each other over.
//!
//! - [`NamedPipeListener`] and [`NamedPipeStream`] connect programs on one
//!   Windows machine. A host's pipe can be mapped into a container.
//! - [`HvSocketListener`] and [`HvSocketStream`] connect a host and its VMs,
//!   with no network. Linux guests see them as `AF_VSOCK`.
//!
//! Listeners and streams work like the ones in [`std::net`], and block. Each
//! call that waits also has an `*_async` form for any async runtime. The
//! streams implement the futures-io traits with the `async` feature and
//! tokio's with the `tokio` feature.
//!
//! The errors are those of [`std::io`]. `hcs_rs::Error::from(error).code()`
//! is Windows' code of one. Printed with `{error:#}`, an error of listening or
//! connecting also says where.
//!
//! ```no_run
//! use std::io::{Read, Write};
//! use std::time::Duration;
//!
//! use hcs_rs::sockets::{NamedPipeListener, NamedPipeStream};
//!
//! let mut listener = NamedPipeListener::bind(r"\\.\pipe\greeter")?;
//! std::thread::spawn(move || listener.accept(None)?.write_all(b"hello"));
//!
//! let timeout = Duration::from_secs(5);
//! let mut stream = NamedPipeStream::connect(r"\\.\pipe\greeter", Some(timeout))?;
//! let mut greeting = String::new();
//! stream.read_to_string(&mut greeting)?;
//! # Ok::<(), std::io::Error>(())
//! ```
//!
//! A VM can only use the Hyper-V socket services that its host allows. Here a
//! program on the host connects to one in a VM:
//!
//! ```no_run
//! # fn vm() -> hcs_rs::utility_vm::UtilityVm { todo!() }
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! # let vm = vm();
//! use hcs_rs::Guid;
//! use hcs_rs::schema::hvsocket::HvSocketServiceConfig;
//! use hcs_rs::sockets::{HvSocketAddr, HvSocketListener, HvSocketStream, vm_id};
//!
//! // Make up an ID. Both programs use it.
//! const SERVICE: Guid = Guid::from_u128(0x5d3a1c52_8c0f_4f0e_9d5e_2b7a64c1e0f3);
//!
//! // In the VM:
//! let mut listener = HvSocketListener::bind(HvSocketAddr::new(vm_id::WILDCARD, SERVICE))?;
//! let connection = listener.accept(None)?;
//!
//! // On the host:
//! let administrators = Some("D:P(A;;FA;;;SY)(A;;FA;;;BA)".to_owned());
//! let config = HvSocketServiceConfig {
//!     // Who can connect to the VM.
//!     connect_security_descriptor: administrators.clone(),
//!     // Who can listen for connections from the VM, with its ID.
//!     bind_security_descriptor: administrators,
//!     // Whether that also works with `vm_id::WILDCARD` and `vm_id::CHILDREN`.
//!     allow_wildcard_binds: true,
//!     ..HvSocketServiceConfig::default()
//! };
//! vm.set_socket_service(SERVICE, &config)?;
//! let connection = HvSocketStream::connect(HvSocketAddr::new(vm.socket_id()?, SERVICE), None)?;
//! # Ok(())
//! # }
//! ```
//!
//! It is the same for a container in the VM, with the container's `socket_id`.
//! A container on the host has the settings in its own document, at
//! `hvsocket.config`. In a Linux VM the service is a port: see
//! [`vsock_service_id`].
//!
//! Before you end only one direction of a connection, as tokio's
//! `copy_bidirectional` does, read [`HvSocketStream::close_write`]: bugs of Windows
//! can leave a VM running for good, or freeze the whole computer.

#[cfg(feature = "containers")]
mod address_info;
mod hvsocket;
mod named_pipe;

use core::fmt::Display;
use core::time::Duration;
use std::io;
use std::sync::Arc;
use std::time::Instant;

use crate::computecore::block_on_until;
use crate::computecore::request::Handle;
use crate::error::io_error;

#[cfg(feature = "containers")]
pub(crate) use address_info::ContainerAddress;
pub use hvsocket::{HvSocketAddr, HvSocketListener, HvSocketStream, vm_id, vsock_service_id};
pub use named_pipe::{NamedPipeListener, NamedPipeOptions, NamedPipeStream};

/// Gives a stream with `reader` and `writer` fields the methods and traits
/// both kinds of stream have.
macro_rules! stream {
    ($stream:ident) => {
        impl $stream {
            /// Splits the stream into its two directions, so that different
            /// threads or tasks can use them. The connection closes once both
            /// are dropped. [`PipeWriter::finish`] ends only the writing, as
            /// [`close_write`](Self::close_write) does.
            pub fn into_split(self) -> (PipeReader, PipeWriter) {
                (self.reader, self.writer)
            }
        }

        impl std::io::Read for $stream {
            fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
                self.reader.read(buffer)
            }
        }

        impl std::io::Write for $stream {
            fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
                self.writer.write(data)
            }

            fn flush(&mut self) -> std::io::Result<()> {
                self.writer.flush()
            }
        }

        #[cfg(feature = "async")]
        impl futures_io::AsyncRead for $stream {
            fn poll_read(
                mut self: core::pin::Pin<&mut Self>,
                context: &mut core::task::Context<'_>,
                buffer: &mut [u8],
            ) -> core::task::Poll<std::io::Result<usize>> {
                core::pin::Pin::new(&mut self.reader).poll_read(context, buffer)
            }
        }

        #[cfg(feature = "async")]
        impl futures_io::AsyncWrite for $stream {
            fn poll_write(
                mut self: core::pin::Pin<&mut Self>,
                context: &mut core::task::Context<'_>,
                data: &[u8],
            ) -> core::task::Poll<std::io::Result<usize>> {
                futures_io::AsyncWrite::poll_write(
                    core::pin::Pin::new(&mut self.writer),
                    context,
                    data,
                )
            }

            fn poll_flush(
                mut self: core::pin::Pin<&mut Self>,
                context: &mut core::task::Context<'_>,
            ) -> core::task::Poll<std::io::Result<()>> {
                futures_io::AsyncWrite::poll_flush(core::pin::Pin::new(&mut self.writer), context)
            }

            fn poll_close(
                mut self: core::pin::Pin<&mut Self>,
                context: &mut core::task::Context<'_>,
            ) -> core::task::Poll<std::io::Result<()>> {
                futures_io::AsyncWrite::poll_close(core::pin::Pin::new(&mut self.writer), context)
            }
        }

        #[cfg(feature = "tokio")]
        impl tokio::io::AsyncRead for $stream {
            fn poll_read(
                mut self: core::pin::Pin<&mut Self>,
                context: &mut core::task::Context<'_>,
                buffer: &mut tokio::io::ReadBuf<'_>,
            ) -> core::task::Poll<std::io::Result<()>> {
                tokio::io::AsyncRead::poll_read(
                    core::pin::Pin::new(&mut self.reader),
                    context,
                    buffer,
                )
            }
        }

        #[cfg(feature = "tokio")]
        impl tokio::io::AsyncWrite for $stream {
            fn poll_write(
                mut self: core::pin::Pin<&mut Self>,
                context: &mut core::task::Context<'_>,
                data: &[u8],
            ) -> core::task::Poll<std::io::Result<usize>> {
                tokio::io::AsyncWrite::poll_write(
                    core::pin::Pin::new(&mut self.writer),
                    context,
                    data,
                )
            }

            fn poll_flush(
                mut self: core::pin::Pin<&mut Self>,
                context: &mut core::task::Context<'_>,
            ) -> core::task::Poll<std::io::Result<()>> {
                tokio::io::AsyncWrite::poll_flush(core::pin::Pin::new(&mut self.writer), context)
            }

            fn poll_shutdown(
                mut self: core::pin::Pin<&mut Self>,
                context: &mut core::task::Context<'_>,
            ) -> core::task::Poll<std::io::Result<()>> {
                tokio::io::AsyncWrite::poll_shutdown(core::pin::Pin::new(&mut self.writer), context)
            }
        }
    };
}
use stream;

/// Waits for a client, forever if `timeout` is `None`.
fn accept_within<T>(
    timeout: Option<Duration>,
    accept: impl Future<Output = io::Result<T>>,
) -> io::Result<T> {
    let deadline = timeout.and_then(|timeout| Instant::now().checked_add(timeout));
    block_on_until(accept, deadline).unwrap_or_else(|| {
        let what = "no client connected in time";
        Err(io::Error::new(io::ErrorKind::TimedOut, what))
    })
}

/// Gets a handle ready for requests, or closes it.
fn bound(handle: Handle) -> io::Result<Arc<Handle>> {
    handle.bind().map_err(|(error, _)| error)
}

/// Says what failed with `error`, and keeps its code.
fn failed(error: io::Error, what: impl Display) -> io::Error {
    io_error(error, what).into()
}
