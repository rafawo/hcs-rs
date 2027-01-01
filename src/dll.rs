// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Run-time loading of the HCS DLLs.
//!
//! The HCS functions are looked up when they are first called, not imported
//! when the program loads. A program built with hcs-rs therefore always
//! starts, even on a Windows build that lacks a newer function or on a host
//! without the Containers or Hyper-V feature. Calling a missing function
//! returns an error instead.

use std::sync::OnceLock;

use winerror_rs::{Error, Result, codes};
use winutils_rs::library::Library;

/// A system DLL that is loaded from System32 on first use and kept loaded.
pub(crate) struct Dll {
    name: &'static str,
    provided_by: &'static str,
    library: OnceLock<Result<Library>>,
}

impl Dll {
    /// `provided_by` names what installs the DLL, for the error message.
    pub(crate) const fn new(name: &'static str, provided_by: &'static str) -> Self {
        Self {
            name,
            provided_by,
            library: OnceLock::new(),
        }
    }

    fn library(&self) -> Result<&Library> {
        self.library
            .get_or_init(|| {
                Library::load_system(self.name).map_err(|error| {
                    Error::with_detail(
                        codes::ERROR_MOD_NOT_FOUND,
                        format!(
                            "{} could not be loaded ({}); it comes with {}",
                            self.name,
                            error.message().trim_end(),
                            self.provided_by
                        ),
                    )
                })
            })
            .as_ref()
            .map_err(Clone::clone)
    }

    /// Looks up `name` once and caches the result in `cache`.
    ///
    /// # Safety
    ///
    /// `F` must be the exact function pointer type of the export.
    pub(crate) unsafe fn function<F: Copy + Send + Sync>(
        &self,
        cache: &OnceLock<Result<F>>,
        name: &'static str,
    ) -> Result<F> {
        cache
            // SAFETY: the caller guarantees that `F` matches the export.
            .get_or_init(|| unsafe { self.find(name) })
            .clone()
    }

    /// Fails as a call of the function `name` would if this version of Windows
    /// doesn't have it.
    #[allow(dead_code, reason = "only some features need it")]
    pub(crate) fn require(&self, name: &str) -> Result<()> {
        // SAFETY: the pointer is never called.
        unsafe { self.find::<unsafe extern "system" fn()>(name) }.map(drop)
    }

    /// Looks up `name`.
    ///
    /// # Safety
    ///
    /// `F` must be the exact function pointer type of the export.
    unsafe fn find<F: Copy>(&self, name: &str) -> Result<F> {
        let library = self.library()?;
        // SAFETY: the caller guarantees `F` matches the export, and the
        // library stays loaded for the life of the process.
        unsafe { library.symbol::<F>(name) }.map_err(|_| {
            Error::with_detail(
                codes::ERROR_PROC_NOT_FOUND,
                format!(
                    "{name} is not available in {} on this version of Windows",
                    self.name
                ),
            )
        })
    }
}

#[cfg(test)]
impl Dll {
    /// Whether the DLL exports `name`. Fails if the DLL can't be loaded.
    pub(crate) fn exports(&self, name: &str) -> Result<bool> {
        self.library()?;
        Ok(self.require(name).is_ok())
    }

    /// Compares `names`, all functions that the crate calls in the DLL, with
    /// what this Windows has. `newer` has those that the documentation says
    /// not every supported Windows has: the first build with each of them that
    /// CI runs on, or `None` if no such build has it.
    pub(crate) fn check_versions(&self, names: &[&[&str]], newer: &[(&str, Option<u32>)]) {
        /// Windows Server 2022 and 2025.
        const IN_CI: [u32; 2] = [20348, 26100];
        let build = windows_build().unwrap();
        let mut wrong = Vec::new();
        for name in names.concat() {
            let found = self.exports(name).unwrap();
            let expected = match newer.iter().find(|(newer, _)| *newer == name) {
                None => true,
                Some(_) if !IN_CI.contains(&build) => continue,
                Some((_, since)) => since.is_some_and(|since| build >= since),
            };
            if found != expected {
                wrong.push((name, found));
            }
        }
        assert!(
            wrong.is_empty(),
            "{} of build {build}: {wrong:#?}",
            self.name
        );
        for (name, _) in newer {
            assert!(names.concat().contains(name), "{name} isn't called");
        }
    }
}

