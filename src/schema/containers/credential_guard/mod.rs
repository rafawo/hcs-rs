// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Credentials that a container gets from its host, for group managed service
//! accounts (gMSA).

use crate::Guid;
use crate::schema;
use crate::schema::utils::is_default;
use serde::{Deserialize, Serialize};
use std::fmt;

/// How a container reaches its credential guard.
#[doc(alias = "ContainerCredentialGuardTransport")]
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub enum CcgTransport {
    /// With local procedure calls, for a container that shares the host's
    /// kernel.
    #[default]
    LRPC,
    /// Over a Hyper-V socket, for a container in a VM.
    HvSocket,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// A container's credential guard, which the service returned when the
/// instance was added.
#[doc(alias = "ContainerCredentialGuardState")]
#[derive(Default, Deserialize, Serialize, Clone, PartialEq)]
#[serde(default)]
pub struct CcgState {
    /// The secret that proves who the container is. `Debug` leaves it out.
    #[serde(rename = "Cookie", with = "crate::schema::utils::hex_text")]
    pub cookie: Vec<u8>,

    /// The name of the endpoint that the container connects to.
    #[serde(rename = "RpcEndpoint")]
    pub rpc_endpoint: String,

    /// How the container reaches the endpoint.
    #[serde(rename = "Transport")]
    pub transport: CcgTransport,

    /// The credential specification, a JSON document in a string.
    #[serde(rename = "CredentialSpec")]
    pub credential_spec: String,
}

/// Debug output gets into logs, where the cookie mustn't be.
impl fmt::Debug for CcgState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CcgState")
            .field("rpc_endpoint", &self.rpc_endpoint)
            .field("transport", &self.transport)
            .field("credential_spec", &self.credential_spec)
            .finish_non_exhaustive()
    }
}

/// The Hyper-V socket of a credential guard.
#[doc(alias = "ContainerCredentialGuardHvSocketServiceConfig")]
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct CcgHvSocketServiceConfig {
    /// The service ID that the container connects to.
    #[serde(rename = "ServiceId")]
    pub service_id: Guid,

    /// Who can use the service.
    #[serde(rename = "ServiceConfig", skip_serializing_if = "is_default")]
    pub service_config: Option<schema::hvsocket::HvSocketServiceConfig>,
}

/// A credential guard that runs on the host.
#[doc(alias = "ContainerCredentialGuardInstance")]
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct CcgInstance {
    /// The ID it was added with, usually the container's.
    #[serde(rename = "Id")]
    pub id: String,

    /// What the container needs to know of it.
    #[serde(rename = "CredentialGuard")]
    pub credential_guard: CcgState,

    /// Its socket, if the container is in a VM.
    #[serde(rename = "HvSocketConfig", skip_serializing_if = "is_default")]
    pub hvsocket_config: Option<CcgHvSocketServiceConfig>,
}

/// The credential guards on the host.
#[doc(alias = "ContainerCredentialGuardSystemInfo")]
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct CcgSystemInfo {
    /// Each of them.
    #[serde(rename = "Instances")]
    pub instances: Vec<CcgInstance>,
}

/// Adds a credential guard.
#[doc(alias = "ContainerCredentialGuardAddInstanceRequest")]
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct CcgAddInstanceRequest {
    /// An ID for it, usually the container's.
    #[serde(rename = "Id")]
    pub id: String,

    /// The credential specification, a JSON document in a string.
    #[serde(rename = "CredentialSpec")]
    pub credential_spec: String,

    /// How the container will reach it.
    #[serde(rename = "Transport")]
    pub transport: CcgTransport,
}

/// Removes a credential guard.
#[doc(alias = "ContainerCredentialGuardRemoveInstanceRequest")]
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct CcgRemoveInstanceRequest {
    /// The ID it was added with.
    #[serde(rename = "Id")]
    pub id: String,
}

/// Adds or removes a credential guard, as the settings of a
/// [`ModificationRequest`](crate::schema::requests::service::ModificationRequest).
#[doc(alias = "ContainerCredentialGuardModifyOperation")]
#[doc(alias = "ContainerCredentialGuardOperationRequest")]
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(tag = "Operation", content = "OperationDetails")]
#[non_exhaustive]
pub enum CcgOperationRequest {
    /// Adds a credential guard.
    AddInstance(CcgAddInstanceRequest),
    /// Removes a credential guard.
    RemoveInstance(CcgRemoveInstanceRequest),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ccg_state() {
        let state = CcgState {
            cookie: vec![
                0x01, 0x00, 0x00, 0x00, 0x5B, 0x00, 0x0A, 0x00, 0x8A, 0xEC, 0xE8, 0x0E, 0x37, 0x30,
                0xCA, 0x44, 0x84, 0x05, 0xFC, 0x42, 0x56, 0x7C, 0xED, 0xC4,
            ],
            rpc_endpoint: String::from("rpc_endpoint"),
            transport: CcgTransport::LRPC,
            credential_spec: String::from("some_spec"),
        };
        assert_eq!(
            serde_json::to_string(&state).unwrap(),
            r#"{"Cookie":"010000005b000a008aece80e3730ca448405fc42567cedc4","RpcEndpoint":"rpc_endpoint","Transport":"LRPC","CredentialSpec":"some_spec"}"#
        );
        assert_eq!(
            format!("{state:?}"),
            r#"CcgState { rpc_endpoint: "rpc_endpoint", transport: LRPC, credential_spec: "some_spec", .. }"#
        );
    }

    #[test]
    fn an_operation_is_written_with_its_details() {
        for (request, text) in [
            (
                CcgOperationRequest::AddInstance(CcgAddInstanceRequest {
                    id: "c1".to_owned(),
                    credential_spec: "{}".to_owned(),
                    transport: CcgTransport::HvSocket,
                }),
                r#"{"Operation":"AddInstance","OperationDetails":{"Id":"c1","CredentialSpec":"{}","Transport":"HvSocket"}}"#,
            ),
            (
                CcgOperationRequest::RemoveInstance(CcgRemoveInstanceRequest {
                    id: "c1".to_owned(),
                }),
                r#"{"Operation":"RemoveInstance","OperationDetails":{"Id":"c1"}}"#,
            ),
        ] {
            assert_eq!(serde_json::to_string(&request).unwrap(), text);
            assert_eq!(
                serde_json::from_str::<CcgOperationRequest>(text).unwrap(),
                request
            );
        }
    }

    #[test]
    fn an_unknown_operation_is_an_error() {
        let text = r#"{"Operation":"RenewInstance","OperationDetails":{"Id":"c1"}}"#;
        assert!(serde_json::from_str::<CcgOperationRequest>(text).is_err());
    }
}
