// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Host-process containers.

mod process;
mod streams;
mod user;

use std::path::{Path, PathBuf};

use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::Threading::{ALL_PROCESSOR_GROUPS, GetActiveProcessorCount};
use windows_sys::core::{HRESULT, PCWSTR};
use winerror_rs::{Error, Result, codes};

use self::user::Account;
use super::job::Job;
use crate::dll::{Dll, dll_functions};
use crate::error::io_error;
use crate::ffi::{WideArg, check};
use crate::schema::responses::system::Statistics;
use crate::storage::MountedSandbox;

pub use self::process::{HostChild, HostCommand};

static BINDFLT: Dll = Dll::new("bindfltapi.dll", "Windows Server 2022 and later");

dll_functions! {
    undeclared from BINDFLT;

    fn BfSetupFilter(job: HANDLE, flags: u32, root: PCWSTR, target: PCWSTR, exceptions: *const PCWSTR, exception_count: u32) -> HRESULT;
}

const READ_ONLY_MAPPING: u32 = 1;
const CURRENT_SILO_MAPPING: u32 = 4;

/// Where a host-process container sees its image, unless
/// [`HostProcessContainerBuilder::root`] changes it.
const ROOT: &str = r"C:\hpc";

/// How to create a [`HostProcessContainer`]. Start with
/// [`HostProcessContainer::builder`].
#[derive(Debug, Clone, Default)]
#[must_use = "a builder does nothing until `create` is called"]
pub struct HostProcessContainerBuilder {
    root: Option<String>,
    user: Option<String>,
    memory_mb: Option<u64>,
    processor_maximum: Option<u32>,
    storage: Option<(u64, u64)>,
    affinity: Vec<(u16, u64)>,
    directories: Vec<(PathBuf, String, bool)>,
}

impl HostProcessContainerBuilder {
    /// The folder where the container's processes see the image. Default
    /// `C:\hpc`. Nothing else on the host sees it there.
    pub fn root(mut self, path: &str) -> Self {
        self.root = Some(path.trim_end_matches('\\').to_owned());
        self
    }

    /// Who the container's processes run as, instead of the user this program
    /// runs as: a service account, such as `NT AUTHORITY\LOCAL SERVICE`, or a
    /// local group, such as `Administrators`. For a group, they get a user in
    /// it that exists only as long as the container.
    ///
    /// This program must run as the system account to use this.
    pub fn user(mut self, name: &str) -> Self {
        self.user = Some(name.to_owned());
        self
    }

    /// The most memory all of the processes can use, in MiB.
    pub fn memory_mb(mut self, size: u64) -> Self {
        self.memory_mb = Some(size);
        self
    }

    /// Limits the container to the processor time of `count` processors.
    pub fn processor_count(self, count: u32) -> Self {
        // SAFETY: the call has no pointers.
        let host = unsafe { GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) }.max(1);
        let maximum = u64::from(count) * 10_000 / u64::from(host);
        self.processor_maximum(maximum.min(10_000) as u32)
    }

    /// Limits the container to a share of the host's processor time, from 1
    /// to 10,000: hundredths of a percent.
    pub fn processor_maximum(mut self, maximum: u32) -> Self {
        self.processor_maximum = Some(maximum.max(1));
        self
    }

    /// Keeps the processes on some of the host's processors: a processor
    /// group and a mask of the processors in it, for each group.
    pub fn processor_affinity(mut self, processors: &[(u16, u64)]) -> Self {
        self.affinity = processors.to_vec();
        self
    }

    /// Limits how fast the container reads and writes storage, in operations
    /// and bytes per second. 0 is no limit.
    pub fn storage_limits(mut self, operations: u64, bytes: u64) -> Self {
        self.storage = Some((operations, bytes));
        self
    }

    /// Makes the host's file or folder `host` visible at `container`, such as
    /// `C:\data`, to the container's processes. It hides what the host has
    /// there.
    pub fn map_directory(mut self, host: &Path, container: &str, read_only: bool) -> Self {
        self.directories
            .push((host.to_owned(), container.to_owned(), read_only));
        self
    }

    /// Creates the container on `sandbox`, which it unmounts when it is
    /// closed.
    pub fn create(self, sandbox: MountedSandbox) -> Result<HostProcessContainer> {
        let job = Job::new_silo(self.memory_mb)?;
        if let Some(maximum) = self.processor_maximum {
            job.set_processor_maximum(maximum)?;
        }
        if let Some((operations, bytes)) = self.storage {
            job.set_storage(operations, bytes)?;
        }
        if !self.affinity.is_empty() {
            job.set_affinity(&self.affinity)?;
        }
        let root = self.root.unwrap_or_else(|| ROOT.to_owned());
        // The root of a volume, not the volume itself.
        let volume = sandbox.path().display().to_string();
        bind(
            &job,
            &root,
            &format!("{}\\", volume.trim_end_matches('\\')),
            false,
        )?;
        for (host, container, read_only) in &self.directories {
            bind(&job, container, &full_path(host)?, *read_only)?;
        }
        let account = Account::open(self.user.as_deref())?;
        Ok(HostProcessContainer {
            job: RunningJob(job),
            account,
            root,
            sandbox,
        })
    }
}

