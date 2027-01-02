// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Importing and exporting Windows container image layers as tar archives,
//! natively: no expandlayer.exe, wclayer or other tool.
//!
//! An image layer is a tar, usually gzipped, in the format Docker and
//! containerd use for Windows. Each entry carries its Windows metadata in
//! PAX records: attributes, the security descriptor, extended attributes
//! and creation time. Alternate data streams follow their file as
//! `file:stream` entries. [`import_base_layer`] restores every entry to the
//! layer folder as a Win32 backup stream, so all of that is kept, then sets
//! up the layer's VHDs with [`storage`](crate::storage).
//!
//! In the archive, a container's files are in the folder `Files`, changes of
//! the registry in `Hives`, and the image for utility VMs in `UtilityVM`. An
//! archive with anything else, such as a Linux layer, is refused.
//!
//! Every entry is opened relative to the layer folder, one component at a
//! time, without following links. Names with `..`, absolute names, and
//! paths through a link the archive created are refused, so a malicious
//! archive can't write outside the layer. HCS sets up the registry and the boot
//! configuration afterwards, so links in their folders are refused too.
//!
//! [`import_layer`] adds a layer on top of others. [`export_base_layer`] and
//! [`export_layer`] write layers back to a tar. [`export_sandbox`] exports what
//! a container changed, which is how a container becomes a new layer. A
//! [`LayerStore`] keeps imported layers so that images share them.
//!
//! An archive may be compressed with gzip. If it is compressed in another way,
//! such as with zstd, pass a reader that decompresses it. Sparse files as
//! `tar --sparse --format=pax` writes them are refused.
//!
//! With the `cimfs` feature, `layers::cim` keeps layers in CimFS images.
//!
//! Linux image layers are in [`linux`], which works on any OS, as
//! `pull_linux` does. The rest of this module is for Windows only.
//!
//! Importing and exporting Windows layers needs administrator rights, which
//! [`check_can_import`] checks. The backup, restore, security and symbolic link
//! privileges are enabled on the calling thread for the duration. A thread that
//! impersonates a user acts as the process in that time.
//!
//! ```no_run
//! # #[cfg(not(windows))]
//! # fn main() {}
//! # #[cfg(windows)]
//! # fn main() -> hcs_rs::Result<()> {
//! use std::fs::File;
//! use std::path::Path;
//!
//! use hcs_rs::layers;
//!
//! let archive = File::open(r"C:\downloads\nanoserver-layer.tar.gz").unwrap();
//! let imported = layers::import_base_layer(Path::new(r"C:\layers\nanoserver"), archive)?;
//! println!("{} files, {} bytes", imported.files, imported.bytes);
//! # Ok(())
//! # }
//! ```
//!
//! # Pulling images
//!
//! With the `pull` feature, `LayerStore::pull` and `pull_linux` download an image
//! from a registry and unpack its layers. They use the system's TLS, which is
//! OpenSSL on Linux. For rustls, turn on the feature `dkreg` instead of `pull`,
//! and let the program itself depend on dkreg too, with only the feature
//! `rustls`.
//!
//! If a pull fails, the error's code tells why:
//!
//! - `E_INVALIDARG`: the text isn't the name of an image, the image has no
//!   layers, or a layer has something in it that the crate refuses, such as a
//!   path that leads out of the layer. The message says what it is.
//! - `ERROR_NOT_FOUND`: the registry doesn't have the image.
//! - `ERROR_ACCESS_DENIED`: the registry refuses access, which some also do if
//!   the image doesn't exist. A file that the program has no access to gives the
//!   same code.
//! - `ERROR_NOT_SUPPORTED`: the registry has the image only for other platforms,
//!   or a layer is compressed with zstd.
//! - `ERROR_NETWORK_UNREACHABLE`: the registry can't be reached, or can't answer
//!   now. Trying again later can help.
//! - `ERROR_CRC`: a download, or the content of a layer, doesn't match its digest.
//! - `ERROR_INVALID_DATA`: the description of the image, or a layer's archive, is
//!   damaged.
//! - `ERROR_CANCELLED`: the function for `PullOptions::progress` ended the pull.
//! - `E_FAIL`: the registry answered in another way, which the message describes.

// Most of what the text above links to is only there on Windows.
#![cfg_attr(not(windows), allow(rustdoc::broken_intra_doc_links))]

use std::io::{self, BufReader, Cursor, Read};

mod archive;
mod backup;
#[cfg(windows)]
mod backup_api;
#[cfg(windows)]
mod child;
#[cfg(all(windows, feature = "cimfs"))]
pub mod cim;
#[cfg(windows)]
mod export;
#[cfg(windows)]
mod files;
mod format;
#[cfg(any(windows, feature = "dkreg"))]
mod hash;
#[cfg(windows)]
mod import;
pub mod linux;
#[cfg(windows)]
mod privileges;
#[cfg(feature = "dkreg")]
mod pull;
#[cfg(windows)]
mod store;
#[cfg(windows)]
mod unpack;

#[cfg(all(windows, feature = "dkreg"))]
pub use self::pull::PulledImage;
#[cfg(feature = "dkreg")]
pub use self::pull::{PullOptions, PulledLinuxImage, pull_linux, pull_linux_with};
/// The crate that images are pulled with.
#[cfg(feature = "dkreg")]
pub use dkreg;

#[cfg(windows)]
pub use self::{
    export::{ExportedLayer, export_base_layer, export_layer, export_sandbox},
    import::{ImportedLayer, LayerImport, import_base_layer, import_layer},
    privileges::check_can_import,
    store::{LayerStore, StoredLayer, chain_id},
};
#[cfg(windows)]
pub use crate::storage::{layer_data, layer_id};

/// Wraps `archive` in a gzip decoder if it starts with the gzip magic.
fn decompressed<'a>(mut archive: impl Read + 'a) -> io::Result<Box<dyn Read + 'a>> {
    // One read can give less than that.
    let mut start = Vec::new();
    archive.by_ref().take(4).read_to_end(&mut start)?;
    if start == [0x28, 0xB5, 0x2F, 0xFD] {
        return Err(archive::unsupported(
            "the layer is compressed with zstd, which is not supported",
        ));
    }
    let is_gzip = start.starts_with(&[0x1F, 0x8B]);
    let reader = BufReader::with_capacity(1 << 20, Cursor::new(start).chain(archive));
    if is_gzip {
        return Ok(Box::new(flate2::read::MultiGzDecoder::new(reader)));
    }
    Ok(Box::new(reader))
}
