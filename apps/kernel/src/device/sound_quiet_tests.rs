//! Row 2449 tests against stand-in `pw-dump` and `wpctl` executables: verifies Browser-only stream
//! quieting during dictation/double-press/live-voice, untouched kiosk UI & volume slider,
//! preservation of user-muted streams, call-open refusal, new-film-while-quiet muting, and
//! crash/restart recovery (including WirePlumber-remembered mute on a fresh Browser stream ID).
use super::sound::Sound;
use super::sound_quiet::{run_once, QUIET_STATE_FILE};
use crate::test_support::TestTempDir;
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::time::Duration;

const PW_DUMP_FIFO: &str = r#"#!/bin/sh
state='STATE'
if [ "$1" = "--monitor" ]; then
  cat "$state/frames.fifo"
  exit 0
fi
echo "[]"
"#;

const WPCTL_MOCK: &str = r#"#!/bin/sh
state='STATE'
case "$1" in
  get-volume)
    vol=$(cat "$state/vol-$2" 2>/dev/null) || exit 3
    if [ "$(cat "$state/muted-$2" 2>/dev/null)" = "1" ]; then
      echo "Volume: $vol [MUTED]"
    else
      echo "Volume: $vol"
    fi
    ;;
  set-mute)
    echo "$*" >> "$state/changes"
    echo "$3" > "$state/muted-$2"
    ;;
  set-volume)
    echo "$*" >> "$state/changes"
    echo "$3" > "$state/vol-$2"
    ;;
  *) exit 2 ;;
esac
"#;

struct QuietHarness {
    _dir: TestTempDir,
    _sock: UnixListener,
    runtime_dir: PathBuf,
    bin_dir: PathBuf,
    state_dir: PathBuf,
    settings_dir: PathBuf,
    fifo_path: PathBuf,
}

impl QuietHarness {
    fn new(name: &str) -> Self {
        let dir = TestTempDir::new(name);
        let runtime_dir = dir.path().join("run");
        let bin_dir = dir.path().join("bin");
        let state_dir = dir.path().join("state");
        let settings_dir = dir.path().join("settings");
        for d in [&runtime_dir, &bin_dir, &state_dir, &settings_dir] {
            std::fs::create_dir_all(d).unwrap();
        }
        let sock = UnixListener::bind(runtime_dir.join("pipewire-0")).unwrap();
        let fifo_path = state_dir.join("frames.fifo");
        let status = std::process::Command::new("mkfifo")
            .arg(&fifo_path)
            .status()
            .unwrap();
        assert!(status.success(), "mkfifo failed");
        for (tool, body) in [("pw-dump", PW_DUMP_FIFO), ("wpctl", WPCTL_MOCK)] {
            let path = bin_dir.join(tool);
            let script = body.replace("STATE", &state_dir.display().to_string());
            std::fs::write(&path, script).unwrap();
            let mut perms = std::fs::metadata(&path).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&path, perms).unwrap();
        }
        Self {
            _dir: dir,
            _sock: sock,
            runtime_dir,
            bin_dir,
            state_dir,
            settings_dir,
            fifo_path,
        }
    }

    fn sound(&self) -> Sound {
        Sound::find(
            Some(&self.runtime_dir),
            Some(self.bin_dir.as_os_str()),
            Duration::from_secs(3),
            None,
        )
        .unwrap()
    }

    fn set_stream(&self, id: u32, vol: &str, muted: bool) {
        std::fs::write(self.state_dir.join(format!("vol-{id}")), vol).unwrap();
        std::fs::write(
            self.state_dir.join(format!("muted-{id}")),
            if muted { "1" } else { "0" },
        )
        .unwrap();
    }

    fn is_muted(&self, id: u32) -> bool {
        std::fs::read_to_string(self.state_dir.join(format!("muted-{id}")))
            .map(|s| s.trim() == "1")
            .unwrap_or(false)
    }

    fn changes(&self) -> Vec<String> {
        std::fs::read_to_string(self.state_dir.join("changes"))
            .unwrap_or_default()
            .lines()
            .map(ToOwned::to_owned)
            .collect()
    }

    fn state_file(&self) -> PathBuf {
        self.settings_dir.join(QUIET_STATE_FILE)
    }
}

