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
//! and `<hex>.json` describes it. The description is written last and deleted
//! before the folder's content, so a layer is only complete with both. The
//! folder name never changes, since HCS identifies a layer by it. What else
//! there can be of a layer while it is imported or removed, and after a crash,
//! has names that [`is_unfinished`] knows.

use std::collections::BTreeSet;
use std::fs::{File, OpenOptions};
use std::io::{self, BufReader, BufWriter, Read, Seek as _, Write as _};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::Storage::FileSystem::{
    CreateDirectoryW, FILE_FLAG_DELETE_ON_CLOSE, LOCKFILE_EXCLUSIVE_LOCK, LockFileEx,
};
use windows_sys::Win32::System::IO::OVERLAPPED;
use winerror_rs::{Error, Result, codes};
use winutils_rs::security::SecurityDescriptor;

use super::decompressed;
use super::hash::{Hashed, Sha256};
use super::import::{LayerImport, io_error};
use super::unpack::archive_error;
use super::{export_sandbox, layer_data};
use crate::error::{invalid, unexpected};
use crate::ffi::{WideArg, check_bool};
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
/// another is importing waits for it. The empty files that end in `.lock` are
/// for that. A layer only shows up in the store once it is complete and its
/// content matched its diff ID.
///
/// If a program is killed during an import, what it leaves doesn't count as a
/// layer. The next import of the layer replaces it, and
/// [`leftovers`](LayerStore::leftovers) finds it.
///
/// The folder `downloads` in the store belongs to `LayerStore::pull`, which
/// deletes layers from it. Don't share it with other programs, and don't keep
/// images there.
///
/// Windows writes files to the disk later. If the power fails shortly after an
/// import, files of the layer can lack their content, and the store doesn't
/// notice. Remove the layer and import it again then. A file `commit-*.tar` can
/// be left too, and can be deleted.
///
/// ```no_run
/// # fn main() -> hcs_rs::Result<()> {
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
    import: LayerImport,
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
    ///
    /// Who can write to the folder decides what containers and VMs run. So if
    /// `open` creates it, only the system and administrators have access to it,
    /// and to the folders above it that were missing. Containers and VMs need no
    /// more. A folder that exists keeps its access list. Make sure that it lets
    /// nobody else write: by default, all users can change what was created in
    /// `C:\`.
    pub fn open(root: &Path) -> Result<Self> {
        // HCS needs absolute paths.
        let root = std::path::absolute(root).map_err(|error| io_error(error, root))?;
        create_private_folder(&root)?;
        Ok(Self {
            root,
            import: LayerImport::new(),
        })
    }

    /// Lets this `LayerStore` import layers with `options`, also in
    /// [`commit`](Self::commit) and in pulls. Layers that are in the store stay
    /// as they are, so all programs that use its folder should set the same.
    pub fn with_import_options(mut self, options: LayerImport) -> Self {
        self.import = options;
        self
    }

    /// The store's folder.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The layer with this chain ID, or `None` if the store doesn't have it, or
    /// if it or a layer below it isn't complete.
    pub fn get(&self, chain_id: &str) -> Result<Option<StoredLayer>> {
        let mut chain = Vec::new();
        let mut next = Some(chain_id.to_owned());
        while let Some(id) = next {
            let Some(description) = self.describe(&id)? else {
                return Ok(None);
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

    /// The chain IDs of layers that aren't complete, but have files in the store,
    /// in no particular order. A program that is killed while it imports or
    /// removes a layer leaves such files. Damaged layers count too, and so do
    /// those on top of them. Waits until no import runs.
    pub fn leftovers(&self) -> Result<Vec<String>> {
        let _store = self.lock("store", true)?;
        let mut found = BTreeSet::new();
        for name in self.names()? {
            let Some((chain_id, rest)) = split_name(&name) else {
                continue;
            };
            let is_left = match rest {
                "" | ".json" => self.get(&chain_id)?.is_none(),
                _ => is_unfinished(rest),
            };
            if is_left {
                found.insert(chain_id);
            }
        }
        Ok(found.into_iter().collect())
    }

    /// Deletes what there is of a layer that isn't complete, such as one of
    /// [`leftovers`](Self::leftovers). A complete layer stays. Waits until no
    /// import runs.
    ///
    /// The next import of the layer does this too.
    pub fn remove_leftovers(&self, chain_id: &str) -> Result<()> {
        let hex = digest_hex(chain_id)?;
        let _store = self.lock("store", true)?;
        if self.get(chain_id)?.is_some() {
            return self.delete_unfinished(hex);
        }
        self.delete_with_lock(hex)
    }

    /// Imports the layer in `archive`, a tar or gzipped tar, on top of
    /// `parent`, or as a base layer. If the store already has the layer,
    /// `archive` isn't read.
    ///
    /// `diff_id` is the digest of the uncompressed tar. If the content
    /// doesn't match it, the import fails with `ERROR_CRC` and leaves
    /// nothing in the store. See [`LayerImport`] for progress and stopping.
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

        self.delete(hex)?;
        let path = self.root.join(hex);
        let imported = (|| {
            let mut tar = Hashed::new(decompressed(archive).map_err(archive_error)?)?;
            let imported = if parents.is_empty() {
                self.import.import_base(&path, &mut tar)?
            } else {
                self.import.import(&path, &parents, &mut tar)?
            };
            tar.verify(diff_id)?;
            self.write_description(&Description {
                chain_id: chain_id.clone(),
                diff_id: diff_id.to_owned(),
                parent: parent.map(|parent| parent.chain_id().to_owned()),
                has_utility_vm: imported.has_utility_vm,
            })
        })();
        if let Err(error) = imported {
            // The next import tries again if this fails.
            let _ = self.delete(hex);
            return Err(error);
        }
        self.get(&chain_id)?
            .ok_or_else(|| unexpected(format!("layer {chain_id} disappeared during its import")))
    }

    /// Stores what a container changed in `sandbox`, which was created on
    /// `parent`, as a new layer. The sandbox must not be mounted, so shut the
    /// container down and close it first.
    ///
    /// The archive that the diff ID belongs to isn't kept, and another export
    /// can give other bytes. To push the layer to a registry, write the archive
    /// yourself with [`export_sandbox`], and [`import`](Self::import) it with its
    /// SHA-256 digest as the diff ID.
    pub fn commit(&self, sandbox: &Sandbox, parent: &StoredLayer) -> Result<StoredLayer> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("commit-{}-{number}.tar", std::process::id());
        let path = self.root.join(name);
        let file_error = |error| io_error(error, &path);

        // Windows deletes the file with its last handle, also if the program is
        // killed. After a power failure there can be an old one.
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .share_mode(0)
            .custom_flags(FILE_FLAG_DELETE_ON_CLOSE)
            .open(&path)
            .map_err(file_error)?;
        let mut tar = Hashed::new(BufWriter::with_capacity(1 << 20, &file))?;
        export_sandbox(sandbox, &parent.paths(), &mut tar)?;
        let diff_id = tar.written()?;
        file.rewind().map_err(file_error)?;
        self.import(&diff_id, Some(parent), BufReader::new(file))
    }

    /// Removes a layer from the store. Waits until no import runs.
    ///
    /// Fails with `ERROR_BUSY` if another layer is on top of it, and with
    /// `ERROR_ACCESS_DENIED` if a container or a VM uses it. The layer stays as
    /// it is then. If not all of its files can be deleted after that, it fails
    /// too, but the layer is no longer in the store, and
    /// [`remove_leftovers`](Self::remove_leftovers) can delete the rest.
    ///
    /// Remove the sandboxes that were created on the layer first. The store
    /// doesn't know about them, and Windows only protects the layer of a mounted
    /// one once a file of it was read.
    pub fn remove(&self, layer: &StoredLayer) -> Result<()> {
        let hex = digest_hex(layer.chain_id())?;
        let _store = self.lock("store", true)?;
        let child = self
            .descriptions()?
            .into_iter()
            .find(|other| other.parent.as_deref() == Some(layer.chain_id()));
        if let Some(child) = child {
            return Err(Error::with_detail(
                codes::ERROR_BUSY,
                format!("layer {} is on top of it", child.chain_id),
            ));
        }
        self.delete_with_lock(hex)
    }

    /// The description of a layer. `None` if there is none, if it is damaged, or
    /// if the layer's folder is gone.
    fn describe(&self, chain_id: &str) -> Result<Option<Description>> {
        let folder = self.root.join(digest_hex(chain_id)?);
        let path = folder.with_extension("json");
        let text = match std::fs::read(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(io_error(error, &path)),
        };
        let is_valid = |it: &Description| {
            let id = self::chain_id(&it.diff_id, it.parent.as_deref());
            id.is_ok_and(|id| id == chain_id && id == it.chain_id)
        };
        let description = serde_json::from_slice(&text).ok().filter(is_valid);
        Ok(description.filter(|_| folder.is_dir()))
    }

    fn descriptions(&self) -> Result<Vec<Description>> {
        let mut found = Vec::new();
        for name in self.names()? {
            if let Some((chain_id, ".json")) = split_name(&name) {
                found.extend(self.describe(&chain_id)?);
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

    /// Deletes a layer, complete or not, and the file that importers lock. They
    /// hold the store's lock too, as the caller does, so nobody waits for it.
    fn delete_with_lock(&self, hex: &str) -> Result<()> {
        self.delete(hex)?;
        remove_file(&self.root.join(format!("{hex}.lock")))
    }

    /// Deletes a layer, complete or not. If something uses it, this fails, and
    /// the layer stays as it is.
    fn delete(&self, hex: &str) -> Result<()> {
        self.delete_unfinished(hex)?;
        let folder = self.root.join(hex);
        // Windows refuses this while a file in the folder is open.
        let renamed = std::fs::rename(&folder, self.root.join(format!("{hex}{REMOVING}")));
        match renamed {
            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                let what = format!("could not remove {}, maybe it is in use", folder.display());
                return Err(Error::from(error).context(what));
            }
            _ => {}
        }
        remove_file(&folder.with_extension("json"))?;
        self.delete_unfinished(hex)
    }

    /// Deletes what an import or a removal needed in the meantime.
    fn delete_unfinished(&self, hex: &str) -> Result<()> {
        for name in self.names()? {
            if !name.strip_prefix(hex).is_some_and(is_unfinished) {
                continue;
            }
            let path = self.root.join(&name);
            if path.is_dir() {
                storage::remove_image(&path)
                    .map_err(|error| error.context(format_args!("could not delete {name}")))?;
            } else {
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
    /// it with [`layer_data`](Self::layer_data). It can grow to 20 GiB, or to the
    /// [size](LayerImport::container_vhd_size) that the base layer was imported
    /// with. To let it grow further, [expand](Sandbox::expand) it.
    pub fn create_sandbox(&self, vhd: &Path) -> Result<Sandbox> {
        let base = self.chain.last().expect("a chain has a layer");
        Sandbox::create(vhd, &self.path_of(base))
    }

    fn path_of(&self, layer: &Description) -> PathBuf {
        let hex = layer.chain_id.trim_start_matches("sha256:");
        self.root.join(hex)
    }
}

/// Creates the folder `path`, and those above it that don't exist, with access
/// for the system and administrators only from the start.
fn create_private_folder(path: &Path) -> Result<()> {
    let security = SecurityDescriptor::from_sddl("D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)")?;
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: security.as_ptr(),
        bInheritHandle: 0,
    };
    let missing = path.ancestors().take_while(|folder| !folder.is_dir());
    for folder in missing.collect::<Vec<_>>().into_iter().rev() {
        let name = WideArg::path(folder)?;
        // SAFETY: the name is NUL-terminated, and the security descriptor lives
        // across the call.
        let created = check_bool(unsafe { CreateDirectoryW(name.as_ptr(), &attributes) });
        // Another program can have created it in the meantime.
        if !folder.is_dir() {
            created.map_err(|error| error.context(folder.display()))?;
        }
    }
    Ok(())
}

/// Added to a layer's name before it is deleted.
const REMOVING: &str = "-removing";

/// Whether a file or folder with a layer's name and then `rest` is only there
/// while the layer is imported or removed.
fn is_unfinished(rest: &str) -> bool {
    [REMOVING, ".json-partial"].contains(&rest) || rest.starts_with(".import-")
}

/// Splits the name of a file in the store into the layer's chain ID and the
/// rest. `None` for files that aren't a layer's.
fn split_name(name: &str) -> Option<(String, &str)> {
    let (hex, rest) = name.split_at_checked(64)?;
    let chain_id = format!("sha256:{hex}");
    digest_hex(&chain_id).is_ok().then_some((chain_id, rest))
}

fn remove_file(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(io_error(error, path)),
        _ => Ok(()),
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
    fn layers_that_are_not_complete_are_left_over() {
        let root = std::env::temp_dir().join(format!("hcs-rs-leftovers-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir(&root).unwrap();
        let store = LayerStore::open(&root).unwrap();
        let diff_id = |digit: &str| format!("sha256:{}", digit.repeat(64));
        let path = |id: &str, rest: &str| root.join(format!("{}{rest}", digest_hex(id).unwrap()));
        let add = |digit: &str, parent: Option<&String>| {
            let description = Description {
                chain_id: chain_id(&diff_id(digit), parent.map(String::as_str)).unwrap(),
                diff_id: diff_id(digit),
                parent: parent.cloned(),
                has_utility_vm: false,
            };
            std::fs::create_dir(path(&description.chain_id, "")).unwrap();
            store.write_description(&description).unwrap();
            description.chain_id
        };
        let base = add("1", None);
        let top = add("2", Some(&base));

        let no_description = add("3", None);
        std::fs::remove_file(path(&no_description, ".json")).unwrap();
        let no_folder = add("4", None);
        std::fs::remove_dir(path(&no_folder, "")).unwrap();
        let no_parent = add("5", Some(&no_folder));
        let damaged = add("6", None);
        std::fs::write(path(&damaged, ".json"), "{").unwrap();
        let other_layer = add("7", None);
        std::fs::copy(path(&base, ".json"), path(&other_layer, ".json")).unwrap();
        let importing = diff_id("8");
        std::fs::create_dir(path(&importing, ".import-1-0")).unwrap();
        std::fs::write(path(&importing, ".lock"), "").unwrap();
        let removing = diff_id("9");
        std::fs::create_dir(path(&removing, REMOVING)).unwrap();
        std::fs::create_dir(root.join("not a layer")).unwrap();

        let list = || {
            let layers = store.list().unwrap().into_iter();
            BTreeSet::from_iter(layers.map(|layer| layer.chain_id().to_owned()))
        };
        let complete = BTreeSet::from([base.clone(), top.clone()]);
        assert_eq!(list(), complete);
        let left = BTreeSet::from([
            no_description,
            no_folder,
            no_parent,
            damaged,
            other_layer,
            importing,
            removing,
        ]);
        assert_eq!(BTreeSet::from_iter(store.leftovers().unwrap()), left);
        assert!(left.iter().all(|id| store.get(id).unwrap().is_none()));

        for id in left.iter().chain(&complete) {
            store.remove_leftovers(id).unwrap();
        }
        assert!(store.leftovers().unwrap().is_empty());
        assert_eq!(list(), complete);
        let [base, top] = [base, top].map(|id| store.get(&id).unwrap().unwrap());
        assert_eq!(store.remove(&base).unwrap_err().code(), codes::ERROR_BUSY);
        store.remove(&top).unwrap();
        store.remove(&base).unwrap();
        let names = BTreeSet::from_iter(store.names().unwrap());
        assert_eq!(
            names,
            ["not a layer", "store.lock"].map(String::from).into()
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn digests_that_are_not_file_names_are_refused() {
        for bad in ["", "sha256:", "sha512:ab", "sha256:../../x", "ca978112"] {
            assert!(chain_id(bad, None).is_err(), "{bad}");
        }
        assert!(digest_hex(&format!("sha256:{}", "A".repeat(64))).is_err());
        assert!(digest_hex(&format!("sha256:{}", "a".repeat(63))).is_err());
    }
}
