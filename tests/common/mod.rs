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

/// What the test programs share, also with those of the next run.
#[cfg(windows)]
#[allow(dead_code, reason = "not every test file uses it")]
pub fn kept_dir() -> PathBuf {
    std::env::temp_dir().join("hcs-rs-tests")
}

/// Where the kernel and initrd for Linux VMs are, or `None` to skip.
#[allow(dead_code, reason = "not every test file uses it")]
pub fn linux_guest() -> Option<PathBuf> {
    let folder = std::env::var_os("HCS_RS_LINUX_GUEST").map(PathBuf::from);
    // In CI, a job without them has to say so.
    assert!(folder.is_some() || std::env::var_os("CI").is_none());
    let folder = folder.filter(|folder| folder.as_os_str() != "none");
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

/// Runs `test`, an ignored test of this program, as the system account: a
/// scheduled task can.
#[cfg(windows)]
#[allow(dead_code, reason = "not every test file uses it")]
pub fn run_as_the_system_account(test: &str) {
    use std::process::Command;
    use std::time::{Duration, Instant};

    let dir = temp_dir(&format!("system-{test}"));
    let (script, log, done) = (dir.join("run.cmd"), dir.join("log"), dir.join("done"));
    let folder = std::env::current_dir().unwrap();
    let program = std::env::current_exe().unwrap();
    let lines = format!(
        "@echo off\r\n\
         cd /d \"{}\"\r\n\
         \"{}\" --exact {test} --ignored --nocapture > \"{}\" 2>&1\r\n\
         > \"{done}.tmp\" echo %errorlevel%\r\n\
         move \"{done}.tmp\" \"{done}\"\r\n",
        folder.display(),
        program.display(),
        log.display(),
        done = done.display()
    );
    std::fs::write(&script, lines).unwrap();
    let task = format!("hcs-rs-test-{test}-{}", std::process::id());
    let schtasks = |args: &[&str]| {
        let output = Command::new("schtasks").args(args).output().unwrap();
        println!("schtasks {args:?}: {output:?}");
        output.status.success()
    };
    let run = format!("\"{}\"", script.display());
    assert!(schtasks(&[
        "/create", "/f", "/tn", &task, "/ru", "SYSTEM", "/sc", "once", "/st", "00:00", "/tr", &run,
    ]));
    let started = schtasks(&["/run", "/tn", &task]);
    let deadline = Instant::now() + Duration::from_secs(300);
    while started && !done.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(200));
    }
    let code = std::fs::read_to_string(&done);
    let log = std::fs::read(&log).unwrap_or_default();
    let log = String::from_utf8_lossy(&log);
    println!("{log}");
    schtasks(&["/delete", "/f", "/tn", &task]);
    assert_eq!(code.unwrap().trim(), "0");
    // That there is no test with this name is no error.
    assert!(log.contains("1 passed"));
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Nano Server from the Microsoft Container Registry (about 120 MB),
/// downloaded once for all tests that use it.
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
        let store = ImageStore::open(kept_dir().join("images")).unwrap();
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
