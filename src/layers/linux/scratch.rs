// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Reading the disk of a Linux container on the host.

use std::fs::File;
use std::io::Write;
use std::path::Path;

use virtdisk_rs::{AttachFlags, VirtualDisk};
use winerror_rs::Result;

use super::{ExportedLinuxLayer, export_layer};

/// Writes what a Linux container changed to `archive`, as the tar of a layer
/// to put on top of the container's. Windows only.
///
/// `vhd` is the container's scratch disk. Close the container first, so that
/// the VM doesn't use the disk any more. The disk is attached read-only to
/// this computer meanwhile, which needs administrator rights.
///
/// A program that took over the VM could have written anything to the disk, also
/// a partition for Windows, which then reads it. If you don't trust the
/// container, let a program in the VM pack the files instead.
///
/// [`export_layer`] says what can't be exported, and what is left out.
pub fn export_scratch(vhd: &Path, archive: impl Write) -> Result<ExportedLinuxLayer> {
    let disk = VirtualDisk::open(vhd).read_only(true).open()?;
    disk.attach()
        .flags(AttachFlags::READ_ONLY | AttachFlags::NO_DRIVE_LETTER)
        .attach()?;
    let exported = disk.physical_path().and_then(|path| {
        // The changes are where the guest agent puts overlayfs's upper layer.
        export_layer(File::open(path)?, "upper", archive)
    });
    let detached = disk.detach();
    let exported = exported?;
    detached?;
    Ok(exported)
}
