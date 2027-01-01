// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Pulling images from a registry with dkreg, and unpacking their layers.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use dkreg::{Client, ImageRef, ImageStore, Layer, Platform, Pull};
use winerror_rs::{Error, Result, codes};

use super::decompressed;
use super::hash::Hashed;
use super::linux::{LinuxLayerImport, hides_layers_below};
use crate::error::{invalid, io_error};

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
        .map_err(|error: dkreg::Error| invalid(error.to_string()))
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
        let unpacked = |layer: &Layer| self.get(&layer.chain_id().to_string());
        let image = pull
            .skip_layers(|layer| matches!(unpacked(layer), Ok(Some(_))))
            .to(downloads)
            .map_err(failed)?;
        let mut top: Option<super::StoredLayer> = None;
        for layer in image.layers() {
            let unpacked = match unpacked(&layer)? {
                Some(unpacked) => unpacked,
                None => match layer.open() {
                    Ok(archive) => {
                        self.import(&layer.diff_id().to_string(), top.as_ref(), archive)?
                    }
                    // Another pull may just have unpacked and deleted it.
                    Err(error) => unpacked(&layer)?.ok_or_else(|| failed(error))?,
                },
            };
            if !keep_downloads {
                layer.delete_download().map_err(failed)?;
            }
            top = Some(unpacked);
        }
        top.ok_or_else(|| invalid("the image has no layers"))
    }
}

/// Pulls a Linux image, such as `alpine:3.23`, and writes each layer to a disk
/// in `folder`, as [`linux::import_layer`](super::linux::import_layer) does.
///
/// Returns the disks to stack for a container, the base layer's first. They can
/// be fewer than the image's layers: no disk is there twice, as overlayfs
/// refuses that, and none is there that a layer above it hides completely.
///
/// Takes the image for this computer's architecture. The disks are named by
/// their layers' diff IDs, and a disk that is there already isn't pulled
/// again, so images in one folder share them. A layer whose content doesn't
/// match its diff ID fails with `ERROR_CRC`. Downloads are in the folder while
/// they are needed. For more choices, such as disks of more than 16 GiB, use
/// [`pull_linux_with`].
///
/// Several threads and processes can use one folder. A pull that is killed
/// can leave a file that ends in `.partial`.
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
    pull_linux_with(folder, pull, &downloads, false, &LinuxLayerImport::new())
}

/// Does `pull` into `downloads`, and writes the layers to disks in `folder`
/// as [`pull_linux`] does, with the options in `import`. Set the pull's
/// platform to a Linux one. `keep_downloads` says whether the packed layers
/// stay in `downloads`.
///
/// Disks with [dm-verity](LinuxLayerImport::dm_verity) hashes have names of
/// their own, so they can be in one folder with others.
/// [`linux::root_hash`](super::linux::root_hash) reads their root hashes.
///
/// Replaces the pull's [`skip_layers`](Pull::skip_layers).
pub fn pull_linux_with(
    folder: &Path,
    pull: Pull<'_>,
    downloads: &ImageStore,
    keep_downloads: bool,
    import: &LinuxLayerImport,
) -> Result<Vec<PathBuf>> {
    let disk = |layer: &Layer| folder.join(import.disk_name(&layer.diff_id().hex()));
    std::fs::create_dir_all(folder).map_err(|error| io_error(error, folder.display()))?;
    let image = pull
        .skip_layers(|layer| disk(layer).exists())
        .to(downloads)
        .map_err(failed)?;
    let mut disks = Vec::new();
    for layer in image.layers() {
        let disk = disk(&layer);
        if !disk.exists() {
            let diff_id = layer.diff_id().to_string();
            let archive = layer.open().map_err(failed);
            let written = archive.and_then(|archive| write_disk(&disk, &diff_id, archive, import));
            // Another pull may have written the same disk, deleted the
            // download, and started to use the disk.
            if written.is_err() && !disk.exists() {
                written?;
            }
        }
        if !keep_downloads {
            layer.delete_download().map_err(failed)?;
        }
        let hides_layers_below = hides_layers_below(&disk)?;
        stack(&mut disks, disk, hides_layers_below);
    }
    Ok(disks)
}

/// Puts `disk` on top of `disks`.
fn stack(disks: &mut Vec<PathBuf>, disk: PathBuf, hides_layers_below: bool) {
    if hides_layers_below {
        disks.clear();
    }
    // An image can have a layer twice, such as an empty one. The upper one has
    // all that the lower one has.
    disks.retain(|other| *other != disk);
    disks.push(disk);
}

/// Writes the layer in `archive` to `disk`, which only shows up once it is
/// complete and has the content that `diff_id` promises.
fn write_disk(
    disk: &Path,
    diff_id: &str,
    archive: impl Read,
    import: &LinuxLayerImport,
) -> Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let number = NEXT.fetch_add(1, Ordering::Relaxed);
    let partial = disk.with_extension(format!("{}-{number}.partial", std::process::id()));
    // An older process can have had the same ID.
    let _ = std::fs::remove_file(&partial);

    let written = Hashed::new(decompressed(archive)?).and_then(|mut tar| {
        import.import(&partial, &mut tar)?;
        tar.verify(diff_id)?;
        std::fs::rename(&partial, disk).map_err(|error| io_error(error, disk.display()))
    });
    if written.is_err() {
        let _ = std::fs::remove_file(&partial);
    }
    written
}

#[cfg(test)]
mod tests {
    use dkreg::Digest;

    use super::*;

    #[test]
    fn a_disk_only_shows_up_with_what_its_name_promises() {
        let folder = std::env::temp_dir().join(format!("hcs-rs-pull-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir(&folder).unwrap();
        let files = || {
            let files = std::fs::read_dir(&folder).unwrap();
            let names = files.map(|file| file.unwrap().file_name());
            names.collect::<Vec<_>>()
        };
        // An empty tar, and something behind it, which is a part of the digest.
        let archive = [0; 4096];
        let disk = folder.join("layer.vhd");
        let import = LinuxLayerImport::new();

        let other = Digest::of(&archive[..1024]).to_string();
        let error = write_disk(&disk, &other, archive.as_slice(), &import).unwrap_err();
        assert!(error.detail().unwrap().contains(&other), "{error:#}");
        assert!(files().is_empty(), "{:?}", files());

        let digest = Digest::of(&archive).to_string();
        for _ in 0..2 {
            write_disk(&disk, &digest, archive.as_slice(), &import).unwrap();
            assert_eq!(files(), ["layer.vhd"]);
        }
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn overlayfs_can_stack_the_disks() {
        let stacked = |layers: &[(&str, bool)]| {
            let mut disks = Vec::new();
            for &(disk, hides_layers_below) in layers {
                stack(&mut disks, disk.into(), hides_layers_below);
            }
            disks
        };
        let layers = [("base", false), ("empty", false), ("app", false)];
        let twice = [&layers[..], &[("empty", false)]].concat();
        assert_eq!(stacked(&twice), ["base", "app", "empty"].map(PathBuf::from));
        let hidden = [&layers[..], &[("new", true), ("top", false)]].concat();
        assert_eq!(stacked(&hidden), ["new", "top"].map(PathBuf::from));
    }

    #[test]
    fn disks_with_hashes_have_names_of_their_own() {
        let name = |hashes| {
            let import = LinuxLayerImport::new().dm_verity(hashes);
            import.disk_name("1234")
        };
        assert_eq!([false, true].map(name), ["1234.vhd", "1234.verity.vhd"]);
    }
}
