// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! How fast a container writes.

use std::io::Write;
use std::os::windows::fs::OpenOptionsExt;
use std::time::{Duration, Instant};

use hcs_rs::container::Output;
use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_WRITE_THROUGH;

/// What makes this program run [`writes_4_mib`] in a container.
pub const WRITE: [&str; 4] = [
    "--exact",
    "writes::writes_4_mib",
    "--ignored",
    "--nocapture",
];

#[test]
#[ignore = "runs in a container"]
fn writes_4_mib() {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true);
    // Each write is on the disk before the next one starts.
    options.custom_flags(FILE_FLAG_WRITE_THROUGH);
    let mut file = options.open("large").unwrap();
    let started = Instant::now();
    for _ in 0..64 {
        file.write_all(&[1; 1 << 16]).unwrap();
    }
    println!("it took {} ms", started.elapsed().as_millis());
}

/// How long it took, by what it printed.
pub fn time(output: &Output) -> Duration {
    println!("{output:?}");
    assert!(output.status.success());
    let text = String::from_utf8_lossy(&output.stdout);
    let (_, text) = text.split_once("it took ").unwrap();
    let (time, _) = text.split_once(" ms").unwrap();
    Duration::from_millis(time.parse().unwrap())
}

/// Checks that `limited` was held to 1 MiB per second, unlike `free`.
pub fn check(limited: Duration, free: &[Duration]) {
    println!("limited: {limited:?}, free: {free:?}");
    assert!(limited > Duration::from_secs(3));
    assert!(free.iter().all(|time| *time < limited));
}
