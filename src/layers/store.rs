// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! [`LayerStore`]: a folder of unpacked layers that images share.
//!
//! On disk, the layer with chain ID `sha256:<hex>` is the folder `<hex>`,
//! and `<hex>.json` describes it. The description is written last, so a
//! layer without one is an unfinished import. The folder name never changes,
//! since HCS identifies a layer by it.

use std::fs::{File, OpenOptions};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};
use windows_sys::Win32::Storage::FileSystem::{LOCKFILE_EXCLUSIVE_LOCK, LockFileEx};
use windows_sys::Win32::System::IO::OVERLAPPED;
use winerror_rs::{Error, Result};

use super::decompressed;
use super::hash::Sha256;
use super::import::io_error;
use super::unpack::archive_error;
use super::{export_sandbox, import_base_layer, import_layer, layer_data};
use crate::error::invalid;
use crate::schema::layer_management::LayerData;
use crate::storage::{self, Sandbox};

/// A folder of unpacked layers, each stored once however many images use it.
///
/// Layers are identified as in the OCI image specification. A layer's *diff
/// ID* is the SHA-256 digest of its uncompressed tar, listed in the image's
/// configuration. Its *chain ID* also covers the layers below it, and names
/// the unpacked result.
///
/// Several threads and processes can use one store: importing a layer that
/// another is importing waits for it. A layer only shows up in the store
/// once it is complete and its content matched its diff ID.
///
/// ```no_run
/// # fn main() -> winerror_rs::Result<()> {
/// # let (diff_ids, archives): (Vec<String>, Vec<std::fs::File>) = Default::default();
/// use std::path::Path;
///
/// use hcs_rs::layers::LayerStore;
///
/// let store = LayerStore::open(Path::new(r"C:\layers"))?;
/// let mut top = None;
/// // From the base layer up.
/// for (diff_id, archive) in diff_ids.iter().zip(archives) {
///     top = Some(store.import(diff_id, top.as_ref(), archive)?);
/// }
/// let top = top.unwrap();
/// let sandbox = top.create_sandbox(Path::new(r"C:\containers\one.vhdx"))?;
/// let mounted = sandbox.mount(&top.layer_data()?)?;
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayerStore {
    root: PathBuf,
}

/// A layer in a [`LayerStore`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredLayer {
    root: PathBuf,
    /// From this layer down to the base layer.
    chain: Vec<Description>,
}

/// The content of a layer's `.json` file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Description {
    chain_id: String,
    diff_id: String,
    /// The chain ID of the layer below, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    parent: Option<String>,
    has_utility_vm: bool,
}

/// The hex part of a `sha256:<hex>` digest. It is used in paths, so anything
/// else is refused.
fn digest_hex(digest: &str) -> Result<&str> {
    digest
        .strip_prefix("sha256:")
        .filter(|hex| {
            hex.len() == 64
                && hex
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        })
        .ok_or_else(|| {
            invalid(format!(
                "{digest:?} is not a digest like sha256:<64 lowercase hex digits>"
            ))
        })
}

/// The chain ID of the layer `diff_id` on top of the layer whose chain ID is
/// `parent`. A base layer's is its diff ID.
pub fn chain_id(diff_id: &str, parent: Option<&str>) -> Result<String> {
    digest_hex(diff_id)?;
    let Some(parent) = parent else {
        return Ok(diff_id.to_owned());
    };
    digest_hex(parent)?;
    let mut hash = Sha256::new()?;
    hash.update(format!("{parent} {diff_id}").as_bytes())?;
    hash.finish()
}

impl LayerStore {
    /// Opens the store in the folder `root`, creating it if needed.
    pub fn open(root: &Path) -> Result<Self> {
        // HCS needs absolute paths.
        let root = std::path::absolute(root).map_err(|error| io_error(error, root))?;
        std::fs::create_dir_all(&root).map_err(|error| io_error(error, &root))?;
        Ok(Self { root })
    }

