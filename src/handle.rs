// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Handle ownership: raw handle conversions and borrowed views.
//!
//! Every handle type in this crate closes its handle on drop. Those of HCS, HCN
//! and device hosts can also give up their handle (`into_raw`), take over one the
//! caller opened (`from_raw`), lend it for a call the crate doesn't wrap
//! (`as_raw`), or be made as a [`Borrowed`] view of a handle someone else owns
//! (`borrow_raw`).

use core::ffi::c_void;
use core::fmt;
use core::marker::PhantomData;
use core::ops::Deref;

/// A raw HCS handle, such as an `HCS_SYSTEM`, `HCS_PROCESS` or
/// `HCS_OPERATION`. These are not kernel handles: they are closed through
/// the HCS function for their kind, never with `CloseHandle`.
pub type RawHcsHandle = *mut c_void;

/// A view of a handle the caller doesn't own. It has every method of `T`
/// through `Deref`, and never closes the handle.
///
/// The crate hands these out where a handle belongs to someone else, such as
/// the compute system an operation was started on. Make one yourself with
/// `T::borrow_raw`.
pub struct Borrowed<'a, T> {
    inner: T,
    _owner: PhantomData<&'a T>,
}

impl<T> Borrowed<'_, T> {
    /// Wraps a value that doesn't close its handle on drop.
    pub(crate) fn new(inner: T) -> Self {
        Self {
            inner,
            _owner: PhantomData,
        }
    }
}

impl<T> Deref for Borrowed<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.inner
    }
}

impl<T: fmt::Debug> fmt::Debug for Borrowed<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Borrowed").field(&self.inner).finish()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    #[test]
    fn a_view_frees_what_it_holds() {
        let held = Arc::new(());
        drop(Borrowed::new(Arc::clone(&held)));
        assert_eq!(Arc::strong_count(&held), 1);
    }
}
