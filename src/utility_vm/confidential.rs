// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Confidential VMs: memory and state that the host can't read, and proof of
//! it for whoever talks to them.
//!
//! **Not tested on real hardware.** The machines that run this crate's tests
//! can't run confidential VMs, so none has booted with this code. It follows
//! what [hcsshim](https://github.com/microsoft/hcsshim) does. The tests
//! cover the VMs' documents, and the parts that also work with an ordinary
//! Linux VM.
//!
//! A confidential VM needs a processor with AMD SEV-SNP, a Windows version
//! that can use it, and files to boot from that Microsoft builds for this.
//! hcs-rs doesn't make those files.
//!
//! The host can still decide what to run in the VM, so the VM gets a
//! [`SecurityPolicy`] with what it may do. The processor signs the policy's
//! digest as part of the VM's attestation report. The agent in the VM refuses
//! any other policy, and whatever the policy doesn't allow.
//!
//! HCS doesn't talk to the agent of a confidential VM. This program does,
//! with a [`GuestListener`](crate::guest::GuestListener):
//!
//! ```no_run
//! # fn main() -> hcs_rs::Result<()> {
//! use std::path::Path;
//! use std::time::Duration;
//!
//! use hcs_rs::guest::GuestListener;
//! use hcs_rs::utility_vm::UtilityVm;
//! use hcs_rs::utility_vm::confidential::SecurityPolicy;
//!
//! let policy = SecurityPolicy::new(&std::fs::read("policy.rego")?)?;
//! let vm = UtilityVm::confidential_linux(
//!     "vm",
//!     Path::new(r"C:\vm\kernel.vmgs"),
//!     Path::new(r"C:\vm\rootfs-verity.vhd"),
//!     &policy,
//! )
//! .create()?;
//! let mut listener = GuestListener::bind(&vm)?;
//! vm.start()?;
//! let guest = listener.accept(Some(Duration::from_secs(120)))?;
//! // Before anything else.
//! guest.set_security_policy(&policy)?;
//! # Ok(())
//! # }
//! ```
//!
//! What is attached to the VM, such as with [`UtilityVm::disk`], goes through
//! that connection too. A Windows VM makes a new file system (ReFS) on every disk
//! that it mounts, which needs 30 GB or more, and only mounts disks that it can
//! write to. What needs HCS's own connection fails: [`UtilityVm::command`],
//! and creating a [`Container`](crate::container::Container) or
//! [`LinuxContainer`](crate::container::LinuxContainer) in the VM. Use
//! [`GuestConnection`](crate::guest::GuestConnection)'s functions.
//!
//! A policy can forbid the standard streams of a process, but the agent doesn't
//! say so. Reading or writing them then waits until the process has exited:
//! reading finds the end of the data, and writing fails.
//!
//! # Containers in a Linux VM
//!
//! Once it has a policy, Microsoft's agent for Linux only takes disks, folders
//! and containers the way that hcsshim sets them up. This runs a container:
//!
//! ```no_run
//! use std::path::Path;
//!
//! use hcs_rs::container::ExitStatus;
//! use hcs_rs::guest::GuestConnection;
//! use hcs_rs::utility_vm::UtilityVm;
//! use serde_json::{Value, json};
//!
//! /// `id` has 64 hexadecimal digits. `spec` is an OCI runtime specification
//! /// that the policy allows, without hooks.
//! fn run(
//!     vm: &UtilityVm,
//!     guest: &GuestConnection,
//!     id: &str,
//!     mut spec: Value,
//! ) -> hcs_rs::Result<ExitStatus> {
//!     let folder = format!("/run/gcs/c/{id}");
//!     let root = format!("{folder}/rootfs");
//!     let changes = format!("{folder}/scratch/{id}");
//!
//!     // The agent accepts the folder that is picked for a layer.
//!     let mut layer = vm.disk(Path::new(r"C:\layer.vhd")).read_only().attach()?;
//!     let scratch = vm.disk(Path::new(r"C:\scratch.vhdx")).encrypted();
//!     let mut scratch = scratch.guest_path(&folder).attach()?;
//!     let change_root = |request: &str| {
//!         guest.modify(&json!({
//!             "ResourceType": "CombinedLayers",
//!             "RequestType": request,
//!             "Settings": {
//!                 "ContainerID": id,
//!                 // The topmost comes first.
//!                 "Layers": [{ "Path": layer.guest_path() }],
//!                 "ScratchPath": changes,
//!                 "ContainerRootPath": root,
//!             },
//!         }))
//!     };
//!     change_root("Add")?;
//!
//!     spec["root"]["path"] = json!(root);
//!     spec["annotations"] = json!({
//!         "io.kubernetes.cri.container-type": "sandbox",
//!         "io.microsoft.cri.skip-pod-networking": "true",
//!     });
//!     let document = json!({
//!         "SchemaVersion": { "Major": 2, "Minor": 1 },
//!         "OciBundlePath": folder,
//!         "OciSpecification": spec,
//!         "ScratchDirPath": changes,
//!     });
//!     let container = guest.create_container(id, &document)?;
//!     container.start()?;
//!     let status = container.init().status()?;
//!     container.wait(None)?;
//!
//!     change_root("Remove")?;
//!     // This lets go of the disk, and then fails: it can't delete the folder
//!     // where the disk is mounted.
//!     let _ = guest.delete_container_state(id);
//!     scratch.detach()?;
//!     layer.detach()?;
//!     Ok(status)
//! }
//! ```
//!
//! - Every layer needs dm-verity hashes, which [`LinuxLayerImport::dm_verity`]
//!   adds. The policy has the root hashes of the layers.
//! - The disk for the changes can have [`format`](super::DiskBuilder::format)
//!   instead of [`encrypted`](super::DiskBuilder::encrypted) if the policy has
//!   `allow_unencrypted_scratch`.
//! - A container with a network has no second annotation. Its specification has
//!   the ID that [`guest_namespace`](super::NetworkBuilder::guest_namespace) chose
//!   for the namespace, as `windows.network.networkNamespace`.
//! - A folder of the host ([`UtilityVm::share`]) needs a number as its name, and
//!   the path `/run/gcs/c/<ID>/mounts/m<number>`. Share it after the container
//!   got its root.
//! - Other containers can join this one. They have `container` instead of
//!   `sandbox`, and its ID as `io.kubernetes.cri.sandbox-id`. Only they get the
//!   device for attestation reports.
//! - The order at the end matters. Once the agent fails to unmount something, it
//!   refuses every change to disks and containers.
//!
//! # Containers in a Windows VM
//!
//! Microsoft's agent for Windows takes the layers as verified CimFS images, each
//! in a file of its own ([`import_verified_block_layer`]), and an image that
//! merges them ([`BlockImage::merge_verified`]), if there are several. HCS attaches
//! such a file only if it is a virtual disk too
//! ([`BlockImage::append_vhd_footer`]). This runs a container:
//!
//! ```no_run
//! use std::path::Path;
//!
//! use hcs_rs::Guid;
//! use hcs_rs::container::ExitStatus;
//! use hcs_rs::guest::GuestConnection;
//! use hcs_rs::utility_vm::UtilityVm;
//! use serde_json::{Value, json};
//!
//! /// `spec` is an OCI runtime specification that the policy allows. Its process
//! /// has the arguments `args` and the folder `C:\`, and no user. `images` has the
//! /// file and the name of the merged image, and then those of the layers, from the
//! /// topmost down. If there is only one layer, it has only that.
//! fn run(
//!     vm: &UtilityVm,
//!     guest: &GuestConnection,
//!     id: &str,
//!     spec: &Value,
//!     args: &[&str],
//!     images: &[(&Path, &str)],
//! ) -> hcs_rs::Result<ExitStatus> {
//!     let change = |resource: &str, request: &str, settings: &Value| {
//!         guest.modify(&json!({
//!             "ResourceType": resource,
//!             "RequestType": request,
//!             "Settings": settings,
//!         }))
//!     };
//!     let (mut disks, mut cims) = (Vec::new(), Vec::new());
//!     for (file, name) in images {
//!         let disk = vm.disk(file).controller(0).read_only().unmounted();
//!         let disk = disk.attach()?;
//!         let lun = disk.disk_slot().map(|slot| slot.lun);
//!         cims.push(json!({ "CimName": name, "Lun": lun }));
//!         disks.push(disk);
//!     }
//!     let volume = Guid::new()?;
//!     let mounted = json!({
//!         "BlockCIMs": cims,
//!         "VolumeGUID": volume,
//!         // The images are in files, without a file system around them.
//!         "MountFlags": 0x10,
//!         "ContainerID": id,
//!     });
//!     change("WCOWBlockCims", "Add", &mounted)?;
//!     // An empty disk, such as `storage::create_linux_scratch` makes, which the
//!     // agent formats. It accepts the folder that is picked for it.
//!     let mut scratch = vm.disk(Path::new(r"C:\scratch.vhdx")).attach()?;
//!     let layers = format!(r"\\?\Volume{{{volume}}}\");
//!     let root = json!({
//!         "ContainerID": id,
//!         "CombinedLayers": {
//!             "ContainerRootPath": scratch.guest_path(),
//!             "Layers": [{ "Id": volume, "Path": format!("{layers}Files") }],
//!             "FilterType": "UnionFS",
//!         },
//!     });
//!     change("CWCOWCombinedLayers", "Add", &root)?;
//!
//!     let document = json!({
//!         "Spec": spec,
//!         "CWCOWHostedSystem": {
//!             "SchemaVersion": { "Major": 2, "Minor": 1 },
//!             "Container": {
//!                 "Storage": {
//!                     "Layers": [{ "Id": volume, "Path": layers }],
//!                     "Path": scratch.guest_path(),
//!                 },
//!             },
//!         },
//!     });
//!     let container = guest.create_container(id, &document)?;
//!     container.start()?;
//!     // The agent takes no other program first.
//!     let first = container.command(args[0]).args(&args[1..]);
//!     let status = first.current_dir(r"C:\").status()?;
//!     container.shutdown()?;
//!     container.wait(None)?;
//!
//!     change("CWCOWCombinedLayers", "Remove", &root)?;
//!     scratch.detach()?;
//!     change("WCOWBlockCims", "Remove", &mounted)?;
//!     for disk in disks.iter_mut().rev() {
//!         disk.detach()?;
//!     }
//!     Ok(status)
//! }
//! ```
//!
//! - The policy has the root hashes of the images, which
//!   [`BlockImage::root_hash`] reads.
//! - Set up one container at a time. The agent works on several requests at once,
//!   and hcsshim found that the VM restarts then.
//! - Here too, the agent refuses every change once it failed to unmount
//!   something.
//!
//! [`BlockImage::append_vhd_footer`]: https://docs.rs/hcs-rs/latest/x86_64-pc-windows-msvc/hcs_rs/cimfs/struct.BlockImage.html#method.append_vhd_footer
//! [`BlockImage::merge_verified`]: https://docs.rs/hcs-rs/latest/x86_64-pc-windows-msvc/hcs_rs/cimfs/struct.BlockImage.html#method.merge_verified
//! [`BlockImage::root_hash`]: https://docs.rs/hcs-rs/latest/x86_64-pc-windows-msvc/hcs_rs/cimfs/struct.BlockImage.html#method.root_hash
//! [`import_verified_block_layer`]: https://docs.rs/hcs-rs/latest/x86_64-pc-windows-msvc/hcs_rs/layers/cim/fn.import_verified_block_layer.html
//! [`LinuxLayerImport::dm_verity`]: https://docs.rs/hcs-rs/latest/x86_64-pc-windows-msvc/hcs_rs/layers/linux/struct.LinuxLayerImport.html#method.dm_verity