fn browser_out(id: u32) -> serde_json::Value {
    serde_json::json!({
        "id": id,
        "type": "PipeWire:Interface:Node",
        "info": {
            "state": "running",
            "props": {
                "media.class": "Stream/Output/Audio",
                "application.name": "chariox-browser",
                "chariox.browser": "1"
            }
        }
    })
}

fn kiosk_out(id: u32) -> serde_json::Value {
    serde_json::json!({
        "id": id,
        "type": "PipeWire:Interface:Node",
        "info": {
            "state": "running",
            "props": {
                "media.class": "Stream/Output/Audio",
                "application.name": "Chromium"
            }
        }
    })
}

fn mic_in(id: u32, app: &str, state: &str) -> serde_json::Value {
    serde_json::json!({
        "id": id,
        "type": "PipeWire:Interface:Node",
        "info": {
            "state": state,
            "props": {
                "media.class": "Stream/Input/Audio",
                "application.name": app
            }
        }
    })
}

async fn wait_until(mut cond: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        if cond() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    panic!("condition did not become true within 3 s");
}

#[tokio::test]
async fn row_2449_quiets_only_browser_during_listening_preserves_user_mute_kiosk_and_volume() {
    use tokio::io::AsyncWriteExt as _;

    let h = QuietHarness::new("row2449-basic");
    h.set_stream(47, "0.25", false); // default Audio/Sink (must never be touched)
    h.set_stream(71, "1.00", false); // playing kernel-Browser film
    h.set_stream(72, "1.00", true); // already muted by person (must stay muted!)
    h.set_stream(73, "1.00", false); // kiosk UI Chromium (live voice Assistant — must never be muted!)
    h.set_stream(74, "1.00", false); // second film starting while quiet

    let sound = h.sound();
    let state_path = h.state_file();
    let (call_tx, mut call_rx) = tokio::sync::watch::channel(false);
    let task = tokio::spawn(async move {
        run_once(&sound, &state_path, &mut call_rx, |_| false).await;
    });

    let mut fifo = tokio::fs::OpenOptions::new()
        .write(true)
        .open(&h.fifo_path)
        .await
        .unwrap();

    // 1. Initial snapshot: film 71 playing, film 72 user-muted, kiosk 73 playing, no mic yet.
    let frame1 = serde_json::json!([browser_out(71), browser_out(72), kiosk_out(73)]);
    fifo.write_all(format!("{frame1}\n").as_bytes())
        .await
        .unwrap();
    fifo.flush().await.unwrap();
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert!(!h.is_muted(71), "film stays audible before listening");
    assert!(h.is_muted(72), "user-muted film stays muted");
    assert!(!h.is_muted(73), "kiosk UI stays audible");
    assert!(!h.is_muted(47), "default sink untouched");

    // 2. Dictation / live voice / double-press opens a mic stream (id 80, running):
    //    only unmuted Browser stream 71 is muted; kiosk 73 & sink 47 stay untouched.
    let frame2 = serde_json::json!([mic_in(80, "Chromium", "running")]);
    fifo.write_all(format!("{frame2}\n").as_bytes())
        .await
        .unwrap();
    fifo.flush().await.unwrap();
    wait_until(|| h.is_muted(71)).await;
    assert!(h.is_muted(72), "user-muted stream still muted");
    assert!(
        !h.is_muted(73),
        "kiosk UI Assistant voice must NEVER be muted"
    );
    assert!(!h.is_muted(47), "default sink must NEVER be muted");
    assert!(
        h.state_file().is_file(),
        "crash recovery file persisted while quiet"
    );

    // 3. A NEW film stream (id 74) starts while mic is still open -> muted immediately too!
    let frame3 = serde_json::json!([browser_out(74)]);
    fifo.write_all(format!("{frame3}\n").as_bytes())
        .await
        .unwrap();
    fifo.flush().await.unwrap();
    wait_until(|| h.is_muted(74)).await;

    // 4. Mic stream transitions to suspended via partial delta frame (no type/props repeated):
    //    films 71 and 74 come back immediately; user-muted 72 stays muted; volume never changed.
    let frame4 = serde_json::json!([{"id": 80, "info": {"state": "suspended"}}]);
    fifo.write_all(format!("{frame4}\n").as_bytes())
        .await
        .unwrap();
    fifo.flush().await.unwrap();
    wait_until(|| !h.is_muted(71) && !h.is_muted(74)).await;
    assert!(
        h.is_muted(72),
        "user-muted film must NOT be unmuted on restore"
    );
    assert!(!h.is_muted(73));
    assert!(
        !h.state_file().exists(),
        "recovery file cleared after restore"
    );

    // 4b. Re-running via partial delta frame mutes again; closing stream (info: null, e.g. page
    //     closed / cancel / error) restores immediately.
    let frame4b = serde_json::json!([{"id": 80, "info": {"state": "running"}}]);
    fifo.write_all(format!("{frame4b}\n").as_bytes())
        .await
        .unwrap();
    fifo.flush().await.unwrap();
    wait_until(|| h.is_muted(71) && h.is_muted(74)).await;
    let frame4c = serde_json::json!([{"id": 80, "info": null}]);
    fifo.write_all(format!("{frame4c}\n").as_bytes())
        .await
        .unwrap();
    fifo.flush().await.unwrap();
    wait_until(|| !h.is_muted(71) && !h.is_muted(74)).await;

    // 5. While a phone call is open or ringing, listening does NOTHING (never fights call audio).
    call_tx.send(true).unwrap();
    let frame5 = serde_json::json!([mic_in(81, "pw-record", "running")]);
    fifo.write_all(format!("{frame5}\n").as_bytes())
        .await
        .unwrap();
    fifo.flush().await.unwrap();
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert!(
        !h.is_muted(71),
        "must not mute Browser while a call is open or ringing"
    );

    // 6. Call ends while mic is still open -> quiets immediately; call rings again -> restores at once!
    call_tx.send(false).unwrap();
    wait_until(|| h.is_muted(71)).await;
    call_tx.send(true).unwrap();
    wait_until(|| !h.is_muted(71)).await;

    // Verify wpctl set-volume was NEVER called (person's own volume neither changed nor saved).
    assert!(
        h.changes()
            .iter()
            .all(|line| !line.starts_with("set-volume")),
        "set-volume must never be called: {:?}",
        h.changes()
    );
    drop(fifo);
    task.await.unwrap();
}

