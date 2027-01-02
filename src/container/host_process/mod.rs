// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Host-process containers.

mod process;
mod shell;
mod streams;
mod user;

use std::path::{Path, PathBuf};
use std::time::Duration;

use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::Threading::{ALL_PROCESSOR_GROUPS, GetActiveProcessorCount};
use windows_sys::core::{HRESULT, PCWSTR};
use winerror_rs::Result;

use self::process::signaled;
use self::user::Account;
use super::CLOSE_TIMEOUT;
use super::job::Job;
use super::system::within;
use crate::computecore::{Held, run_blocking};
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
    // 0 is no limit, for each of these.
    memory_mb: u64,
    processor_maximum: u64,
    storage: (u64, u64),
    affinity: Vec<(u16, u64)>,
    directories: Vec<(PathBuf, String, bool)>,
}

impl HostProcessContainerBuilder {
    /// The folder where the container's processes see the image. Default
    /// `C:\hpc`. Nothing else on the host sees it there. The folders above it
    /// are made on the host if they don't exist, and stay.
    pub fn root(mut self, path: &str) -> Self {
        self.root = Some(path.trim_end_matches('\\').to_owned());
        self
    }

    /// Who the container's processes run as, instead of the user this program
    /// runs as. Only the system account can choose another, and only these:
    ///
    /// - `NT AUTHORITY\SYSTEM`, `NT AUTHORITY\LOCAL SERVICE` and
    ///   `NT AUTHORITY\NETWORK SERVICE`.
    /// - A local group, such as `Administrators`. The processes get a user in
    ///   it that exists only as long as the container. Its profile isn't
    ///   loaded, so its `HKEY_CURRENT_USER` is that of the default user.
    ///
    /// If this program crashes, the processes end, but such a user stays. Its
    /// name starts with `hcs-rs-`, and it can be deleted then.
    pub fn user(mut self, name: &str) -> Self {
        self.user = Some(name.to_owned());
        self
    }

    /// The most memory all of the processes can use, in MiB. 0 is no limit.
    pub fn memory_mb(mut self, size: u64) -> Self {
        self.memory_mb = size;
        self
    }

    /// Limits the container to the processor time of `count` processors. 0 is
    /// no limit. Replaces [`processor_maximum`](Self::processor_maximum).
    pub fn processor_count(self, count: u32) -> Self {
        // SAFETY: the call has no pointers.
        let host = unsafe { GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) }.max(1);
        let maximum = u64::from(count) * 10_000 / u64::from(host);
        self.processor_maximum(maximum.min(10_000))
    }

    /// Limits the container to a share of the host's processor time, from 1
    /// to 10,000: hundredths of a percent. 0 is no limit.
    pub fn processor_maximum(mut self, maximum: u64) -> Self {
        self.processor_maximum = maximum;
        self
    }

    /// Keeps the processes on some of the host's processors: a processor
    /// group and a mask of the processors in it, for each group. No mask can
    /// be 0. Before Windows Server 2022, only group 0 is possible.
    pub fn processor_affinity(mut self, processors: &[(u16, u64)]) -> Self {
        self.affinity = processors.to_vec();
        self
    }

    /// Limits how fast the container reads and writes storage, in operations
    /// and bytes per second. 0 is no limit.
    pub fn storage_limits(mut self, operations: u64, bytes: u64) -> Self {
        self.storage = (operations, bytes);
        self
    }

    /// Makes the host's file or folder `host` visible at `container`, such as
    /// `C:\data`, to the container's processes. It hides what the host has
    /// there. The folders above `container` are made on the host if they don't
    /// exist, and stay.
    pub fn map_path(mut self, host: &Path, container: &str, read_only: bool) -> Self {
        let container = container.trim_end_matches('\\').to_owned();
        self.directories
            .push((host.to_owned(), container, read_only));
        self
    }

    /// Creates the container on `sandbox`, which it unmounts when it is
    /// closed.
    pub fn create(self, sandbox: MountedSandbox) -> Result<HostProcessContainer> {
        let job = Job::new_silo()?;
        if self.memory_mb != 0 {
            job.set_memory(self.memory_mb)?;
        }
        if self.processor_maximum != 0 {
            job.set_processor_maximum(self.processor_maximum)?;
        }
        if self.storage != (0, 0) {
            job.set_storage(self.storage.0, self.storage.1)?;
        }
        if !self.affinity.is_empty() {
            job.set_affinity(&self.affinity)?;
        }
        let root = self.root.unwrap_or_else(|| ROOT.to_owned());
        bind(&job, &root, &full_path(sandbox.path())?, false)?;
        for (host, container, read_only) in &self.directories {
            bind(&job, container, &full_path(host)?, *read_only)?;
        }
        let account = Account::open(self.user.as_deref())?;
        Ok(HostProcessContainer {
            job: Some(job),
            account,
            root,
            sandbox: Some(sandbox),
        })
    }
}

/// `path` without relative parts, links and short names.
fn full_path(path: &Path) -> Result<String> {
    // Without a backslash at its end, the path of a volume is a device.
    let path = match path.parent() {
        Some(_) => path.to_owned(),
        None => path.join(""),
    };
    let full = std::fs::canonicalize(&path)
        .or_else(|error| {
            // It fails on volumes without a drive letter.
            if path.exists() {
                std::path::absolute(&path)
            } else {
                Err(error)
            }
        })
        .map_err(|error| io_error(error, format!("could not find {}", path.display())))?;
    Ok(usual_form(&full.display().to_string()))
}

