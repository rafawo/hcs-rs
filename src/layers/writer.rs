// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Writing layer files on Windows: opening paths relative to the layer
//! folder without following links, restoring backup streams, hard links,
//! and the privileges this needs.

use core::ffi::c_void;
use core::ptr;
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;

use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
use windows_sys::Wdk::Storage::FileSystem::{
    FILE_CREATE, FILE_DIRECTORY_FILE, FILE_LINK_INFORMATION, FILE_NON_DIRECTORY_FILE, FILE_OPEN,
    FILE_OPEN_FOR_BACKUP_INTENT, FILE_OPEN_REPARSE_POINT, FILE_SYNCHRONOUS_IO_NONALERT,
    FileLinkInformation, NtCreateFile, NtSetInformationFile,
};
use windows_sys::Win32::Foundation::{
    ERROR_NO_MORE_FILES, ERROR_NOT_ALL_ASSIGNED, GENERIC_READ, GENERIC_WRITE, GetLastError, HANDLE,
    LUID, NTSTATUS, OBJ_CASE_INSENSITIVE, STATUS_OBJECT_NAME_NOT_FOUND,
    STATUS_OBJECT_PATH_NOT_FOUND, UNICODE_STRING,
};
use windows_sys::Win32::Security::{
    AdjustTokenPrivileges, ImpersonateSelf, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW,
    RevertToSelf, SE_BACKUP_NAME, SE_CREATE_SYMBOLIC_LINK_NAME, SE_PRIVILEGE_ENABLED,
    SE_RESTORE_NAME, SE_SECURITY_NAME, SecurityImpersonation, TOKEN_ADJUST_PRIVILEGES,
    TOKEN_PRIVILEGES, TOKEN_QUERY,
};
use windows_sys::Win32::Storage::FileSystem::{
    BackupRead, BackupWrite, CreateFileW, DELETE, FILE_ATTRIBUTE_READONLY, FILE_BASIC_INFO,
    FILE_DISPOSITION_FLAG_DELETE, FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE,
    FILE_DISPOSITION_FLAG_POSIX_SEMANTICS, FILE_DISPOSITION_INFO_EX, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_ID_BOTH_DIR_INFO, FILE_ID_INFO, FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_STANDARD_INFO, FILE_TRAVERSE,
    FILE_WRITE_ATTRIBUTES, FileBasicInfo, FileDispositionInfoEx, FileIdBothDirectoryInfo,
    FileIdBothDirectoryRestartInfo, FileIdInfo, FileStandardInfo, GetFileInformationByHandleEx,
    OPEN_EXISTING, SYNCHRONIZE, SetFileInformationByHandle, WRITE_DAC, WRITE_OWNER,
};
use windows_sys::Win32::System::IO::{DeviceIoControl, IO_STATUS_BLOCK};
use windows_sys::Win32::System::Threading::{GetCurrentThread, OpenThreadToken};
use winerror_rs::{Error, HResult, Result};

use super::format::{BasicInfo, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT};
use crate::ffi::WideArg;

/// `FSCTL_SET_REPARSE_POINT`.
const FSCTL_SET_REPARSE_POINT: u32 = 0x0009_00A4;

/// `ACCESS_SYSTEM_SECURITY`: read and write the SACL.
const ACCESS_SYSTEM_SECURITY: u32 = 0x0100_0000;

fn nt(status: NTSTATUS, what: &str, name: &str) -> Result<()> {
    if status >= 0 {
        Ok(())
    } else {
        Err(Error::with_detail(
            HResult::from_nt(status),
            format!("{what} {name}"),
        ))
    }
}

