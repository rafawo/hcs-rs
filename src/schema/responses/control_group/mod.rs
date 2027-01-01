// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! What a Linux container used, as Linux's control groups count it. Not in
//! Microsoft's reference: this is what the agent in a Linux VM fills in of
//! [containerd's `Metrics`], without the sums of nested control groups
//! (`total_*`).
//!
//! [containerd's `Metrics`]: https://github.com/containerd/cgroups/blob/main/cgroup1/stats/metrics.proto

use crate::schema::utils::is_default;
use serde::{Deserialize, Serialize};

/// What the processes of a container used so far.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[serde(default)]
pub struct Metrics {
    /// How many processes and threads there are.
    #[serde(rename = "pids", skip_serializing_if = "is_default")]
    pub pids: Pids,

    /// The processor time.
    #[serde(rename = "cpu", skip_serializing_if = "is_default")]
    pub cpu: Cpu,

    /// The memory.
    #[serde(rename = "memory", skip_serializing_if = "is_default")]
    pub memory: Memory,

    /// What happened because there was no memory left.
    #[serde(rename = "memory_oom_control", skip_serializing_if = "is_default")]
    pub memory_oom_control: MemoryOomControl,

    /// The huge pages of each size.
    #[serde(rename = "hugetlb", skip_serializing_if = "is_default")]
    pub hugetlb: Vec<HugePages>,
}

/// The number of processes and threads.
#[doc(alias = "PidsStat")]
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[serde(default)]
pub struct Pids {
    /// How many there are.
    #[serde(rename = "current", skip_serializing_if = "is_default")]
    pub current: u64,

    /// How many there can be. Without a limit this is 0 or the largest
    /// number, depending on the version of control groups.
    #[serde(rename = "limit", skip_serializing_if = "is_default")]
    pub limit: u64,
}

/// Processor time.
#[doc(alias = "CPUStat")]
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[serde(default)]
pub struct Cpu {
    /// What was used.
    #[serde(rename = "usage", skip_serializing_if = "is_default")]
    pub usage: CpuUsage,

    /// How often the limit was reached.
    #[serde(rename = "throttling", skip_serializing_if = "is_default")]
    pub throttling: Throttling,
}

/// Used processor time, in nanoseconds.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[serde(default)]
pub struct CpuUsage {
    /// All of it.
    #[serde(rename = "total", skip_serializing_if = "is_default")]
    pub total: u64,

    /// The part of it in the kernel.
    #[serde(rename = "kernel", skip_serializing_if = "is_default")]
    pub kernel: u64,

    /// The part of it in programs.
    #[serde(rename = "user", skip_serializing_if = "is_default")]
    pub user: u64,

    /// The total for each processor. Only version 1 of control groups has it.
    #[serde(rename = "per_cpu", skip_serializing_if = "is_default")]
    pub per_cpu: Vec<u64>,
}

/// How a limit on processor time worked.
#[doc(alias = "Throttle")]
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[serde(default)]
pub struct Throttling {
    /// How many periods there were in which something ran.
    #[serde(rename = "periods", skip_serializing_if = "is_default")]
    pub periods: u64,

    /// In how many of them the limit was reached.
    #[serde(rename = "throttled_periods", skip_serializing_if = "is_default")]
    pub throttled_periods: u64,

    /// How long processes waited because of it, in nanoseconds.
    #[serde(rename = "throttled_time", skip_serializing_if = "is_default")]
    pub throttled_time: u64,
}

/// Memory, in bytes unless it says otherwise.
#[doc(alias = "MemoryStat")]
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[serde(default)]
pub struct Memory {
    /// The cache of files.
    #[serde(rename = "cache", skip_serializing_if = "is_default")]
    pub cache: u64,

    /// What belongs to programs, and isn't in a file.
    #[serde(rename = "rss", skip_serializing_if = "is_default")]
    pub rss: u64,

    /// The part of it in huge pages. Only version 1 of control groups has it.
    #[serde(rename = "rss_huge", skip_serializing_if = "is_default")]
    pub rss_huge: u64,

    /// The files that programs mapped.
    #[serde(rename = "mapped_file", skip_serializing_if = "is_default")]
    pub mapped_file: u64,

    /// What waits to be written to disk.
    #[serde(rename = "dirty", skip_serializing_if = "is_default")]
    pub dirty: u64,

    /// What is being written to disk.
    #[serde(rename = "writeback", skip_serializing_if = "is_default")]
    pub writeback: u64,

    /// How many pages were charged to the container. Only version 1 of control
    /// groups has it.
    #[serde(rename = "pg_pg_in", skip_serializing_if = "is_default")]
    pub pg_pg_in: u64,

    /// How many pages were freed again. Only version 1 of control groups has
    /// it.
    #[serde(rename = "pg_pg_out", skip_serializing_if = "is_default")]
    pub pg_pg_out: u64,