/// `path` with backslashes, and without `\\?\` if it is on a drive.
fn usual_form(path: &str) -> String {
    let path = path.replace('/', r"\");
    match path.strip_prefix(r"\\?\") {
        Some(rest) if rest.get(1..2) == Some(":") => rest.to_owned(),
        _ => path,
    }
}

/// Shows `target` at `path` to the processes in `job`.
fn bind(job: &Job, path: &str, target: &str, read_only: bool) -> Result<()> {
    if let Some(parent) = Path::new(path).parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| io_error(error, format!("could not create {}", parent.display())))?;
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
/// call [`close`](Self::close) to see them. The processes also stop when this
/// program ends, or is killed.
#[derive(Debug)]
#[must_use = "dropping it stops the processes"]
pub struct HostProcessContainer {
    /// `None` once it is closed.
    job: Option<Job>,
    account: Account,
    root: String,
    /// `None` once it is closed.
    sandbox: Option<MountedSandbox>,
}

/// Stops the processes in `job`, and resolves when they are gone.
async fn stop(job: &Job) -> Result<()> {
    loop {
        // Each time: a process that was being started may not have been in the
        // job yet.
        job.terminate()?;
        if job.process_ids()?.is_empty() {
            return Ok(());
        }
        // A pause, as nothing signals the job when it is empty.
        signaled(job.handle(), Some(Duration::from_millis(10))).await?;
    }
}

impl HostProcessContainer {
    /// Describes a new container.
    pub fn builder() -> HostProcessContainerBuilder {
        HostProcessContainerBuilder::default()
    }

    fn job(&self) -> &Job {
        self.job.as_ref().expect("only `close` takes it")
    }

    /// The folder where the container's processes see the image.
    pub fn root(&self) -> &str {
        &self.root
    }

    /// Prepares to run `program` in the container: a path as the container
    /// sees it, or a name to look up in the image's root folder and then in
    /// the host's `PATH`. `.\tool` is in the
    /// [current folder](HostCommand::current_dir).
    ///
    /// As with [`std::process::Command`], `.exe` can be left out, but not the
    /// extension of a batch file. A command of `cmd.exe` itself, such as `dir`,
    /// needs `command("cmd").raw_arg("/c dir")`.
    pub fn command(&self, program: &str) -> HostCommand<'_> {
        HostCommand::new(self, program)
    }

    /// The IDs of the container's processes.
    pub fn process_ids(&self) -> Result<Vec<u32>> {
        self.job().process_ids()
    }

    /// The processor time, memory and storage the container used so far. The
    /// times when it started and the private working set are left out.
    pub fn statistics(&self) -> Result<Statistics> {
        self.job().statistics()
    }

    /// Changes the most memory all of the processes can use, in MiB. 0 is no
    /// limit.
    pub fn set_memory_mb(&self, size: u64) -> Result<()> {
        self.job().set_memory(size)
    }

    /// Changes the share of the host's processor time, from 1 to 10,000. 0 is
    /// no limit.
    pub fn set_processor_maximum(&self, maximum: u64) -> Result<()> {
        self.job().set_processor_maximum(maximum)
    }

    /// Moves the processes to some of the host's processors: a processor
    /// group and a mask of the processors in it, for each group.
    pub fn set_processor_affinity(&self, processors: &[(u16, u64)]) -> Result<()> {
        self.job().set_affinity(processors)
    }

    /// Stops all of the processes at once.
    pub fn terminate(&self) -> Result<()> {
        self.job().terminate()
    }

    /// Stops the processes, deletes the user that was made for the container,
    /// unmounts the sandbox, and reports what went wrong. Processes that take
    /// longer than a minute to stop give `HCS_E_OPERATION_TIMEOUT`.
    pub fn close(mut self) -> Result<()> {
        self.close_inner()
    }

    /// Closes the container as [`close`](Self::close) does, but waits for its
    /// processes to stop as long as it takes. If the future is dropped, another
    /// thread does the rest as `close` does.
    pub async fn close_async(self) -> Result<()> {
        let container = Held::new(self);
        let stopped = stop(container.job()).await;
        let mut container = container.take();
        let cleaned = run_blocking(move || container.clean_up()).await;
        stopped.and(cleaned)
    }

    fn close_inner(&mut self) -> Result<()> {
        let Some(job) = &self.job else {
            return Ok(());
        };
        let stopped = within(Some(CLOSE_TIMEOUT), stop(job));
        stopped.and(self.clean_up())
    }

    /// The last step, since the processes use all of it until they are gone.
    fn clean_up(&mut self) -> Result<()> {
        // This also removes the folders that only the processes saw, which
        // would keep the sandbox in use.
        self.job = None;
        let deleted = self.account.delete();
        let sandbox = self.sandbox.take();
        deleted.and(sandbox.map_or(Ok(()), MountedSandbox::unmount))
    }
}

impl Drop for HostProcessContainer {
    fn drop(&mut self) {
        let _ = self.close_inner();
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