/// Declares crate-private wrappers that call DLL functions loaded at run time.
///
/// Each wrapper is an `unsafe fn` with the same parameters as the export, and
/// returns `Result` of the export's return type: an error when the DLL or the
/// function is missing. Its pointer type is checked at compile time against
/// the windows-sys declaration of the same name, so a wrong signature fails to
/// build.
///
/// Functions that windows-sys doesn't declare come after `undeclared from
/// $dll;`, and nothing checks those.
///
/// Tests get the names of both kinds in `DECLARED` and `UNDECLARED`.
macro_rules! dll_functions {
    (undeclared from $dll:ident; $(fn $name:ident($($arg:ident: $ty:ty),* $(,)?) $(-> $ret:ty)?;)*) => {
        $(dll_functions!(@wrapper $dll $name($($arg: $ty),*) $(-> $ret)?);)*
        #[cfg(test)]
        pub(crate) const UNDECLARED: &[&str] = &[$(stringify!($name)),*];
    };
    (
        $dll:ident from $sys:path;
        $(fn $name:ident($($arg:ident: $ty:ty),* $(,)?) $(-> $ret:ty)?;)*
    ) => {
        use $sys as windows_sys_declarations;
        $(
            // Fails to compile if the type differs from the declaration.
            const _: unsafe extern "system" fn($($ty),*) $(-> $ret)? = windows_sys_declarations::$name;
            dll_functions!(@wrapper $dll $name($($arg: $ty),*) $(-> $ret)?);
        )*
        #[cfg(test)]
        pub(crate) const DECLARED: &[&str] = &[$(stringify!($name)),*];
    };
    (@wrapper $dll:ident $name:ident($($arg:ident: $ty:ty),*) $(-> $ret:ty)?) => {
        #[allow(non_snake_case, clippy::too_many_arguments)]
        pub(crate) unsafe fn $name($($arg: $ty),*) -> winerror_rs::Result<dll_functions!(@ret $($ret)?)> {
            type F = unsafe extern "system" fn($($ty),*) $(-> $ret)?;
            static CACHE: std::sync::OnceLock<winerror_rs::Result<F>> = std::sync::OnceLock::new();
            // SAFETY: `F` is the export's type, which the check above proves
            // for a declared function.
            let function = unsafe { $dll.function::<F>(&CACHE, stringify!($name)) }?;
            // SAFETY: the caller upholds the contract of the export.
            Ok(unsafe { function($($arg),*) })
        }
    };
    (@ret) => { () };
    (@ret $ret:ty) => { $ret };
}

pub(crate) use dll_functions;

#[cfg(any(test, feature = "storage"))]
pub(crate) use version::windows_build;

#[cfg(any(test, feature = "storage"))]
mod version {
    use windows_sys::Win32::Foundation::NTSTATUS;
    use windows_sys::Win32::System::SystemInformation::OSVERSIONINFOW;

    use super::{Dll, Result};
    use crate::error::check_nt;

    pub(super) static NTDLL: Dll = Dll::new("ntdll.dll", "Windows");

    dll_functions! {
        undeclared from NTDLL;

        fn RtlGetVersion(version: *mut OSVERSIONINFOW) -> NTSTATUS;
    }

    /// The build number of this Windows, such as 20348. `GetVersionExW` only
    /// gives the real one to programs that have a manifest.
    pub(crate) fn windows_build() -> Result<u32> {
        let mut version = OSVERSIONINFOW {
            dwOSVersionInfoSize: size_of::<OSVERSIONINFOW>() as u32,
            ..Default::default()
        };
        // SAFETY: `version` is writable, and says how large it is.
        let status = unsafe { RtlGetVersion(&mut version) }?;
        check_nt(status, || {
            "could not find out the version of Windows".into()
        })?;
        Ok(version.dwBuildNumber)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type GetTickCount = unsafe extern "system" fn() -> u32;

    #[test]
    fn missing_dll_names_it() {
        static DLL: Dll = Dll::new("hcs-rs-no-such.dll", "nothing");
        static CACHE: OnceLock<Result<GetTickCount>> = OnceLock::new();
        // SAFETY: the type is never called.
        let error = unsafe { DLL.function::<GetTickCount>(&CACHE, "GetTickCount") }.unwrap_err();
        assert_eq!(error.code(), codes::ERROR_MOD_NOT_FOUND);
        assert!(error.detail().unwrap().contains("hcs-rs-no-such.dll"));
    }

    #[test]
    fn missing_function_names_it() {
        static DLL: Dll = Dll::new("kernel32.dll", "Windows");
        static CACHE: OnceLock<Result<GetTickCount>> = OnceLock::new();
        // SAFETY: the type is never called.
        let error =
            unsafe { DLL.function::<GetTickCount>(&CACHE, "HcsRsNoSuchFunction") }.unwrap_err();
        assert_eq!(error.code(), codes::ERROR_PROC_NOT_FOUND);
        assert!(error.detail().unwrap().contains("HcsRsNoSuchFunction"));
    }

    #[test]
    fn windows_build_is_that_of_ver() {
        let ver = std::process::Command::new("cmd")
            .args(["/c", "ver"])
            .output();
        let ver = String::from_utf8_lossy(&ver.unwrap().stdout).into_owned();
        let build = format!("10.0.{}.", windows_build().unwrap());
        assert!(ver.contains(&build), "{ver}: {build}");
        version::NTDLL.check_versions(&[version::UNDECLARED], &[]);
    }

    #[test]
    fn present_function_is_found_and_cached() {
        static DLL: Dll = Dll::new("kernel32.dll", "Windows");
        static CACHE: OnceLock<Result<GetTickCount>> = OnceLock::new();
        // SAFETY: GetTickCount takes nothing and returns a DWORD.
        let first = unsafe { DLL.function::<GetTickCount>(&CACHE, "GetTickCount") }.unwrap();
        // SAFETY: as above.
        let second = unsafe { DLL.function::<GetTickCount>(&CACHE, "GetTickCount") }.unwrap();
        assert_eq!(first as usize, second as usize);
        // SAFETY: the pointer is GetTickCount.
        assert!(unsafe { first() } > 0);
    }
}
