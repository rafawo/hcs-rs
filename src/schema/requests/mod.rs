// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! The documents of queries and changes.

pub mod guest;
pub mod service;
pub mod system;

use serde::{Deserialize, Serialize};

/// What to do with a setting.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub enum ModifyRequestType {
    /// Add it.
    #[default]
    Add,
    /// Remove it.
    Remove,
    /// Replace it.
    Update,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}