/// Runs `f` with the backup, restore and security privileges enabled on
/// this thread only, by impersonating the process's own token.
pub(crate) fn with_backup_privileges<T>(f: impl FnOnce() -> Result<T>) -> Result<T> {
    // SAFETY: no pointers; it gives this thread an impersonation token.
    if unsafe { ImpersonateSelf(SecurityImpersonation) } == 0 {
        return Err(Error::from_last_error());
    }
    struct Revert;
    impl Drop for Revert {
        fn drop(&mut self) {
            // SAFETY: undoes the ImpersonateSelf above, on the same thread.
            unsafe { RevertToSelf() };
        }
    }
    let _revert = Revert;

    let mut token: HANDLE = ptr::null_mut();
    // SAFETY: the pseudo handle names this thread; `token` is a valid out
    // pointer.
    if unsafe {
        OpenThreadToken(
            GetCurrentThread(),
            TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
            1,
            &mut token,
        )
    } == 0
    {
        return Err(Error::from_last_error());
    }
    // SAFETY: the token was just opened and is owned here.
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    for name in [
        SE_BACKUP_NAME,
        SE_RESTORE_NAME,
        SE_SECURITY_NAME,
        SE_CREATE_SYMBOLIC_LINK_NAME,
    ] {
        let mut luid = LUID {
            LowPart: 0,
            HighPart: 0,
        };
        // SAFETY: the name is a NUL-terminated constant.
        if unsafe { LookupPrivilegeValueW(ptr::null(), name, &mut luid) } == 0 {
            return Err(Error::from_last_error());
        }
        let privileges = TOKEN_PRIVILEGES {
            PrivilegeCount: 1,
            Privileges: [LUID_AND_ATTRIBUTES {
                Luid: luid,
                Attributes: SE_PRIVILEGE_ENABLED,
            }],
        };
        // SAFETY: the token is open with TOKEN_ADJUST_PRIVILEGES; one
        // privilege is passed and no previous state asked for.
        let adjusted = unsafe {
            AdjustTokenPrivileges(
                token.as_raw_handle(),
                0,
                &privileges,
                0,
                ptr::null_mut(),
                ptr::null_mut(),
            )
        };
        // SAFETY: reads this thread's last error.
        let last = unsafe { GetLastError() };
        if adjusted == 0 || last == ERROR_NOT_ALL_ASSIGNED {
            return Err(Error::with_detail(
                HResult::from_win32(if adjusted == 0 {
                    last
                } else {
                    ERROR_NOT_ALL_ASSIGNED
                }),
                "importing a layer needs the backup, restore, security and symbolic link privileges (run as administrator)",
            ));
        }
    }
    f()
}

/// Sets the times and attributes of `handle`. The reparse point attribute
/// is left to the reparse data itself.
pub(crate) fn set_basic_info(handle: &OwnedHandle, info: &BasicInfo) -> Result<()> {
    let raw = FILE_BASIC_INFO {
        CreationTime: info.creation_time,
        LastAccessTime: info.last_access_time,
        LastWriteTime: info.last_write_time,
        ChangeTime: info.change_time,
        FileAttributes: info.attributes & !FILE_ATTRIBUTE_REPARSE_POINT,
    };
    // SAFETY: the handle is open with FILE_WRITE_ATTRIBUTES and `raw` is a
    // FILE_BASIC_INFO of the size passed.
    if unsafe {
        SetFileInformationByHandle(
            handle.as_raw_handle(),
            FileBasicInfo,
            (&raw as *const FILE_BASIC_INFO).cast(),
            size_of::<FILE_BASIC_INFO>() as u32,
        )
    } == 0
    {
        return Err(Error::from_last_error());
    }
    Ok(())
}

fn is_not_found(error: &Error) -> bool {
    [STATUS_OBJECT_NAME_NOT_FOUND, STATUS_OBJECT_PATH_NOT_FOUND]
        .iter()
        .any(|status| error.code() == HResult::from_nt(*status))
}

/// The times and attributes of an open file.
pub(crate) fn basic_info(handle: &OwnedHandle) -> Result<BasicInfo> {
    let info = raw_basic_info(handle)?;
    Ok(BasicInfo {
        creation_time: info.CreationTime,
        last_access_time: info.LastAccessTime,
        last_write_time: info.LastWriteTime,
        change_time: info.ChangeTime,
        attributes: info.FileAttributes,
    })
}

