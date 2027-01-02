// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Pulling images from a registry with dkreg, and unpacking their layers.

use std::fmt;
use std::io::{self, Read};
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use dkreg::{Client, Image, ImageRef, ImageStore, Layer, Platform, Pull, StoredImage};
use serde_json::Value;
use winerror_rs::{Error, Result, codes};

use super::decompressed;
use super::hash::Hashed;
use super::linux::{LinuxLayerImport, hides_layers_below};
#[cfg(windows)]
use super::{LayerStore, StoredLayer};
use crate::error::{invalid, io_error};

#[cfg(test)]
#[path = "../../tests/common/registry.rs"]
mod registry;

/// Where the simple functions keep an image's layers until they are unpacked.
const DOWNLOADS: &str = "downloads";

/// dkreg's error, with the code that [`layers`](super) documents for it.
fn failed(error: dkreg::Error) -> Error {
    let code = match error {
        dkreg::Error::Io(error) => return Error::from(error),
        dkreg::Error::NotFound(_) => codes::ERROR_NOT_FOUND,
        dkreg::Error::AccessDenied { .. } => codes::ERROR_ACCESS_DENIED,
        dkreg::Error::NoMatchingPlatform { .. } => codes::ERROR_NOT_SUPPORTED,
        dkreg::Error::DigestMismatch { .. } => codes::ERROR_CRC,
        dkreg::Error::InvalidManifest(_) => codes::ERROR_INVALID_DATA,
        dkreg::Error::Cancelled => codes::ERROR_CANCELLED,
        _ if error.is_transient() => codes::ERROR_NETWORK_UNREACHABLE,
        _ => codes::E_FAIL,
    };
    Error::with_detail(code, error.to_string())
}

fn parse(image: &str) -> Result<ImageRef> {
    image
        .parse()
        .map_err(|error: dkreg::Error| invalid(error.to_string()))
}

/// Fails if an image can't be unpacked, before its layers are downloaded.
fn check(
    pull: Pull<'_>,
    downloads: &ImageStore,
    is_unpacked: impl Fn(&Layer) -> bool,
) -> Result<()> {
    let image = pull.skip_layers(|_| true).to(downloads).map_err(failed)?;
    check_layers(&image, is_unpacked)
}

/// Downloads the layers that aren't unpacked. Also returns the image's whole
/// configuration, of which dkreg only gives a part.
fn download(
    pull: Pull<'_>,
    downloads: &ImageStore,
    is_unpacked: impl Fn(&Layer) -> bool + Send + Sync,
) -> Result<(StoredImage, Value)> {
    let image = pull
        .skip_layers(|layer| is_zstd(layer) || is_unpacked(layer))
        .to(downloads)
        .map_err(failed)?;
    check_layers(&image, is_unpacked)?;

    // The folder is an OCI image layout.
    let digest = image.manifest().config.digest;
    let path = downloads.folder().join("blobs/sha256").join(digest.hex());
    let json = std::fs::read(&path).map_err(|error| io_error(error, path.display()))?;
    Ok((image, parse_config(&json)?))
}

/// Parses an image's configuration. Whoever made the image decides what is in it, and
/// once it is parsed, it can take a hundred times as much memory as its text. Real ones
/// have a few KiB.
fn parse_config(json: &[u8]) -> Result<Value> {
    const MAX_LEN: usize = 1 << 20;
    let what = "the image's configuration";
    if json.len() > MAX_LEN {
        let detail = format!("{what} has {} bytes, which is too long", json.len());
        return Err(Error::with_detail(codes::ERROR_INVALID_DATA, detail));
    }
    serde_json::from_slice(json).map_err(|error| io_error(error.into(), what))
}

fn check_layers(image: &Image, is_unpacked: impl Fn(&Layer) -> bool) -> Result<()> {
    let mut layers = image.layers().iter();
    match layers.find(|layer| is_zstd(layer) && !is_unpacked(layer)) {
        None => Ok(()),
        Some(layer) => Err(Error::with_detail(
            codes::ERROR_NOT_SUPPORTED,
            format!(
                "layer {} is compressed with zstd, which is not supported",
                layer.digest()
            ),
        )),
    }
}

