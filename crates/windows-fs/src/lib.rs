//! Narrow Windows native filesystem boundary. No writes or ambient path opens.
#![deny(unsafe_op_in_unsafe_fn)]
#![cfg(windows)]

use std::fs::File;
use std::io;
use std::mem::{MaybeUninit, size_of};
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::ptr::{null, null_mut};
use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
use windows_sys::Wdk::Storage::FileSystem::{
    FILE_DIRECTORY_FILE, FILE_NON_DIRECTORY_FILE, FILE_OPEN, FILE_OPEN_REPARSE_POINT,
    FILE_SYNCHRONOUS_IO_NONALERT, NtCreateFile,
};
use windows_sys::Win32::Foundation::{HANDLE, UNICODE_STRING};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FILE_READ_DATA, FILE_SHARE_READ, FILE_TYPE_DISK,
    GetFileInformationByHandle, GetFileType, SYNCHRONIZE,
};
use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;

const OBJ_CASE_INSENSITIVE: u32 = 0x40;
const OBJ_DONT_REPARSE: u32 = 0x1000;

fn invalid() -> io::Error {
    io::Error::from(io::ErrorKind::InvalidInput)
}

fn denied() -> io::Error {
    io::Error::from(io::ErrorKind::PermissionDenied)
}

fn info(file: &File) -> io::Result<BY_HANDLE_FILE_INFORMATION> {
    let mut result = MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::uninit();
    // SAFETY: File owns a live handle; result is writable for the documented
    // output struct. Read the output only after Win32 reports success.
    unsafe {
        if GetFileType(file.as_raw_handle()) != FILE_TYPE_DISK {
            return Err(denied());
        }
        if GetFileInformationByHandle(file.as_raw_handle(), result.as_mut_ptr()) == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(result.assume_init())
    }
}

fn checked_info(file: &File, directory: bool) -> io::Result<BY_HANDLE_FILE_INFORMATION> {
    let value = info(file)?;
    if value.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || (value.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0) != directory
        || (!directory && value.nNumberOfLinks != 1)
    {
        return Err(denied());
    }
    Ok(value)
}

/// Validate the authorized root without opening any pathname.
pub fn validate_directory(root: &File) -> io::Result<()> {
    checked_info(root, true).map(|_| ())
}

fn valid_component(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.ends_with([' ', '.'])
        && name.len() <= 255
        && !name.chars().any(|ch| {
            ch.is_control() || matches!(ch, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        })
}

fn open_component(parent: &File, name: &str, directory: bool) -> io::Result<File> {
    if !valid_component(name) {
        return Err(invalid());
    }
    let mut wide: Vec<u16> = name.encode_utf16().collect();
    let length = u16::try_from(wide.len() * 2).map_err(|_| invalid())?;
    let mut unicode = UNICODE_STRING {
        Length: length,
        MaximumLength: length,
        Buffer: wide.as_mut_ptr(),
    };
    let attributes = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: parent.as_raw_handle(),
        ObjectName: &mut unicode,
        Attributes: OBJ_CASE_INSENSITIVE | OBJ_DONT_REPARSE,
        SecurityDescriptor: null_mut(),
        SecurityQualityOfService: null_mut(),
    };
    let mut status_block = MaybeUninit::<IO_STATUS_BLOCK>::zeroed();
    let mut handle: HANDLE = null_mut();
    let access = (if directory {
        FILE_LIST_DIRECTORY
    } else {
        FILE_READ_DATA
    }) | FILE_READ_ATTRIBUTES
        | SYNCHRONIZE;
    let kind = if directory {
        FILE_DIRECTORY_FILE
    } else {
        FILE_NON_DIRECTORY_FILE
    };
    // SAFETY: all input pointers refer to live initialized objects, the UTF-16
    // buffer remains valid during this synchronous call, and the output pointers
    // are writable. Only the successful call transfers ownership of a handle.
    let status = unsafe {
        NtCreateFile(
            &mut handle,
            access,
            &attributes,
            status_block.as_mut_ptr(),
            null(),
            0,
            FILE_SHARE_READ,
            FILE_OPEN,
            kind | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT,
            null(),
            0,
        )
    };
    // Require exact synchronous success; never retry with weaker flags.
    if status != 0 || handle.is_null() {
        return Err(match status as u32 {
            0xc0000034 | 0xc000003a => io::Error::from(io::ErrorKind::NotFound),
            0xc0000043 => io::Error::from(io::ErrorKind::WouldBlock),
            _ => denied(),
        });
    }
    // SAFETY: successful NtCreateFile returned a new owned file handle.
    Ok(unsafe { File::from_raw_handle(handle) })
}

/// Open a regular file by individual relative components. All intermediate
/// directory handles stay open with delete/write sharing denied until the final
/// file is opened. The caller owns root authorization; the result is authority
/// to the opened file object, not a guarantee about future pathnames.
/// No support for network filesystem semantics is asserted.
pub fn open_read(root: &File, parts: &[&str]) -> io::Result<File> {
    if parts.is_empty() || parts.len() > 128 || !parts.iter().all(|p| valid_component(p)) {
        return Err(invalid());
    }
    let volume = checked_info(root, true)?.dwVolumeSerialNumber;
    let mut directories: Vec<File> = Vec::new();
    for (index, name) in parts.iter().enumerate() {
        let directory = index + 1 != parts.len();
        let parent = directories.last().unwrap_or(root);
        let child = open_component(parent, name, directory)?;
        if checked_info(&child, directory)?.dwVolumeSerialNumber != volume {
            return Err(denied());
        }
        if !directory {
            return Ok(child);
        }
        directories.push(child);
    }
    Err(invalid())
}
