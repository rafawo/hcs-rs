// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Job objects, which hold the processes of process-isolated and host-process
//! containers.

// The missing constants are named like windows-sys's.
#![allow(non_upper_case_globals)]

use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};

use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
use windows_sys::Win32::Foundation::{ERROR_MORE_DATA, HANDLE, NTSTATUS, UNICODE_STRING};
use windows_sys::Win32::System::JobObjects::*;
use windows_sys::Win32::System::SystemInformation::GROUP_AFFINITY;
use windows_sys::Win32::System::Threading::GetActiveProcessorGroupCount;
use winerror_rs::{Error, Result};

use crate::dll::{Dll, dll_functions};
use crate::error::check_nt;
use crate::ffi::check_bool;
use crate::schema::responses::system::{MemoryStats, ProcessorStats, Statistics, StorageStats};

const JOB_OBJECT_QUERY: u32 = 4;
const JOB_OBJECT_SET_ATTRIBUTES: u32 = 2;

static NTDLL: Dll = Dll::new("ntdll.dll", "Windows");

dll_functions! {
    undeclared from NTDLL;

    fn NtOpenJobObject(handle: *mut HANDLE, access: u32, attributes: *const OBJECT_ATTRIBUTES) -> NTSTATUS;
}

#[derive(Debug)]
pub(super) struct Job(OwnedHandle);

impl Job {
    /// Opens the job object HCS made for the container `id`. Only the system
    /// account can.
    pub(super) fn open_container(id: &str) -> Result<Self> {
        let mut name: Vec<u16> = format!(r"\Container_{id}").encode_utf16().collect();
        let bytes = size_of_val(name.as_slice());
        let name = UNICODE_STRING {
            Length: bytes as u16,
            MaximumLength: bytes as u16,
            Buffer: name.as_mut_ptr(),
        };
        let attributes = OBJECT_ATTRIBUTES {
            Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
            ObjectName: &name,
            ..OBJECT_ATTRIBUTES::default()
        };
        let mut handle: HANDLE = core::ptr::null_mut();
        let access = JOB_OBJECT_QUERY | JOB_OBJECT_SET_ATTRIBUTES;
        // SAFETY: the name's buffer and the attributes live across the call,
        // and `handle` is a valid output.
        let status = unsafe { NtOpenJobObject(&mut handle, access, &attributes) }?;
        check_nt(status, || {
            format!(
                "could not open the job object of container {id}, which only the system account can"
            )
        })?;
        // SAFETY: the call returned a new handle, which nothing else owns.
        Ok(Self(unsafe { OwnedHandle::from_raw_handle(handle) }))
    }

    /// Keeps the job's processes on some of the processors: a group and a
    /// mask of the processors in it, for each group.
    pub(super) fn set_affinity(&self, processors: &[(u16, u64)]) -> Result<()> {
        let affinities: Vec<_> = processors
            .iter()
            .map(|&(group, mask)| GROUP_AFFINITY {
                Mask: mask as usize,
                Group: group,
                ..GROUP_AFFINITY::default()
            })
            .collect();
        self.set(JobObjectGroupInformationEx, affinities.as_slice())
    }

    /// Sets the information `class` of the job, which `T` must be for.
    fn set<T: ?Sized>(&self, class: JOBOBJECTINFOCLASS, information: &T) -> Result<()> {
        let size = size_of_val(information) as u32;
        let information = match size {
            0 => core::ptr::null(),
            _ => core::ptr::from_ref(information).cast(),
        };
        // SAFETY: the handle is open, and the buffer has the size that is
        // passed with it.
        check_bool(unsafe {
            SetInformationJobObject(self.0.as_raw_handle(), class, information, size)
        })
    }

    /// Creates a job without a name or limits. Closing it leaves its
    /// processes alone.
    pub(super) fn new() -> Result<Self> {
        // SAFETY: both parameters are optional.
        let handle = unsafe { CreateJobObjectW(core::ptr::null(), core::ptr::null()) };
        if handle.is_null() {
            return Err(Error::from_last_error());
        }
        // SAFETY: the handle is new, and nothing else owns it.
        Ok(Self(unsafe { OwnedHandle::from_raw_handle(handle) }))
    }

    /// Creates a silo without a name: a job with its own view of the file
    /// system. Its processes stop when it is closed.
    pub(super) fn new_silo() -> Result<Self> {
        let job = Self::new()?;
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        job.set(JobObjectExtendedLimitInformation, &limits)?;
        let track = IoAttribution {
            control_flags: IO_ATTRIBUTION_ENABLE,
            ..IoAttribution::default()
        };
        job.set(JobObjectIoAttribution, &track)?;
        job.set(JobObjectCreateSilo, &())
            .map_err(|error| error.context("could not create a silo"))?;
        Ok(job)
    }

