// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Awaiting HCS calls, and blocking and async I/O on pipes like the ones a
//! container process gets.

#![cfg(windows)]

use std::future::Future;
use std::io::{ErrorKind, Read, Write};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::pin::pin;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::task::{Context, Poll, Wake, Waker};
use std::time::{Duration, Instant};

use hcs_rs::computecore::{ComputeSystem, OperationFuture, PipeReader, PipeWriter, Process};
use windows_sys::Win32::Foundation::{GENERIC_WRITE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_OVERLAPPED, OPEN_EXISTING, PIPE_ACCESS_INBOUND,
};
use windows_sys::Win32::System::Pipes::CreateNamedPipeW;
use winerror_rs::codes;

/// Longer than anything here ever takes.
const TIMEOUT: Duration = Duration::from_secs(60);

/// The smallest possible runtime: one future, on this thread.
fn block_on<F: Future>(future: F) -> F::Output {
    struct Unpark(std::thread::Thread);
    impl Wake for Unpark {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }
    let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
    let mut future = pin!(future);
    loop {
        if let Poll::Ready(output) = future.as_mut().poll(&mut Context::from_waker(&waker)) {
            return output;
        }
        let parked = Instant::now();
        std::thread::park_timeout(TIMEOUT);
        assert!(parked.elapsed() < TIMEOUT, "nothing woke the task");
    }
}

/// A pipe's read and write ends, opened with `flags`.
fn raw_pipe(flags: u32) -> (OwnedHandle, OwnedHandle) {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let number = NEXT.fetch_add(1, Ordering::Relaxed);
    let name = format!(r"\\.\pipe\hcs-rs-test-{}-{number}", std::process::id());
    let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
    // SAFETY: the name is NUL-terminated, and the handles are checked and
    // owned by nobody else.
    unsafe {
        let reader = CreateNamedPipeW(
            name.as_ptr(),
            PIPE_ACCESS_INBOUND | flags,
            0,
            1,
            4096,
            4096,
            0,
            std::ptr::null(),
        );
        assert_ne!(reader, INVALID_HANDLE_VALUE);
        let reader = OwnedHandle::from_raw_handle(reader);
        let writer = CreateFileW(
            name.as_ptr(),
            GENERIC_WRITE,
            0,
            std::ptr::null(),
            OPEN_EXISTING,
            flags,
            std::ptr::null_mut(),
        );
        assert_ne!(writer, INVALID_HANDLE_VALUE);
        (reader, OwnedHandle::from_raw_handle(writer))
    }
}

fn pipe() -> (PipeReader, PipeWriter) {
    let (reader, writer) = raw_pipe(FILE_FLAG_OVERLAPPED);
    (reader.into(), writer.into())
}

/// More than the pipe and the buffers in this crate hold.
fn big() -> Vec<u8> {
    (0..1_000_000u32).map(|n| (n % 251) as u8).collect()
}

#[test]
fn awaits_calls() {
    let systems = block_on(ComputeSystem::enumerate_async(None)).unwrap();
    assert!(systems.trim_start().starts_with('['), "{systems}");

    // Started together, awaited in the other order.
    let start = || {
        OperationFuture::start(|operation| ComputeSystem::enumerate_with(operation, None)).unwrap()
    };
    let (first, second) = (start(), start());
    block_on(second).unwrap();
    block_on(first).unwrap();
    // Dropping one that may still be running is fine.
    drop(start());
}

