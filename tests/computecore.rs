// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Calls that only read from the HCS service. They run on any Windows host
//! with the Containers or Hyper-V feature, including GitHub's Windows
//! runners.

#![cfg(windows)]

mod common;

use std::sync::mpsc;
use std::time::Duration;

use common::windows_build;
use hcs_rs::computecore::{self, ComputeSystem, EventKind, Operation, OperationType};
use winerror_rs::codes;

const CALLBACK_TIMEOUT: Duration = Duration::from_secs(60);

#[test]
fn service_properties() {
    let properties = computecore::service_properties(None).unwrap();
    println!("{properties}");
    assert!(properties.trim_start().starts_with('{'), "{properties}");
}

#[test]
fn bad_query_fails_with_detail() {
    let error = computecore::service_properties(Some("not json")).unwrap_err();
    println!("{error:?}");
    assert!(error.detail().is_some());
}

/// The functions that return an operation say what was wrong too.
#[test]
fn a_refused_call_fails_with_detail() {
    let error = ComputeSystem::enumerate(Some("not json")).unwrap_err();
    println!("{error:?}");
    assert!(error.detail().is_some());
}

#[test]
fn enumerate() {
    let systems = ComputeSystem::enumerate(None).unwrap();
    println!("{systems}");
    assert!(systems.trim_start().starts_with('['), "{systems}");
}

#[test]
fn open_missing_system() {
    let error = ComputeSystem::open("hcs-rs-test-no-such-system").unwrap_err();
    assert_eq!(error.code(), codes::HCS_E_SYSTEM_NOT_FOUND, "{error:?}");
}

#[test]
fn new_operation_has_no_id() {
    let operation = Operation::new().unwrap();
    assert_eq!(operation.id().unwrap(), None);
    assert_eq!(operation.operation_type().unwrap(), OperationType::None);
    assert!(operation.compute_system().unwrap().is_none());
}

#[test]
fn operation_can_be_reused_without_callback() {
    let operation = Operation::new().unwrap();
    for _ in 0..2 {
        ComputeSystem::enumerate_with(&operation, None).unwrap();
        operation.wait(Some(CALLBACK_TIMEOUT)).unwrap();
        assert_eq!(
            operation.operation_type().unwrap(),
            OperationType::Enumerate
        );
    }
}

/// Newer versions of Windows have more to say about a call that is over.
#[test]
fn a_call_that_is_over_cannot_be_cancelled() {
    let operation = Operation::new().unwrap();
    ComputeSystem::enumerate_with(&operation, None).unwrap();
    operation.wait(None).unwrap();
    let cancel = operation.cancel().unwrap_err();
    let properties = operation.properties(None).unwrap_err();
    println!("{cancel:?}, {properties:?}");
    let expected = if windows_build() < 26100 {
        [codes::E_NOTIMPL, codes::ERROR_PROC_NOT_FOUND]
    } else {
        [codes::E_INVALIDARG, codes::HCS_E_INVALID_STATE]
    };
    assert_eq!([cancel.code(), properties.code()], expected);
}

#[test]
fn completion_callback_gets_result() {
    let (sender, receiver) = mpsc::channel();
    let operation = Operation::with_completion(move |operation| {
        let _ = sender.send(operation.result());
    })
    .unwrap();
    ComputeSystem::enumerate_with(&operation, None).unwrap();
    let result = receiver.recv_timeout(CALLBACK_TIMEOUT).unwrap();
    assert!(result.unwrap().trim_start().starts_with('['));
}

/// HCS's own handle stays open until the callback is done with it.
#[test]
fn an_operation_is_dropped_while_its_callback_runs() {
    let (runs, running) = mpsc::channel();
    let (go_on, gone_on) = mpsc::channel::<()>();
    let (sender, receiver) = mpsc::channel();
    let operation = Operation::with_completion(move |operation| {
        runs.send(()).unwrap();
        gone_on.recv_timeout(CALLBACK_TIMEOUT).unwrap();
        sender.send((operation.id(), operation.result())).unwrap();
    })
    .unwrap();
    ComputeSystem::enumerate_with(&operation, None).unwrap();
    running.recv_timeout(CALLBACK_TIMEOUT).unwrap();
    let id = operation.id().unwrap();
    drop(operation);
    go_on.send(()).unwrap();
    let (same, result) = receiver.recv_timeout(CALLBACK_TIMEOUT).unwrap();
    assert_eq!(same.unwrap(), id);
    assert!(result.unwrap().trim_start().starts_with('['));
}

#[test]
fn dropping_a_running_operation_frees_its_callback() {
    let (sender, receiver) = mpsc::channel::<()>();
    let operation = Operation::with_completion(move |_| drop(sender)).unwrap();
    ComputeSystem::enumerate_with(&operation, None).unwrap();
    drop(operation);
    // HCS doesn't call it any more, unless it just did.
    assert_eq!(
        receiver.recv_timeout(CALLBACK_TIMEOUT),
        Err(mpsc::RecvTimeoutError::Disconnected)
    );
}

