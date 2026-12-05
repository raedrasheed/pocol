//! Windows: the presence `incoming` directory private to the node's user (owner decision 2026-12-05 B6 A7, "equivalent
//! Windows ACL protection"). The directory gets a protected DACL (no inherited entries) with a single entry granting
//! the current user full access, inherited by the files the downloader writes into it; the check accepts only a
//! protected DACL whose allowing entries all name the current user.
#![cfg(windows)]
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use windows_sys::Win32::Security::{
    AddAccessAllowedAceEx, EqualSid, GetAce, GetAclInformation, GetFileSecurityW, GetLengthSid, GetSecurityDescriptorControl, GetSecurityDescriptorDacl,
    GetTokenInformation, InitializeAcl, InitializeSecurityDescriptor, IsValidSid, SetSecurityDescriptorControl, SetSecurityDescriptorDacl, TokenUser, ACE_HEADER,
    ACL, ACL_REVISION, ACL_SIZE_INFORMATION, AclSizeInformation, CONTAINER_INHERIT_ACE, DACL_SECURITY_INFORMATION, OBJECT_INHERIT_ACE, SECURITY_ATTRIBUTES,
    SE_DACL_PRESENT, SE_DACL_PROTECTED, TOKEN_USER,
};
use windows_sys::Win32::Storage::FileSystem::{CreateDirectoryW, FILE_ALL_ACCESS};

/// GetCurrentProcessToken() (a pseudo handle; nothing to close).
const CURRENT_PROCESS_TOKEN: isize = -4;
const SECURITY_DESCRIPTOR_REVISION: u32 = 1;
const ACCESS_ALLOWED_ACE_TYPE: u8 = 0;
/// SECURITY_DESCRIPTOR_MIN_LENGTH on 64-bit Windows is 40 bytes; room to spare.
const SD_BYTES: usize = 64;

fn wide(p: &Path) -> Vec<u16> {
    p.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
}

