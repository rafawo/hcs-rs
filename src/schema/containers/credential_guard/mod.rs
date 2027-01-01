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

/// How a container reaches its credential guard.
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
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct CcgState {
    /// The secret that proves who the container is.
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

/// The Hyper-V socket of a credential guard.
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
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct CcgSystemInfo {
    /// Each of them.
    #[serde(rename = "Instances")]
    pub instances: Vec<CcgInstance>,
}

/// Adds a credential guard.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct CcgAddInstanceRequest {
    /// An ID for it, usually the container's.
    #[serde(rename = "Id", default)]
    pub id: String,

    /// The credential specification, a JSON document in a string.
    // It can't be missing: that's how `CcgModifyOperation` tells this from a
    // `CcgRemoveInstanceRequest`.
    #[serde(rename = "CredentialSpec")]
    pub credential_spec: String,

    /// How the container will reach it.
    #[serde(rename = "Transport", default)]
    pub transport: CcgTransport,
}

/// Removes a credential guard.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct CcgRemoveInstanceRequest {
    /// The ID it was added with.
    #[serde(rename = "Id")]
    pub id: String,
}

/// What a [`CcgOperationRequest`] does.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub enum CcgModifyOperationType {
    /// Adds a credential guard.
    #[default]
    AddInstance,
    /// Removes a credential guard.
    RemoveInstance,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

impl std::default::Default for CcgModifyOperation {
    fn default() -> Self {
        CcgModifyOperation::AddInstance(CcgAddInstanceRequest::default())
    }
}

/// The details of a [`CcgOperationRequest`].
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(untagged)]
pub enum CcgModifyOperation {
    /// The credential guard to add.
    AddInstance(CcgAddInstanceRequest),
    /// The credential guard to remove.
    RemoveInstance(CcgRemoveInstanceRequest),
}

/// Adds or removes a credential guard, as the settings of a
/// [`ModificationRequest`](crate::schema::requests::service::ModificationRequest).
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct CcgOperationRequest {
    /// What to do.
    #[serde(rename = "Operation")]
    pub operation: CcgModifyOperationType,

    /// The matching details.
    #[serde(rename = "OperationDetails")]
    pub operation_details: CcgModifyOperation,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ccg_state() {
        assert_eq!(
            &serde_json::to_string(&CcgState {
                cookie: vec![
                    0x01, 0x00, 0x00, 0x00, 0x5B, 0x00, 0x0A, 0x00, 0x8A, 0xEC, 0xE8, 0x0E, 0x37,
                    0x30, 0xCA, 0x44, 0x84, 0x05, 0xFC, 0x42, 0x56, 0x7C, 0xED, 0xC4
                ],
                rpc_endpoint: String::from("rpc_endpoint"),
                transport: CcgTransport::LRPC,
                credential_spec: String::from("some_spec"),
            })
            .unwrap(),
            r#"{"Cookie":"010000005b000a008aece80e3730ca448405fc42567cedc4","RpcEndpoint":"rpc_endpoint","Transport":"LRPC","CredentialSpec":"some_spec"}"#
        )
    }

    #[test]
    fn ccg_request() {
        assert_eq!(
            &serde_json::to_string(&CcgOperationRequest {
                operation: CcgModifyOperationType::RemoveInstance,
                operation_details: CcgModifyOperation::RemoveInstance(CcgRemoveInstanceRequest {
                    id: String::from("some ID"),
                }),
            })
            .unwrap(),
            r#"{"Operation":"RemoveInstance","OperationDetails":{"Id":"some ID"}}"#
        );
    }
}
