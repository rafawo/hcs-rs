// Copyright (c) 2019-2020 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.
// Temporary: this module still uses the hand-written bindings and is
// rewritten on windows-sys, with documented unsafe blocks, before 0.10.0 is
// released.
#![allow(
    unsafe_op_in_unsafe_fn,
    non_snake_case,
    dead_code,
    clippy::all,
    clippy::undocumented_unsafe_blocks
)]

//! Common definitions and error codes used by the HCS APIs.

pub mod defs;
pub(crate) mod errorcodes;
