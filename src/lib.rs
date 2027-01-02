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
//! # Where to start
//!
//! - To run containers: `container`, with `utility_vm` for Hyper-V isolation
//!   and Linux containers (feature `containers`).
//! - To get images: `layers::LayerStore` (features `layers` and `pull`).
//! - To call HCS, HCN and the storage functions directly: `computecore`,
//!   `computenetwork` and `computestorage`, which need no feature.
//! - To write or read their documents: `schema` and `netschema`. They work on
//!   any OS (feature `schema`, on by default).
//! - To emulate a PCI device for a VM: `hypervdevicevirtualization`.
//!
//! The [README] has a table of the features. All of them are on in this
//! documentation.
//!
//! # What the modules have in common
//!
//! Every error is an [`Error`]. Its detail is what HCS or HCN said about it,
//! if they said anything, which `{error:#}` prints too. Its code can be
//! compared with those in [`codes`].
//!
//! Handles close on drop; `handle` has the ways to pass them to and from other
//! code. What HCS answers later blocks, and has an `*_async` form that can be
//! awaited with any runtime. Calls for networks, storage and layers only block.
//!
//! The Windows DLLs are loaded when they are first needed. A call that the
//! running Windows doesn't have fails with `ERROR_PROC_NOT_FOUND`, or
//! `ERROR_MOD_NOT_FOUND` if the whole DLL is missing.
//!
//! [README]: https://github.com/rafawo/hcs-rs#features

// On docs.rs, every item says which feature it needs.
#![cfg_attr(docsrs, feature(doc_cfg))]

#[cfg(windows)]
mod access_lists;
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
// Only Windows needs it, but its tests run anywhere.
#[cfg(any(windows, test))]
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

// What the signatures here use, so that a program can name it without a
// dependency of its own.
#[cfg(feature = "schema")]
pub use chrono;
#[cfg(feature = "schema")]
pub use serde_json;
pub use winerror_rs::{Error, HResult, Result, codes};
pub use winutils_rs::guid::Guid;

/// Compiles the README's examples.
#[cfg(all(doctest, windows, feature = "containers", feature = "pull"))]
#[doc = include_str!("../README.md")]
struct Readme;
