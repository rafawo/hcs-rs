// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! What containers and VMs both do with their compute system.

use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use windows_sys::Win32::System::Rpc::{
    RPC_S_CALL_FAILED, RPC_S_CALL_FAILED_DNE, RPC_S_SERVER_UNAVAILABLE,
};
use winerror_rs::{Error, HResult, Result, codes};

#[cfg(feature = "sockets")]
use crate::Guid;
use crate::computecore::{ComputeSystem, Operation, block_on_until, on_pool, run_blocking, sleep};
use crate::error::unexpected;
use crate::json::{from_json, to_json, to_value};
use crate::schema::requests::ModifyRequestType;
use crate::schema::requests::system::{ModifySettingRequest, PropertyQuery, PropertyType};
use crate::schema::responses::system::{
    NotificationType, ProcessDetails, Properties, Statistics, SystemExitStatus,
};
use crate::sync::race;

/// The property `kind` of `system`, or its basic ones.
pub(crate) async fn properties(
    system: &ComputeSystem,
    kind: Option<PropertyType>,
) -> Result<Properties> {
    let query = kind.map(|kind| {
        to_json(&PropertyQuery {
            property_types: vec![kind],
            ..PropertyQuery::default()
        })
    });
    let document = system.properties_async(query.as_deref()).await?;
    from_json(&document, "the properties")
}

/// The ID that Hyper-V sockets have for the VM `system`.
#[cfg(feature = "sockets")]
pub(crate) async fn runtime_id(system: &ComputeSystem) -> Result<Guid> {
    let properties = properties(system, None).await?;
    properties
        .runtime_id
        .ok_or_else(|| unexpected("Windows returned no ID for the VM's sockets"))
}

/// What `system` used so far.
pub(crate) async fn statistics(system: &ComputeSystem) -> Result<Statistics> {
    let properties = properties(system, Some(PropertyType::Statistics)).await?;
    properties
        .statistics
        .ok_or_else(|| unexpected("Windows returned no statistics"))
}

/// The processes in the container `system`.
pub(crate) async fn processes(system: &ComputeSystem) -> Result<Vec<ProcessDetails>> {
    let properties = properties(system, Some(PropertyType::ProcessList)).await?;
    Ok(properties.process_list)
}

/// Changes a setting of a running system.
pub(crate) async fn update(
    system: &ComputeSystem,
    path: &str,
    settings: &impl Serialize,
) -> Result<()> {
    let request = ModifySettingRequest {
        resource_path: path.to_owned(),
        request_type: ModifyRequestType::Update,
        settings: to_value(settings),
        ..ModifySettingRequest::default()
    };
    let request = to_json(&request);
    system.modify_async(&request).await
}

/// Removes a setting of a running system.
pub(crate) async fn remove(system: &ComputeSystem, path: &str) -> Result<()> {
    let request = ModifySettingRequest {
        resource_path: path.to_owned(),
        request_type: ModifyRequestType::Remove,
        ..ModifySettingRequest::default()
    };
    let request = to_json(&request);
    system.modify_async(&request).await
}

/// Stopping a system that has already stopped is fine. Windows Server 2022
/// doesn't find it any more, except for the program that stopped it.
pub(crate) fn stopping(result: Result<()>) -> Result<()> {
    let gone = [
        codes::HCS_E_SYSTEM_ALREADY_STOPPED,
        codes::HCS_E_SYSTEM_NOT_FOUND,
    ];
    match result {
        Err(error) if gone.contains(&error.code()) => Ok(()),
        result => result,
    }
}

/// Asks `system` to shut down. HCS only completes the call when the system has
/// stopped, so nothing waits for that here. The shutdown goes on without it.
///
/// For a container without a VM, HCS doesn't even return from the call before
/// the container's programs are done. So another thread makes it, and this waits
/// a moment for an error, such as that the container was never started.
pub(crate) async fn shutdown(system: &Arc<ComputeSystem>) -> Result<()> {
    // Afterwards, Windows Server 2019 may not say that it has stopped.
    stopping(system.watch_exit())?;
    let system = Arc::clone(system);
    let asked = on_pool(move || system.shutdown_with(&Operation::new()?, None));
    let moment = async {
        sleep(Duration::from_millis(100)).await;
        Ok(())
    };
    stopping(race(asked, moment).await)
}

/// Resolves when `system` stops.
pub(crate) async fn stopped(system: &ComputeSystem) -> Result<SystemExitStatus> {
    exit_status(&system.wait_for_exit_async().await?)
}