/// `path` without relative parts, links and short names.
fn full_path(path: &Path) -> Result<String> {
    let full = std::fs::canonicalize(path)
        .map_err(|error| io_error(error, format!("could not find {}", path.display())))?;
    let full = full.display().to_string();
    // The usual form of a path on a drive.
    Ok(match full.strip_prefix(r"\\?\") {
        Some(rest) if rest.get(1..2) == Some(":") => rest.to_owned(),
        _ => full,
    })
}

/// Shows `target` at `path` to the processes in `job`.
fn bind(job: &Job, path: &str, target: &str, read_only: bool) -> Result<()> {
    if let Some(parent) = Path::new(path).parent() {
        std::fs::create_dir_all(parent)?;
    }
    let (path_arg, target_arg) = (WideArg::new(path)?, WideArg::new(target)?);
    let mut flags = CURRENT_SILO_MAPPING;
    if read_only {
        flags |= READ_ONLY_MAPPING;
    }
    // SAFETY: the job is open and the paths live across the call.
    check(unsafe {
        BfSetupFilter(
            job.raw(),
            flags,
            path_arg.as_ptr(),
            target_arg.as_ptr(),
            core::ptr::null(),
            0,
        )
    }?)
    .map_err(|error| error.context(format_args!("could not show {target} at {path}")))
}

/// A host-process container: processes of the host that see an image's files,
/// can be limited, and stop together. They use the host's network, registry
/// and file system, with the rights of their user, so this isolates nothing.
/// It is for managing the host with programs from an image.
///
/// HCS has no part in it: the container is a job object. It needs Windows
/// Server 2022 or later, and administrator rights.
///
/// ```no_run
/// # fn main() -> hcs_rs::Result<()> {
/// # let mounted: hcs_rs::storage::MountedSandbox = todo!();
/// use hcs_rs::container::HostProcessContainer;
///
/// // A mounted sandbox, as for other containers.
/// let container = HostProcessContainer::builder().memory_mb(512).create(mounted)?;
/// let output = container.command("ipconfig").arg("/all").output()?;
/// println!("{}", String::from_utf8_lossy(&output.stdout));
/// container.close()?;
/// # Ok(())
/// # }
/// ```
///
/// Dropping it stops the processes and unmounts the sandbox, ignoring errors;
/// call [`close`](Self::close) to see them.
#[derive(Debug)]
pub struct HostProcessContainer {
    // Dropped in this order: the processes, their user, then their files.
    job: RunningJob,
    account: Account,
    root: String,
    sandbox: MountedSandbox,
}

/// Stops its processes when it is dropped. Closing the job also removes the
/// folders that only its processes see, which must happen before the sandbox
/// is unmounted.
#[derive(Debug)]
struct RunningJob(Job);

impl RunningJob {
    /// Stops the processes and waits until they are gone, since they keep
    /// files of the sandbox open.
    fn stop(&self) -> Result<()> {
        self.0.terminate()?;
        for _ in 0..500 {
            if self.0.process_ids()?.is_empty() {
                return Ok(());
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        Err(Error::with_detail(
            codes::E_FAIL,
            "the container's processes didn't stop",
        ))
    }
}

impl Drop for RunningJob {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

impl std::ops::Deref for RunningJob {
    type Target = Job;

    fn deref(&self) -> &Job {
        &self.0
    }
}

impl HostProcessContainer {
    /// Describes a new container.
    pub fn builder() -> HostProcessContainerBuilder {
        HostProcessContainerBuilder::default()
    }

    /// The folder where the container's processes see the image.
    pub fn root(&self) -> &str {
        &self.root
    }

    /// Prepares to run `program` in the container. It is looked up in the
    /// image's root and in the host's `PATH`.
    pub fn command(&self, program: &str) -> HostCommand<'_> {
        HostCommand::new(self, program)
    }

    /// The IDs of the container's processes.
    pub fn process_ids(&self) -> Result<Vec<u32>> {
        self.job.process_ids()
    }

    /// The processor time, memory and storage the container used so far. The
    /// times when it started and the private working set are left out.
    pub fn statistics(&self) -> Result<Statistics> {
        self.job.statistics()
    }

    /// Changes the most memory all of the processes can use, in MiB.
    pub fn set_memory_mb(&self, size: u64) -> Result<()> {
        self.job.set_memory(Some(size))
    }

    /// Changes the share of the host's processor time, from 1 to 10,000.
    pub fn set_processor_maximum(&self, maximum: u32) -> Result<()> {
        self.job.set_processor_maximum(maximum)
    }

    /// Moves the processes to some of the host's processors: a processor
    /// group and a mask of the processors in it, for each group.
    pub fn set_processor_affinity(&self, processors: &[(u16, u64)]) -> Result<()> {
        self.job.set_affinity(processors)
    }

    /// Stops all of the processes at once.
    pub fn terminate(&self) -> Result<()> {
        self.job.terminate()
    }

    /// Stops the processes, unmounts the sandbox and deletes the user that
    /// was made for the container.
    pub fn close(self) -> Result<()> {
        let Self {
            job,
            mut account,
            sandbox,
            ..
        } = self;
        let stopped = job.stop();
        drop(job);
        let deleted = account.delete();
        stopped.and(deleted).and(sandbox.unmount())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_as_documented() {
        BINDFLT.check_versions(&[UNDECLARED], &[]);
    }
}