/// The file's ID, if it has more than one name.
pub(crate) fn hard_link_id(handle: &OwnedHandle) -> Result<Option<u128>> {
    let mut standard = FILE_STANDARD_INFO::default();
    // SAFETY: `standard` is writable and has the size passed.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            handle.as_raw_handle(),
            FileStandardInfo,
            (&raw mut standard).cast(),
            size_of::<FILE_STANDARD_INFO>() as u32,
        )
    };
    if ok == 0 {
        return Err(Error::from_last_error());
    }
    if standard.NumberOfLinks < 2 || standard.Directory != 0 {
        return Ok(None);
    }
    let mut id = FILE_ID_INFO::default();
    // SAFETY: `id` is writable and has the size passed.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            handle.as_raw_handle(),
            FileIdInfo,
            (&raw mut id).cast(),
            size_of::<FILE_ID_INFO>() as u32,
        )
    };
    if ok == 0 {
        return Err(Error::from_last_error());
    }
    Ok(Some(u128::from_le_bytes(id.FileId.Identifier)))
}

fn attributes(handle: &OwnedHandle) -> Result<u32> {
    Ok(raw_basic_info(handle)?.FileAttributes)
}

fn raw_basic_info(handle: &OwnedHandle) -> Result<FILE_BASIC_INFO> {
    let mut info = FILE_BASIC_INFO::default();
    // SAFETY: `info` is a writable FILE_BASIC_INFO of the size passed.
    if unsafe {
        GetFileInformationByHandleEx(
            handle.as_raw_handle(),
            FileBasicInfo,
            (&mut info as *mut FILE_BASIC_INFO).cast(),
            size_of::<FILE_BASIC_INFO>() as u32,
        )
    } == 0
    {
        return Err(Error::from_last_error());
    }
    Ok(info)
}

/// The layer folder, which every entry is opened relative to.
pub(crate) struct Root {
    handle: OwnedHandle,
}

/// How [`Root::open`] opens the last component.
#[derive(Clone, Copy)]
pub(crate) enum Open {
    /// Create a new file or directory with these attributes; fail if it
    /// exists.
    Create { attributes: u32 },
    /// Open an existing directory to update its attributes.
    Directory,
    /// Open an existing directory to create entries in it.
    Parent,
    /// Open an existing file to give it another name.
    LinkTarget,
    /// Open an existing file or directory to back it up.
    Read,
    /// Open an existing directory to restore its metadata.
    Restore,
    /// Open an existing directory to list it.
    List,
    /// Open an existing file, directory or link to delete it.
    Delete,
}

/// An entry of a folder in a layer.
#[derive(Debug, Clone)]
pub(crate) struct DirEntry {
    pub(crate) name: String,
    pub(crate) attributes: u32,
}

impl DirEntry {
    pub(crate) fn is_link(&self) -> bool {
        self.attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }

    /// Whether it is a folder with entries of its own, not a link to one.
    pub(crate) fn is_real_dir(&self) -> bool {
        self.attributes & FILE_ATTRIBUTE_DIRECTORY != 0 && !self.is_link()
    }
}

/// The access restoring a file from a backup stream needs.
const RESTORE_ACCESS: u32 =
    GENERIC_READ | GENERIC_WRITE | WRITE_DAC | WRITE_OWNER | ACCESS_SYSTEM_SECURITY | SYNCHRONIZE;

impl Root {
    pub(crate) fn open(path: &Path) -> Result<Self> {
        let wide = WideArg::path(path);
        // SAFETY: the path is NUL-terminated; a directory needs
        // FILE_FLAG_BACKUP_SEMANTICS.
        let handle = unsafe {
            CreateFileW(
                wide.as_ptr(),
                FILE_LIST_DIRECTORY | FILE_TRAVERSE | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS,
                ptr::null_mut(),
            )
        };
        if handle as isize == -1 {
            return Err(
                Error::from_last_error().set_detail(format!("could not open {}", path.display()))
            );
        }
        // SAFETY: the handle was just opened and is owned here.
        let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
        Ok(Self { handle })
    }