/// The current user's SID, in a buffer that owns it.
fn user_sid() -> std::io::Result<Vec<u64>> {
    let mut need = 0u32;
    unsafe { GetTokenInformation(CURRENT_PROCESS_TOKEN as _, TokenUser, std::ptr::null_mut(), 0, &mut need) };
    if need == 0 || need > 4096 {
        return Err(std::io::Error::last_os_error());
    }
    let mut buf = vec![0u64; (need as usize).div_ceil(8)];
    if unsafe { GetTokenInformation(CURRENT_PROCESS_TOKEN as _, TokenUser, buf.as_mut_ptr().cast(), need, &mut need) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    let sid = unsafe { (*(buf.as_ptr() as *const TOKEN_USER)).User.Sid };
    if unsafe { IsValidSid(sid) } == 0 {
        return Err(std::io::Error::other("invalid user SID"));
    }
    Ok(buf)
}

fn sid_of(buf: &[u64]) -> *mut core::ffi::c_void {
    unsafe { (*(buf.as_ptr() as *const TOKEN_USER)).User.Sid }
}

/// Creates `dir` with a protected DACL granting only the current user (inherited by files and subdirectories).
pub fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    let user = user_sid()?;
    let sid = sid_of(&user);
    let sid_len = unsafe { GetLengthSid(sid) } as usize;
    // ACL header (8) + ACCESS_ALLOWED_ACE without SidStart (8) + the SID, rounded up to a DWORD.
    let acl_len = (8 + 8 + sid_len + 3) & !3;
    let mut acl = vec![0u64; acl_len.div_ceil(8)];
    let pacl = acl.as_mut_ptr() as *mut ACL;
    let mut sd = [0u64; SD_BYTES / 8];
    let psd = sd.as_mut_ptr() as *mut core::ffi::c_void;
    unsafe {
        if InitializeAcl(pacl, acl_len as u32, ACL_REVISION) == 0
            || AddAccessAllowedAceEx(pacl, ACL_REVISION, OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE, FILE_ALL_ACCESS, sid) == 0
            || InitializeSecurityDescriptor(psd, SECURITY_DESCRIPTOR_REVISION) == 0
            || SetSecurityDescriptorDacl(psd, 1, pacl, 0) == 0
            || SetSecurityDescriptorControl(psd, SE_DACL_PROTECTED, SE_DACL_PROTECTED) == 0
        {
            return Err(std::io::Error::last_os_error());
        }
        let sa = SECURITY_ATTRIBUTES { nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: psd, bInheritHandle: 0 };
        if CreateDirectoryW(wide(dir).as_ptr(), &sa) == 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}

/// The directory's DACL must be present and protected, and every allowing entry must name the current user (deny
/// entries are harmless). A NULL DACL (everyone) or an inherited, broader one is refused.
pub fn check_private(dir: &Path) -> Result<(), String> {
    let user = user_sid().map_err(|e| e.to_string())?;
    let sid = sid_of(&user);
    let name = wide(dir);
    let mut need = 0u32;
    unsafe { GetFileSecurityW(name.as_ptr(), DACL_SECURITY_INFORMATION, std::ptr::null_mut(), 0, &mut need) };
    if need == 0 || need > 65_536 {
        return Err("cannot read the directory's security descriptor".into());
    }
    let mut sd = vec![0u64; (need as usize).div_ceil(8)];
    let psd = sd.as_mut_ptr() as *mut core::ffi::c_void;
    unsafe {
        if GetFileSecurityW(name.as_ptr(), DACL_SECURITY_INFORMATION, psd, need, &mut need) == 0 {
            return Err("cannot read the directory's security descriptor".into());
        }
        let (mut control, mut rev) = (0u16, 0u32);
        if GetSecurityDescriptorControl(psd, &mut control, &mut rev) == 0 {
            return Err("cannot read the descriptor's control".into());
        }
        if control & SE_DACL_PRESENT == 0 || control & SE_DACL_PROTECTED == 0 {
            return Err("the directory's DACL is missing or not protected".into());
        }
        let (mut present, mut defaulted, mut pacl) = (0, 0, std::ptr::null_mut::<ACL>());
        if GetSecurityDescriptorDacl(psd, &mut present, &mut pacl, &mut defaulted) == 0 || present == 0 || pacl.is_null() {
            return Err("the directory has a NULL DACL".into());
        }
        let mut info = ACL_SIZE_INFORMATION { AceCount: 0, AclBytesInUse: 0, AclBytesFree: 0 };
        if GetAclInformation(pacl, (&mut info as *mut ACL_SIZE_INFORMATION).cast(), std::mem::size_of::<ACL_SIZE_INFORMATION>() as u32, AclSizeInformation) == 0 {
            return Err("cannot read the DACL".into());
        }
        if info.AceCount == 0 || info.AceCount > 64 {
            return Err("unexpected DACL".into());
        }
        for i in 0..info.AceCount {
            let mut ace = std::ptr::null_mut::<core::ffi::c_void>();
            if GetAce(pacl, i, &mut ace) == 0 || ace.is_null() {
                return Err("cannot read a DACL entry".into());
            }
            let h = &*(ace as *const ACE_HEADER);
            match h.AceType {
                ACCESS_ALLOWED_ACE_TYPE => {
                    // ACCESS_ALLOWED_ACE: header (4), mask (4), then the SID.
                    let ace_sid = (ace as *mut u8).add(8) as *mut core::ffi::c_void;
                    if IsValidSid(ace_sid) == 0 || EqualSid(ace_sid, sid) == 0 {
                        return Err("the directory grants access to another account".into());
                    }
                }
                // ACCESS_DENIED_ACE_TYPE narrows access.
                1 => {}
                _ => return Err("the directory has an unexpected DACL entry type".into()),
            }
        }
    }
    Ok(())
}
