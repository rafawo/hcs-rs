// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! What several test files share.

use std::path::PathBuf;

/// A new, empty folder for this process.
#[allow(dead_code, reason = "not every test file uses it")]
pub fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("hcs-rs-test-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Where the kernel and initrd for Linux VMs are, or `None` to skip.
#[allow(dead_code, reason = "not every test file uses it")]
pub fn linux_guest() -> Option<PathBuf> {
    let folder = std::env::var_os("HCS_RS_LINUX_GUEST").map(PathBuf::from);
    if folder.is_none() {
        println!("skipped: HCS_RS_LINUX_GUEST is not set");
    }
    folder
}

/// The build number of this Windows: 20348 for Windows Server 2022, and 26100
/// for Windows Server 2025.
#[cfg(windows)]
#[allow(dead_code, reason = "not every test file uses it")]
pub fn windows_build() -> u32 {
    let ver = std::process::Command::new("cmd")
        .args(["/c", "ver"])
        .output()
        .unwrap();
    let ver = String::from_utf8_lossy(&ver.stdout);
    ver.split("10.0.")
        .nth(1)
        .and_then(|rest| rest.split('.').next())
        .and_then(|build| build.parse().ok())
        .unwrap_or_else(|| panic!("no build in {ver:?}"))
}

/// Nano Server from the Microsoft Container Registry (about 120 MB),
/// downloaded once for the tests that use it.
#[cfg(windows)]
#[allow(dead_code, reason = "not every test file uses it")]
pub fn nanoserver() -> &'static dkreg::StoredImage {
    use dkreg::{Client, ImageRef, ImageStore, Platform};
    use std::sync::OnceLock;

    static IMAGE: OnceLock<dkreg::StoredImage> = OnceLock::new();
    IMAGE.get_or_init(|| {
        // Process-isolated images match the host's build.
        let tag = if windows_build() >= 26100 {
            "ltsc2025"
        } else {
            "ltsc2022"
        };
        let store = ImageStore::open(temp_dir("images")).unwrap();
        let name: ImageRef = format!("mcr.microsoft.com/windows/nanoserver:{tag}")
            .parse()
            .unwrap();
        Client::new()
            .unwrap()
            .pull(&name)
            .platform(Platform::host())
            .to(&store)
            .unwrap()
    })
}
