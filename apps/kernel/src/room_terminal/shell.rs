//! The user's login shell on this machine.

use std::ffi::CStr;
use std::path::Path;

use crate::error::DaemonError;

const BASH_LOCATIONS: &[&str] = &["/bin/bash", "/usr/bin/bash", "/usr/local/bin/bash"];

/// `$SHELL` when the kernel was started from a login environment. Else the
/// shell the account database lists for the kernel's user (a service manager
/// does not set `SHELL`), except that a bare POSIX `sh` gives way to bash
/// when it is installed: a slice's account lists `/bin/sh`, whose login
/// profile would not carry the user's aliases.
pub(super) fn login_shell() -> Result<String, DaemonError> {
    choose_login_shell(
        std::env::var("SHELL").ok(),
        account_shell(),
        BASH_LOCATIONS
            .iter()
            .find(|path| Path::new(path).is_file())
            .map(|path| path.to_string()),
    )
    .ok_or_else(|| {
        super::service::refused(
            "no login shell: $SHELL is unset and the account lists none; set SHELL for the kernel"
                .to_string(),
        )
    })
}

fn choose_login_shell(
    environment: Option<String>,
    account: Option<String>,
    bash: Option<String>,
) -> Option<String> {
    if let Some(shell) = environment.filter(|shell| Path::new(shell).is_absolute()) {
        return Some(shell);
    }
    let is_bare_sh = account.as_deref().is_none_or(|shell| {
        matches!(
            Path::new(shell).file_name().and_then(|name| name.to_str()),
            Some("sh" | "dash" | "ash")
        )
    });
    match (is_bare_sh, bash) {
        (true, Some(bash)) => Some(bash),
        _ => account,
    }
}

#[cfg(unix)]
fn account_shell() -> Option<String> {
    let mut buffer = vec![0 as libc::c_char; 4096];
    let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
    let mut found: *mut libc::passwd = std::ptr::null_mut();
    let status = unsafe {
        libc::getpwuid_r(
            libc::geteuid(),
            &mut entry,
            buffer.as_mut_ptr(),
            buffer.len(),
            &mut found,
        )
    };
    if status != 0 || found.is_null() || entry.pw_shell.is_null() {
        return None;
    }
    let shell = unsafe { CStr::from_ptr(entry.pw_shell) }.to_str().ok()?;
    Path::new(shell).is_absolute().then(|| shell.to_string())
}

/// The home folder the account database lists for the kernel's user: where a terminal that
/// belongs to no Room starts. `HOME` is not read, a service manager may point it elsewhere.
#[cfg(unix)]
pub(crate) fn kernel_user_home() -> Result<std::path::PathBuf, DaemonError> {
    let mut buffer = vec![0 as libc::c_char; 4096];
    let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
    let mut found: *mut libc::passwd = std::ptr::null_mut();
    let status = unsafe {
        libc::getpwuid_r(
            libc::geteuid(),
            &mut entry,
            buffer.as_mut_ptr(),
            buffer.len(),
            &mut found,
        )
    };
    let home = (status == 0 && !found.is_null() && !entry.pw_dir.is_null())
        .then(|| unsafe { CStr::from_ptr(entry.pw_dir) }.to_str().ok())
        .flatten()
        .filter(|home| Path::new(home).is_absolute());
    home.map(std::path::PathBuf::from).ok_or_else(|| {
        super::service::refused(
            "this kernel's account lists no home folder; supply a working directory".to_string(),
        )
    })
}

#[cfg(not(unix))]
pub(crate) fn kernel_user_home() -> Result<std::path::PathBuf, DaemonError> {
    Err(super::service::refused(
        "kernel terminals need a Unix kernel".to_string(),
    ))
}

#[cfg(not(unix))]
fn account_shell() -> Option<String> {
    None
}

pub(super) const MACOS_CLIPBOARD_NOTICE_ENV: &str = "CHARIOX_MACOS_CLIPBOARD_NOTICE";

#[cfg(any(target_os = "macos", test))]
pub(super) fn macos_clipboard_unavailable_notice(session_type: Option<&str>) -> Option<String> {
    let session = session_type
        .map(str::trim)
        .filter(|value| !value.is_empty())?;
    if session.eq_ignore_ascii_case("aqua") {
        return None;
    }
    Some(format!(
        "chariox: macOS clipboard (pbpaste/pbcopy) is unavailable because this kernel runs in the {session} session instead of the Aqua desktop session; restart chariox-kernel from your Mac desktop login (gui LaunchAgent) to share the clipboard. Cmd+V in the browser still pastes."
    ))
}

/// On macOS, terminals inherit the kernel's launchd bootstrap session. A kernel
/// started outside the user's `Aqua` desktop session (for example over SSH or in
/// `Background`) sees an empty pasteboard in `pbpaste`; surface why once per
/// interactive terminal rather than failing silently.
#[cfg(target_os = "macos")]
pub(super) fn macos_clipboard_notice() -> Option<String> {
    use crate::runtime::bounded_process::BoundedCommandExt as _;
    static SESSION_TYPE: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    let session_type = SESSION_TYPE.get_or_init(|| {
        let output = crate::process_spawn::command("/bin/launchctl")
            .arg("managername")
            .bounded_output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        let name = String::from_utf8_lossy(&output.stdout).trim().to_string();
        (!name.is_empty()).then_some(name)
    });
    macos_clipboard_unavailable_notice(session_type.as_deref())
}

#[cfg(not(target_os = "macos"))]
pub(super) fn macos_clipboard_notice() -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    use super::{choose_login_shell, macos_clipboard_unavailable_notice};

    fn some(path: &str) -> Option<String> {
        Some(path.to_string())
    }

    #[test]
    fn shell_variable_wins_and_bash_replaces_a_bare_sh_account() {
        assert_eq!(
            choose_login_shell(some("/usr/bin/zsh"), some("/bin/sh"), some("/bin/bash")),
            some("/usr/bin/zsh")
        );
        // A slice: no $SHELL, account shell /bin/sh.
        assert_eq!(
            choose_login_shell(None, some("/bin/sh"), some("/bin/bash")),
            some("/bin/bash")
        );
        assert_eq!(
            choose_login_shell(None, some("/bin/sh"), None),
            some("/bin/sh")
        );
        assert_eq!(
            choose_login_shell(None, some("/usr/bin/fish"), some("/bin/bash")),
            some("/usr/bin/fish")
        );
        assert_eq!(
            choose_login_shell(Some("bash".into()), None, some("/bin/bash")),
            some("/bin/bash")
        );
        assert_eq!(choose_login_shell(None, None, None), None);
    }

    #[test]
    fn row959_macos_clipboard_notice_explains_non_aqua_session_and_stays_quiet_in_aqua() {
        assert_eq!(macos_clipboard_unavailable_notice(None), None);
        assert_eq!(macos_clipboard_unavailable_notice(Some("")), None);
        assert_eq!(macos_clipboard_unavailable_notice(Some("Aqua")), None);
        assert_eq!(macos_clipboard_unavailable_notice(Some("Aqua\n")), None);
        for session in ["Background", "StandardIO", "LoginWindow"] {
            let notice = macos_clipboard_unavailable_notice(Some(session))
                .expect("non-Aqua session must explain why pbpaste is empty");
            assert!(notice.contains("pbpaste/pbcopy"), "{notice}");
            assert!(notice.contains(session), "{notice}");
            assert!(notice.contains("Aqua desktop session"), "{notice}");
            assert!(notice.contains("gui LaunchAgent"), "{notice}");
            assert!(notice.contains("Cmd+V"), "{notice}");
        }
    }
}
