// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Who can use Hyper-V sockets.
use crate::Guid;
use crate::schema::utils::is_default;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Who can use one service of a compute system.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct HvSocketServiceConfig {
    /// Who on the host can listen on the service, as a security descriptor in
    /// SDDL. Without it,
    /// [`HvSocketSystemConfig::default_bind_security_descriptor`] counts.
    #[serde(rename = "BindSecurityDescriptor", skip_serializing_if = "is_default")]
    pub bind_security_descriptor: Option<String>,

    /// Who on the host can connect to the service, as a security descriptor in
    /// SDDL. Without it,
    /// [`HvSocketSystemConfig::default_connect_security_descriptor`] counts.
    #[serde(
        rename = "ConnectSecurityDescriptor",
        skip_serializing_if = "is_default"
    )]
    pub connect_security_descriptor: Option<String>,

    /// Whether programs on the host can listen for every VM at once on this
    /// service. Who can do so is in the registry, under
    /// `HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Virtualization\HvSocket\WildcardDescriptors`.
    #[serde(rename = "AllowWildcardBinds", skip_serializing_if = "is_default")]
    pub allow_wildcard_binds: bool,

    /// Refuses new connections and ends the existing ones. Not in Microsoft's
    /// reference.
    #[serde(rename = "Disabled", skip_serializing_if = "is_default")]
    pub disabled: Option<bool>,
}

/// Who can use the Hyper-V sockets of a compute system.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct HvSocketSystemConfig {
    /// Who on the host can listen on services that aren't in `service_table`,
    /// as a security descriptor in SDDL. It doesn't count for programs that
    /// listen for every VM at once.
    #[serde(
        rename = "DefaultBindSecurityDescriptor",
        skip_serializing_if = "is_default"
    )]
    pub default_bind_security_descriptor: Option<String>,

    /// Who on the host can connect to services that aren't in `service_table`,
    /// as a security descriptor in SDDL.
    #[serde(
        rename = "DefaultConnectSecurityDescriptor",
        skip_serializing_if = "is_default"
    )]
    pub default_connect_security_descriptor: Option<String>,

    /// The services with settings of their own, by their IDs.
    #[serde(rename = "ServiceTable", skip_serializing_if = "is_default")]
    pub service_table: BTreeMap<Guid, HvSocketServiceConfig>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hvsocket_service_config() {
        assert_eq!(
            &serde_json::to_string(&HvSocketServiceConfig {
                bind_security_descriptor: None,
                connect_security_descriptor: None,
                allow_wildcard_binds: true,
                ..HvSocketServiceConfig::default()
            })
            .unwrap(),
            r#"{"AllowWildcardBinds":true}"#
        );
    }

    #[test]
    fn hvsocket_service_config_with_strings() {
        assert_eq!(
            &serde_json::to_string(&HvSocketServiceConfig {
                bind_security_descriptor: Some(String::from("SomeBindSecurityDescriptor")),
                connect_security_descriptor: Some(String::from("SomeConnectSecurityDescriptor")),
                allow_wildcard_binds: true,
                ..HvSocketServiceConfig::default()
            })
            .unwrap(),
            r#"{"BindSecurityDescriptor":"SomeBindSecurityDescriptor","ConnectSecurityDescriptor":"SomeConnectSecurityDescriptor","AllowWildcardBinds":true}"#
        );
    }

    #[test]
    fn hvsocket_system_config() {
        assert_eq!(
            &serde_json::to_string(&HvSocketSystemConfig {
                default_bind_security_descriptor: None,
                default_connect_security_descriptor: None,
                service_table: BTreeMap::new(),
            })
            .unwrap(),
            r#"{}"#
        );
    }

    #[test]
    fn hvsocket_system_config_with_services() {
        let service = "db20fa3e-c476-447f-94a5-51b8322c4c4f";
        let config = HvSocketSystemConfig {
            default_bind_security_descriptor: Some("D:P".to_owned()),
            service_table: BTreeMap::from([
                (
                    Guid::NIL,
                    HvSocketServiceConfig {
                        allow_wildcard_binds: true,
                        ..HvSocketServiceConfig::default()
                    },
                ),
                (service.parse().unwrap(), HvSocketServiceConfig::default()),
            ]),
            ..HvSocketSystemConfig::default()
        };
        let document = serde_json::json!({
            "DefaultBindSecurityDescriptor": "D:P",
            "ServiceTable": {
                "00000000-0000-0000-0000-000000000000": { "AllowWildcardBinds": true },
                service: {},
            },
        });
        assert_eq!(serde_json::to_value(&config).unwrap(), document);
        assert_eq!(
            serde_json::from_value::<HvSocketSystemConfig>(document).unwrap(),
            config
        );
    }
}
