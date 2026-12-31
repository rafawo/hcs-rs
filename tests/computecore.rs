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

use std::sync::mpsc;
use std::time::Duration;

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
    assert!(error.code().is_err());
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
    assert!(receiver.recv_timeout(Duration::from_secs(1)).is_err());
}

#[test]
fn notifications_report_completion() {
    let (sender, receiver) = mpsc::channel();
    let operation = Operation::with_notifications(false, move |event| {
        let _ = sender.send(event.kind());
    })
    .unwrap();
    ComputeSystem::enumerate_with(&operation, None).unwrap();
    let kind = receiver.recv_timeout(CALLBACK_TIMEOUT).unwrap();
    assert_eq!(kind, EventKind::OperationCallback);
    // The completion event freed the callback, and its sender with it.
    assert_eq!(
        receiver.recv_timeout(CALLBACK_TIMEOUT),
        Err(mpsc::RecvTimeoutError::Disconnected)
    );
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

#[test]
fn processor_compatibility_of_missing_file() {
    let path = std::env::temp_dir().join("hcs-rs-test-no-such.vmrs");
    assert!(computecore::processor_compatibility_from_saved_state(&path).is_err());
}