use std::collections::BTreeMap;
use std::path::Path;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde_json::{Value, json};
use virtdisk_rs::VirtualDisk;
use windows_sys::Win32::Security::Cryptography::{BCRYPT_SHA256_ALG_HANDLE, BCryptHash};
use winerror_rs::Result;

use super::resources::guest_request;
use super::{Guest, HV_SOCKET_ACCESS, SCSI_CONTROLLER, UtilityVm, UtilityVmBuilder};
use super::{default_topology, enable_compartments};
use crate::Guid;
use crate::error::check_nt;
use crate::json::host_path;
use crate::schema::hvsocket::{HvSocketServiceConfig, HvSocketSystemConfig};
use crate::schema::requests::ModifyRequestType;
use crate::schema::requests::guest::ModifyResourceType;
use crate::schema::virtual_machines::resources::storage::{
    Attachment, Plan9, Scsi, VirtualSmb, VirtualSmbShare, VirtualSmbShareOptions,
};
use crate::schema::virtual_machines::resources::{
    ApplySecureBootTemplateType, Chipset, HvSocket, Uefi,
};
use crate::schema::virtual_machines::{
    Devices, GuestState, GuestStateFileType, IsolationSettings, IsolationType, SecuritySettings,
};
use crate::schema::{self, VirtualMachine};
use crate::sockets::vsock_service_id;

