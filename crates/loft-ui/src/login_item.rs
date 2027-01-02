// Changed for Aere Agents: new here.
//! Start-at-login wiring for Settings. The computer's own login item lives in
//! `loft-config`; this follows the current settings.

use loft_config::Paths;

/// Follows the current `threads.keep_working` + `threads.start_at_login` settings.
pub(crate) fn follow(paths: &Paths, keep_working: bool, start_at_login: bool) -> bool {
    let wanted = loft_config::login::wanted(keep_working, start_at_login);
    loft_config::login::follow(
        wanted,
        &paths.login_item_file(),
        &loft_config::login::System,
    )
}

/// Follows what `config.toml` says now (at the app's start).
pub fn follow_login_item(paths: &Paths) -> bool {
    let Ok(config) = crate::host::load_config(paths) else {
        return false;
    };
    follow(
        paths,
        config.threads.keep_working,
        config.threads.start_at_login,
    )
}
