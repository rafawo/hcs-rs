// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! How a Hyper-V socket is read and closed.
//!
//! If a read with a buffer is cancelled, or the socket closes before it is done,
//! Windows ends the whole connection, and the other end loses what it hasn't read
//! yet. A read without a buffer can be given up. It is done when there is something
//! to read, and leaves that where it is. So a reader waits with such a read, and
//! then takes what has arrived.
//!
//! Once this end has stopped sending, something else is worse: if a program in a VM
//! closes the other end before everything that it sent was taken here, that VM never
//! stops. So from then on, reads with buffers run ahead of the reader, in which
//! Windows puts at once what arrives. Nobody cancels them.

use core::task::{Context, Poll, ready};
use std::collections::VecDeque;
use std::io;
use std::os::windows::io::{AsRawSocket, OwnedSocket};
use std::sync::Arc;

use windows_sys::Win32::Networking::WinSock::{
    FIONBIO, SD_SEND, SOCKET, ioctlsocket, recv, shutdown,
};

use super::pipe::{Pipe, os_error, start_read};
use super::request::Request;
use crate::sync::lock;

/// How many reads run ahead of the reader, and how much each of them takes. Every
/// piece that the other end sends needs one.
const READS_AHEAD: usize = 64;
const READ_AHEAD_SIZE: usize = 4096;

/// A socket on which only requests wait. Other calls fail with
/// [`WouldBlock`](io::ErrorKind::WouldBlock) instead.
pub(crate) struct Socket(OwnedSocket);

impl Socket {
    pub(crate) fn new(socket: OwnedSocket) -> io::Result<Self> {
        let socket = Self(socket);
        // SAFETY: the socket is open.
        check(unsafe { ioctlsocket(socket.raw(), FIONBIO, &mut 1) })?;
        Ok(socket)
    }

    pub(crate) fn raw(&self) -> SOCKET {
        self.0.as_raw_socket() as SOCKET
    }

    /// Takes what has arrived. At the end of the data, that is nothing.
    fn receive(&self, buffer: &mut [u8]) -> io::Result<usize> {
        let len = buffer.len().min(i32::MAX as usize) as i32;
        // SAFETY: the socket is open, and the buffer has the size passed.
        let received = unsafe { recv(self.raw(), buffer.as_mut_ptr(), len, 0) };
        // It is negative after an error.
        usize::try_from(received).map_err(|_| io::Error::last_os_error())
    }
}

impl Drop for Socket {
    fn drop(&mut self) {
        // If something that arrived is still unread, Windows ends the connection as
        // above. So this throws it away, but doesn't go on for as long as the other
        // end sends more.
        let mut buffer = [0; 4096];
        for _ in 0..256 {
            if !matches!(self.receive(&mut buffer), Ok(1..)) {
                break;
            }
        }
    }
}

/// Turns the result of a Winsock call into an error if it failed.
fn check(result: i32) -> io::Result<()> {
    match result {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

/// How the reader of a socket gets its data.
pub(super) enum Reading {
    /// It takes what has arrived.
    Direct,
    /// Nothing had arrived, so this request waits for something, without a buffer.
    Waiting(Arc<Request>),
    /// This end has stopped sending, so these requests read ahead. The first one
    /// has what comes next.
    Ahead(VecDeque<Arc<Request>>),
}

/// What [`Pipe::poll_receive`] has for a reader.
pub(super) enum Received {
    /// So many bytes.
    Data(usize),
    /// A request that has the data, or is going to.
    Ahead(Arc<Request>),
}

impl Pipe {
    /// Receives into `out`, and waits with `request` if there is nothing yet.
    pub(super) fn poll_receive(
        &self,
        socket: &Socket,
        request: &Arc<Request>,
        context: &mut Context<'_>,
        out: &mut [u8],
    ) -> Poll<io::Result<Received>> {
        loop {
            // The lock is for the whole `match`, so that nobody else reads meanwhile.
            match &mut *lock(&self.reading) {
                Reading::Ahead(requests) => {
                    return Poll::Ready(Ok(Received::Ahead(Arc::clone(&requests[0]))));
                }
                Reading::Waiting(_) => {}
                reading @ Reading::Direct => match socket.receive(out) {
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        start_read(request, 0);
                        *reading = Reading::Waiting(Arc::clone(request));
                    }
                    result => return Poll::Ready(result.map(Received::Data)),
                },
            }
            let result = ready!(request.poll(context));
            // If nobody waits any more, the request was cancelled for others.
            if let (true, Some((error @ 1.., _))) = (self.stop_waiting(), result) {
                return Poll::Ready(Err(os_error(error)));
            }
        }
    }

    /// For when the reader is gone. The requests that read ahead go on.
    pub(super) fn stop_reading(&self) {
        let first = match &mut *lock(&self.reading) {
            Reading::Ahead(requests) => Arc::clone(&requests[0]),
            reading => {
                *reading = Reading::Direct;
                return;
            }
        };
        first.forget_waker();
    }

    /// For when what the reader waited for is there. Returns whether it waited.
    fn stop_waiting(&self) -> bool {
        let reading = &mut *lock(&self.reading);
        let waited = matches!(reading, Reading::Waiting(_));
        if waited {
            *reading = Reading::Direct;
        }
        waited
    }

    /// For when the reader has got everything from the first request that reads
    /// ahead: it reads again, behind the others.
    pub(super) fn read_on(&self) {
        if let Reading::Ahead(requests) = &mut *lock(&self.reading) {
            start_read(&requests[0], READ_AHEAD_SIZE);
            requests.rotate_left(1);
        }
    }

    /// Tells the other end that this one sends no more.
    pub(super) fn stop_sending(self: &Arc<Self>, socket: &Socket) -> io::Result<()> {
        // If nobody else has the pipe, the reader is gone, and reads would only keep
        // the socket open.
        if Arc::strong_count(self) > 1 {
            let reading = &mut *lock(&self.reading);
            // They have to be there before the other end knows that the data is over,
            // and may answer and close.
            let read = |_| {
                let request = Request::new(Arc::clone(&self.handle));
                start_read(&request, READ_AHEAD_SIZE);
                request
            };
            let ahead = Reading::Ahead((0..READS_AHEAD).map(read).collect());
            if let Reading::Waiting(request) = core::mem::replace(reading, ahead) {
                request.cancel();
            }
        }
        // SAFETY: the socket is open.
        check(unsafe { shutdown(socket.raw(), SD_SEND) })
    }
}