    /// How many page faults there were.
    #[serde(rename = "pg_fault", skip_serializing_if = "is_default")]
    pub pg_fault: u64,

    /// How many of them had to read from disk.
    #[serde(rename = "pg_maj_fault", skip_serializing_if = "is_default")]
    pub pg_maj_fault: u64,

    /// Memory of programs that wasn't used for a while.
    #[serde(rename = "inactive_anon", skip_serializing_if = "is_default")]
    pub inactive_anon: u64,

    /// Memory of programs that was used lately.
    #[serde(rename = "active_anon", skip_serializing_if = "is_default")]
    pub active_anon: u64,

    /// Cached files that weren't used for a while. The kernel drops these
    /// first, so tools leave them out of the memory in use. With version 1 of
    /// control groups, those of nested groups are missing here.
    #[serde(rename = "inactive_file", skip_serializing_if = "is_default")]
    pub inactive_file: u64,

    /// Cached files that were used lately.
    #[serde(rename = "active_file", skip_serializing_if = "is_default")]
    pub active_file: u64,

    /// What the kernel can't take back.
    #[serde(rename = "unevictable", skip_serializing_if = "is_default")]
    pub unevictable: u64,

    /// The limit. With version 1 of control groups, the limits of the groups
    /// around this one count too.
    #[serde(
        rename = "hierarchical_memory_limit",
        skip_serializing_if = "is_default"
    )]
    pub hierarchical_memory_limit: u64,

    /// The same for swap space. With version 1 of control groups, it is for
    /// memory and swap space together.
    #[serde(rename = "hierarchical_swap_limit", skip_serializing_if = "is_default")]
    pub hierarchical_swap_limit: u64,

    /// All that is in use, and its limit.
    #[serde(rename = "usage", skip_serializing_if = "is_default")]
    pub usage: MemoryEntry,

    /// The same for swap space. With version 1 of control groups, it is for
    /// memory and swap space together, or has only zeros if the kernel doesn't
    /// count swap space.
    #[serde(rename = "swap", skip_serializing_if = "is_default")]
    pub swap: MemoryEntry,

    /// The same for what the kernel needs for the container. With version 2 of
    /// control groups, it has only the kernel's stacks, and a limit of 0
    /// although there is none.
    #[serde(rename = "kernel", skip_serializing_if = "is_default")]
    pub kernel: MemoryEntry,

    /// The same for its network buffers. With version 2 of control groups, it
    /// has a limit of 0 although there is none.
    #[serde(rename = "kernel_tcp", skip_serializing_if = "is_default")]
    pub kernel_tcp: MemoryEntry,
}

/// How much of something is in use, in bytes.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[serde(default)]
pub struct MemoryEntry {
    /// The limit. Without one it is larger than any machine's memory.
    #[serde(rename = "limit", skip_serializing_if = "is_default")]
    pub limit: u64,

    /// What is in use.
    #[serde(rename = "usage", skip_serializing_if = "is_default")]
    pub usage: u64,

    /// The most that was in use.
    #[serde(rename = "max", skip_serializing_if = "is_default")]
    pub max: u64,

    /// How often the limit was reached. Only version 1 of control groups has
    /// it.
    #[serde(rename = "failcnt", skip_serializing_if = "is_default")]
    pub failcnt: u64,
}

/// What happened because there was no memory left.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[serde(default)]
pub struct MemoryOomControl {
    /// 1 if processes wait for memory instead of being killed. Only version 1
    /// of control groups has it.
    #[serde(rename = "oom_kill_disable", skip_serializing_if = "is_default")]
    pub oom_kill_disable: u64,

    /// 1 if they wait for memory now. Only version 1 of control groups has it.
    #[serde(rename = "under_oom", skip_serializing_if = "is_default")]
    pub under_oom: u64,

    /// How many processes were killed.
    #[serde(rename = "oom_kill", skip_serializing_if = "is_default")]
    pub oom_kill: u64,
}

/// The huge pages of one size, in bytes.
#[doc(alias = "HugetlbStat")]
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[serde(default)]
pub struct HugePages {
    /// The size, such as `2MB`. Only version 1 of control groups has it.
    #[serde(rename = "pagesize", skip_serializing_if = "is_default")]
    pub pagesize: String,

    /// What is in use.
    #[serde(rename = "usage", skip_serializing_if = "is_default")]
    pub usage: u64,

    /// The most that was in use, or the limit with version 2 of control
    /// groups.
    #[serde(rename = "max", skip_serializing_if = "is_default")]
    pub max: u64,

    /// How often the limit was reached. Only version 1 of control groups has
    /// it.
    #[serde(rename = "failcnt", skip_serializing_if = "is_default")]
    pub failcnt: u64,
}
