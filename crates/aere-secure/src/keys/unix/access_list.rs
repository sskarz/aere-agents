use std::ffi::{c_int, c_void};
use std::fs::File;
use std::io;
use std::os::fd::AsRawFd as _;
use std::ptr::null_mut;

// <sys/acl.h>, in the system's own library.
#[allow(unsafe_code)]
unsafe extern "C" {
    fn acl_init(count: c_int) -> *mut c_void;
    fn acl_free(list: *mut c_void) -> c_int;
    fn acl_get_fd_np(file: c_int, kind: c_int) -> *mut c_void;
    fn acl_set_fd_np(file: c_int, list: *mut c_void, kind: c_int) -> c_int;
    fn acl_get_entry(list: *mut c_void, which: c_int, entry: *mut *mut c_void) -> c_int;
    fn acl_get_tag_type(entry: *mut c_void, kind: *mut c_int) -> c_int;
}

/// ACL_TYPE_EXTENDED, the only kind there is.
const EXTENDED: c_int = 0x100;
const FIRST_ENTRY: c_int = 0;
const NEXT_ENTRY: c_int = -1;
/// ACL_EXTENDED_DENY. Those only take something away.
const DENY: c_int = 2;

struct List(*mut c_void);

impl Drop for List {
    fn drop(&mut self) {
        // SAFETY: it came from `acl_init` or `acl_get_fd_np`, isn't null, and is freed only here.
        #[allow(unsafe_code)]
        unsafe {
            acl_free(self.0)
        };
    }
}

pub fn lets_somebody_in(file: &File) -> io::Result<bool> {
    // SAFETY: the file is open for as long as `file` is.
    #[allow(unsafe_code)]
    let list = unsafe { acl_get_fd_np(file.as_raw_fd(), EXTENDED) };
    if list.is_null() {
        let error = io::Error::last_os_error();
        // It has none.
        return if error.kind() == io::ErrorKind::NotFound {
            Ok(false)
        } else {
            Err(error)
        };
    }
    let list = List(list);
    let mut which = FIRST_ENTRY;
    loop {
        let mut entry = null_mut();
        // SAFETY: the list is one until it is dropped, and `entry` is ours to write to.
        #[allow(unsafe_code)]
        let found = unsafe { acl_get_entry(list.0, which, &mut entry) };
        // Unlike on other systems, 0 is an entry and -1 the end.
        if found != 0 {
            return Ok(false);
        }
        let mut kind = 0;
        // SAFETY: the entry was just found in the list, which is still there, and `kind` is ours to write to.
        #[allow(unsafe_code)]
        let answer = unsafe { acl_get_tag_type(entry, &mut kind) };
        if answer != 0 {
            return Err(io::Error::last_os_error());
        }
        if kind != DENY {
            return Ok(true);
        }
        which = NEXT_ENTRY;
    }
}

pub fn clear(file: &File) -> io::Result<()> {
    if !lets_somebody_in(file)? {
        return Ok(());
    }
    // SAFETY: it takes a number and gives a new list or null.
    #[allow(unsafe_code)]
    let empty = unsafe { acl_init(0) };
    if empty.is_null() {
        return Err(io::Error::last_os_error());
    }
    let empty = List(empty);
    // SAFETY: the file is open, and the list is one until it is dropped.
    #[allow(unsafe_code)]
    let answer = unsafe { acl_set_fd_np(file.as_raw_fd(), empty.0, EXTENDED) };
    if answer != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
