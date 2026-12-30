// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! SHA-256 through Windows' own implementation.

use core::ptr;

use windows_sys::Win32::Security::Cryptography::{
    BCRYPT_HASH_HANDLE, BCRYPT_SHA256_ALG_HANDLE, BCryptCreateHash, BCryptDestroyHash,
    BCryptFinishHash, BCryptHashData,
};
use winerror_rs::{HResult, Result};

pub(super) struct Sha256(BCRYPT_HASH_HANDLE);

fn check(status: i32) -> Result<()> {
    if status < 0 {
        return Err(HResult::from_nt(status).into());
    }
    Ok(())
}

impl Sha256 {
    pub(super) fn new() -> Result<Self> {
        let mut handle = ptr::null_mut();
        // SAFETY: `handle` is writable. Without a buffer, Windows allocates
        // the hash object itself, and SHA-256 needs no key.
        check(unsafe {
            BCryptCreateHash(
                BCRYPT_SHA256_ALG_HANDLE,
                &mut handle,
                ptr::null_mut(),
                0,
                ptr::null(),
                0,
                0,
            )
        })?;
        Ok(Self(handle))
    }

    pub(super) fn update(&mut self, bytes: &[u8]) -> Result<()> {
        for chunk in bytes.chunks(1 << 30) {
            // SAFETY: the hash is open and the chunk has the length passed.
            check(unsafe { BCryptHashData(self.0, chunk.as_ptr(), chunk.len() as u32, 0) })?;
        }
        Ok(())
    }

    /// The digest as `sha256:<hex>`. Nothing can be added afterwards.
    pub(super) fn finish(&mut self) -> Result<String> {
        let mut digest = [0u8; 32];
        // SAFETY: the hash is open and the buffer has the length passed.
        check(unsafe { BCryptFinishHash(self.0, digest.as_mut_ptr(), digest.len() as u32, 0) })?;
        Ok(format!("sha256:{}", hex::encode(digest)))
    }
}

impl Drop for Sha256 {
    fn drop(&mut self) {
        // SAFETY: the hash was created by BCryptCreateHash.
        unsafe { BCryptDestroyHash(self.0) };
    }
}
