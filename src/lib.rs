// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Rust wrappers of the Windows Host Compute Service (HCS) and Host Compute
//! Network (HCN) APIs, and the typed JSON schema documents they take and
//! return.
//!
//! The API modules are Windows only. The `schema` and `netschema` modules,
//! behind the default `schema` feature, are portable, so documents can be
//! built and tested on any OS. Every error is a [`winerror_rs::Error`].

#[cfg(all(windows, feature = "cimfs"))]
pub mod cimfs;
#[cfg(windows)]
pub mod computecore;
#[cfg(windows)]
pub mod computenetwork;
#[cfg(windows)]
pub mod computestorage;
#[cfg(windows)]
mod dll;
mod error;
#[cfg(windows)]
mod ffi;
#[cfg(windows)]
pub mod handle;
#[cfg(windows)]
pub mod hypervdevicevirtualization;

#[cfg(all(windows, feature = "schema"))]
mod json;
#[cfg(windows)]
mod sync;

#[cfg(feature = "schema")]
pub mod netschema;

#[cfg(feature = "schema")]
pub mod schema;

#[cfg(all(windows, feature = "containers"))]
pub mod container;

#[cfg(all(windows, feature = "guest"))]
pub mod guest;

#[cfg(all(windows, feature = "sockets"))]
pub mod sockets;

#[cfg(all(windows, feature = "storage"))]
pub mod storage;

#[cfg(feature = "layers")]
pub mod layers;

#[cfg(all(windows, feature = "containers"))]
pub mod utility_vm;

#[cfg(all(windows, feature = "images"))]
pub mod wim;

/// The result of an HCS call. Errors are [`winerror_rs::Error`], which
/// carries the `HRESULT` and, where HCS returns one, the result document as
/// its detail.
pub type HcsResult<T> = winerror_rs::Result<T>;