/// Waits for `system` to stop, forever if `timeout` is `None`.
pub(crate) fn wait(system: &ComputeSystem, timeout: Option<Duration>) -> Result<SystemExitStatus> {
    within(timeout, stopped(system))
}

/// Waits for `system` to stop by itself, but not for long.
pub(crate) async fn let_it_stop(system: &ComputeSystem) {
    /// On busy machines, a container stopped 20 ms after its last process had
    /// ended, at most.
    const LIMIT: Duration = Duration::from_millis(500);
    let stopped = async {
        if system.watch_exit().is_ok() {
            let _ = stopped(system).await;
        }
    };
    race(stopped, sleep(LIMIT)).await;
}

/// Stops `system` at once, and resolves when it has stopped.
pub(crate) async fn stop(system: &ComputeSystem) -> Result<()> {
    // Afterwards, Windows Server 2019 may not say that it has.
    stopping(system.watch_exit())?;
    stopping(system.terminate_async(None).await)?;
    stopped(system).await.map(drop)
}

/// Opens the system `id` again if `error` says that the service of HCS has ended
/// since its handle was opened, which nothing works with any more. `None` if the
/// system is gone. Any other error comes back.
pub(crate) async fn reopen(id: &str, error: Error) -> Result<Option<ComputeSystem>> {
    let disconnected = [
        codes::HCS_E_SERVICE_DISCONNECT,
        HResult::from_win32(RPC_S_SERVER_UNAVAILABLE as u32),
        HResult::from_win32(RPC_S_CALL_FAILED as u32),
        HResult::from_win32(RPC_S_CALL_FAILED_DNE as u32),
    ];
    if !disconnected.contains(&error.code()) {
        return Err(error);
    }
    let id = id.to_owned();
    // This starts the service again.
    match run_blocking(move || ComputeSystem::open(&id)).await {
        Ok(system) => Ok(Some(system)),
        Err(gone) if gone.code() == codes::HCS_E_SYSTEM_NOT_FOUND => Ok(None),
        Err(_) => Err(error),
    }
}

/// Waits for `future`, but for `timeout` at most.
pub(crate) fn within<T>(
    timeout: Option<Duration>,
    future: impl Future<Output = Result<T>>,
) -> Result<T> {
    let deadline = timeout.and_then(|timeout| Instant::now().checked_add(timeout));
    block_on_until(future, deadline)
        .unwrap_or_else(|| Err(Error::new(codes::HCS_E_OPERATION_TIMEOUT)))
}

/// How a system ended, from the document of its exit event.
fn exit_status(document: &str) -> Result<SystemExitStatus> {
    /// What tells a crash from a clean exit.
    #[derive(Default, Deserialize)]
    #[serde(default)]
    struct Essentials {
        #[serde(rename = "Status")]
        status: i32,
        #[serde(rename = "ExitType")]
        exit_type: NotificationType,
    }
    let mut status = match document {
        // Windows Server 2019 doesn't always have one.
        "" => SystemExitStatus::default(),
        // A detail that can't be read must not hide the rest.
        document => serde_json::from_str(document).or_else(|_| {
            let essentials: Essentials = from_json(document, "the exit status")?;
            Ok::<_, Error>(SystemExitStatus {
                status: essentials.status,
                exit_type: essentials.exit_type,
                ..SystemExitStatus::default()
            })
        })?,
    };
    if status.exit_type == NotificationType::None {
        // It did stop.
        status.exit_type = NotificationType::Unknown;
    }
    Ok(status)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_crash_is_never_a_clean_exit() {
        let crashed = codes::HCS_E_UNEXPECTED_EXIT.0;
        for details in ["", r#","Attribution":null"#, r#","Attribution":[7]"#] {
            let document =
                format!(r#"{{"Status":{crashed},"ExitType":"UnexpectedExit"{details}}}"#);
            let status = exit_status(&document).unwrap();
            assert_eq!(status.status, crashed);
            assert_eq!(status.exit_type, NotificationType::UnexpectedExit);
        }
        // No document, one of an older Windows, and the system's properties.
        for document in ["", r#"{"Status":0}"#, r#"{"Id":"x","State":"Stopped"}"#] {
            let status = exit_status(document).unwrap();
            assert_eq!(status.exit_type, NotificationType::Unknown, "{document}");
        }
        assert!(exit_status("stopped").is_err());
    }
}