    /// The store's folder.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The layer with this chain ID, or `None` if it isn't in the store.
    pub fn get(&self, chain_id: &str) -> Result<Option<StoredLayer>> {
        let mut chain = Vec::new();
        let mut next = Some(chain_id.to_owned());
        while let Some(id) = next {
            let Some(description) = self.describe(&id)? else {
                if chain.is_empty() {
                    return Ok(None);
                }
                return Err(corrupt(format!(
                    "layer {chain_id} is in the store, but {id} below it is not"
                )));
            };
            next = description.parent.clone();
            chain.push(description);
        }
        Ok(Some(StoredLayer {
            root: self.root.clone(),
            chain,
        }))
    }

    /// Every layer in the store, in no particular order.
    pub fn list(&self) -> Result<Vec<StoredLayer>> {
        let _store = self.lock("store", false)?;
        self.descriptions()?
            .into_iter()
            .filter_map(|layer| self.get(&layer.chain_id).transpose())
            .collect()
    }

    /// Imports the layer in `archive`, a tar or gzipped tar, on top of
    /// `parent`, or as a base layer. If the store already has the layer,
    /// `archive` isn't read.
    ///
    /// `diff_id` is the digest of the uncompressed tar. If the content
    /// doesn't match it, the import fails with `ERROR_CRC` and leaves
    /// nothing in the store.
    pub fn import(
        &self,
        diff_id: &str,
        parent: Option<&StoredLayer>,
        archive: impl Read,
    ) -> Result<StoredLayer> {
        let chain_id = chain_id(diff_id, parent.map(StoredLayer::chain_id))?;
        let hex = digest_hex(&chain_id)?;
        // Keeps the parent from being removed.
        let _store = self.lock("store", false)?;
        let _layer = self.lock(hex, true)?;
        if let Some(layer) = self.get(&chain_id)? {
            return Ok(layer);
        }
        let parents = match parent {
            None => Vec::new(),
            Some(parent) => self
                .get(parent.chain_id())?
                .ok_or_else(|| {
                    invalid(format!(
                        "the parent layer {} is not in the store",
                        parent.chain_id()
                    ))
                })?
                .paths(),
        };

        self.remove_unfinished(hex)?;
        let path = self.root.join(hex);
        let imported = (|| {
            let mut tar = Hashed::new(decompressed(archive).map_err(archive_error)?)?;
            let imported = if parents.is_empty() {
                import_base_layer(&path, &mut tar)?
            } else {
                import_layer(&path, &mut tar, &parents)?
            };
            // Whatever follows the tar's end is part of the digest too.
            io::copy(&mut tar, &mut io::sink()).map_err(|error| io_error(error, &path))?;
            let found = tar.hash.finish()?;
            if found != diff_id {
                return Err(Error::with_detail(
                    winerror_rs::HResult::from_win32(ERROR_CRC),
                    format!("the layer's digest is {found}, not {diff_id}"),
                ));
            }
            self.write_description(&Description {
                chain_id: chain_id.clone(),
                diff_id: diff_id.to_owned(),
                parent: parent.map(|parent| parent.chain_id().to_owned()),
                has_utility_vm: imported.has_utility_vm,
            })
        })();
        if let Err(error) = imported {
            // The next import tries again if this fails.
            let _ = self.remove_unfinished(hex);
            return Err(error);
        }
        self.get(&chain_id)?
            .ok_or_else(|| corrupt(format!("layer {chain_id} was removed while importing it")))
    }

    /// Stores what a container changed in `sandbox`, which was created on
    /// `parent`, as a new layer. The sandbox must not be mounted.
    pub fn commit(&self, sandbox: &Sandbox, parent: &StoredLayer) -> Result<StoredLayer> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let archive = TempFile(
            self.root
                .join(format!("commit-{}-{number}.tar", std::process::id())),
        );
        let write_error = |error| io_error(error, &archive.0);

