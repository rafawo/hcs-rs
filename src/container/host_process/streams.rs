// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! The standard streams of a host process: pipes, nothing, or a console.

use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr;

use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, FILE_SHARE_READ,
    FILE_SHARE_WRITE, OPEN_EXISTING, PIPE_ACCESS_INBOUND, PIPE_ACCESS_OUTBOUND,
};
use windows_sys::Win32::System::Console::{COORD, HPCON};
use windows_sys::Win32::System::Pipes::{
    CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows_sys::core::HRESULT;
use winerror_rs::{Error, Result};
use winutils_rs::guid::Guid;

use super::super::command::Stdio;
use crate::computecore::{PipeReader, PipeWriter};
use crate::dll::{Dll, dll_functions};
use crate::ffi::{WideArg, check};

static KERNEL32: Dll = Dll::new("kernel32.dll", "Windows");

// Windows has them since Windows 10 1809 and Windows Server 2019. A program
// that imports them doesn't start on an older one.
dll_functions! {
    KERNEL32 from windows_sys::Win32::System::Console;

    fn ClosePseudoConsole(console: HPCON);
    fn CreatePseudoConsole(size: COORD, input: HANDLE, output: HANDLE, flags: u32, console: *mut HPCON) -> HRESULT;
    fn ResizePseudoConsole(console: HPCON, size: COORD) -> HRESULT;
}

/// The streams of a new process.
#[derive(Default)]
pub(super) struct Streams {
    pub(super) stdin: Option<PipeWriter>,
    pub(super) stdout: Option<PipeReader>,
    pub(super) stderr: Option<PipeReader>,
    pub(super) console: Option<PseudoConsole>,
    /// The process's ends, without a console. They must be open until it has
    /// started, and closed after that, so that reading ends when it exits.
    ends: Vec<OwnedHandle>,
}

impl Streams {
    /// For the standard input, output and error, or for a console of the
    /// size `console`, which has all three.
    pub(super) fn new(stdio: [Stdio; 3], console: Option<(u16, u16)>) -> Result<Self> {
        let mut streams = Self::default();
        if let Some((width, height)) = console {
            let (ours, input) = pipe(Direction::ToProcess, false)?;
            streams.stdin = Some(PipeWriter::from(ours));
            let (ours, output) = pipe(Direction::FromProcess, false)?;
            streams.stdout = Some(PipeReader::from(ours));
            streams.console = Some(PseudoConsole::new(width, height, &input, &output)?);
            return Ok(streams);
        }
        let [stdin, stdout, stderr] = stdio;
        let end = match stdin {
            Stdio::Null => null_device()?,
            Stdio::Piped => {
                let (ours, end) = pipe(Direction::ToProcess, true)?;
                streams.stdin = Some(PipeWriter::from(ours));
                end
            }
        };
        streams.ends.push(end);
        for (stdio, reader) in [(stdout, &mut streams.stdout), (stderr, &mut streams.stderr)] {
            let end = match stdio {
                Stdio::Null => null_device()?,
                Stdio::Piped => {
                    let (ours, end) = pipe(Direction::FromProcess, true)?;
                    *reader = Some(PipeReader::from(ours));
                    end
                }
            };
            streams.ends.push(end);
        }
        Ok(streams)
    }

    /// The process's ends, which are null with a console.
    pub(super) fn handles(&self) -> [HANDLE; 3] {
        let mut handles = [ptr::null_mut(); 3];
        for (handle, end) in handles.iter_mut().zip(&self.ends) {
            *handle = end.as_raw_handle();
        }
        handles
    }
}

pub(super) struct PseudoConsole(HPCON);

fn size(width: u16, height: u16) -> COORD {
    let clamp = |size: u16| size.min(i16::MAX as u16) as i16;
    COORD {
        X: clamp(width),
        Y: clamp(height),
    }
}

impl PseudoConsole {
    pub(super) fn new(
        width: u16,
        height: u16,
        input: &OwnedHandle,
        output: &OwnedHandle,
    ) -> Result<Self> {
        let mut console = 0;
        // SAFETY: both handles are open, and the console duplicates them.
        check(unsafe {
            CreatePseudoConsole(
                size(width, height),
                input.as_raw_handle(),
                output.as_raw_handle(),
                0,
                &mut console,
            )
        }?)?;
        Ok(Self(console))
    }

    pub(super) fn raw(&self) -> HPCON {
        self.0
    }

    pub(super) fn resize(&self, width: u16, height: u16) -> Result<()> {
        // SAFETY: the console is open.
        check(unsafe { ResizePseudoConsole(self.0, size(width, height)) }?)
    }
}

impl Drop for PseudoConsole {
    fn drop(&mut self) {
        let console = self.0;
        // Closing waits until all of the output is read, on versions before
        // Windows 11 24H2, and the reader may be on this thread. If no other
        // can start, the console stays open.
        let _ = std::thread::Builder::new().spawn(move || {
            // SAFETY: the console is open, and nothing uses it after this.
            let _ = unsafe { ClosePseudoConsole(console) };
        });
    }
}

fn file(path: &str, access: u32, inheritable: bool) -> Result<OwnedHandle> {
    let path_arg = WideArg::new(path)?;
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: ptr::null_mut(),
        bInheritHandle: i32::from(inheritable),
    };
    // SAFETY: the path and the attributes live across the call.
    let handle = unsafe {
        CreateFileW(
            path_arg.as_ptr(),
            access,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            &attributes,
            OPEN_EXISTING,
            0,
            ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        let error = Error::from_last_error();
        return Err(error.context(format_args!("could not open {path}")));
    }
    // SAFETY: the handle is new, and nothing else owns it.
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

fn null_device() -> Result<OwnedHandle> {
    file("NUL", GENERIC_READ | GENERIC_WRITE, true)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Direction {
    ToProcess,
    FromProcess,
}

/// A pipe: our end, for overlapped I/O, and the process's.
fn pipe(direction: Direction, inheritable: bool) -> Result<(OwnedHandle, OwnedHandle)> {
    let path = format!(r"\\.\pipe\hcs-rs-{}", Guid::new()?);
    let path_arg = WideArg::new(&path)?;
    let (ours, access) = match direction {
        Direction::ToProcess => (PIPE_ACCESS_OUTBOUND, GENERIC_READ),
        Direction::FromProcess => (PIPE_ACCESS_INBOUND, GENERIC_WRITE),
    };
    // SAFETY: the path lives across the call.
    let handle = unsafe {
        CreateNamedPipeW(
            path_arg.as_ptr(),
            ours | FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            1 << 16,
            1 << 16,
            0,
            ptr::null(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(Error::from_last_error());
    }
    // SAFETY: the handle is new, and nothing else owns it.
    let ours = unsafe { OwnedHandle::from_raw_handle(handle) };
    // Only one client can connect, and nobody else knows the name.
    let theirs = file(&path, access, inheritable)?;
    Ok((ours, theirs))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_as_documented() {
        KERNEL32.check_versions(&[DECLARED], &[]);
    }
}
