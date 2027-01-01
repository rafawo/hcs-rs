// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! The digests that images name their layers by.

use std::io::{self, Read, Write};

use winerror_rs::{Error, Result, codes};

pub(super) use self::system::Sha256;

/// SHA-256 through Windows' own implementation.
#[cfg(windows)]
mod system {
    use core::ptr;

    use windows_sys::Win32::Security::Cryptography::{
        BCRYPT_HASH_HANDLE, BCRYPT_SHA256_ALG_HANDLE, BCryptCreateHash, BCryptDestroyHash,
        BCryptFinishHash, BCryptHashData,
    };
    use winerror_rs::Result;

    use crate::error::check_nt;

    pub(in crate::layers) struct Sha256(BCRYPT_HASH_HANDLE);

    fn check(status: i32) -> Result<()> {
        check_nt(status, || "could not hash the archive".to_owned())
    }

    impl Sha256 {
        pub(in crate::layers) fn new() -> Result<Self> {
            let mut handle = ptr::null_mut();
            // SAFETY: `handle` is writable. Without a buffer, Windows
            // allocates the hash object itself, and SHA-256 needs no key.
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

        pub(in crate::layers) fn update(&mut self, bytes: &[u8]) -> Result<()> {
            for chunk in bytes.chunks(1 << 30) {
                // SAFETY: the hash is open and the chunk has the length
                // passed.
                check(unsafe { BCryptHashData(self.0, chunk.as_ptr(), chunk.len() as u32, 0) })?;
            }
            Ok(())
        }

        /// The digest as `sha256:<hex>`.
        pub(in crate::layers) fn finish(self) -> Result<String> {
            Ok(format!("sha256:{}", hex::encode(self.digest()?)))
        }

        pub(in crate::layers) fn digest(self) -> Result<[u8; 32]> {
            let mut digest = [0u8; 32];
            // SAFETY: the hash is open and the buffer has the length passed.
            check(unsafe {
                BCryptFinishHash(self.0, digest.as_mut_ptr(), digest.len() as u32, 0)
            })?;
            Ok(digest)
        }
    }

    impl Drop for Sha256 {
        fn drop(&mut self) {
            // SAFETY: the hash was created by BCryptCreateHash.
            unsafe { BCryptDestroyHash(self.0) };
        }
    }
}

/// SHA-256 through dkreg. Without it, nothing needs digests off Windows.
#[cfg(not(windows))]
mod system {
    use winerror_rs::Result;

    pub(in crate::layers) struct Sha256(dkreg::Hasher);

    impl Sha256 {
        pub(in crate::layers) fn new() -> Result<Self> {
            Ok(Self(dkreg::Hasher::new()))
        }

        pub(in crate::layers) fn update(&mut self, bytes: &[u8]) -> Result<()> {
            self.0.update(bytes);
            Ok(())
        }

        /// The digest as `sha256:<hex>`.
        pub(in crate::layers) fn finish(self) -> Result<String> {
            Ok(self.0.finish().to_string())
        }

        pub(in crate::layers) fn digest(self) -> Result<[u8; 32]> {
            let mut digest = [0; 32];
            // dkreg only gives its digits.
            hex::decode_to_slice(self.0.finish().hex(), &mut digest).expect("they are 64");
            Ok(digest)
        }
    }
}

/// Hashes what is read or written through it.
pub(super) struct Hashed<T> {
    inner: T,
    hash: Sha256,
}

impl<T> Hashed<T> {
    pub(super) fn new(inner: T) -> Result<Self> {
        Ok(Self {
            inner,
            hash: Sha256::new()?,
        })
    }
}

impl<R: Read> Hashed<R> {
    /// Fails with `ERROR_CRC` if the digest of everything that there is to
    /// read isn't `expected`.
    pub(super) fn verify(mut self, expected: &str) -> Result<()> {
        // Whatever nobody read, such as what follows a tar's end, is a part
        // of the digest too.
        io::copy(&mut self, &mut io::sink())?;
        let found = self.hash.finish()?;
        if found != expected {
            return Err(Error::with_detail(
                codes::ERROR_CRC,
                format!("the layer's digest is {found}, not {expected}"),
            ));
        }
        Ok(())
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
impl<W: Write> Hashed<W> {
    /// The digest of everything that was written.
    pub(super) fn written(mut self) -> Result<String> {
        self.inner.flush()?;
        self.hash.finish()
    }
}

impl<R: Read> Read for Hashed<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let read = self.inner.read(buffer)?;
        self.hash.update(&buffer[..read])?;
        Ok(read)
    }
}

impl<W: Write> Write for Hashed<W> {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        let written = self.inner.write(buffer)?;
        self.hash.update(&buffer[..written])?;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}
