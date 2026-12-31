// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Folders, files and pipes of the host in a VM: over SMB for Windows guests,
//! and over Plan 9 for Linux ones.

use std::collections::HashSet;
use std::path::Path;

use serde_json::{Value, json};
use winerror_rs::Result;

use super::{Key, Resources, Undo};
use crate::error::invalid;
use crate::json::to_value;
use crate::schema;
use crate::schema::containers::resources::{MappedDirectory, MappedPipe};
use crate::schema::requests::guest::ModifyResourceType;
use crate::schema::virtual_machines::Devices;
use crate::schema::virtual_machines::resources::storage::{
    Plan9Share, VirtualSmbShare, VirtualSmbShareOptions,
};
use crate::utility_vm::Guest;

/// Where a Windows guest sees the host's shares.
const SMB_FOLDER: &str = r"\\?\VMSMB\VSMB-{dcc079ae-60ba-4d07-847c-3493609c0870}\";
const SMB_SHARES: &str = "VirtualMachine/Devices/VirtualSmb/Shares";
const PIPE_PREFIX: &str = r"\\.\pipe\";
const PLAN9_SHARES: &str = "VirtualMachine/Devices/Plan9/Shares";
/// Where hcsshim's agent expects the host's shares.
const PLAN9_PORT: u32 = 564;
/// Where a Linux guest mounts shares. The share's name follows.
const LINUX_SHARES: &str = "/run/hcs-rs/share-";

/// The names of a VM's shares, which ignore case.
#[derive(Debug)]
pub(super) struct ShareNames {
    used: HashSet<String>,
    next: u32,
}

impl ShareNames {
    pub(super) fn new(devices: &Devices) -> Self {
        let smb = devices.virtual_smb.iter().flat_map(|smb| &smb.shares);
        let plan9 = devices.plan9.iter().flat_map(|plan9| &plan9.shares);
        let names = smb
            .map(|share| &share.name)
            .chain(plan9.map(|share| &share.name));
        Self {
            used: names.map(|name| name.to_lowercase()).collect(),
            next: 0,
        }
    }

    /// Reserves the name `chosen`, or an unused one.
    fn take(&mut self, chosen: Option<&str>) -> Result<String> {
        if let Some(name) = chosen {
            if !self.used.insert(name.to_lowercase()) {
                return Err(invalid(format!("the VM already has a share {name:?}")));
            }
            return Ok(name.to_owned());
        }
        loop {
            let name = format!("s{:x}", self.next);
            self.next += 1;
            if self.used.insert(name.clone()) {
                return Ok(name);
            }
        }
    }

    pub(super) fn free(&mut self, name: &str) {
        self.used.remove(&name.to_lowercase());
    }
}

/// How to share something. What is `None` is picked.
#[derive(Debug, Clone, Default)]
pub(in crate::utility_vm) struct ShareOptions {
    pub(in crate::utility_vm) name: Option<String>,
    /// For Linux guests. Windows ones see all shares in one folder.
    pub(in crate::utility_vm) guest_path: Option<String>,
    pub(in crate::utility_vm) read_only: bool,
    /// For Windows guests, instead of what `read_only` implies.
    pub(in crate::utility_vm) smb: Option<VirtualSmbShareOptions>,
}

pub(in crate::utility_vm) fn read_only_share() -> VirtualSmbShareOptions {
    VirtualSmbShareOptions {
        read_only: true,
        share_read: true,
        cache_io: true,
        pseudo_oplocks: true,
        ..VirtualSmbShareOptions::default()
    }
}

/// Read-only access to an image's files, whatever their own access lists
/// say.
pub(in crate::utility_vm) fn image_share() -> VirtualSmbShareOptions {
    VirtualSmbShareOptions {
        take_backup_privilege: true,
        ..read_only_share()
    }
}

/// The folder and the name of `host` if it is a file. Only folders can be
/// shared, so a file is the only one to see in its folder.
fn single_file(host: &Path) -> Option<(String, String)> {
    let (folder, file) = (host.parent()?, host.file_name()?);
    host.is_file().then(|| {
        (
            folder.display().to_string(),
            file.to_string_lossy().into_owned(),
        )
    })
}

impl Resources {
    /// Shares a folder or a file for the caller. Returns its path in the
    /// guest.
    pub(in crate::utility_vm) async fn attach_share(
        &mut self,
        host: &Path,
        options: ShareOptions,
    ) -> Result<String> {
        let key = Key::Host(host.to_owned());
        self.start_attaching(&key)?;
        let first = self.undo.len();
        let path = match self.machine.guest {
            Guest::Linux => self.plan9_share(host, &options).await?,
            Guest::Windows if options.guest_path.is_some() => {
                return Err(invalid(
                    "a Windows guest has its shares in one folder, and only their names \
                     can be chosen",
                ));
            }
            Guest::Windows => {
                let smb = options.smb.unwrap_or_else(|| match options.read_only {
                    true => read_only_share(),
                    false => VirtualSmbShareOptions::default(),
                });
                self.smb_share(host, options.name.as_deref(), smb).await?
            }
        };
        self.finish_sharing(&key, first, Some(path.clone()));
        Ok(path)
    }

