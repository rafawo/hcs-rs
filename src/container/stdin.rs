// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! [`ChildStdin`]: the standard input of a process in a container.

use core::fmt;
use core::future::{Future, poll_fn};
use core::pin::Pin;
use core::task::{Context, Poll, ready};
use std::io::{self, Write};

use winerror_rs::Result;

use super::child::Running;
use crate::computecore::{PipeWriter, block_on, drop_on_pool};
use crate::sync::detach;

/// The standard input of a process in a container, which ends when this is
/// dropped.
///
/// It writes as a [`PipeWriter`] does: it implements [`std::io::Write`], with the
/// `async` feature `futures_io::AsyncWrite`, and with the `tokio` feature
/// `tokio::io::AsyncWrite`.
///
/// The process reads everything that was written, and then the end. Dropping
/// this doesn't wait for that, nor for an async write in progress.
/// [`finish`](Self::finish), or closing an async writer, also says whether it
/// worked.
pub struct ChildStdin {
    /// `None` once it is closed.
    pipe: Option<PipeWriter>,
    /// The process, if HCS started it. HCS has a handle to the pipe too then, so
    /// the input only ends once HCS has closed that as well.
    process: Option<Running>,
    /// Has HCS do that.
    closing: Option<Closing>,
}

type Closing = Pin<Box<dyn Future<Output = Result<()>> + Send + Sync>>;

impl fmt::Debug for ChildStdin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChildStdin")
            .field("pipe", &self.pipe)
            .field("process", &self.process)
            .finish_non_exhaustive()
    }
}

impl ChildStdin {
    pub(super) fn new(pipe: PipeWriter, process: Option<Running>) -> Self {
        Self {
            pipe: Some(pipe),
            process,
            closing: None,
        }
    }

    /// Waits until Windows has everything written, then ends the input. If the
    /// process is in a VM that is paused, this also waits until the VM is resumed.
    pub fn finish(self) -> io::Result<()> {
        block_on(self.finish_async())
    }

    /// Ends the input as [`finish`](Self::finish) does.
    pub async fn finish_async(mut self) -> io::Result<()> {
        poll_fn(|context| self.poll_finish(context)).await
    }

    fn poll_finish(&mut self, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        let mut written = Ok(());
        if let Some(pipe) = &mut self.pipe {
            written = ready!(pipe.poll_finish(context));
            self.pipe = None;
            let process = self.process.clone();
            self.closing = process.map(|process| Box::pin(process.close_stdin()) as Closing);
        }
        let closed = self.poll_closing(context);
        // The input ends either way, and what wasn't written matters more.
        written?;
        closed.map_err(io::Error::from)
    }

    fn poll_closing(&mut self, context: &mut Context<'_>) -> Poll<Result<()>> {
        let Some(closing) = &mut self.closing else {
            return Poll::Ready(Ok(()));
        };
        let closed = ready!(closing.as_mut().poll(context));
        self.closing = None;
        Poll::Ready(closed)
    }

    /// The pipe, if it is still open.
    fn open(&mut self) -> io::Result<&mut PipeWriter> {
        let closed = || io::Error::new(io::ErrorKind::BrokenPipe, "the input has ended");
        self.pipe.as_mut().ok_or_else(closed)
    }
}

impl Drop for ChildStdin {
    fn drop(&mut self) {
        if self.pipe.is_none() && self.closing.is_none() {
            return;
        }
        let mut rest = Self {
            pipe: self.pipe.take(),
            process: self.process.take(),
            closing: self.closing.take(),
        };
        // In the background: the process may take its time to read, or never do.
        detach(async move {
            let _ = poll_fn(|context| rest.poll_finish(context)).await;
            drop_on_pool(rest).await;
        });
    }
}

impl Write for ChildStdin {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.open()?.write(data)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.open()?.flush()
    }
}

#[cfg(feature = "async")]
impl futures_io::AsyncWrite for ChildStdin {
    fn poll_write(
        self: Pin<&mut Self>,
        context: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        futures_io::AsyncWrite::poll_write(Pin::new(self.get_mut().open()?), context, data)
    }

    fn poll_flush(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        futures_io::AsyncWrite::poll_flush(Pin::new(self.get_mut().open()?), context)
    }

    fn poll_close(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.get_mut().poll_finish(context)
    }
}

#[cfg(feature = "tokio")]
impl tokio::io::AsyncWrite for ChildStdin {
    fn poll_write(
        self: Pin<&mut Self>,
        context: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        tokio::io::AsyncWrite::poll_write(Pin::new(self.get_mut().open()?), context, data)
    }

    fn poll_flush(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        tokio::io::AsyncWrite::poll_flush(Pin::new(self.get_mut().open()?), context)
    }

    fn poll_shutdown(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.get_mut().poll_finish(context)
    }
}