fn is_zstd(layer: &Layer) -> bool {
    layer.descriptor().media_type.ends_with("zstd")
}

/// A Windows image, pulled into a [`LayerStore`].
#[cfg(windows)]
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PulledImage {
    /// The topmost layer, which containers run on.
    pub layer: StoredLayer,
    /// The image in the registry: its digest, manifest and layers.
    pub image: Image,
    /// The image's [configuration]. What the image is made to run is in
    /// `config["config"]`: `Entrypoint`, `Cmd`, `Env`, `WorkingDir` and `User`.
    ///
    /// [configuration]: https://github.com/opencontainers/image-spec/blob/main/config.md
    pub config: Value,
}

/// A Linux image, pulled by [`pull_linux`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PulledLinuxImage {
    /// The disks to stack for a container, from the topmost layer's down to the
    /// base layer's. They can be fewer than the image's layers: no disk is there
    /// twice, as overlayfs refuses that, and none is there that a layer above it
    /// hides completely.
    pub disks: Vec<PathBuf>,
    /// The image in the registry: its digest, manifest and layers.
    pub image: Image,
    /// The image's [configuration]. What the image is made to run is in
    /// `config["config"]`: `Entrypoint`, `Cmd`, `Env`, `WorkingDir` and `User`.
    ///
    /// [configuration]: https://github.com/opencontainers/image-spec/blob/main/config.md
    pub config: Value,
}

type Progress<'a> = dyn FnMut(&Layer, u64) -> ControlFlow<()> + Send + 'a;

/// Options of [`LayerStore::pull_with`] and [`pull_linux_with`].
#[must_use = "options do nothing until they are used"]
pub struct PullOptions<'a> {
    keep_downloads: bool,
    progress: Box<Progress<'a>>,
}

impl<'a> PullOptions<'a> {
    /// Deletes downloads that were unpacked, and reports nothing.
    pub fn new() -> Self {
        Self {
            keep_downloads: false,
            progress: Box::new(|_, _| ControlFlow::Continue(())),
        }
    }

    /// Whether the downloaded layers stay in the image store after they were
    /// unpacked. Default false.
    pub fn keep_downloads(mut self, keep: bool) -> Self {
        self.keep_downloads = keep;
        self
    }

    /// Calls `progress` while a layer is unpacked, with the number of bytes of
    /// its download that were read so far. The layer's
    /// [descriptor](Layer::descriptor) has the size of the download. Return
    /// [`ControlFlow::Break`] to stop the pull, which fails with
    /// `ERROR_CANCELLED` then. Complete layers stay, and so do the downloads of
    /// the others, so the next pull goes on with this layer.
    ///
    /// The layers are downloaded before that. The [`Pull`] has a
    /// [report](Pull::progress) of its own for this, and
    /// [`cancel_on`](Pull::cancel_on) to stop it, which fails with the same code.
    /// After a Windows layer was read to its end, Windows still has to set it up,
    /// which isn't reported.
    pub fn progress(
        mut self,
        progress: impl FnMut(&Layer, u64) -> ControlFlow<()> + Send + 'a,
    ) -> Self {
        self.progress = Box::new(progress);
        self
    }

    fn watch<'b, R: Read>(&'b mut self, layer: &'b Layer, archive: R) -> Watched<'b, R> {
        Watched {
            layer,
            archive,
            read: 0,
            progress: &mut *self.progress,
        }
    }
}

impl Default for PullOptions<'_> {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for PullOptions<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PullOptions")
            .field("keep_downloads", &self.keep_downloads)
            .finish_non_exhaustive()
    }
}

/// A layer's download that reports how much of it was read.
struct Watched<'a, R> {
    layer: &'a Layer,
    archive: R,
    read: u64,
    progress: &'a mut Progress<'a>,
}

impl<R: Read> Read for Watched<'_, R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let count = self.archive.read(buffer)?;
        self.read += count as u64;
        if count > 0 && (self.progress)(self.layer, self.read).is_break() {
            return Err(Error::new(codes::ERROR_CANCELLED).into());
        }
        Ok(count)
    }
}