/// Hyper-V's secure boot template "Microsoft Windows", which hcsshim uses
/// for Linux too.
const SECURE_BOOT_TEMPLATE: Guid = Guid::from_u128(0x1734c6e8_3154_4dda_ba5f_a874cc483422);

/// Tells the guest that it has to format the disk.
const UNFORMATTED_SCRATCH: Guid = Guid::from_u128(0xa7b3c5d1_4e2f_4a8b_9c6d_1e3f5a7b9c2d);

/// Everyone can listen, which hcsshim allows only for confidential VMs.
const ANYONE: &str = "D:P(A;;FA;;;WD)";

/// The ports that a Linux guest connects to while it starts: for random
/// data, for its log and, twice, for its agent.
const LINUX_PORTS: [u32; 4] = [1, 109, 0x4000_0000, 0x4000_0001];

/// hcsshim's minimum for Windows.
const WINDOWS_MEMORY_MB: u64 = 2048;

/// What a confidential VM may do, in a language that its agent knows:
/// [Rego](https://www.openpolicyagent.org/docs/policy-language) for
/// Microsoft's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecurityPolicy {
    /// In base64.
    policy: String,
    digest: [u8; 32],
    enforcer: String,
    reference: String,
    envelope: String,
}

impl SecurityPolicy {
    /// A policy from its text. Tools like hcsshim's print it in base64:
    /// decode it first.
    pub fn new(policy: &[u8]) -> Result<Self> {
        Ok(Self {
            policy: BASE64.encode(policy),
            digest: sha256(policy)?,
            enforcer: String::new(),
            reference: String::new(),
            envelope: String::new(),
        })
    }

