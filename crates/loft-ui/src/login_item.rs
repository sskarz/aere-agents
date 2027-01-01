// Changed for Aere Agents: new here.
//! Start-at-login wiring for Settings: macOS's `SMAppService.mainAppService`, with a quiet
//! stand-in in tests and other systems.

#[cfg(all(target_os = "macos", not(test)))]
mod platform {
    #![expect(
        unsafe_code,
        reason = "SMAppService has no safe wrapper among our dependencies"
    )]

    use loft_config::login::Service;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, Bool};
    use objc2::{class, msg_send};
    use objc2_foundation::NSError;
    use std::io;

    #[link(name = "ServiceManagement", kind = "framework")]
    unsafe extern "C" {}

    pub(super) struct Login;

    fn main() -> io::Result<Retained<AnyObject>> {
        // SAFETY: `SMAppService.mainAppService` exists on macOS 13+ and returns a retained object.
        let service: Option<Retained<AnyObject>> =
            unsafe { msg_send![class!(SMAppService), mainAppService] };
        service.ok_or_else(|| io::Error::other("the login item service isn’t available"))
    }

    impl Service for Login {
        fn is_on(&self) -> bool {
            let status: isize = match main() {
                Ok(service) => {
                    // SAFETY: `status` returns an integer status for the main app service.
                    unsafe { msg_send![&*service, status] }
                }
                Err(_) => 3,
            };
            status == 1
        }

        fn turn_on(&self) -> io::Result<()> {
            let service = main()?;
            let mut error: *mut NSError = std::ptr::null_mut();
            let place: *mut *mut NSError = &raw mut error;
            // SAFETY: `registerAndReturnError:` takes an optional NSError out-parameter and returns BOOL.
            let ok: Bool = unsafe { msg_send![&*service, registerAndReturnError: place] };
            if ok.as_bool() {
                Ok(())
            } else {
                Err(io::Error::other("macOS refused the login item"))
            }
        }

        fn turn_off(&self) -> io::Result<()> {
            let service = main()?;
            let mut error: *mut NSError = std::ptr::null_mut();
            let place: *mut *mut NSError = &raw mut error;
            // SAFETY: `unregisterAndReturnError:` takes an optional NSError out-parameter and returns BOOL.
            let ok: Bool = unsafe { msg_send![&*service, unregisterAndReturnError: place] };
            if ok.as_bool() {
                Ok(())
            } else {
                Err(io::Error::other("macOS refused to remove the login item"))
            }
        }
    }
}

#[cfg(any(not(target_os = "macos"), test))]
mod platform {
    use loft_config::login::Service;
    use std::io;

    pub(super) struct Login;

    impl Service for Login {
        fn is_on(&self) -> bool {
            false
        }

        fn turn_on(&self) -> io::Result<()> {
            Ok(())
        }

        fn turn_off(&self) -> io::Result<()> {
            Ok(())
        }
    }
}

/// Follows the current `threads.keep_working` + `threads.start_at_login` settings.
pub(crate) fn follow(paths: &loft_config::Paths, keep_working: bool, start_at_login: bool) -> bool {
    let wanted = loft_config::login::wanted(keep_working, start_at_login);
    loft_config::login::follow(wanted, &paths.login_item_file(), &platform::Login)
}
