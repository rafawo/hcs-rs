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
//! Every entry is opened relative to the layer folder, one component at a
//! time, without following links. Names with `..`, absolute names, and
//! paths through a link the archive created are refused, so a malicious
//! archive can't write outside the layer.
//!
//! [`import_layer`] adds a layer on top of others, and [`export_layer`]
//! writes a layer back to a tar. [`export_sandbox`] exports what a container
//! changed, which is how a container becomes a new layer. A [`LayerStore`]
//! keeps imported layers so that images share them.
//!
//! An archive may be compressed with gzip, but not with zstd. Sparse files as
//! `tar --sparse --format=pax` writes them are refused.
//!
//! With the `cimfs` feature, `layers::cim` keeps layers in CimFS images. With
//! the `pull` feature, `LayerStore::pull` and `pull_linux` download images
//! from a registry.
//!
//! Linux image layers are in [`linux`], which works on any OS, as
//! `pull_linux` does. The rest of this module is for Windows only.
//!
//! Importing and exporting Windows layers needs administrator rights. The
//! backup, restore, security and symbolic link privileges are enabled on the
//! calling thread for the duration. A thread that impersonates a user acts as
//! the process in that time.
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
#[cfg(any(windows, feature = "pull"))]
mod hash;
#[cfg(windows)]
mod import;
pub mod linux;
#[cfg(windows)]
mod privileges;
#[cfg(feature = "pull")]
mod pull;
#[cfg(windows)]
mod store;
#[cfg(windows)]
mod unpack;

#[cfg(feature = "pull")]
pub use self::pull::{pull_linux, pull_linux_with};
/// The crate that the `pull` feature downloads images with.
#[cfg(feature = "pull")]
pub use dkreg;

#[cfg(windows)]
pub use self::{
    export::{ExportedLayer, export_layer, export_sandbox},
    import::{BaseLayerImport, ImportedLayer, import_base_layer, import_layer},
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
