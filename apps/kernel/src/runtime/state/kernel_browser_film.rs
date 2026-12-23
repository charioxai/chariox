// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 1363: a video of the Browser below the page of this phone's own screen. The page names the place of its hole;
//! whether the asking page is on this screen, and where the screen is, only Chariox decides.
use super::*;
use std::path::PathBuf;

/// The socket of the screen program in the owner's runtime folder. With none, or more than one, there is no film.
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
fn screen_socket(runtime_dir: &std::path::Path) -> Option<PathBuf> {
    use std::os::unix::fs::FileTypeExt;
    let mut found = std::fs::read_dir(runtime_dir)
        .ok()?
        .filter_map(Result::ok)
        .filter(|entry| {
            let name = entry.file_name();
            let number = name.to_str().and_then(|name| name.strip_prefix("wayland-"));
            number.is_some_and(|number| {
                !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())
            }) && entry.file_type().is_ok_and(|kind| kind.is_socket())
        });
    let screen = found.next()?.path();
    found.next().is_none().then_some(screen)
}

impl KernelRuntimeState {
    /// The screen a film asked for by `caller` may lie on: this device's own, unlocked, with the caller's page on it.
    pub(super) fn film_screen(
        &self,
        caller: &crate::runtime::command::KernelCommand,
    ) -> Option<PathBuf> {
        let here = self.is_device_screen_caller(&caller.caller, caller.same_computer)
            && !self.device_services().is_locked();
        #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
        if here {
            return screen_socket(self.device_services().runtime_dir()?);
        }
        let _ = here;
        None
    }

    /// A lock that came while a film was being opened found nothing to hide yet.
    pub(super) async fn film_opened(&self, user: &str) {
        if self.device_services().is_locked() {
            let (host, user) = (self.owned.kernel_browser_host.clone(), user.to_owned());
            let _ = tokio::task::spawn_blocking(move || host.films_hide(&user)).await;
        }
    }

    /// Takes every film off the screen when it locks. The lock screen lies above the film in any case; without this the
    /// film would show again while the lock screen is drawn late. One watch serves all films and ends with the lock.
    pub(super) fn hide_films_at_lock(&self, user: &str) {
        let mut locked = self.device_services().subscribe_lock_changes();
        let mut watched = self
            .owned
            .film_lock_watch
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if watched.as_ref().is_some_and(|task| !task.is_finished()) {
            return;
        }
        let (host, user) = (self.owned.kernel_browser_host.clone(), user.to_owned());
        *watched = Some(tokio::spawn(async move {
            if locked.wait_for(|locked| *locked).await.is_err() {
                return;
            }
            match tokio::task::spawn_blocking(move || host.films_hide(&user)).await {
                Ok(Ok(())) => {}
                Ok(Err(error)) => tracing::warn!(%error, "Row 1363: films not hidden at lock"),
                Err(_) => tracing::warn!("Row 1363: hiding films at lock stopped"),
            }
        }));
    }
}

#[cfg(all(test, target_os = "linux", not(chariox_device_unsupported)))]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;

    #[test]
    fn row1363_only_the_one_screen_program_of_the_owner_is_the_screen() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(screen_socket(dir.path()), None);
        assert_eq!(screen_socket(&dir.path().join("missing")), None);
        // Its lock file, a plain file and another program's socket are not a screen.
        for name in ["wayland-0.lock", "wayland-3", "wayland-"] {
            std::fs::write(dir.path().join(name), "").unwrap();
        }
        let _other = UnixListener::bind(dir.path().join("pipewire-0")).unwrap();
        assert_eq!(screen_socket(dir.path()), None);
        let _screen = UnixListener::bind(dir.path().join("wayland-0")).unwrap();
        assert_eq!(
            screen_socket(dir.path()),
            Some(dir.path().join("wayland-0"))
        );
        let _second = UnixListener::bind(dir.path().join("wayland-1")).unwrap();
        assert_eq!(screen_socket(dir.path()), None);
    }
}