#[cfg(windows)]
impl LayerStore {
    /// Pulls a Windows image, such as
    /// `mcr.microsoft.com/windows/nanoserver:ltsc2025`, and unpacks the
    /// layers that the store doesn't have.
    ///
    /// If the image has several versions, it takes the newest that this
    /// Windows can run. For more choices, use [`pull_with`](Self::pull_with).
    ///
    /// Downloads are in the folder `downloads` in the store until they are
    /// unpacked. If the pull fails, they stay for the next one. The folder can be
    /// deleted while no pull runs.
    ///
    /// If it fails, the error's code [tells why](super#pulling-images).
    pub fn pull(&self, image: &str) -> Result<PulledImage> {
        let name = parse(image)?;
        let client = Client::new().map_err(failed)?;
        let downloads = ImageStore::open(self.root().join(DOWNLOADS)).map_err(failed)?;
        check(client.pull(&name), &downloads, |layer| {
            self.is_unpacked(layer)
        })?;
        self.pull_with(client.pull(&name), &downloads, PullOptions::new())
    }

    /// Does `pull`, which has the image, the registry client, the platform
    /// and a progress report, into `downloads`, and unpacks the layers that
    /// the store doesn't have. Layers that it has aren't downloaded. If the pull
    /// fails, what was downloaded stays for the next one.
    ///
    /// Unlike [`pull`](Self::pull), this refuses an image with a layer that is
    /// compressed with zstd only after it downloaded the other layers.
    ///
    /// Replaces the pull's [`skip_layers`](Pull::skip_layers).
    pub fn pull_with(
        &self,
        pull: Pull<'_>,
        downloads: &ImageStore,
        mut options: PullOptions<'_>,
    ) -> Result<PulledImage> {
        let (image, config) = download(pull, downloads, |layer| self.is_unpacked(layer))?;
        let mut top: Option<StoredLayer> = None;
        for layer in image.layers() {
            let chain_id = layer.chain_id().to_string();
            let unpacked = match self.get(&chain_id)? {
                Some(unpacked) => unpacked,
                None => match layer.open() {
                    Ok(archive) => {
                        let archive = options.watch(&layer, archive);
                        self.import(&layer.diff_id().to_string(), top.as_ref(), archive)?
                    }
                    // Another pull may just have unpacked and deleted it.
                    Err(error) => self.get(&chain_id)?.ok_or_else(|| failed(error))?,
                },
            };
            top = Some(unpacked);
            if !options.keep_downloads {
                // If the image has the layer again further up, it stays.
                layer.delete_download().map_err(failed)?;
            }
        }
        Ok(PulledImage {
            layer: top.ok_or_else(|| invalid("the image has no layers"))?,
            image: Image::clone(&image),
            config,
        })
    }

    /// Whether the store has the layer. An error comes up again when the layer is
    /// unpacked.
    fn is_unpacked(&self, layer: &Layer) -> bool {
        matches!(self.get(&layer.chain_id().to_string()), Ok(Some(_)))
    }
}

/// Pulls a Linux image, such as `alpine:3.23`, and writes each layer to a disk
/// in `folder`, as [`linux::import_layer`](super::linux::import_layer) does.
///
/// Takes the image for this computer's architecture. The disks are named by
/// their layers' diff IDs, and a disk that is there already isn't pulled
/// again, so images in one folder share them. A layer whose content doesn't
/// match its diff ID fails with `ERROR_CRC`. For more choices, such as disks of
/// more than 16 GiB, use [`pull_linux_with`].
///
/// Downloads are in the folder `downloads` in `folder` until they are unpacked.
/// If the pull fails, they stay for the next one. Only pulls should use that
/// folder, and it can be deleted while none runs.
///
/// Several threads and processes can use one folder. A pull that is killed
/// can leave a file that ends in `.partial`.
///
/// If `folder` isn't there, it is created, on Windows for
/// [administrators only](crate::storage#who-has-access). Who can write to it
/// decides what containers run.
///
/// If it fails, the error's code [tells why](super#pulling-images).
pub fn pull_linux(folder: &Path, image: &str) -> Result<PulledLinuxImage> {
    let name = parse(image)?;
    let architecture = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        _ => "amd64",
    };
    let client = Client::new().map_err(failed)?;
    create_folder(folder)?;
    let downloads = ImageStore::open(folder.join(DOWNLOADS)).map_err(failed)?;
    let import = LinuxLayerImport::new();
    let platform = Platform::new("linux", architecture);
    let pull = || client.pull(&name).platform(platform.clone());
    check(pull(), &downloads, |layer| {
        disk_of(layer, folder, &import).exists()
    })?;
    pull_linux_with(folder, pull(), &downloads, &import, PullOptions::new())
}