        let file = File::create_new(&archive.0).map_err(write_error)?;
        let mut tar = Hashed::new(BufWriter::with_capacity(1 << 20, file))?;
        export_sandbox(sandbox, &parent.paths(), &mut tar)?;
        tar.inner.flush().map_err(write_error)?;
        let diff_id = tar.hash.finish()?;
        drop(tar.inner);
        let file = File::open(&archive.0).map_err(write_error)?;
        self.import(&diff_id, Some(parent), BufReader::new(file))
    }

    /// Removes a layer from the store. Fails with `ERROR_BUSY` if another
    /// layer is on top of it.
    ///
    /// The store doesn't know about sandboxes, so remove the sandboxes that
    /// were created on the layer first.
    pub fn remove(&self, layer: &StoredLayer) -> Result<()> {
        let hex = digest_hex(layer.chain_id())?;
        let _store = self.lock("store", true)?;
        let child = self
            .descriptions()?
            .into_iter()
            .find(|other| other.parent.as_deref() == Some(layer.chain_id()));
        if let Some(child) = child {
            return Err(Error::with_detail(
                winerror_rs::HResult::from_win32(ERROR_BUSY),
                format!("layer {} is on top of it", child.chain_id),
            ));
        }
        // Without its description, whatever is left is an unfinished import.
        remove_file(&self.root.join(format!("{hex}.json")))?;
        self.remove_unfinished(hex)?;
        // Importers hold the store's lock too, so nobody waits for this one.
        remove_file(&self.root.join(format!("{hex}.lock")))
    }

    fn describe(&self, chain_id: &str) -> Result<Option<Description>> {
        let path = self.root.join(format!("{}.json", digest_hex(chain_id)?));
        let text = match std::fs::read(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(io_error(error, &path)),
        };
        let description: Description = serde_json::from_slice(&text)
            .map_err(|error| corrupt(format!("{}: {error}", path.display())))?;
        if description.chain_id != chain_id {
            return Err(corrupt(format!(
                "{} describes {}",
                path.display(),
                description.chain_id
            )));
        }
        Ok(Some(description))
    }

    fn descriptions(&self) -> Result<Vec<Description>> {
        let mut found = Vec::new();
        for name in self.names()? {
            if let Some(hex) = name.strip_suffix(".json") {
                let id = format!("sha256:{hex}");
                if digest_hex(&id).is_ok() {
                    found.extend(self.describe(&id)?);
                }
            }
        }
        Ok(found)
    }

    /// Writes the description under another name first, so nobody reads
    /// half of it.
    fn write_description(&self, description: &Description) -> Result<()> {
        let hex = digest_hex(&description.chain_id)?;
        let partial = self.root.join(format!("{hex}.json-partial"));
        let text = serde_json::to_vec_pretty(description).expect("Description serializes");
        File::create(&partial)
            .and_then(|mut file| {
                file.write_all(&text)?;
                file.sync_all()
            })
            .and_then(|()| std::fs::rename(&partial, self.root.join(format!("{hex}.json"))))
            .map_err(|error| io_error(error, &partial))
    }

    fn names(&self) -> Result<Vec<String>> {
        std::fs::read_dir(&self.root)
            .and_then(|entries| {
                entries
                    .map(|entry| Ok(entry?.file_name().to_string_lossy().into_owned()))
                    .collect()
            })
            .map_err(|error| io_error(error, &self.root))
    }

    /// Removes what an import that didn't finish left behind.
    fn remove_unfinished(&self, hex: &str) -> Result<()> {
        let staging = format!("{hex}.import-");
        for name in self.names()? {
            let path = self.root.join(&name);
            if name == hex || name.starts_with(&staging) {
                storage::remove_image(&path)?;
            } else if name == format!("{hex}.json-partial") {
                remove_file(&path)?;
            }
        }
        Ok(())
    }

    /// Locks `<name>.lock`, waiting for other holders. Released on drop.
    fn lock(&self, name: &str, exclusive: bool) -> Result<File> {
        let path = self.root.join(format!("{name}.lock"));
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .map_err(|error| io_error(error, &path))?;
        let flags = if exclusive {
            LOCKFILE_EXCLUSIVE_LOCK
        } else {
            0
        };
        let mut overlapped = OVERLAPPED::default();
        // SAFETY: the handle is open and synchronous, so the call is done
        // with `overlapped` when it returns.
        if unsafe { LockFileEx(file.as_raw_handle(), flags, 0, 1, 0, &mut overlapped) } == 0 {
            return Err(io_error(io::Error::last_os_error(), &path));
        }
        Ok(file)
    }
}

impl StoredLayer {
    /// The layer's chain ID.
    pub fn chain_id(&self) -> &str {
        &self.chain[0].chain_id
    }