    /// Which of the agent's enforcers reads the policy, such as `rego`. By
    /// default the agent decides. The attestation report doesn't have it.
    pub fn enforcer(mut self, name: &str) -> Self {
        name.clone_into(&mut self.enforcer);
        self
    }

    /// The contents of the signed file that comes with the VM's own files,
    /// `reference_info.cose` in hcsshim. The agent passes it on to
    /// containers, which prove with it what the VM booted.
    pub fn reference_info(mut self, contents: &[u8]) -> Self {
        self.reference = BASE64.encode(contents);
        self
    }

    /// The contents of the second such file, which has the hash of its
    /// payload instead of the payload.
    pub fn hash_envelope_reference_info(mut self, contents: &[u8]) -> Self {
        self.envelope = BASE64.encode(contents);
        self
    }

    /// The SHA-256 digest of the policy's text, which is the host data in
    /// the VM's attestation report.
    pub fn digest(&self) -> [u8; 32] {
        self.digest
    }

    /// The request that gives an agent the policy.
    pub(crate) fn request(&self) -> Value {
        let mut settings = serde_json::Map::new();
        for (name, value) in [
            ("EnforcerType", &self.enforcer),
            ("EncodedSecurityPolicy", &self.policy),
            ("EncodedUVMReference", &self.reference),
            ("EncodedUVMHashEnvelopeReference", &self.envelope),
        ] {
            if !value.is_empty() {
                settings.insert(name.to_owned(), value.as_str().into());
            }
        }
        guest_request(
            ModifyRequestType::Add,
            ModifyResourceType::SecurityPolicy,
            settings.into(),
        )
    }
}

/// The request that gives an agent an addition to its policy.
pub(crate) fn fragment_request(fragment: &[u8], media_type: &str) -> Value {
    guest_request(
        ModifyRequestType::Add,
        ModifyResourceType::SecurityPolicyFragment,
        json!({ "Fragment": BASE64.encode(fragment), "MediaType": media_type }),
    )
}

fn sha256(data: &[u8]) -> Result<[u8; 32]> {
    let mut digest = [0; 32];
    // SAFETY: the buffers have the lengths passed, and SHA-256 needs no key.
    let status = unsafe {
        BCryptHash(
            BCRYPT_SHA256_ALG_HANDLE,
            core::ptr::null(),
            0,
            data.as_ptr(),
            data.len() as u32,
            digest.as_mut_ptr(),
            digest.len() as u32,
        )
    };
    check_nt(status, || "could not hash the data".to_owned())?;
    Ok(digest)
}