    /// Opens `components` (already checked by `split_name`) relative to the
    /// layer folder. Every parent is opened without following reparse
    /// points and must not be one, so no entry can be placed outside the
    /// layer through a link the archive made earlier.
    pub(crate) fn open_relative(&self, components: &[&str], open: Open) -> Result<OwnedHandle> {
        let (last, parents) = components.split_last().expect("names have a component");
        let mut parent: Option<OwnedHandle> = None;
        for component in parents {
            let dir = self.nt_open(
                parent.as_ref().unwrap_or(&self.handle),
                component,
                FILE_TRAVERSE | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
                0,
                FILE_OPEN,
                FILE_DIRECTORY_FILE,
            )?;
            if attributes(&dir)? & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                return Err(Error::with_detail(
                    winerror_rs::codes::E_ACCESSDENIED,
                    format!(
                        "{} is a link; nothing is written through it",
                        components.join("/")
                    ),
                ));
            }
            parent = Some(dir);
        }
        let parent = parent.as_ref().unwrap_or(&self.handle);
        match open {
            Open::Create { attributes } => {
                let is_dir = attributes & FILE_ATTRIBUTE_DIRECTORY != 0;
                // Read-only is set when the file is finished: a read-only
                // file can't take its alternate data streams.
                let create_attributes = attributes
                    & !(FILE_ATTRIBUTE_DIRECTORY
                        | FILE_ATTRIBUTE_REPARSE_POINT
                        | FILE_ATTRIBUTE_READONLY);
                self.nt_open(
                    parent,
                    last,
                    RESTORE_ACCESS,
                    create_attributes,
                    FILE_CREATE,
                    if is_dir {
                        FILE_DIRECTORY_FILE
                    } else {
                        FILE_NON_DIRECTORY_FILE
                    },
                )
            }
            Open::Directory => self.nt_open(
                parent,
                last,
                FILE_WRITE_ATTRIBUTES | SYNCHRONIZE,
                0,
                FILE_OPEN,
                FILE_DIRECTORY_FILE,
            ),
            Open::Parent => self.nt_open(
                parent,
                last,
                FILE_TRAVERSE | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
                0,
                FILE_OPEN,
                FILE_DIRECTORY_FILE,
            ),
            // Linking needs write-attributes access to the file, as
            // CreateHardLinkW asks for.
            Open::LinkTarget => self.nt_open(
                parent,
                last,
                FILE_READ_ATTRIBUTES | FILE_WRITE_ATTRIBUTES | SYNCHRONIZE,
                0,
                FILE_OPEN,
                FILE_NON_DIRECTORY_FILE,
            ),
            Open::Read => self.nt_open(
                parent,
                last,
                GENERIC_READ | ACCESS_SYSTEM_SECURITY | SYNCHRONIZE,
                0,
                FILE_OPEN,
                0,
            ),
            Open::Restore => self.nt_open(
                parent,
                last,
                RESTORE_ACCESS,
                0,
                FILE_OPEN,
                FILE_DIRECTORY_FILE,
            ),
            Open::List => self.nt_open(
                parent,
                last,
                FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
                0,
                FILE_OPEN,
                FILE_DIRECTORY_FILE,
            ),
            Open::Delete => self.nt_open(
                parent,
                last,
                DELETE | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
                0,
                FILE_OPEN,
                0,
            ),
        }
    }

    /// The attributes of `components`, or `None` if nothing is there.
    pub(crate) fn attributes(&self, components: &[&str]) -> Result<Option<u32>> {
        match self.open_relative(components, Open::Read) {
            Ok(handle) => attributes(&handle).map(Some),
            Err(error) if is_not_found(&error) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Lists the folder `components`, or the layer folder if it is empty,
    /// sorted by name.
    pub(crate) fn list(&self, components: &[&str]) -> Result<Vec<DirEntry>> {
        let opened;
        let dir = if components.is_empty() {
            &self.handle
        } else {
            opened = self.open_relative(components, Open::List)?;
            &opened
        };
        if attributes(dir)? & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(Error::with_detail(
                winerror_rs::codes::E_ACCESSDENIED,
                format!("{} is a link", components.join("/")),
            ));
        }
        let mut entries = Vec::new();
        let mut buffer = vec![0u64; 8192];
        let mut class = FileIdBothDirectoryRestartInfo;
        loop {
            // SAFETY: the buffer is writable, 8-byte aligned and of the size
            // passed.
            let listed = unsafe {
                GetFileInformationByHandleEx(
                    dir.as_raw_handle(),
                    class,
                    buffer.as_mut_ptr().cast(),
                    (buffer.len() * 8) as u32,
                )
            };
            if listed == 0 {
                // SAFETY: reads this thread's last error.
                if unsafe { GetLastError() } == ERROR_NO_MORE_FILES {
                    break;
                }
                return Err(Error::from_last_error()
                    .set_detail(format!("could not list {}", components.join("/"))));
            }
            class = FileIdBothDirectoryInfo;
            let mut at = 0usize;
            loop {
                // SAFETY: the system wrote a chain of entries, each 8-byte
                // aligned, linked by NextEntryOffset, and followed by
                // FileNameLength bytes of name, all inside the buffer.
                let (next, attributes, name) = unsafe {
                    let info = buffer
                        .as_ptr()
                        .cast::<u8>()
                        .add(at)
                        .cast::<FILE_ID_BOTH_DIR_INFO>();
                    let name = core::slice::from_raw_parts(
                        ptr::addr_of!((*info).FileName).cast::<u16>(),
                        (*info).FileNameLength as usize / 2,
                    );
                    (
                        (*info).NextEntryOffset,
                        (*info).FileAttributes,
                        String::from_utf16(name),
                    )
                };
                let name = name.map_err(|_| {
                    Error::with_detail(
                        winerror_rs::codes::E_INVALIDARG,
                        format!("{} has a name that is not UTF-16", components.join("/")),
                    )
                })?;
                if name != "." && name != ".." {
                    entries.push(DirEntry { name, attributes });
                }
                if next == 0 {
                    break;
                }
                at += next as usize;
            }
        }
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(entries)
    }

    /// Deletes one file, link or empty folder. Returns whether it existed.
    pub(crate) fn remove(&self, components: &[&str]) -> Result<bool> {
        let handle = match self.open_relative(components, Open::Delete) {
            Ok(handle) => handle,
            Err(error) if is_not_found(&error) => return Ok(false),
            Err(error) => return Err(error),
        };
        let info = FILE_DISPOSITION_INFO_EX {
            Flags: FILE_DISPOSITION_FLAG_DELETE
                | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS
                | FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE,
        };
        // SAFETY: the handle is open with DELETE access and `info` has the
        // size passed.
        let ok = unsafe {
            SetFileInformationByHandle(
                handle.as_raw_handle(),
                FileDispositionInfoEx,
                (&raw const info).cast(),
                size_of::<FILE_DISPOSITION_INFO_EX>() as u32,
            )
        };
        if ok == 0 {
            return Err(Error::from_last_error()
                .set_detail(format!("could not delete {}", components.join("/"))));
        }
        Ok(true)
    }

    /// Deletes a file, a link, or a folder and everything in it, without
    /// following links. Returns whether it existed.
    pub(crate) fn remove_all(&self, components: &[&str]) -> Result<bool> {
        let Some(attributes) = self.attributes(components)? else {
            return Ok(false);
        };
        let entry = DirEntry {
            name: String::new(),
            attributes,
        };
        if entry.is_real_dir() {
            for child in self.list(components)? {
                self.remove_all(&[components, &[child.name.as_str()]].concat())?;
            }
        }
        self.remove(components)
    }

    /// Opens the parent folder of `components` for creating a link in it.
    fn open_parent(&self, components: &[&str]) -> Result<Option<OwnedHandle>> {
        match components.split_last() {
            Some((_, [])) | None => Ok(None),
            Some((_, parents)) => {
                let dir = self.open_relative(parents, Open::Parent)?;
                if attributes(&dir)? & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                    return Err(Error::with_detail(
                        winerror_rs::codes::E_ACCESSDENIED,
                        format!(
                            "{} is a link; nothing is written through it",
                            parents.join("/")
                        ),
                    ));
                }
                Ok(Some(dir))
            }
        }
    }

    fn nt_open(
        &self,
        parent: &OwnedHandle,
        name: &str,
        access: u32,
        attributes: u32,
        disposition: u32,
        options: u32,
    ) -> Result<OwnedHandle> {
        let mut wide: Vec<u16> = name.encode_utf16().collect();
        let bytes = u16::try_from(wide.len() * 2).map_err(|_| {
            Error::with_detail(
                winerror_rs::codes::E_INVALIDARG,
                format!("{name} is too long"),
            )
        })?;
        let unicode = UNICODE_STRING {
            Length: bytes,
            MaximumLength: bytes,
            Buffer: wide.as_mut_ptr(),
        };
        let object = OBJECT_ATTRIBUTES {
            Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
            RootDirectory: parent.as_raw_handle(),
            ObjectName: &unicode,
            Attributes: OBJ_CASE_INSENSITIVE,
            SecurityDescriptor: ptr::null(),
            SecurityQualityOfService: ptr::null(),
        };
        let mut handle: HANDLE = ptr::null_mut();
        let mut status = IO_STATUS_BLOCK::default();
        // SAFETY: every pointer is valid for the call, and the name is a
        // single component relative to the open parent handle.
        let result = unsafe {
            NtCreateFile(
                &mut handle,
                access,
                &object,
                &mut status,
                ptr::null(),
                attributes,
                // Other handles to the folders stay usable: creating a link
                // in a folder opens it for adding a file.
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                disposition,
                options
                    | FILE_OPEN_REPARSE_POINT
                    | FILE_OPEN_FOR_BACKUP_INTENT
                    | FILE_SYNCHRONOUS_IO_NONALERT,
                ptr::null(),
                0,
            )
        };
        nt(result, "could not open", name)?;
        // SAFETY: NtCreateFile succeeded, so the handle is open and owned.
        Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
    }

    /// Creates `name` in this layer as a hard link to `target` in the layer
    /// `source`, which may be this one.
    pub(crate) fn link(&self, name: &[&str], source: &Root, target: &[&str]) -> Result<()> {
        let target_handle = source.open_relative(target, Open::LinkTarget)?;
        let parent = self.open_parent(name)?;
        let last: Vec<u16> = name
            .last()
            .expect("names have a component")
            .encode_utf16()
            .collect();
        // FILE_LINK_INFORMATION ends in a variable-length name.
        let header = core::mem::offset_of!(FILE_LINK_INFORMATION, FileName);
        let size = header + last.len() * 2;
        let mut buffer = vec![0u64; size.div_ceil(8)];
        let info = buffer.as_mut_ptr().cast::<FILE_LINK_INFORMATION>();
        // SAFETY: the buffer is 8-byte aligned and large enough for the
        // header and the name.
        unsafe {
            (*info).RootDirectory = parent.as_ref().unwrap_or(&self.handle).as_raw_handle();
            (*info).FileNameLength = (last.len() * 2) as u32;
            ptr::copy_nonoverlapping(
                last.as_ptr(),
                ptr::addr_of_mut!((*info).FileName).cast(),
                last.len(),
            );
        }
        let mut status = IO_STATUS_BLOCK::default();
        // SAFETY: the target handle is open and the information buffer is
        // `size` bytes.
        let result = unsafe {
            NtSetInformationFile(
                target_handle.as_raw_handle(),
                &mut status,
                info.cast_const().cast(),
                size as u32,
                FileLinkInformation,
            )
        };
        nt(result, "could not create the hard link", &name.join("/"))
    }
}

