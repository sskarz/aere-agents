//! Start-at-login backend: whether "Stay reachable" asks for a login item,
//! and following it without ever taking back a login item the person made.

use crate::Core;
use loft_config::login::{self, Service, Whose};

impl Core {
    /// Whether the current settings ask to open at login.
    pub fn start_at_login_wanted(&self) -> bool {
        let config = self.config();
        login::wanted(config.threads.keep_working, config.threads.start_at_login)
    }

    /// Whose login item Aere recorded, if any.
    pub fn login_item_whose(&self) -> Option<Whose> {
        let paths = self.opts().paths.as_ref()?;
        login::whose_at(&paths.login_item_file())
    }

    /// Follows the wanted state with `service`, returning false if it refused.
    pub fn follow_start_at_login(&self, service: &dyn Service) -> bool {
        let Some(paths) = self.opts().paths.as_ref() else {
            return false;
        };
        login::follow(
            self.start_at_login_wanted(),
            &paths.login_item_file(),
            service,
        )
    }
}