/// Does `pull` into `downloads`, and writes the layers to disks in `folder`
/// as [`pull_linux`] does, with the options in `import`. Set the pull's
/// platform to a Linux one.
///
/// Disks with [dm-verity](LinuxLayerImport::dm_verity) hashes have names of
/// their own, so they can be in one folder with others.
/// [`linux::root_hash`](super::linux::root_hash) reads their root hashes.
///
/// Unlike [`pull_linux`], this refuses an image with a layer that is compressed
/// with zstd only after it downloaded the other layers.
///
/// Replaces the pull's [`skip_layers`](Pull::skip_layers).
pub fn pull_linux_with(
    folder: &Path,
    pull: Pull<'_>,
    downloads: &ImageStore,
    import: &LinuxLayerImport,
    mut options: PullOptions<'_>,
) -> Result<PulledLinuxImage> {
    create_folder(folder)?;
    let is_unpacked = |layer: &Layer| disk_of(layer, folder, import).exists();
    let (image, config) = download(pull, downloads, is_unpacked)?;
    let mut disks = Vec::new();
    for layer in image.layers() {
        let disk = disk_of(&layer, folder, import);
        if !disk.exists() {
            let diff_id = layer.diff_id().to_string();
            let written = layer.open().map_err(failed).and_then(|archive| {
                let archive = options.watch(&layer, archive);
                write_disk(&disk, &diff_id, archive, import)
            });
            // Another pull may have written the same disk, deleted the
            // download, and started to use the disk.
            if written.is_err() && !disk.exists() {
                written?;
            }
        }
        if !options.keep_downloads {
            layer.delete_download().map_err(failed)?;
        }
        let hides_layers_below = hides_layers_below(&disk)?;
        stack(&mut disks, disk, hides_layers_below);
    }
    Ok(PulledLinuxImage {
        disks,
        image: Image::clone(&image),
        config,
    })
}

/// Creates `folder` for disks if it isn't there. On Windows, it's for administrators
/// only.
fn create_folder(folder: &Path) -> Result<()> {
    #[cfg(windows)]
    return crate::storage::create_private_folders(folder);
    #[cfg(not(windows))]
    std::fs::create_dir_all(folder).map_err(|error| io_error(error, folder.display()))
}

/// Where the layer's disk is once the layer is unpacked.
fn disk_of(layer: &Layer, folder: &Path, import: &LinuxLayerImport) -> PathBuf {
    folder.join(import.disk_name(&layer.diff_id().hex()))
}

