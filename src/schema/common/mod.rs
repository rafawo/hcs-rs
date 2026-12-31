// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! What containers and VMs both have.

/// Storage limits and layers.
pub mod resources {
    use crate::Guid;
    use crate::schema::utils::is_default;
    use serde::{Deserialize, Serialize};

    /// Limits on how fast storage is read and written. 0 is no limit.
    #[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
    #[serde(default)]
    pub struct StorageQoS {
        /// The most operations per second.
        #[serde(rename = "IopsMaximum")]
        pub iops_maximum: u64,

        /// The most bytes per second.
        #[serde(rename = "BandwidthMaximum")]
        pub bandwidth_maximum: u64,
    }

    /// How the host caches a layer's files.
    #[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
    #[non_exhaustive]
    pub enum CacheMode {
        /// The default, which is usually `Enabled`.
        #[default]
        Unspecified,
        /// It doesn't.
        Disabled,
        /// In the memory of the host, which is the usual way.
        Enabled,
        /// In the private memory of the VM.
        Private,
        /// In the private memory of the VM, but others can read it.
        PrivateAllowSharing,
        /// A name that this version of the crate doesn't know.
        #[serde(untagged)]
        Other(String),
    }

    /// What a path names.
    #[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
    #[non_exhaustive]
    pub enum PathType {
        /// A path on the machine that reads it.
        #[default]
        AbsolutePath,
        /// The name of a VM's virtual SMB share.
        VirtualSmbShareName,
        /// A name that this version of the crate doesn't know.
        #[serde(untagged)]
        Other(String),
    }

    /// A read-only layer of a container's file system.
    #[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
    #[serde(default)]
    pub struct Layer {
        /// The ID of the layer, which the computestorage functions derive
        /// from its folder's name.
        #[serde(rename = "Id")]
        pub id: Guid,

        /// The folder of the layer.
        #[serde(rename = "Path")]
        pub path: String,

        /// What `path` names.
        #[serde(rename = "PathType")]
        pub path_type: PathType,

        /// How the host caches the layer's files.
        #[serde(rename = "Cache", skip_serializing_if = "is_default")]
        pub cache: Option<CacheMode>,
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn storage_qos() {
            assert_eq!(
                &serde_json::to_string(&StorageQoS {
                    iops_maximum: 123,
                    bandwidth_maximum: 456
                })
                .unwrap(),
                r#"{"IopsMaximum":123,"BandwidthMaximum":456}"#
            );
        }

        #[test]
        fn cache_mode() {
            assert_eq!(
                &serde_json::to_string(&CacheMode::Disabled).unwrap(),
                r#""Disabled""#
            );
            assert_eq!(
                &serde_json::to_string(&CacheMode::Enabled).unwrap(),
                r#""Enabled""#
            );
            assert_eq!(
                &serde_json::to_string(&CacheMode::Private).unwrap(),
                r#""Private""#
            );
            assert_eq!(
                &serde_json::to_string(&CacheMode::PrivateAllowSharing).unwrap(),
                r#""PrivateAllowSharing""#
            );
        }

        #[test]
        fn path_type() {
            assert_eq!(
                &serde_json::to_string(&PathType::AbsolutePath).unwrap(),
                r#""AbsolutePath""#
            );
            assert_eq!(
                &serde_json::to_string(&PathType::VirtualSmbShareName).unwrap(),
                r#""VirtualSmbShareName""#
            );
        }

        #[test]
        fn layer() {
            assert_eq!(
                &serde_json::to_string(&Layer {
                    id: Guid::NIL,
                    path: String::from("some\\path"),
                    path_type: PathType::AbsolutePath,
                    cache: None,
                })
                .unwrap(),
                r#"{"Id":"00000000-0000-0000-0000-000000000000","Path":"some\\path","PathType":"AbsolutePath"}"#
            );
            assert_eq!(
                &serde_json::to_string(&Layer {
                    id: Guid::NIL,
                    path: String::from("some\\path"),
                    path_type: PathType::VirtualSmbShareName,
                    cache: Some(CacheMode::Enabled),
                })
                .unwrap(),
                r#"{"Id":"00000000-0000-0000-0000-000000000000","Path":"some\\path","PathType":"VirtualSmbShareName","Cache":"Enabled"}"#
            );
        }
    }
}
