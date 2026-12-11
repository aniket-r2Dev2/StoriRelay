//! Strict process-user-only DACL policy for private staging.
//! No impersonation, privileged adversaries or concurrent ACL changes supported.
use std::ffi::c_void;
use std::fs::File;
use std::io;
use std::os::windows::io::AsRawHandle;
use std::ptr::{addr_of, null_mut};

type Ptr = *mut c_void;
const READ_CONTROL: u32 = 0x0002_0000;
pub(super) const SECURITY_READ: u32 = READ_CONTROL;
const FILE_ALL_ACCESS: u32 = 0x001f_01ff;
const SE_DACL_PROTECTED: u16 = 0x1000;
const SE_DACL_PRESENT: u16 = 4;

#[repr(C)]
struct Acl {
    revision: u8,
    reserved: u8,
    size: u16,
    count: u16,
    reserved2: u16,
}

#[repr(C)]
struct AllowedAce {
    kind: u8,
    flags: u8,
    size: u16,
    mask: u32,
    sid_start: u32,
}

#[link(name = "advapi32")]
unsafe extern "system" {
    fn GetTokenInformation(token: Ptr, class: u32, buffer: Ptr, size: u32, needed: *mut u32)
    -> i32;
    fn ConvertSidToStringSidW(sid: Ptr, text: *mut *mut u16) -> i32;
    fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
        text: *const u16,
        revision: u32,
        descriptor: *mut Ptr,
        size: *mut u32,
    ) -> i32;
    fn GetSecurityInfo(
        handle: Ptr,
        kind: u32,
        info: u32,
        owner: *mut Ptr,
        group: *mut Ptr,
        dacl: *mut *mut Acl,
        sacl: *mut *mut Acl,
        descriptor: *mut Ptr,
    ) -> u32;
    fn GetSecurityDescriptorControl(descriptor: Ptr, control: *mut u16, revision: *mut u32) -> i32;
    fn IsValidSecurityDescriptor(descriptor: Ptr) -> i32;
    fn IsValidAcl(acl: *mut Acl) -> i32;
    fn GetAce(acl: *mut Acl, index: u32, ace: *mut Ptr) -> i32;
    fn EqualSid(first: Ptr, second: Ptr) -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn LocalFree(memory: Ptr) -> Ptr;
}

struct LocalAllocation(Ptr);
impl Drop for LocalAllocation {
    fn drop(&mut self) {
        // SAFETY: this wrapper owns only allocations returned by the Win32
        // conversion/security-info functions, which require LocalFree.
        if !self.0.is_null() {
            unsafe { LocalFree(self.0) };
        }
    }
}