    /// The layer's diff ID.
    pub fn diff_id(&self) -> &str {
        &self.chain[0].diff_id
    }

    /// The chain ID of the layer below, or `None` for a base layer.
    pub fn parent_chain_id(&self) -> Option<&str> {
        self.chain[0].parent.as_deref()
    }

    /// Whether the layer has a utility VM image, for Hyper-V isolation.
    pub fn has_utility_vm(&self) -> bool {
        self.chain[0].has_utility_vm
    }

    /// The folder of the utility VM image for containers on this layer: its
    /// own or the nearest one below. `None` if the image has none.
    pub fn utility_vm(&self) -> Option<PathBuf> {
        let layer = self.chain.iter().find(|layer| layer.has_utility_vm)?;
        Some(self.path_of(layer).join(storage::UTILITY_VM_FOLDER))
    }

    /// The layer's folder. Don't rename it: HCS identifies the layer by it.
    pub fn path(&self) -> PathBuf {
        self.path_of(&self.chain[0])
    }

    /// The folders of this layer and those below it, down to the base layer.
    pub fn paths(&self) -> Vec<PathBuf> {
        self.chain.iter().map(|layer| self.path_of(layer)).collect()
    }

    /// This layer and those below it, as HCS describes them.
    pub fn layer_data(&self) -> Result<LayerData> {
        layer_data(&self.paths())
    }

    /// Creates a sandbox VHD at `vhd` for a container on this layer. Mount
    /// it with [`layer_data`](Self::layer_data).
    pub fn create_sandbox(&self, vhd: &Path) -> Result<Sandbox> {
        let base = self.chain.last().expect("a chain has a layer");
        Sandbox::create(vhd, &self.path_of(base))
    }

    fn path_of(&self, layer: &Description) -> PathBuf {
        let hex = layer.chain_id.trim_start_matches("sha256:");
        self.root.join(hex)
    }
}

const ERROR_CRC: u32 = windows_sys::Win32::Foundation::ERROR_CRC;
const ERROR_BUSY: u32 = windows_sys::Win32::Foundation::ERROR_BUSY;

fn corrupt(detail: String) -> Error {
    Error::with_detail(
        winerror_rs::HResult::from_win32(windows_sys::Win32::Foundation::ERROR_FILE_CORRUPT),
        detail,
    )
}

fn remove_file(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(io_error(error, path)),
        _ => Ok(()),
    }
}

/// A file that is deleted on drop.
struct TempFile(PathBuf);

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Hashes what is read or written through it.
struct Hashed<T> {
    inner: T,
    hash: Sha256,
}

impl<T> Hashed<T> {
    fn new(inner: T) -> Result<Self> {
        Ok(Self {
            inner,
            hash: Sha256::new()?,
        })
    }
}

impl<R: Read> Read for Hashed<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let read = self.inner.read(buffer)?;
        self.hash
            .update(&buffer[..read])
            .map_err(io::Error::other)?;
        Ok(read)
    }
}

impl<W: Write> Write for Hashed<W> {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        let written = self.inner.write(buffer)?;
        self.hash
            .update(&buffer[..written])
            .map_err(io::Error::other)?;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chain_ids() {
        // The digests of "a" and "b".
        let a = "sha256:ca978112ca1bbdcafac231b39a23dc4da786eff8147c4e72b9807785afee48bb";
        let b = "sha256:3e23e8160039594a33894f6564e1b1348bbd7a0088d42c4acb73eeaed59c009d";
        assert_eq!(chain_id(a, None).unwrap(), a);
        assert_eq!(chain_id(b, Some(a)).unwrap(), EXPECTED);
    }

    const EXPECTED: &str =
        "sha256:51c0c8ace48498d6f5fee6b0592cc06f2da0f3cbe09c5a34a97dce85c3889676";

    #[test]
    fn digests_that_are_not_file_names_are_refused() {
        for bad in ["", "sha256:", "sha512:ab", "sha256:../../x", "ca978112"] {
            assert!(chain_id(bad, None).is_err(), "{bad}");
        }
        assert!(digest_hex(&format!("sha256:{}", "A".repeat(64))).is_err());
        assert!(digest_hex(&format!("sha256:{}", "a".repeat(63))).is_err());
    }
}
