// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! The properties and settings of the HCS service itself.

use serde::Serialize;
use serde::de::DeserializeOwned;
use winerror_rs::Result;

use crate::computecore::{modify_service_settings, service_properties};
use crate::error::unexpected;
use crate::json::{from_json, to_json, to_value};
use crate::schema::requests::service::{ModificationRequest, PropertyQuery, PropertyType};
use crate::schema::responses::service::ServiceProperties;

/// The property `kind`, or its default if there is none.
pub(crate) fn property<T: DeserializeOwned + Default>(kind: PropertyType) -> Result<T> {
    let query = PropertyQuery {
        property_types: vec![kind],
        ..PropertyQuery::default()
    };
    let document = service_properties(Some(&to_json(&query)))?;
    let properties: ServiceProperties = from_json(&document, "the service's properties")?;
    let Some(property) = properties.properties.into_iter().next() else {
        return Ok(T::default());
    };
    serde_json::from_value(property)
        .map_err(|error| unexpected(format!("a property can't be read: {error}: {document}")))
}

/// Changes the property `kind`.
pub(crate) fn modify(kind: PropertyType, settings: &impl Serialize) -> Result<()> {
    let request = ModificationRequest {
        property_type: kind,
        settings: to_value(settings),
    };
    modify_service_settings(&to_json(&request)).map(drop)
}