    /// Shares a folder or a file with a Windows guest, unless the caller did.
    /// Returns its path there.
    pub(in crate::utility_vm) async fn windows_folder(
        &mut self,
        host: &Path,
        options: VirtualSmbShareOptions,
    ) -> Result<String> {
        match self.use_attached(host)? {
            Some(path) => Ok(path),
            None => self.smb_share(host, None, options).await,
        }
    }

    /// Shares a folder or a file with a Linux guest, unless the caller did.
    /// Returns its path there.
    pub(crate) async fn linux_folder(&mut self, host: &Path, read_only: bool) -> Result<String> {
        let options = ShareOptions {
            read_only,
            ..ShareOptions::default()
        };
        match self.use_attached(host)? {
            Some(path) => Ok(path),
            None => self.plan9_share(host, &options).await,
        }
    }

    fn take_share_name(&mut self, chosen: Option<&str>) -> Result<String> {
        let name = self.machine.devices().share_names.take(chosen)?;
        self.undo.push(Undo::ShareName(name.clone()));
        Ok(name)
    }

    async fn smb_share(
        &mut self,
        host: &Path,
        name: Option<&str>,
        options: VirtualSmbShareOptions,
    ) -> Result<String> {
        let name = self.take_share_name(name)?;
        let mut guest = format!("{SMB_FOLDER}{name}");
        let mut share = VirtualSmbShare {
            name,
            path: host.display().to_string(),
            options,
            ..VirtualSmbShare::default()
        };
        if let Some((folder, file)) = single_file(host) {
            guest = format!(r"{guest}\{file}");
            share.allowed_files = vec![share.path];
            share.path = folder;
            share.options.restrict_file_access = true;
            share.options.single_file_mapping = true;
        }
        let removal = json!({ "Name": share.name });
        self.add(SMB_SHARES.to_owned(), to_value(&share), removal)
            .await?;
        Ok(guest)
    }

    async fn plan9_share(&mut self, host: &Path, options: &ShareOptions) -> Result<String> {
        let name = self.take_share_name(options.name.as_deref())?;
        let mount = match &options.guest_path {
            Some(path) => path.clone(),
            None => format!("{LINUX_SHARES}{name}"),
        };
        let mut guest = mount.clone();
        let mut flags = Plan9Share::LINUX_METADATA;
        if options.read_only {
            flags |= Plan9Share::READ_ONLY;
        }
        let mut share = Plan9Share {
            name: name.clone(),
            access_name: name.clone(),
            path: host.display().to_string(),
            port: PLAN9_PORT,
            ..Plan9Share::default()
        };
        if let Some((folder, file)) = single_file(host) {
            guest = format!("{guest}/{file}");
            share.path = folder;
            share.allowed_files = vec![file];
            flags |= Plan9Share::RESTRICT_FILE_ACCESS;
        }
        share.flags = Some(flags);
        let removal = json!({ "Name": name, "AccessName": name, "Port": PLAN9_PORT });
        self.add(PLAN9_SHARES.to_owned(), to_value(&share), removal)
            .await?;
        let mount = json!({
            "MountPath": mount,
            "ShareName": name,
            "Port": PLAN9_PORT,
            "ReadOnly": options.read_only,
        });
        self.add_in_guest(ModifyResourceType::MappedDirectory, mount.clone(), mount)
            .await?;
        Ok(guest)
    }

    /// Shares what `container` maps from the host, and changes the paths to
    /// the guest's.
    pub(crate) async fn mappings(&mut self, container: &mut schema::Container) -> Result<()> {
        for MappedDirectory {
            host_path,
            read_only,
            ..
        } in &mut container.mapped_directories
        {
            let options = if *read_only {
                read_only_share()
            } else {
                VirtualSmbShareOptions::default()
            };
            *host_path = self.windows_folder(Path::new(host_path), options).await?;
        }
        for MappedPipe { host_path, .. } in &mut container.mapped_pipes {
            let Some(name) = host_path.strip_prefix(PIPE_PREFIX).map(str::to_owned) else {
                return Err(invalid(format!(
                    r"{host_path} doesn't start with {PIPE_PREFIX}"
                )));
            };
            let path = format!("VirtualMachine/Devices/MappedPipes/{host_path}");
            self.add(path, Value::Null, Value::Null).await?;
            *host_path = format!(r"{SMB_FOLDER}IPC$\{name}");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picked_names_avoid_chosen_ones() {
        let mut names = ShareNames::new(&Devices::default());
        assert_eq!(names.take(Some("S1")).unwrap(), "S1");
        assert_eq!(names.take(None).unwrap(), "s0");
        assert_eq!(names.take(None).unwrap(), "s2");
        assert!(names.take(Some("s1")).is_err());
        names.free("S1");
        assert_eq!(names.take(Some("s1")).unwrap(), "s1");
    }
}
