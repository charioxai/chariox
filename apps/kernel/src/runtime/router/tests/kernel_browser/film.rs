//! Row 1363: who may put a video below the page of this phone's own screen, and what the lock does to it.
use super::*;
use crate::device::{DeviceEnvironment, DeviceServices};
use crate::local::KernelBrowserFilmSpot;
use chariox_kernel_state::runtime::state::DaemonAppStateExt as _;
use std::os::unix::net::UnixListener;
use std::path::Path;

fn requests(root: &Path, op: &str) -> Vec<Value> {
    std::fs::read_to_string(root.join("requests.log"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap()["params"].clone())
        .filter(|params| params["op"] == op)
        .collect()
}

async fn film(router: &CommandRouter, here: bool, spot: bool) -> Result<Value, crate::DaemonError> {
    let request = LocalDaemonRequest::KernelBrowser(KernelBrowserRequest {
        command: KernelBrowserCommand::DisplayFilm {
            subscription_id: "film".into(),
            generation: 1,
            spot: spot.then_some(KernelBrowserFilmSpot {
                place: [0., 130.2, 432., 242.4],
                view: [432., 912.],
            }),
        },
    });
    let mut command = terminal_command("row1363-film", &request);
    command.same_computer = here;
    match Box::pin(router.dispatch(command, request)).await? {
        LocalDaemonResponse::KernelBrowser { result } => Ok(result),
        other => panic!("{other:?}"),
    }
}

#[test]
fn row1363_a_film_lies_only_on_this_unlocked_screen_and_goes_when_it_locks() {
    run_test(|| Box::pin(check()));
}
async fn check() {
    let root = tempfile::tempdir().unwrap();
    let screen = root.path().join("wayland-0");
    let _screen = UnixListener::bind(&screen).unwrap();
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap();
    use crate::app::DaemonAppUpperExt as _;
    app.set_device_services(Arc::new(DeviceServices::new(DeviceEnvironment {
        runtime_dir: Some(root.path().into()),
        ..DeviceEnvironment::without_buses(root.path())
    })));
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
    let state = router.runtime_state();
    let user = crate::session::DEFAULT_LOCAL_USER_ID;
    state.install_kernel_browser_fixture(user, root.path());

    // A page on another computer gets no screen, whatever it asks; taking pictures back needs none.
    assert_eq!(film(&router, false, true).await.unwrap()["film"], true);
    film(&router, true, false).await.unwrap();
    let asked = requests(root.path(), "display_film");
    assert!(
        asked.iter().all(|asked| asked["screen"].is_null()),
        "{asked:?}"
    );
    assert_eq!(asked[0]["spot"]["place"], json!([0.0, 130.2, 432.0, 242.4]));

    film(&router, true, true).await.unwrap();
    let asked = requests(root.path(), "display_film");
    assert_eq!(asked[2]["screen"], json!(screen));
    assert!(requests(root.path(), "films_hide").is_empty());

    // The lock takes it away without anyone asking, and a locked screen gets no new one.
    state.device_services().set_shell_lock_for_test(true);
    for _ in 0..500 {
        if !requests(root.path(), "films_hide").is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(requests(root.path(), "films_hide").len(), 1);
    assert!(film(&router, true, true).await.is_err());
    assert_eq!(requests(root.path(), "display_film").len(), 3);

    // After unlocking the next film is watched again.
    state.device_services().set_shell_lock_for_test(false);
    film(&router, true, true).await.unwrap();
    state.device_services().set_shell_lock_for_test(true);
    for _ in 0..500 {
        if requests(root.path(), "films_hide").len() == 2 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(requests(root.path(), "films_hide").len(), 2);
    state.shutdown_cleanup().await.unwrap();
}