/// Puts `disk` on top of `disks`, which begin with the topmost.
fn stack(disks: &mut Vec<PathBuf>, disk: PathBuf, hides_layers_below: bool) {
    if hides_layers_below {
        disks.clear();
    }
    // An image can have a layer twice, such as an empty one. The upper one has
    // all that the lower one has.
    disks.retain(|other| *other != disk);
    disks.insert(0, disk);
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
    use std::net::TcpListener;
    use std::sync::Arc;

    use dkreg::{Descriptor, Digest};
    use serde_json::json;

    use super::registry::Registry;
    use super::*;

    const TAR: &str = "application/vnd.oci.image.layer.v1.tar";

    fn temp_dir(name: &str) -> PathBuf {
        let name = format!("hcs-rs-pull-{name}-{}", std::process::id());
        let folder = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir(&folder).unwrap();
        folder
    }

    /// A registry, and a folder for the images from it.
    struct Setup {
        registry: Registry,
        client: Client,
        folder: PathBuf,
        downloads: ImageStore,
    }

    impl Setup {
        fn new(name: &str) -> Self {
            let folder = temp_dir(name);
            let registry = Registry::start();
            Self {
                client: registry.client(),
                registry,
                downloads: ImageStore::open(folder.join(DOWNLOADS)).unwrap(),
                folder,
            }
        }

        /// Adds layers without files. Their archives are zeros.
        fn add_layers(&self, sizes: [usize; 2]) -> [Descriptor; 2] {
            sizes.map(|size| self.registry.add(TAR, &vec![0; size]))
        }

        /// Adds an image whose layers aren't compressed.
        fn add_image(&self, tag: &str, os: &str, layers: &[Descriptor]) -> ImageRef {
            let diff_ids: Vec<_> = layers.iter().map(|layer| layer.digest).collect();
            let config = json!({
                "os": os,
                "architecture": "amd64",
                "config": {"Cmd": ["sh"]},
                "rootfs": {"type": "layers", "diff_ids": diff_ids},
            });
            self.registry.add_image(tag, &config, layers)
        }

        fn start<'a>(&'a self, image: &'a ImageRef) -> Pull<'a> {
            let platform = Platform::new("linux", "amd64");
            self.client.pull(image).platform(platform)
        }

        fn pull(&self, image: &ImageRef, options: PullOptions) -> Result<PulledLinuxImage> {
            let (pull, import) = (self.start(image), LinuxLayerImport::new());
            pull_linux_with(&self.folder, pull, &self.downloads, &import, options)
        }
    }

    impl Drop for Setup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.folder);
        }
    }

    #[test]
    fn a_pull_returns_what_the_image_is() {
        let setup = Setup::new("image");
        let layers = setup.add_layers([1024, 2048]);
        let name = setup.add_image("image", "linux", &layers);
        let platform = Platform::new("linux", "amd64");
        let image = setup.client.resolve(&name, &platform).unwrap();
        // The second time, there is nothing to unpack.
        for _ in 0..2 {
            let pulled = setup.pull(&name, PullOptions::new()).unwrap();
            assert_eq!(pulled.disks.len(), 2);
            assert_eq!(pulled.image, image);
            assert_eq!(pulled.config["config"]["Cmd"], json!(["sh"]));
        }
    }

    #[test]
    fn unpacking_reports_its_progress() {
        let setup = Setup::new("progress");
        let layers = setup.add_layers([1024, 4096]);
        let name = setup.add_image("image", "linux", &layers);
        let mut read = Vec::new();
        let options = PullOptions::new().progress(|layer, bytes| {
            read.push((layer.descriptor().clone(), bytes));
            ControlFlow::Continue(())
        });
        setup.pull(&name, options.keep_downloads(true)).unwrap();
        // The bytes grow up to the layer's size.
        for layer in &layers {
            let of_layer = read.iter().filter(|(other, _)| other == layer);
            let bytes: Vec<_> = of_layer.map(|(_, bytes)| *bytes).collect();
            assert!(bytes.is_sorted_by(|a, b| a < b), "{bytes:?}");
            assert_eq!(bytes.last(), Some(&layer.size));
        }
        let stored = setup.downloads.images().unwrap();
        assert!(stored[0].layers().all(|layer| layer.is_stored().unwrap()));
    }

    #[test]
    fn a_pull_goes_on_where_another_one_was_stopped() {
        let setup = Setup::new("stop");
        let layers = setup.add_layers([1024, 4096]);
        let name = setup.add_image("image", "linux", &layers);
        // Not at once, but while the second layer's tar is read.
        let options = PullOptions::new().progress(|_, bytes| match bytes {
            4096 => ControlFlow::Break(()),
            _ => ControlFlow::Continue(()),
        });
        let error = setup.pull(&name, options).unwrap_err();
        assert_eq!(error.code(), codes::ERROR_CANCELLED, "{error:#}");

        // Nothing has to be downloaded again.
        for layer in &layers {
            setup.registry.set(&layer.digest.to_string(), 404, b"");
        }
        let mut unpacked = Vec::new();
        let options = PullOptions::new().progress(|layer, _| {
            unpacked.push(layer.descriptor().size);
            ControlFlow::Continue(())
        });
        setup.pull(&name, options).unwrap();
        unpacked.dedup();
        assert_eq!(unpacked, [4096]);
        let stored = setup.downloads.images().unwrap();
        assert!(!stored[0].layers().any(|layer| layer.is_stored().unwrap()));
    }

    #[test]
    fn layers_with_zstd_are_refused() {
        let setup = Setup::new("zstd");
        let tar = Descriptor::new(TAR, Digest::of(&[0; 1024]), 1024);
        let zstd = Descriptor::new(&format!("{TAR}+zstd"), Digest::of(b"zstd"), 1024);
        let name = setup.add_image("image", "linux", &[tar, zstd]);
        let refused = |result: Result<()>| {
            let error = result.unwrap_err();
            assert_eq!(error.code(), codes::ERROR_NOT_SUPPORTED, "{error:#}");
        };

        // The registry has neither layer, so asking for one would be another
        // error.
        let check = |is_unpacked| check(setup.start(&name), &setup.downloads, |_| is_unpacked);
        refused(check(false));
        check(true).unwrap();

        setup.registry.add(TAR, &[0; 1024]);
        refused(setup.pull(&name, PullOptions::new()).map(drop));
    }

    #[test]
    fn the_code_of_an_error_tells_why_a_pull_failed() {
        let setup = Setup::new("errors");
        let registry = &setup.registry;
        let code_for = |name: &ImageRef| {
            let error = setup.pull(name, PullOptions::new()).unwrap_err();
            println!("{error:#}");
            error.code()
        };

        for (tag, status, content, expected) in [
            ("missing", 404, "", codes::ERROR_NOT_FOUND),
            ("private", 401, "", codes::ERROR_ACCESS_DENIED),
            ("busy", 429, "", codes::ERROR_NETWORK_UNREACHABLE),
            ("down", 503, "", codes::ERROR_NETWORK_UNREACHABLE),
            ("damaged", 200, "{", codes::ERROR_INVALID_DATA),
        ] {
            registry.set(tag, status, content.as_bytes());
            assert_eq!(code_for(&registry.image(tag)), expected, "{tag}");
        }
        // Nobody listens there.
        let address = TcpListener::bind("127.0.0.1:0").unwrap().local_addr();
        let name = format!("{}/image:tag", address.unwrap()).parse().unwrap();
        assert_eq!(code_for(&name), codes::ERROR_NETWORK_UNREACHABLE);

        let layers = [registry.add(TAR, &[0; 1024])];
        let name = setup.add_image("other", "windows", &layers);
        assert_eq!(code_for(&name), codes::ERROR_NOT_SUPPORTED);
        let name = setup.add_image("wrong", "linux", &layers);
        registry.set(&layers[0].digest.to_string(), 200, &[1; 1024]);
        assert_eq!(code_for(&name), codes::ERROR_CRC);

        let comment = "x".repeat(1 << 20);
        let name = registry.add_image("long", &json!({ "comment": comment }), &[]);
        assert_eq!(code_for(&name), codes::ERROR_INVALID_DATA);

        let pull = setup.start(&name).cancel_on(Arc::new(true.into()));
        let error = download(pull, &setup.downloads, |_| false).unwrap_err();
        assert_eq!(error.code(), codes::ERROR_CANCELLED);
    }

    #[test]
    fn a_disk_only_shows_up_with_what_its_name_promises() {
        let folder = temp_dir("disk");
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
        assert_eq!(stacked(&twice), ["empty", "app", "base"].map(PathBuf::from));
        let hidden = [&layers[..], &[("new", true), ("top", false)]].concat();
        assert_eq!(stacked(&hidden), ["top", "new"].map(PathBuf::from));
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
