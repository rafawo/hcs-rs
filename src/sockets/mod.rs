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
//! ```no_run
//! use std::io::{Read, Write};
//! use std::time::Duration;
//!
//! use hcs_rs::sockets::{NamedPipeListener, NamedPipeStream};
//!
//! let mut listener = NamedPipeListener::bind(r"\\.\pipe\greeter")?;
//! std::thread::spawn(move || listener.accept()?.write_all(b"hello"));
//!
//! let mut stream = NamedPipeStream::connect(r"\\.\pipe\greeter", Duration::from_secs(5))?;
//! let mut greeting = String::new();
//! stream.read_to_string(&mut greeting)?;
//! # Ok::<(), std::io::Error>(())
//! ```

mod hvsocket;
mod named_pipe;

use core::ffi::c_void;
use core::future::poll_fn;
use core::task::{Poll, Waker};
use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex, PoisonError};

use windows_sys::Win32::System::Threading::{
    CallbackMayRunLong, PTP_CALLBACK_INSTANCE, TrySubmitThreadpoolCallback,
};

pub use hvsocket::{HvSocketAddr, HvSocketListener, HvSocketStream, vm_id, vsock_service_id};
pub use named_pipe::{NamedPipeListener, NamedPipeOptions, NamedPipeStream};

/// Gives a stream with `reader` and `writer` fields the methods and traits
/// both kinds of stream have.
macro_rules! stream {
    ($stream:ident) => {
        impl $stream {
            /// Splits the stream into its two directions, so that different
            /// threads or tasks can use them. The connection closes once both
            /// are dropped; [`PipeWriter::finish`] ends only the writing.
            pub fn into_split(self) -> (PipeReader, PipeWriter) {
                (self.reader, self.writer)
            }

            /// Ends the data this end writes, once everything was sent.
            fn poll_close_write(
                &mut self,
                context: &mut core::task::Context<'_>,
            ) -> core::task::Poll<std::io::Result<()>> {
                self.writer.poll_finish(context)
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
                self.poll_close_write(context)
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
                self.poll_close_write(context)
            }
        }
    };
}
use stream;

/// A win32 error as an [`io::Error`] that says what failed.
fn failed(what: &str, error: &io::Error) -> io::Error {
    io::Error::new(error.kind(), format!("{what}: {error}"))
}

/// Runs `work`, which blocks, on a thread of the Windows thread pool.
/// Dropping the future doesn't stop it.
async fn on_pool<T: Send + 'static>(
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    type Job = Box<dyn FnOnce() + Send>;

    unsafe extern "system" fn run(instance: PTP_CALLBACK_INSTANCE, context: *mut c_void) {
        // SAFETY: the pointer comes from `Box::into_raw` below, once.
        let job = unsafe { Box::from_raw(context.cast::<Job>()) };
        // SAFETY: the instance is the one of this callback.
        unsafe { CallbackMayRunLong(instance) };
        job();
    }

    struct Shared<T> {
        result: Option<io::Result<T>>,
        waker: Option<Waker>,
    }
    let shared = Arc::new(Mutex::new(Shared {
        result: None,
        waker: None,
    }));
    let worker = Arc::clone(&shared);
    let job: Job = Box::new(move || {
        let result = catch_unwind(AssertUnwindSafe(work))
            .unwrap_or_else(|_| Err(io::Error::other("the blocking call panicked")));
        let waker = {
            let mut shared = worker.lock().unwrap_or_else(PoisonError::into_inner);
            shared.result = Some(result);
            shared.waker.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    });
    {
        let context = Box::into_raw(Box::new(job));
        // SAFETY: `run` takes the pointer back.
        if unsafe { TrySubmitThreadpoolCallback(Some(run), context.cast(), core::ptr::null()) } == 0
        {
            let error = io::Error::last_os_error();
            // SAFETY: `run` won't be called, so the pointer is ours again.
            drop(unsafe { Box::from_raw(context) });
            return Err(error);
        }
    }
    poll_fn(|context| {
        let mut shared = shared.lock().unwrap_or_else(PoisonError::into_inner);
        match shared.result.take() {
            Some(result) => Poll::Ready(result),
            None => {
                shared.waker = Some(context.waker().clone());
                Poll::Pending
            }
        }
    })
    .await
}