#[test]
fn awaited_call_reports_the_error() {
    let create = ComputeSystem::create_async("hcs-rs-test-invalid", r#"{"NotAField":1}"#);
    let error = block_on(create).unwrap_err();
    println!("{error:#}");
    let start = OperationFuture::start(|_| Err(codes::E_ACCESSDENIED.into()));
    assert_eq!(start.unwrap_err().code(), codes::E_ACCESSDENIED);
}

fn send<T: Send>(value: T) -> T {
    value
}

/// Multithreaded runtimes move futures between threads.
#[test]
fn futures_are_send() {
    #[allow(dead_code)]
    async fn all(system: &ComputeSystem, process: &Process) {
        drop(send(system.start_async(None)));
        drop(send(system.modify_async("{}")));
        drop(send(system.create_process_async("{}")));
        drop(send(system.wait_for_exit_async()));
        drop(send(process.info_async()));
        drop(send(process.wait_for_exit_async()));
    }
    drop(send(ComputeSystem::create_async("id", "{}")));
}

/// As above, for those that are made of many. This only has to compile.
#[cfg(feature = "guest")]
#[allow(dead_code)]
async fn larger_futures_are_send(
    vm: hcs_rs::utility_vm::UtilityVm,
    container: hcs_rs::container::Container,
    linux: hcs_rs::container::LinuxContainer,
    host_process: hcs_rs::container::HostProcessContainer,
    sandbox: hcs_rs::storage::Sandbox,
    mut listener: hcs_rs::guest::GuestListener,
) {
    use hcs_rs::container::{Container, LinuxContainer};
    let (path, layers) = (std::path::Path::new(""), Default::default());
    drop(send(vm.disk(path).attach_async()));
    drop(send(vm.share(path).attach_async()));
    drop(send(vm.network(hcs_rs::Guid::default()).attach_async()));
    drop(send(vm.command("").output_async()));
    drop(send(vm.save_async(path)));
    let windows = Container::builder("");
    drop(send(windows.create_in_async(&vm, &sandbox, &layers)));
    let builder = LinuxContainer::builder("");
    drop(send(builder.create_in_async(&vm, path, &[path])));
    drop(send(linux.command("").status_async()));
    drop(send(host_process.command("").status_async()));
    drop(send(host_process.command("").output_async()));
    drop(send(listener.accept_async()));
    drop(send(container.close_async()));
    drop(send(linux.close_async()));
    drop(send(host_process.close_async()));
    drop(send(vm.close_async()));
}

#[test]
fn blocking_io() {
    let (mut reader, mut writer) = pipe();
    let data = big();
    let sent = data.clone();
    let thread = std::thread::spawn(move || writer.write_all(&sent).unwrap());
    let mut received = Vec::new();
    // The writer is dropped at the end, which ends the stream.
    reader.read_to_end(&mut received).unwrap();
    thread.join().unwrap();
    assert!(received == data);
}

#[test]
fn small_reads_get_everything() {
    let (mut reader, mut writer) = pipe();
    writer.write_all(b"hello").unwrap();
    let mut buffer = [0; 2];
    assert_eq!(reader.read(&mut buffer).unwrap(), 2);
    assert_eq!(&buffer, b"he");
    let mut rest = [0; 3];
    reader.read_exact(&mut rest).unwrap();
    assert_eq!(&rest, b"llo");
    drop(writer);
    assert_eq!(reader.read(&mut buffer).unwrap(), 0);
    assert_eq!(reader.read(&mut buffer).unwrap(), 0);
}

#[test]
fn writing_to_a_closed_pipe_fails() {
    let (reader, mut writer) = pipe();
    drop(reader);
    let error = writer.write_all(b"x").unwrap_err();
    println!("{error}");
    assert_eq!(error.kind(), ErrorKind::BrokenPipe);
}

/// Who writes goes on as if someone read it, until it is done. Then the pipe
/// closes.
#[test]
fn discards_the_rest() {
    let (mut reader, mut writer) = pipe();
    writer.write_all(b"ready").unwrap();
    reader.read_exact(&mut [0; 5]).unwrap();
    reader.discard();
    writer.write_all(&big()).unwrap();
    drop(writer);

    // Also one that has nothing to read yet, and one that never will.
    let (reader, mut writer) = pipe();
    reader.discard();
    std::thread::sleep(Duration::from_millis(50));
    writer.write_all(&big()).unwrap();
    let (reader, writer) = pipe();
    drop(writer);
    reader.discard();
}

/// Windows reports to this crate what others do with the same pipe. Here it is
/// std, which reads two pipes at once.
#[test]
fn others_can_use_the_same_pipe() {
    let (reader, writer) = raw_pipe(FILE_FLAG_OVERLAPPED);
    let theirs = reader.try_clone().unwrap();
    let (mut reader, mut writer) = (PipeReader::from(reader), PipeWriter::from(writer));
    writer.write_all(b"ours").unwrap();
    reader.read_exact(&mut [0; 4]).unwrap();

    let mut command = std::process::Command::new("cmd");
    command.args(["/c", "echo other>&2"]).stderr(Stdio::piped());
    let mut child = command.spawn().unwrap();
    child.stdout = Some(theirs.into());
    let thread = std::thread::spawn(move || writer.write_all(&big()).unwrap());
    let output = child.wait_with_output().unwrap();
    thread.join().unwrap();
    assert!(output.stdout == big());
    assert_eq!(output.stderr, b"other\r\n");
    assert_eq!(reader.read(&mut [0; 4]).unwrap(), 0);
}

#[test]
fn handles_without_overlapped_io_are_refused() {
    let (reader, _writer) = raw_pipe(0);
    let raw = reader.as_raw_handle();
    let mut reader = PipeReader::from(reader);
    let error = reader.read(&mut [0; 1]).unwrap_err();
    println!("{error}");
    // Nothing was lost: the handle comes back.
    assert_eq!(reader.into_handle().unwrap().as_raw_handle(), raw);
}

#[test]
fn used_pipes_keep_their_handle() {
    let (reader, mut writer) = pipe();
    writer.write_all(b"x").unwrap();
    assert!(writer.into_handle().is_err());
    assert!(reader.into_handle().is_ok());
}

#[cfg(feature = "async")]
mod futures_io_traits {
    use std::pin::pin;
    use std::task::{Context, Waker};
    use std::time::Duration;

    use futures_util::{AsyncReadExt, AsyncWriteExt};

    use super::{Future, big, block_on, pipe};

    #[test]
    fn both_ends_on_one_thread() {
        let (mut reader, mut writer) = pipe();
        let data = big();
        let mut received = Vec::new();
        block_on(async {
            let write = async {
                writer.write_all(&data).await.unwrap();
                writer.close().await.unwrap();
                assert!(writer.write(b"x").await.is_err());
            };
            let read = reader.read_to_end(&mut received);
            futures_util::future::join(write, read).await.1.unwrap();
        });
        assert!(received == data);
    }

    #[test]
    fn dropping_at_any_point_is_safe() {
        for _ in 0..200 {
            let (mut reader, mut writer) = pipe();
            let mut context = Context::from_waker(Waker::noop());
            let mut buffer = [0; 16];
            {
                let read = pin!(reader.read(&mut buffer));
                assert!(read.poll(&mut context).is_pending());
            }
            // The read goes on without its future, so it isn't lost.
            block_on(writer.write_all(b"kept")).unwrap();
            assert_eq!(block_on(reader.read(&mut buffer)).unwrap(), 4);
            assert_eq!(&buffer[..4], b"kept");
            // Now drop the pipe itself while the kernel has a read.
            {
                let read = pin!(reader.read(&mut buffer));
                assert!(read.poll(&mut context).is_pending());
            }
            drop(reader);
        }
    }

    /// Windows cancels what a thread has started when it ends, but not if it is
    /// started in the way that this crate does it.
    #[test]
    fn threads_can_end_while_they_read_or_write() {
        let (mut reader, mut writer) = pipe();
        let started = std::thread::spawn(move || {
            let mut context = Context::from_waker(Waker::noop());
            assert!(pin!(reader.read(&mut [0])).poll(&mut context).is_pending());
            reader
        });
        let mut reader = started.join().unwrap();
        // More than the pipe holds, so the write can't be done yet either.
        let data = vec![7; 60_000];
        let sent = data.clone();
        let started = std::thread::spawn(move || {
            assert_eq!(block_on(writer.write(&sent)).unwrap(), sent.len());
            writer
        });
        let mut writer = started.join().unwrap();
        std::thread::sleep(Duration::from_millis(50));
        let mut received = vec![0; data.len()];
        block_on(reader.read_exact(&mut received)).unwrap();
        assert!(received == data);
        block_on(writer.flush()).unwrap();

        std::thread::spawn(move || reader.discard()).join().unwrap();
        block_on(writer.write_all(&big())).unwrap();
        block_on(writer.close()).unwrap();
    }

    #[test]
    fn dropped_writer_finishes_its_write() {
        let (mut reader, mut writer) = pipe();
        // More than the pipe holds, so the write can't be done yet.
        let data = vec![7; 60_000];
        assert_eq!(block_on(writer.write(&data)).unwrap(), data.len());
        drop(writer);
        let mut received = Vec::new();
        block_on(reader.read_to_end(&mut received)).unwrap();
        assert!(received == data);
    }
}

#[cfg(feature = "tokio")]
#[test]
fn tokio_traits() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let (mut reader, mut writer) = pipe();
    let data = big();
    let sent = data.clone();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let received = runtime.block_on(async {
        let write = tokio::spawn(async move {
            AsyncWriteExt::write_all(&mut writer, &sent).await.unwrap();
            writer.shutdown().await.unwrap();
        });
        let mut received = Vec::new();
        AsyncReadExt::read_to_end(&mut reader, &mut received)
            .await
            .unwrap();
        write.await.unwrap();
        received
    });
    assert!(received == data);
}
