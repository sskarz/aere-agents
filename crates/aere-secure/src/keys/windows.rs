use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::ffi::OsStrExt as _;
use std::os::windows::fs::OpenOptionsExt as _;
use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};
use std::path::Path;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{ERROR_SUCCESS, LocalFree};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo,
    SDDL_REVISION_1, SE_FILE_OBJECT,
};
use windows_sys::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACL, DACL_SECURITY_INFORMATION, EqualSid, GetAce, GetTokenInformation,
    IsWellKnownSid, OWNER_SECURITY_INFORMATION, PSID, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
    TokenUser, WinBuiltinAdministratorsSid, WinLocalSystemSid,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateDirectoryW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
};
use windows_sys::Win32::System::SystemServices::{ACCESS_ALLOWED_ACE_TYPE, ACCESS_DENIED_ACE_TYPE};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

/// The folder's access list names the person alone, and every file made in it gets the same one.
pub fn make_folder(folder: &Path) -> io::Result<()> {
    let list = Person::now()?.access_list()?;
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: list.0,
        bInheritHandle: 0,
    };
    let path = wide(folder.as_os_str());
    // SAFETY: the path ends with a zero, and it, the attributes and the list they point to outlive the call.
    #[allow(unsafe_code)]
    let made = check(unsafe { CreateDirectoryW(path.as_ptr(), &attributes) });
    match made {
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error),
        _ => {}
    }
    // The one that is there now, itself: a link to a folder isn't one here.
    let flags = FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT;
    let found = OpenOptions::new()
        .read(true)
        .custom_flags(flags)
        .open(folder)?;
    if !found.metadata()?.is_dir() || !is_the_persons(&found)? {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(())
}

/// Never through a link. A new file gets its access list from the folder.
pub fn private(options: &mut OpenOptions) -> &mut OpenOptions {
    options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
}

pub fn is_private(file: &File) -> io::Result<bool> {
    Ok(file.metadata()?.is_file() && is_the_persons(file)?)
}

/// It has its list from the folder.
pub fn close_to_others(_file: &File) -> io::Result<()> {
    Ok(())
}

/// Windows keeps folders in order itself.
pub fn settle(_folder: &Path) -> io::Result<()> {
    Ok(())
}

/// Whether nobody else owns it or is let in. Windows itself and the machine's administrators don't count: they get in anyway.
fn is_the_persons(file: &File) -> io::Result<bool> {
    let person = Person::now()?;
    let mut owner: PSID = null_mut();
    let mut list: *mut ACL = null_mut();
    let mut all = Local(null_mut());
    // SAFETY: the handle is open for as long as `file` is, and the pointers that are written to are ours.
    #[allow(unsafe_code)]
    let answer = unsafe {
        GetSecurityInfo(
            file.as_raw_handle(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            &mut list,
            null_mut(),
            &mut all.0,
        )
    };
    if answer != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(answer as i32));
    }
    // No list at all lets everybody in.
    if owner.is_null() || list.is_null() || !person.may_have(owner) {
        return Ok(false);
    }
    // SAFETY: Windows returned the list, and it stays until `all` is dropped at the end.
    #[allow(unsafe_code)]
    let count = unsafe { (*list).AceCount };
    for index in 0..count.into() {
        let mut entry = null_mut();
        // SAFETY: as above, and `index` is below the list's own count.
        #[allow(unsafe_code)]
        check(unsafe { GetAce(list, index, &mut entry) })?;
        let entry = entry.cast::<ACCESS_ALLOWED_ACE>();
        // SAFETY: every entry starts with this header, whatever its type.
        #[allow(unsafe_code)]
        let kind = u32::from(unsafe { (*entry).Header.AceType });
        match kind {
            ACCESS_DENIED_ACE_TYPE => {}
            ACCESS_ALLOWED_ACE_TYPE => {
                // SAFETY: in an entry of this type the account's SID starts at `SidStart`.
                #[allow(unsafe_code)]
                let account = unsafe { &raw mut (*entry).SidStart };
                if !person.may_have(account.cast()) {
                    return Ok(false);
                }
            }
            // One of the rarer types, which may let somebody in.
            _ => return Ok(false),
        }
    }
    Ok(true)
}

