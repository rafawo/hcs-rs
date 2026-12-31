// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! What containers and VMs both do with their compute system.

use std::time::{Duration, Instant};

use serde::Serialize;
use winerror_rs::{Error, Result, codes};

use crate::computecore::{ComputeSystem, block_on_until};
use crate::json::{from_json, to_json, to_value};
use crate::schema::requests::ModifyRequestType;
use crate::schema::requests::system::{ModifySettingRequest, PropertyQuery, PropertyType};
use crate::schema::responses::system::{Properties, Statistics, SystemExitStatus};

/// What `system` used so far.
pub(crate) async fn statistics(system: &ComputeSystem) -> Result<Statistics> {
    let query = PropertyQuery {
        property_types: vec![PropertyType::Statistics],
        ..PropertyQuery::default()
    };
    let query = to_json(&query);
    let document = system.properties_async(Some(&query)).await?;
    let properties: Properties = from_json(&document, "the statistics")?;
    Ok(properties.statistics)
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

/// Stopping a system that has already stopped is fine.
pub(crate) fn stopping(result: Result<()>) -> Result<()> {
    match result {
        Err(error) if error.code() == codes::HCS_E_SYSTEM_ALREADY_STOPPED => Ok(()),
        result => result,
    }
}

/// Resolves when `system` stops.
pub(crate) async fn stopped(system: &ComputeSystem) -> Result<SystemExitStatus> {
    let document = system.wait_for_exit_async().await?;
    // A `Properties` document, on Windows Server 2019, has no status.
    Ok(serde_json::from_str(&document).unwrap_or_default())
}

/// Waits for `system` to stop, forever if `timeout` is `None`.
pub(crate) fn wait(system: &ComputeSystem, timeout: Option<Duration>) -> Result<SystemExitStatus> {
    let deadline = timeout.and_then(|timeout| Instant::now().checked_add(timeout));
    block_on_until(stopped(system), deadline)
        .unwrap_or_else(|| Err(Error::new(codes::HCS_E_OPERATION_TIMEOUT)))
}
