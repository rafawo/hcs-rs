// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! The documents of the computestorage functions.

use crate::schema;
use crate::schema::utils::is_default;
use serde::{Deserialize, Serialize};

/// The layers under a layer.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct LayerData {
    /// The schema version of the document.
    #[serde(default, rename = "SchemaVersion", skip_serializing_if = "is_default")]
    pub schema_version: schema::Version,

    /// The parent layers, the topmost first.
    #[serde(default, rename = "Layers", skip_serializing_if = "is_default")]
    pub layers: Vec<schema::common::resources::Layer>,

    /// The file system filter that joins the layers, for
    /// `attach_overlay_filter`. Not in Microsoft's reference.
    #[serde(
        default,
        rename = "FilterType",
        skip_serializing_if = "Option::is_none"
    )]
    pub filter_type: Option<FileSystemFilterType>,
}

/// A filter that joins a container's layers. Not in Microsoft's reference.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Eq, Default)]
pub enum FileSystemFilterType {
    /// Union file system.
    #[default]
    UnionFS,
    /// Windows container isolation file system, the usual one.
    #[serde(rename = "WCIFS")]
    Wcifs,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}