#[test]
fn operation_with_callback_starts_once() {
    let operation = Operation::with_completion(|_| {}).unwrap();
    ComputeSystem::enumerate_with(&operation, None).unwrap();
    let error = ComputeSystem::enumerate_with(&operation, None).unwrap_err();
    assert_eq!(error.code(), codes::HCS_E_OPERATION_ALREADY_STARTED);
}

#[test]
fn unused_operation_with_callback_frees_it() {
    let (sender, receiver) = mpsc::channel::<()>();
    let operation = Operation::with_completion(move |_| drop(sender)).unwrap();
    drop(operation);
    // The callback and its sender were freed without running.
    assert_eq!(
        receiver.recv_timeout(CALLBACK_TIMEOUT),
        Err(mpsc::RecvTimeoutError::Disconnected)
    );
}

/// What a call was given stays open until its operation is gone, whatever the
/// caller does with the original.
#[test]
fn an_operation_keeps_a_copy_of_its_socket() {
    use std::io::{ErrorKind, Read};
    use std::net::{TcpListener, TcpStream};
    use std::os::windows::io::AsSocket;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let near = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let (mut far, _) = listener.accept().unwrap();
    far.set_read_timeout(Some(Duration::from_millis(200)))
        .unwrap();
    let operation = Operation::new().unwrap();
    let uri = computecore::LIVE_MIGRATION_SOCKET;
    match operation.add_socket(uri, near.as_socket()) {
        // Windows Server 2022 can't do this.
        Err(error) if error.code() == codes::ERROR_PROC_NOT_FOUND => return,
        added => added.unwrap(),
    }
    drop(near);
    let waited = far.read(&mut [0]).unwrap_err();
    assert_eq!(waited.kind(), ErrorKind::TimedOut, "{waited:?}");
    drop(operation);
    assert_eq!(far.read(&mut [0]).unwrap(), 0);
}

#[test]
fn notifications_report_completion() {
    for progress in [false, true] {
        let (sender, receiver) = mpsc::channel();
        let operation = Operation::with_notifications(progress, move |operation, event| {
            println!("{event:?}");
            if event.kind() == EventKind::OperationCallback {
                let same = event.operation() == Some(operation.as_raw());
                let _ = sender.send((same, operation.result()));
            } else {
                assert!(progress);
                assert_eq!(event.kind(), EventKind::OperationProgress);
            }
        });
        if common::windows_build() < 26100 {
            let error = operation.unwrap_err();
            assert_eq!(error.code(), codes::ERROR_PROC_NOT_FOUND);
            continue;
        }
        let operation = operation.unwrap();
        ComputeSystem::enumerate_with(&operation, None).unwrap();
        let (same, result) = receiver.recv_timeout(CALLBACK_TIMEOUT).unwrap();
        assert!(same);
        assert!(result.unwrap().trim_start().starts_with('['));
        // The completion event freed the callback, and its sender with it.
        assert_eq!(
            receiver.recv_timeout(CALLBACK_TIMEOUT),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
    }
}

#[test]
fn raw_handle_round_trip() {
    let operation = Operation::new().unwrap();
    let raw = operation.into_raw();
    // SAFETY: `raw` came from `into_raw` and nothing else owns it.
    let operation = unsafe { Operation::from_raw(raw) };
    assert_eq!(operation.as_raw(), raw);
    {
        // SAFETY: `operation` keeps the handle open for the view's life.
        let view = unsafe { Operation::borrow_raw(raw) };
        assert_eq!(view.operation_type().unwrap(), OperationType::None);
    }
    // The view didn't close the handle.
    assert_eq!(operation.operation_type().unwrap(), OperationType::None);
}

/// Windows has these functions, but they don't do anything yet.
#[test]
fn namespaces_are_not_implemented() {
    let missing = [
        ComputeSystem::create_in_namespace("hcs-rs", "hcs-rs-test", "{}").map(drop),
        ComputeSystem::open_in_namespace("hcs-rs", "hcs-rs-test").map(drop),
        ComputeSystem::enumerate_in_namespace("hcs-rs", None).map(drop),
    ];
    for result in missing {
        assert_eq!(result.unwrap_err().code(), codes::E_NOTIMPL);
    }
}

#[test]
fn creates_state_files() {
    let folder = std::env::temp_dir();
    let path = |name: &str| folder.join(format!("hcs-rs-test-{}.{name}", std::process::id()));
    let (guest, runtime) = (path("vmgs"), path("vmrs"));
    // They replace a file that is there.
    for _ in 0..2 {
        computecore::create_empty_guest_state_file(&guest).unwrap();
        computecore::create_empty_runtime_state_file(&runtime).unwrap();
    }
    for file in [guest, runtime] {
        assert!(std::fs::metadata(&file).unwrap().len() > 0);
        std::fs::remove_file(file).unwrap();
    }
}

#[test]
fn processor_compatibility_of_missing_file() {
    let path = std::env::temp_dir().join("hcs-rs-test-no-such.vmrs");
    let error = computecore::processor_compatibility_from_saved_state(&path).unwrap_err();
    assert_eq!(error.code(), codes::ERROR_FILE_NOT_FOUND, "{error:?}");
}