// TOKEN_USER begins with SID_AND_ATTRIBUTES, whose first member is PSID.
// The documented current-process token pseudo handle (-4) requires no close.
// A bounded, pointer-aligned buffer is sufficient for a maximum-size SID.
fn with_user<T>(f: impl FnOnce(Ptr) -> io::Result<T>) -> io::Result<T> {
    let mut buffer = [0usize; 128];
    let mut needed = 0u32;
    // SAFETY: buffer is aligned, writable, and live until f returns.
    // TokenUser = 1, and the first pointer is valid only after success.
    let ok = unsafe {
        GetTokenInformation(
            (-4isize) as Ptr,
            1,
            buffer.as_mut_ptr().cast(),
            std::mem::size_of_val(&buffer) as u32,
            &mut needed,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let sid = buffer[0] as Ptr;
    if sid.is_null() {
        return Err(super::denied());
    }
    f(sid)
}

pub(super) struct PrivateDescriptor(LocalAllocation);
impl PrivateDescriptor {
    pub(super) fn as_ptr(&self) -> *const windows_sys::Win32::Security::SECURITY_DESCRIPTOR {
        self.0.0.cast()
    }
}

/// Explicit protected DACL with exactly one full-access ACE for the
/// process user. No inherited ACEs; apply it at creation, not afterwards.
pub(super) fn descriptor() -> io::Result<PrivateDescriptor> {
    with_user(|sid| {
        let mut text = null_mut();
        // SAFETY: SID is live within with_user; output pointer is writable.
        if unsafe { ConvertSidToStringSidW(sid, &mut text) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let _text = LocalAllocation(text.cast());
        if text.is_null() {
            return Err(super::denied());
        }
        let mut len = 0;
        // SAFETY: conversion returns a null-terminated string. The bound
        // exceeds the maximum textual SID length; stop at the terminator.
        while len < 256 && unsafe { *text.add(len) } != 0 {
            len += 1;
        }
        if len == 256 {
            return Err(super::denied());
        }
        let sid_text = String::from_utf16(unsafe { std::slice::from_raw_parts(text, len) })
            .map_err(|_| super::denied())?;
        let sddl: Vec<u16> = format!("O:{sid_text}D:P(A;;FA;;;{sid_text})")
            .encode_utf16()
            .chain([0])
            .collect();
        let mut result = null_mut();
        // SAFETY: SDDL is terminated and output pointer is writable.
        if unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                1,
                &mut result,
                null_mut(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        if result.is_null() {
            return Err(super::denied());
        }
        Ok(PrivateDescriptor(LocalAllocation(result)))
    })
}

/// Reject NULL, unprotected, inherited, broad or noncanonical DACLs, and
/// owners other than the process user. Inspect the actual opened handle.
pub(super) fn validate(file: &File) -> io::Result<()> {
    with_user(|sid| {
        let mut owner = null_mut();
        let mut acl = null_mut();
        let mut raw = null_mut();
        // SAFETY: valid file handle and writable output pointers. SE_FILE_OBJECT
        // = 1, OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION = 5.
        let status = unsafe {
            GetSecurityInfo(
                file.as_raw_handle(),
                1,
                5,
                &mut owner,
                null_mut(),
                &mut acl,
                null_mut(),
                &mut raw,
            )
        };
        if status != 0 {
            return Err(io::Error::from_raw_os_error(status as i32));
        }
        let _descriptor = LocalAllocation(raw);
        if raw.is_null() || owner.is_null() || acl.is_null() {
            return Err(super::denied());
        }
        // SAFETY: successful GetSecurityInfo returned pointers inside its
        // descriptor allocation, retained until the end of this closure.
        unsafe {
            let mut control = 0u16;
            let mut revision = 0;
            if IsValidSecurityDescriptor(raw) == 0
                || GetSecurityDescriptorControl(raw, &mut control, &mut revision) == 0
                || control & (SE_DACL_PROTECTED | SE_DACL_PRESENT)
                    != (SE_DACL_PROTECTED | SE_DACL_PRESENT)
                || EqualSid(owner, sid) == 0
                || IsValidAcl(acl) == 0
                || (*acl).count != 1
            {
                return Err(super::denied());
            }
            let mut ace = null_mut();
            if GetAce(acl, 0, &mut ace) == 0 || ace.is_null() {
                return Err(super::denied());
            }
            let ace = ace.cast::<AllowedAce>();
            // ACL validation and GetAce establish the ACE header. Require a
            // complete ACCESS_ALLOWED_ACE and at least the eight-byte SID header.
            if (*ace).kind != 0 || (*ace).flags != 0 || (*ace).size < 16 {
                return Err(super::denied());
            }
            if (*ace).mask != FILE_ALL_ACCESS {
                return Err(super::denied());
            }
            let trustee = addr_of!((*ace).sid_start).cast::<u8>();
            let subauthorities = usize::from(*trustee.add(1));
            if 16 + subauthorities * 4 > usize::from((*ace).size)
                || EqualSid(trustee.cast_mut().cast(), sid) == 0
            {
                return Err(super::denied());
            }
        }
        Ok(())
    })
}