    pub(super) fn handle(&self) -> &OwnedHandle {
        &self.0
    }

    pub(super) fn raw(&self) -> HANDLE {
        self.0.as_raw_handle()
    }

    /// Limits the memory of all of the processes together. 0 is no limit.
    pub(super) fn set_memory(&self, megabytes: u64) -> Result<()> {
        // The call replaces other limits too.
        let mut limits = self.query(
            JobObjectExtendedLimitInformation,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default(),
        )?;
        let flags = &mut limits.BasicLimitInformation.LimitFlags;
        // Windows refuses to set this one again if it is for a group. Without
        // it, the processes may run on all processors until it is set below.
        let groups = match *flags & JOB_OBJECT_LIMIT_AFFINITY {
            0 => Vec::new(),
            _ => self.groups()?,
        };
        *flags &= !(JOB_OBJECT_LIMIT_AFFINITY | JOB_OBJECT_LIMIT_JOB_MEMORY);
        if megabytes != 0 {
            *flags |= JOB_OBJECT_LIMIT_JOB_MEMORY;
        }
        limits.JobMemoryLimit = megabytes.saturating_mul(1 << 20) as usize;
        self.set(JobObjectExtendedLimitInformation, &limits)?;
        match groups.as_slice() {
            [] => Ok(()),
            groups => self.set(JobObjectGroupInformationEx, groups),
        }
    }

    /// The processors that the job's processes run on.
    fn groups(&self) -> Result<Vec<GROUP_AFFINITY>> {
        // SAFETY: the call has no conditions.
        let count = unsafe { GetActiveProcessorGroupCount() };
        let mut groups = vec![GROUP_AFFINITY::default(); usize::from(count)];
        let mut size = 0;
        // SAFETY: the handle is open, the buffer is writable for the size that
        // is passed with it, and `size` is a valid output.
        check_bool(unsafe {
            QueryInformationJobObject(
                self.raw(),
                JobObjectGroupInformationEx,
                groups.as_mut_ptr().cast(),
                size_of_val(groups.as_slice()) as u32,
                &mut size,
            )
        })?;
        groups.truncate(size as usize / size_of::<GROUP_AFFINITY>());
        Ok(groups)
    }

    /// Limits the processor time to a share of the host's, in hundredths of a
    /// percent. 0 is no limit.
    pub(super) fn set_processor_maximum(&self, maximum: u64) -> Result<()> {
        let maximum = match maximum {
            0 => 10_000,
            // Windows refuses more than all of it.
            maximum => u32::try_from(maximum).unwrap_or(u32::MAX),
        };
        let limits = JOBOBJECT_CPU_RATE_CONTROL_INFORMATION {
            ControlFlags: JOB_OBJECT_CPU_RATE_CONTROL_ENABLE | JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP,
            Anonymous: JOBOBJECT_CPU_RATE_CONTROL_INFORMATION_0 { CpuRate: maximum },
        };
        self.set(JobObjectCpuRateControlInformation, &limits)
    }

    /// Limits storage operations and bytes per second. 0 is no limit.
    pub(super) fn set_storage(&self, operations: u64, bytes: u64) -> Result<()> {
        let rate = |limit| i64::try_from(limit).unwrap_or(i64::MAX);
        let limits = JOBOBJECT_IO_RATE_CONTROL_INFORMATION {
            MaxIops: rate(operations),
            MaxBandwidth: rate(bytes),
            ControlFlags: JOB_OBJECT_IO_RATE_CONTROL_ENABLE as u32,
            ..JOBOBJECT_IO_RATE_CONTROL_INFORMATION::default()
        };
        // SAFETY: the handle is open, and the call only reads `limits`.
        match unsafe { SetIoRateControlInformationJobObject(self.raw(), &limits) } {
            0 => Err(Error::from_last_error()),
            _ => Ok(()),
        }
    }

    /// Reads the information `class`, which `T` must be for.
    fn query<T: Default>(&self, class: JOBOBJECTINFOCLASS, mut information: T) -> Result<T> {
        // SAFETY: the handle is open, and the buffer is writable for the size
        // that is passed with it.
        check_bool(unsafe {
            QueryInformationJobObject(
                self.raw(),
                class,
                (&raw mut information).cast(),
                size_of::<T>() as u32,
                core::ptr::null_mut(),
            )
        })?;
        Ok(information)
    }