/// The account this program runs as: a `TOKEN_USER` and the SID it points to, in memory that is aligned for both.
struct Person(Vec<u64>);

impl Person {
    fn now() -> io::Result<Self> {
        let mut token = null_mut();
        // SAFETY: this process's own handle needs no closing, and `token` is ours to write to.
        #[allow(unsafe_code)]
        check(unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) })?;
        // SAFETY: just opened, and nothing else closes it.
        #[allow(unsafe_code)]
        let token = unsafe { OwnedHandle::from_raw_handle(token) };
        // A SID is at most 68 bytes.
        let mut user = vec![0_u64; 32];
        let mut length = 0;
        // SAFETY: the buffer is as long as is said, and the token is open.
        #[allow(unsafe_code)]
        check(unsafe {
            GetTokenInformation(
                token.as_raw_handle(),
                TokenUser,
                user.as_mut_ptr().cast(),
                size_of_val(&user[..]) as u32,
                &mut length,
            )
        })?;
        Ok(Self(user))
    }

    fn sid(&self) -> PSID {
        // SAFETY: Windows filled the buffer with a `TOKEN_USER`, and it is aligned for one. What it points to is in the same buffer,
        // which a move of `self` leaves where it is.
        #[allow(unsafe_code)]
        unsafe {
            (*self.0.as_ptr().cast::<TOKEN_USER>()).User.Sid
        }
    }

    fn may_have(&self, account: PSID) -> bool {
        // SAFETY: both are SIDs that Windows made, and they are only read.
        #[allow(unsafe_code)]
        unsafe {
            EqualSid(account, self.sid()) != 0
                || IsWellKnownSid(account, WinLocalSystemSid) != 0
                || IsWellKnownSid(account, WinBuiltinAdministratorsSid) != 0
        }
    }

    /// The person owns it, only they may use it, the same for all that is in it, and nothing comes from the folder above.
    fn access_list(&self) -> io::Result<Local> {
        let mut text = null_mut();
        // SAFETY: the SID is one, and `text` is ours to write to.
        #[allow(unsafe_code)]
        check(unsafe { ConvertSidToStringSidW(self.sid(), &mut text) })?;
        let text = Local(text.cast());
        let start = text.0.cast::<u16>();
        // SAFETY: Windows wrote a text that ends with a zero, and it stays until `text` is dropped.
        #[allow(unsafe_code)]
        let sid = unsafe {
            let length = (0..).take_while(|at| *start.add(*at) != 0).count();
            String::from_utf16_lossy(std::slice::from_raw_parts(start, length))
        };
        let rule = wide(format!("O:{sid}D:P(A;OICI;FA;;;{sid})").as_ref());
        let mut list = Local(null_mut());
        // SAFETY: the rule ends with a zero, and `list` is ours to write to. Its length isn't asked for.
        #[allow(unsafe_code)]
        check(unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                rule.as_ptr(),
                SDDL_REVISION_1,
                &mut list.0,
                null_mut(),
            )
        })?;
        Ok(list)
    }
}

/// Memory that Windows made and wants back.
struct Local(*mut core::ffi::c_void);

impl Drop for Local {
    fn drop(&mut self) {
        // SAFETY: it is null or came from a call whose result `LocalFree` frees, and it is freed only here.
        #[allow(unsafe_code)]
        unsafe {
            LocalFree(self.0)
        };
    }
}

fn wide(text: &std::ffi::OsStr) -> Vec<u16> {
    text.encode_wide().chain([0]).collect()
}

fn check(answer: i32) -> io::Result<()> {
    if answer == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}
