// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Pulling images from a registry with dkreg, and unpacking their layers.

use std::io;
use std::path::{Path, PathBuf};

use dkreg::{Client, ImageRef, ImageStore, Layer, Platform, Pull};
use winerror_rs::{Error, Result, codes};

use super::linux;

/// Where the simple functions keep an image's layers until they are unpacked.
const DOWNLOADS: &str = "downloads";

fn failed(error: dkreg::Error) -> Error {
    match error {
        dkreg::Error::Io(error) => Error::from(error),
        error => Error::with_detail(codes::E_FAIL, error.to_string()),
    }
}

fn parse(image: &str) -> Result<ImageRef> {
    image
        .parse()
        .map_err(|error: dkreg::Error| Error::with_detail(codes::E_INVALIDARG, error.to_string()))
}

#[cfg(windows)]
impl super::LayerStore {
    /// Pulls a Windows image, such as
    /// `mcr.microsoft.com/windows/nanoserver:ltsc2025`, and unpacks the
    /// layers that the store doesn't have. Returns the topmost one, to run
    /// containers on.
    ///
    /// If the image has several versions, it takes the newest that this
    /// Windows can run. Downloads are in the store's folder while they are
    /// needed. For more choices, use [`pull_with`](Self::pull_with).
    pub fn pull(&self, image: &str) -> Result<super::StoredLayer> {
        let name = parse(image)?;
        let client = Client::new().map_err(failed)?;
        let downloads = ImageStore::open(self.root().join(DOWNLOADS)).map_err(failed)?;
        self.pull_with(client.pull(&name), &downloads, false)
    }

    /// Does `pull`, which has the image, the registry client, the platform
    /// and a progress report, into `downloads`, and unpacks the layers that
    /// the store doesn't have. Layers that it has aren't downloaded.
    /// `keep_downloads` says whether the packed layers stay in `downloads`.
    ///
    /// Replaces the pull's [`skip_layers`](Pull::skip_layers).
    pub fn pull_with(
        &self,
        pull: Pull<'_>,
        downloads: &ImageStore,
        keep_downloads: bool,
    ) -> Result<super::StoredLayer> {
        // An error here comes up again when the layer is unpacked.
        let is_unpacked =
            |layer: &Layer| matches!(self.get(&layer.chain_id().to_string()), Ok(Some(_)));
        let image = pull
            .skip_layers(is_unpacked)
            .to(downloads)
            .map_err(failed)?;
        let mut top: Option<super::StoredLayer> = None;
        for layer in image.layers() {
            let unpacked = match self.get(&layer.chain_id().to_string())? {
                Some(unpacked) => unpacked,
                None => {
                    let archive = layer.open().map_err(failed)?;
                    self.import(&layer.diff_id().to_string(), top.as_ref(), archive)?
                }
            };
            if !keep_downloads {
                layer.delete_download().map_err(failed)?;
            }
            top = Some(unpacked);
        }
        top.ok_or_else(|| Error::with_detail(codes::E_INVALIDARG, "the image has no layers"))
    }
}

/// Pulls a Linux image, such as `alpine:3.23`, and writes each layer to a disk
/// in `folder`, as [`linux::import_layer`] does. Returns the disks, the base
/// layer's first.
///
/// Takes the image for this computer's architecture. The disks are named by
/// their layers' diff IDs, and a disk that is there already isn't pulled
/// again, so images in one folder share them. Downloads are in the folder
/// while they are needed. For more choices, use [`pull_linux_with`].
pub fn pull_linux(folder: &Path, image: &str) -> Result<Vec<PathBuf>> {
    let name = parse(image)?;
    let architecture = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        _ => "amd64",
    };
    let client = Client::new().map_err(failed)?;
    let downloads = ImageStore::open(folder.join(DOWNLOADS)).map_err(failed)?;
    let pull = client
        .pull(&name)
        .platform(Platform::new("linux", architecture));
    pull_linux_with(folder, pull, &downloads, false)
}

/// Does `pull` into `downloads`, and writes the layers to disks in `folder`
/// as [`pull_linux`] does. Set the pull's platform to a Linux one.
/// `keep_downloads` says whether the packed layers stay in `downloads`.
///
/// Replaces the pull's [`skip_layers`](Pull::skip_layers).
pub fn pull_linux_with(
    folder: &Path,
    pull: Pull<'_>,
    downloads: &ImageStore,
    keep_downloads: bool,
) -> Result<Vec<PathBuf>> {
    let disk = |layer: &Layer| folder.join(format!("{}.vhd", layer.diff_id().hex()));
    std::fs::create_dir_all(folder)?;
    let image = pull
        .skip_layers(|layer| disk(layer).exists())
        .to(downloads)
        .map_err(failed)?;
    let mut disks = Vec::new();
    for layer in image.layers() {
        let disk = disk(&layer);
        if !disk.exists() {
            // Another name until it's complete, and one of our own.
            let partial = disk.with_extension(format!("{}.partial", std::process::id()));
            match std::fs::remove_file(&partial) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error.into()),
                _ => {}
            }
            linux::import_layer(&partial, layer.open().map_err(failed)?)?;
            std::fs::rename(&partial, &disk)?;
        }
        if !keep_downloads {
            layer.delete_download().map_err(failed)?;
        }
        disks.push(disk);
    }
    Ok(disks)
}