/// Restores backup stream records to a file with `BackupWrite`.
pub(crate) struct BackupStream {
    handle: OwnedHandle,
    context: *mut c_void,
    name: String,
    security: bool,
}

impl BackupStream {
    /// `name` is the entry's name, for errors. `security` is whether the
    /// security descriptor is restored too.
    pub(crate) fn new(handle: OwnedHandle, name: &str, security: bool) -> Self {
        Self {
            security,
            handle,
            context: ptr::null_mut(),
            name: name.to_owned(),
        }
    }

    pub(crate) fn handle(&self) -> &OwnedHandle {
        &self.handle
    }

    /// Sets the file's reparse point (a symbolic link or junction) from a
    /// REPARSE_DATA_BUFFER. It is set directly rather than through
    /// `BackupWrite`, so a failure is reported.
    pub(crate) fn set_reparse_point(&self, buffer: &[u8]) -> Result<()> {
        let mut returned = 0u32;
        // SAFETY: the handle is open for writing and the input buffer has
        // `buffer.len()` bytes; no output buffer is passed.
        let ok = unsafe {
            DeviceIoControl(
                self.handle.as_raw_handle(),
                FSCTL_SET_REPARSE_POINT,
                buffer.as_ptr().cast(),
                buffer.len() as u32,
                ptr::null_mut(),
                0,
                &mut returned,
                ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(Error::from_last_error());
        }
        Ok(())
    }

    /// Writes the next bytes of the stream; `what` names the record they
    /// belong to, for errors.
    pub(crate) fn write(&mut self, mut bytes: &[u8], what: &str) -> Result<()> {
        while !bytes.is_empty() {
            let chunk = bytes.len().min(1 << 30);
            let mut written = 0u32;
            // SAFETY: the handle is open for writing, the buffer has `chunk`
            // bytes, and `context` is BackupWrite's own state for this file.
            if unsafe {
                BackupWrite(
                    self.handle.as_raw_handle(),
                    bytes.as_ptr(),
                    chunk as u32,
                    &mut written,
                    0,
                    self.security.into(),
                    &mut self.context,
                )
            } == 0
            {
                return Err(Error::from_last_error()
                    .set_detail(format!("could not restore the {what} of {}", self.name)));
            }
            if written == 0 {
                return Err(Error::with_detail(
                    winerror_rs::codes::E_FAIL,
                    "BackupWrite wrote nothing",
                ));
            }
            bytes = &bytes[written as usize..];
        }
        Ok(())
    }
}

impl Drop for BackupStream {
    fn drop(&mut self) {
        if !self.context.is_null() {
            let mut written = 0u32;
            // SAFETY: a call with bAbort set frees BackupWrite's context.
            unsafe {
                BackupWrite(
                    self.handle.as_raw_handle(),
                    ptr::null(),
                    0,
                    &mut written,
                    1,
                    self.security.into(),
                    &mut self.context,
                )
            };
        }
    }
}

/// Reads a file as a backup stream with `BackupRead`.
pub(crate) struct FileBackup<'a> {
    handle: &'a OwnedHandle,
    context: *mut c_void,
    security: bool,
}

impl<'a> FileBackup<'a> {
    /// Starts a backup of `handle`, whose file pointer must be at the start
    /// of the file.
    pub(crate) fn new(handle: &'a OwnedHandle, security: bool) -> Self {
        Self {
            handle,
            context: ptr::null_mut(),
            security,
        }
    }
}

impl io::Read for FileBackup<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let mut read = 0u32;
        // SAFETY: the handle is open for reading, the buffer is writable for
        // the length passed, and `context` is BackupRead's own state.
        let ok = unsafe {
            BackupRead(
                self.handle.as_raw_handle(),
                buffer.as_mut_ptr(),
                buffer.len().min(1 << 30) as u32,
                &mut read,
                0,
                self.security.into(),
                &mut self.context,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(read as usize)
    }
}

impl Drop for FileBackup<'_> {
    fn drop(&mut self) {
        if !self.context.is_null() {
            let mut read = 0u32;
            // SAFETY: a call with bAbort set frees BackupRead's context.
            unsafe {
                BackupRead(
                    self.handle.as_raw_handle(),
                    ptr::null_mut(),
                    0,
                    &mut read,
                    1,
                    self.security.into(),
                    &mut self.context,
                )
            };
        }
    }
}
