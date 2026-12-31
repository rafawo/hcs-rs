// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Statistics of compute systems, and changing their limits while they run.

use serde::Serialize;
use winerror_rs::{Error, Result, codes};

use crate::computecore::ComputeSystem;
use crate::schema::requests::ModifyRequestType;
use crate::schema::requests::system::{ModifySettingRequest, PropertyQuery, PropertyType};
use crate::schema::responses::system::{Properties, Statistics};

/// What `system` used so far.
pub(crate) async fn statistics(system: &ComputeSystem) -> Result<Statistics> {
    let query = PropertyQuery {
        property_types: vec![PropertyType::Statistics],
        ..PropertyQuery::default()
    };
    let query = serde_json::to_string(&query).expect("PropertyQuery serializes");
    let document = system.properties_async(Some(&query)).await?;
    let properties: Properties = serde_json::from_str(&document)
        .map_err(|error| Error::with_detail(codes::E_FAIL, format!("{error} in {document}")))?;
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
        settings: serde_json::to_value(settings).expect("schema documents serialize"),
        ..ModifySettingRequest::default()
    };
    let request = serde_json::to_string(&request).expect("requests serialize");
    system.modify_async(&request).await
}