/// The files of a confidential Windows VM. All but the scratch disk and the
/// empty folder come with the VM's image, and VMs can share the two disks
/// that they only read.
#[derive(Debug, Clone, Copy)]
pub struct ConfidentialWindowsFiles<'a> {
    /// The VM's own copy of the guest state (VMGS) file for its kind of
    /// isolation: `cwcow.snp.vmgs` in hcsshim.
    pub guest_state: &'a Path,
    /// The disk with the boot loader: `boot.vhd` in hcsshim.
    pub boot: &'a Path,
    /// The disk that is a CimFS image with Windows: `rootfs.vhd` in
    /// hcsshim.
    pub image: &'a Path,
    /// The VM's own disk, from [`create_windows_scratch`].
    pub scratch: &'a Path,
    /// A folder with nothing in it, which has to stay that way. hcsshim
    /// shares one with every such VM.
    pub empty_folder: &'a Path,
}

/// Creates the disk that a confidential Windows VM writes to: an empty VHDX
/// of up to `size` bytes, with the ID that tells the VM to encrypt and format
/// it.
pub fn create_windows_scratch(path: &Path, size: u64) -> Result<()> {
    let disk = VirtualDisk::create(path).size(size).create()?;
    disk.set_virtual_disk_id(UNFORMATTED_SCRATCH)
}

fn disk(path: &Path, read_only: bool) -> Attachment {
    Attachment {
        path: host_path(path),
        read_only,
        ..Attachment::default()
    }
}

fn scsi(disks: impl IntoIterator<Item = Attachment>) -> BTreeMap<String, Scsi> {
    let controller = Scsi {
        attachments: (0..).zip(disks).collect(),
        ..Scsi::default()
    };
    BTreeMap::from([(SCSI_CONTROLLER.to_owned(), controller)])
}

fn secure_boot() -> Chipset {
    Chipset {
        uefi: Some(Uefi {
            apply_secure_boot_template: Some(ApplySecureBootTemplateType::Apply),
            secure_boot_template_id: Some(SECURE_BOOT_TEMPLATE),
            ..Uefi::default()
        }),
        ..Chipset::default()
    }
}

fn isolation(policy: &SecurityPolicy, hcl_enabled: Option<bool>) -> SecuritySettings {
    SecuritySettings {
        // hcsshim never gives a confidential VM one.
        enable_tpm: Some(false),
        isolation: Some(IsolationSettings {
            isolation_type: Some(IsolationType::SecureNestedPaging),
            launch_data: Some(policy.digest.to_vec()),
            hcl_enabled,
            ..IsolationSettings::default()
        }),
    }
}

fn builder(
    id: &str,
    guest: Guest,
    files: &[&Path],
    mut machine: VirtualMachine,
) -> UtilityVmBuilder {
    machine.stop_on_reset = true;
    let builder = UtilityVmBuilder {
        id: id.to_owned(),
        owner: "hcs-rs".to_owned(),
        guest,
        files: files.iter().map(|&path| path.to_owned()).collect(),
        template: None,
        version: schema::Version { major: 2, minor: 5 },
        confidential: true,
        machine,
    };
    // The guest's memory is encrypted, so the host can't take any back.
    builder.reserve_memory()
}