    /// The IDs of the job's processes.
    pub(super) fn process_ids(&self) -> Result<Vec<u32>> {
        let mut capacity = 64;
        loop {
            // The counts, two `u32`s, are followed by the IDs.
            let mut buffer = vec![0u64; 1 + capacity];
            // SAFETY: the handle is open, and the buffer is writable for the
            // size that is passed with it.
            let done = unsafe {
                QueryInformationJobObject(
                    self.raw(),
                    JobObjectBasicProcessIdList,
                    buffer.as_mut_ptr().cast(),
                    size_of_val(buffer.as_slice()) as u32,
                    core::ptr::null_mut(),
                )
            };
            if done == 0 {
                let error = std::io::Error::last_os_error();
                if error.raw_os_error() == Some(ERROR_MORE_DATA as i32) {
                    capacity *= 4;
                    continue;
                }
                return Err(error.into());
            }
            let count = (buffer[0] >> 32) as usize;
            return Ok(buffer[1..]
                .iter()
                .take(count)
                .map(|&id| id as u32)
                .collect());
        }
    }

    /// What the job's processes used so far.
    pub(super) fn statistics(&self) -> Result<Statistics> {
        let accounting = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        let processor = self.query(JobObjectBasicAccountingInformation, accounting)?;
        let memory = self.query(JobObjectMemoryUsageInformation, MemoryUsage::default())?;
        let storage = IoAttribution {
            control_flags: IO_ATTRIBUTION_ENABLE,
            ..IoAttribution::default()
        };
        let storage = self.query(JobObjectIoAttribution, storage)?;
        let (user, kernel) = (processor.TotalUserTime, processor.TotalKernelTime);
        Ok(Statistics {
            processor: Some(ProcessorStats {
                total_runtime100ns: (user + kernel) as u64,
                runtime_user100ns: user as u64,
                runtime_kernel100ns: kernel as u64,
            }),
            memory: Some(MemoryStats {
                memory_usage_commit_bytes: memory.job_memory,
                memory_usage_commit_peak_bytes: memory.peak_job_memory,
                ..MemoryStats::default()
            }),
            storage: Some(StorageStats {
                read_count_normalized: storage.read.count as u64,
                read_size_bytes: storage.read.size,
                write_count_normalized: storage.write.count as u64,
                write_size_bytes: storage.write.size,
            }),
            ..Statistics::default()
        })
    }

    /// Stops all of the job's processes.
    pub(super) fn terminate(&self) -> Result<()> {
        // SAFETY: the handle is open.
        check_bool(unsafe { TerminateJobObject(self.raw(), 1) })
    }
}

/// `JOBOBJECT_MEMORY_USAGE_INFORMATION`, which windows-sys doesn't have, as
/// the rest below.
#[repr(C)]
#[derive(Default)]
struct MemoryUsage {
    job_memory: u64,
    peak_job_memory: u64,
}

/// `JOBOBJECT_IO_ATTRIBUTION_STATS`.
#[repr(C)]
#[derive(Default)]
struct IoStats {
    count: usize,
    non_overlapped_queue_time: u64,
    non_overlapped_service_time: u64,
    size: u64,
}

/// `JOBOBJECT_IO_ATTRIBUTION_INFORMATION`.
#[repr(C)]
#[derive(Default)]
struct IoAttribution {
    control_flags: u32,
    read: IoStats,
    write: IoStats,
}

const IO_ATTRIBUTION_ENABLE: u32 = 1;
const JobObjectMemoryUsageInformation: JOBOBJECTINFOCLASS = 28;
const JobObjectIoAttribution: JOBOBJECTINFOCLASS = 42;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_as_documented() {
        NTDLL.check_versions(&[UNDECLARED], &[]);
    }

    #[test]
    fn a_new_memory_limit_keeps_the_other_limits() {
        let job = Job::new_silo().unwrap();
        job.set_affinity(&[(0, 1)]).unwrap();
        job.set_processor_maximum(2500).unwrap();
        for megabytes in [64, 0] {
            job.set_memory(megabytes).unwrap();

            let limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            let limits = job.query(JobObjectExtendedLimitInformation, limits);
            let limits = limits.unwrap();
            let flags = limits.BasicLimitInformation.LimitFlags;
            assert_ne!(flags & JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, 0);
            match megabytes {
                0 => assert_eq!(flags & JOB_OBJECT_LIMIT_JOB_MEMORY, 0),
                _ => assert_eq!(limits.JobMemoryLimit, 64 << 20),
            }

            let groups = job.groups().unwrap();
            let groups: Vec<_> = groups
                .iter()
                .map(|group| (group.Group, group.Mask))
                .collect();
            assert_eq!(groups, [(0, 1)]);
            let processor = JOBOBJECT_CPU_RATE_CONTROL_INFORMATION::default();
            let processor = job.query(JobObjectCpuRateControlInformation, processor);
            // SAFETY: the union's fields are numbers, for which any bytes do.
            assert_eq!(unsafe { processor.unwrap().Anonymous.CpuRate }, 2500);
        }
    }
}
