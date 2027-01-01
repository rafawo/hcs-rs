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
use crate::json::{from_json, from_value, to_json, to_value};
use crate::schema::requests::service::{ModificationRequest, PropertyQuery, PropertyType};
use crate::schema::responses::service::ServiceProperties;

/// The property `kind`, or its default if there is none.
pub(crate) fn property<T: DeserializeOwned + Default>(kind: PropertyType) -> Result<T> {
    let query = PropertyQuery {
        property_types: vec![kind.clone()],
        ..PropertyQuery::default()
    };
    read(&kind, &service_properties(Some(&to_json(&query)))?)
}

/// Reads the property `kind`, for which the service returned `document`.
fn read<T: DeserializeOwned + Default>(kind: &PropertyType, document: &str) -> Result<T> {
    let what = format!("the service's {kind:?}");
    let first = |answer: ServiceProperties| match answer.properties.into_iter().next() {
        Some(property) => from_value(property, &what),
        None => Ok(T::default()),
    };
    from_json(document, &what)
        .and_then(first)
        .map_err(|error| match kind {
            // The document has the secrets of all containers on the host, and
            // errors get into logs. The message can quote a part of it.
            PropertyType::ContainerCredentialGuard => {
                unexpected("the credential guards of the host can't be read")
            }
            _ => error,
        })
}

/// Changes the property `kind`.
pub(crate) fn modify(kind: PropertyType, settings: &impl Serialize) -> Result<()> {
    let request = ModificationRequest {
        property_type: kind,
        settings: to_value(settings),
    };
    modify_service_settings(&to_json(&request)).map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::containers::credential_guard::CcgSystemInfo;

    #[test]
    fn errors_dont_show_the_secrets_of_containers() {
        // One that isn't hexadecimal, one in another place, and half a document.
        for guard in [
            r#"{"Cookie":"secret"}}]}]}"#,
            r#""secret"}]}]}"#,
            r#"{"Cookie":"secret""#,
        ] {
            let document = format!(r#"{{"Properties":[{{"Instances":[{{"CredentialGuard":{guard}"#);
            let kind = PropertyType::ContainerCredentialGuard;
            let error = read::<CcgSystemInfo>(&kind, &document).unwrap_err();
            assert!(!format!("{error:?}").contains("secret"), "{error:?}");
        }
    }
}