impl UtilityVm {
    /// Describes a confidential Linux VM. See the
    /// [module's documentation](self): **this isn't tested on real
    /// hardware**.
    ///
    /// `guest_state` is the VM's own copy of the guest state (VMGS) file
    /// with its kernel, `kernel.vmgs` in hcsshim. `root` is the disk with
    /// its file system, which the kernel checks with dm-verity:
    /// `rootfs-verity.vhd` in hcsshim.
    ///
    /// Give the agent the same `policy` when it connects, with
    /// [`GuestConnection::set_security_policy`].
    ///
    /// [`GuestConnection::set_security_policy`]: crate::guest::GuestConnection::set_security_policy
    pub fn confidential_linux(
        id: &str,
        guest_state: &Path,
        root: &Path,
        policy: &SecurityPolicy,
    ) -> UtilityVmBuilder {
        let service = HvSocketServiceConfig {
            allow_wildcard_binds: true,
            bind_security_descriptor: Some(ANYONE.to_owned()),
            connect_security_descriptor: Some(HV_SOCKET_ACCESS.to_owned()),
            ..HvSocketServiceConfig::default()
        };
        let services = LINUX_PORTS.map(|port| (vsock_service_id(port), service.clone()));
        let machine = VirtualMachine {
            chipset: secure_boot(),
            compute_topology: default_topology(),
            devices: Devices {
                scsi: scsi([disk(root, true)]),
                hvsocket: Some(HvSocket {
                    hvsocket_config: HvSocketSystemConfig {
                        default_bind_security_descriptor: Some(ANYONE.to_owned()),
                        default_connect_security_descriptor: Some(HV_SOCKET_ACCESS.to_owned()),
                        service_table: BTreeMap::from(services),
                    },
                }),
                plan9: Some(Plan9::default()),
                ..Devices::default()
            },
            guest_state: Some(GuestState {
                guest_state_file_path: host_path(guest_state),
                guest_state_file_type: Some(GuestStateFileType::FileMode),
                // The file only has what to boot.
                force_transient_state: true,
                ..GuestState::default()
            }),
            security_settings: Some(isolation(policy, None)),
            ..VirtualMachine::default()
        };
        builder(id, Guest::Linux, &[guest_state, root], machine)
    }

    /// Describes a confidential Windows VM, with 2 GiB of memory, the
    /// least it needs. See the [module's documentation](self): **this isn't
    /// tested on real hardware**.
    ///
    /// Give the agent the same `policy` when it connects, with
    /// [`GuestConnection::set_security_policy`]. Don't
    /// [close](crate::guest::GuestConnection::close) the connection: Windows
    /// crashes when its agent loses it.
    ///
    /// [`GuestConnection::set_security_policy`]: crate::guest::GuestConnection::set_security_policy
    pub fn confidential_windows(
        id: &str,
        files: &ConfidentialWindowsFiles<'_>,
        policy: &SecurityPolicy,
    ) -> UtilityVmBuilder {
        let ConfidentialWindowsFiles {
            guest_state,
            boot,
            image,
            scratch,
            empty_folder,
        } = *files;
        let mut machine = VirtualMachine {
            // The first with what SEV-SNP needs.
            version: Some(schema::Version {
                major: 12,
                minor: 0,
            }),
            chipset: secure_boot(),
            compute_topology: default_topology(),
            devices: Devices {
                // The scratch disk has to be the first one.
                scsi: scsi([disk(scratch, false), disk(boot, true), disk(image, true)]),
                hvsocket: Some(super::default_sockets()),
                virtual_smb: Some(VirtualSmb {
                    shares: vec![VirtualSmbShare {
                        name: "defaultEmptyShare".to_owned(),
                        path: host_path(empty_folder),
                        options: VirtualSmbShareOptions {
                            read_only: true,
                            share_read: true,
                            no_oplocks: true,
                            ..VirtualSmbShareOptions::default()
                        },
                        ..VirtualSmbShare::default()
                    }],
                    direct_file_mapping_in_mb: 1024,
                }),
                ..Devices::default()
            },
            guest_state: Some(GuestState {
                guest_state_file_path: host_path(guest_state),
                guest_state_file_type: Some(GuestStateFileType::BlockStorage),
                ..GuestState::default()
            }),
            security_settings: Some(isolation(policy, Some(true))),
            ..VirtualMachine::default()
        };
        machine.compute_topology.memory.size_in_mb = WINDOWS_MEMORY_MB;
        enable_compartments(&mut machine);
        let files = [guest_state, boot, image, scratch, empty_folder];
        builder(id, Guest::Windows, &files, machine)
    }
}