#[tokio::test]
async fn row_2449_kernel_restart_while_quiet_lifts_leftover_and_remembered_browser_mute() {
    use tokio::io::AsyncWriteExt as _;

    let h = QuietHarness::new("row2449-restart");
    // Simulate a previous kernel ending abruptly (e.g. SIGKILL) while film 71 was muted by us,
    // leaving quiet-playback-muted.json on disk, AND WirePlumber remembering [MUTED] onto a
    // brand-new Browser stream (id 91) after restart while kiosk UI Chromium (id 92) is unmuted.
    std::fs::write(h.state_file(), r#"{"ids":[71]}"#).unwrap();
    h.set_stream(71, "1.00", true);
    h.set_stream(91, "1.00", true); // WirePlumber-remembered mute on new Browser stream
    h.set_stream(92, "1.00", false); // kiosk UI Chromium (separate app name)

    let sound = h.sound();
    let state_path = h.state_file();
    let (_call_tx, mut call_rx) = tokio::sync::watch::channel(false);
    let task = tokio::spawn(async move {
        run_once(&sound, &state_path, &mut call_rx, |_| false).await;
    });

    let mut fifo = tokio::fs::OpenOptions::new()
        .write(true)
        .open(&h.fifo_path)
        .await
        .unwrap();
    let frame = serde_json::json!([browser_out(91), kiosk_out(92)]);
    fifo.write_all(format!("{frame}\n").as_bytes())
        .await
        .unwrap();
    fifo.flush().await.unwrap();

    wait_until(|| !h.is_muted(71) && !h.is_muted(91)).await;
    assert!(!h.is_muted(92), "kiosk UI page stays audible after restart");
    assert!(!h.state_file().exists(), "recovery file removed after lift");

    drop(fifo);
    task.await.unwrap();
}