impl UtilityVmBuilder {
    /// What isolates a confidential VM. Default
    /// [`IsolationType::SecureNestedPaging`]. The others are for Windows VMs,
    /// and need a guest state file made for them. With
    /// [`IsolationType::GuestStateOnly`] the host can read the VM's memory:
    /// it is for trying things out on a host without the hardware.
    pub fn isolation_type(mut self, isolation_type: IsolationType) -> Self {
        let settings = self.machine.security_settings.get_or_insert_default();
        let isolation = settings.isolation.get_or_insert_default();
        isolation.isolation_type = Some(isolation_type);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy() -> SecurityPolicy {
        SecurityPolicy::new(b"abc").unwrap()
    }

    /// The digest of `abc`, from the SHA-256 standard's examples.
    const DIGEST: &str = "ungWv48Bz+pBQUDeXa4iI7ADYaOWF3qctBD/YfIAFa0=";

    #[test]
    fn describes_a_linux_vm() {
        let state = Path::new(r"C:\kernel.vmgs");
        let root = Path::new(r"C:\rootfs.vhd");
        let builder = UtilityVm::confidential_linux("vm", state, root, &policy()).memory_mb(1024);
        assert_eq!(builder.version, schema::Version { major: 2, minor: 5 });
        let document = serde_json::to_value(&builder.machine).unwrap();
        assert_eq!(
            document["Chipset"],
            json!({
                "Uefi": {
                    "ApplySecureBootTemplate": "Apply",
                    "SecureBootTemplateId": "1734c6e8-3154-4dda-ba5f-a874cc483422",
                },
            })
        );
        assert_eq!(
            document["GuestState"],
            json!({
                "GuestStateFilePath": r"C:\kernel.vmgs",
                "GuestStateFileType": "FileMode",
                "ForceTransientState": true,
            })
        );
        assert_eq!(
            document["SecuritySettings"],
            json!({
                "EnableTpm": false,
                "Isolation": { "IsolationType": "SecureNestedPaging", "LaunchData": DIGEST },
            })
        );
        let disk = &document["Devices"]["Scsi"][SCSI_CONTROLLER]["Attachments"]["0"];
        assert_eq!(disk["Path"], r"C:\rootfs.vhd");
        assert_eq!(disk["ReadOnly"], true);
        let sockets = &document["Devices"]["HvSocket"]["HvSocketConfig"];
        let log = &sockets["ServiceTable"]["0000006d-facb-11e6-bd58-64006a7986d3"];
        assert_eq!(
            log,
            &json!({
                "AllowWildcardBinds": true,
                "BindSecurityDescriptor": "D:P(A;;FA;;;WD)",
                "ConnectSecurityDescriptor": "D:P(A;;FA;;;SY)(A;;FA;;;BA)",
            })
        );
        assert_eq!(sockets["ServiceTable"].as_object().unwrap().len(), 4);
        assert!(document.get("GuestConnection").is_none());
    }

    #[test]
    fn describes_a_windows_vm() {
        let files = ConfidentialWindowsFiles {
            guest_state: Path::new(r"C:\vm\state"),
            boot: Path::new(r"C:\vm\boot"),
            image: Path::new(r"C:\vm\image"),
            scratch: Path::new(r"C:\vm\scratch"),
            empty_folder: Path::new(r"C:\vm\empty"),
        };
        let builder = UtilityVm::confidential_windows("vm", &files, &policy())
            .isolation_type(IsolationType::GuestStateOnly);
        let document = serde_json::to_value(&builder.machine).unwrap();
        assert_eq!(
            document["SecuritySettings"],
            json!({
                "EnableTpm": false,
                "Isolation": {
                    "IsolationType": "GuestStateOnly",
                    "LaunchData": DIGEST,
                    "HclEnabled": true,
                },
            })
        );
        assert_eq!(document["Version"], json!({ "Major": 12, "Minor": 0 }));
        assert_eq!(document["GuestState"]["GuestStateFileType"], "BlockStorage");
        let disks = &document["Devices"]["Scsi"][SCSI_CONTROLLER]["Attachments"];
        for (number, path) in [r"C:\vm\scratch", r"C:\vm\boot", r"C:\vm\image"]
            .into_iter()
            .enumerate()
        {
            assert_eq!(disks[number.to_string()]["Path"], path);
        }
        assert_eq!(disks["0"]["ReadOnly"], false);
        assert_eq!(
            document["Devices"]["VirtualSmb"]["Shares"][0]["Name"],
            "defaultEmptyShare"
        );
    }

    #[test]
    fn asks_the_agent() {
        let policy = policy().enforcer("rego").reference_info(b"signed");
        assert_eq!(
            policy.request(),
            json!({
                "ResourceType": "SecurityPolicy",
                "RequestType": "Add",
                "Settings": {
                    "EnforcerType": "rego",
                    "EncodedSecurityPolicy": "YWJj",
                    "EncodedUVMReference": "c2lnbmVk",
                },
            })
        );
    }
}
