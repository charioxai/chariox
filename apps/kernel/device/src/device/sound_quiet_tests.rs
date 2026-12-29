// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Row 2449 tests against stand-in `pw-dump` and `wpctl` executables: verifies Browser-only stream
//! quieting during dictation/double-press/live-voice, untouched kiosk UI & volume slider,
//! preservation of user-muted streams, call-open refusal, new-film-while-quiet muting, and
//! startup lifting of leftover muted Browser streams after an abrupt kernel restart.
use super::sound::Sound;
use super::sound_quiet::run_once;
use crate::test_support::{TestSocketDirectory, TestTempDir};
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
    _sock: UnixListener,
    runtime_dir: TestSocketDirectory,
    _dir: TestTempDir,
    bin_dir: PathBuf,
    state_dir: PathBuf,
    fifo_path: PathBuf,
}

impl QuietHarness {
    fn new(name: &str) -> Self {
        let dir = TestTempDir::new(name);
        let runtime_dir = TestSocketDirectory::new();
        let bin_dir = dir.path().join("bin");
        let state_dir = dir.path().join("state");
        for d in [&bin_dir, &state_dir] {
            std::fs::create_dir_all(d).unwrap();
        }
        let sock = UnixListener::bind(runtime_dir.path().join("pipewire-0")).unwrap();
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
            _sock: sock,
            runtime_dir,
            _dir: dir,
            bin_dir,
            state_dir,
            fifo_path,
        }
    }

    fn sound(&self) -> Sound {
        Sound::find(
            Some(self.runtime_dir.path()),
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
                "application.id": "chariox-kernel-browser"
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
    h.set_stream(72, "1.00", false); // second film, muted externally after startup
    h.set_stream(73, "1.00", false); // kiosk UI Chromium (live voice Assistant — must never be muted!)
    h.set_stream(74, "1.00", false); // third film starting while quiet

    let sound = h.sound();
    let (call_tx, mut call_rx) = tokio::sync::watch::channel(false);
    let task = tokio::spawn(async move {
        let mut startup_lifted = false;
        run_once(&sound, &mut call_rx, &mut startup_lifted, |_| false).await;
    });

    let mut fifo = tokio::fs::OpenOptions::new()
        .write(true)
        .open(&h.fifo_path)
        .await
        .unwrap();

    // 1. Initial snapshot: film 71 & 72 playing, kiosk 73 playing, no mic yet.
    let frame1 = serde_json::json!([browser_out(71), browser_out(72), kiosk_out(73)]);
    fifo.write_all(format!("{frame1}\n").as_bytes())
        .await
        .unwrap();
    fifo.flush().await.unwrap();
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert!(!h.is_muted(71), "film stays audible before listening");
    assert!(!h.is_muted(73), "kiosk UI stays audible");
    assert!(!h.is_muted(47), "default sink untouched");

    // Simulate film 72 being muted externally before listening begins (must stay muted after restore).
    h.set_stream(72, "1.00", true);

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
async fn row_2449_kernel_restart_while_quiet_lifts_leftover_browser_mute_without_state_file() {
    use tokio::io::AsyncWriteExt as _;

    let h = QuietHarness::new("row2449-restart");
    // Simulate a previous kernel ending abruptly (e.g. SIGKILL) while tagged Browser stream 71 was
    // muted. No persisted state file exists; kiosk UI stream 92 stays untouched (even if muted).
    h.set_stream(71, "1.00", true);
    h.set_stream(92, "1.00", false);

    let sound = h.sound();
    let (_call_tx, mut call_rx) = tokio::sync::watch::channel(false);
    let task = tokio::spawn(async move {
        let mut startup_lifted = false;
        run_once(&sound, &mut call_rx, &mut startup_lifted, |_| false).await;
    });

    let mut fifo = tokio::fs::OpenOptions::new()
        .write(true)
        .open(&h.fifo_path)
        .await
        .unwrap();
    let frame = serde_json::json!([browser_out(71), kiosk_out(92)]);
    fifo.write_all(format!("{frame}\n").as_bytes())
        .await
        .unwrap();
    fifo.flush().await.unwrap();

    wait_until(|| !h.is_muted(71)).await;
    assert!(!h.is_muted(92), "kiosk UI page stays audible after restart");

    drop(fifo);
    task.await.unwrap();
}

#[tokio::test]
async fn row_2449_early_call_active_change_before_first_frame_keeps_startup_lift() {
    use tokio::io::AsyncWriteExt as _;

    let h = QuietHarness::new("row2449-early-call");
    h.set_stream(71, "1.00", true);

    let sound = h.sound();
    let (call_tx, mut call_rx) = tokio::sync::watch::channel(false);
    let task = tokio::spawn(async move {
        let mut startup_lifted = false;
        run_once(&sound, &mut call_rx, &mut startup_lifted, |_| false).await;
        startup_lifted
    });

    let mut fifo = tokio::fs::OpenOptions::new()
        .write(true)
        .open(&h.fifo_path)
        .await
        .unwrap();
    call_tx.send(false).unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;

    let frame = serde_json::json!([browser_out(71)]);
    fifo.write_all(format!("{frame}\n").as_bytes())
        .await
        .unwrap();
    fifo.flush().await.unwrap();

    wait_until(|| !h.is_muted(71)).await;
    drop(fifo);
    assert!(task.await.unwrap());
}

#[tokio::test]
async fn row_2449_monitor_reconnect_preserves_startup_lifted_and_user_mute() {
    use tokio::io::AsyncWriteExt as _;

    let h = QuietHarness::new("row2449-reconnect");
    h.set_stream(71, "1.00", false);
    h.set_stream(72, "1.00", false);

    let (_call_tx, mut call_rx) = tokio::sync::watch::channel(false);
    let mut startup_lifted = false;

    // First monitor session reconciles an initial snapshot and sets startup_lifted.
    let sound1 = h.sound();
    let mut call_rx1 = call_rx.clone();
    let task1 = tokio::spawn(async move {
        run_once(&sound1, &mut call_rx1, &mut startup_lifted, |_| false).await;
        startup_lifted
    });
    let mut fifo1 = tokio::fs::OpenOptions::new()
        .write(true)
        .open(&h.fifo_path)
        .await
        .unwrap();
    let init = serde_json::json!([browser_out(71), browser_out(72)]);
    fifo1
        .write_all(format!("{init}\n").as_bytes())
        .await
        .unwrap();
    let mic_on = serde_json::json!([mic_in(80, "Chromium", "running")]);
    fifo1
        .write_all(format!("{mic_on}\n").as_bytes())
        .await
        .unwrap();
    fifo1.flush().await.unwrap();
    wait_until(|| h.is_muted(71) && h.is_muted(72)).await;
    let mic_off = serde_json::json!([{"id": 80, "info": null}]);
    fifo1
        .write_all(format!("{mic_off}\n").as_bytes())
        .await
        .unwrap();
    fifo1.flush().await.unwrap();
    wait_until(|| !h.is_muted(71) && !h.is_muted(72)).await;
    drop(fifo1);
    startup_lifted = task1.await.unwrap();
    assert!(startup_lifted);

    // Person mutes stream 71, then pw-dump --monitor reconnects.
    h.set_stream(71, "1.00", true);
    let sound2 = h.sound();
    let task2 = tokio::spawn(async move {
        run_once(&sound2, &mut call_rx, &mut startup_lifted, |_| false).await;
        startup_lifted
    });
    let mut fifo2 = tokio::fs::OpenOptions::new()
        .write(true)
        .open(&h.fifo_path)
        .await
        .unwrap();
    fifo2
        .write_all(format!("{init}\n").as_bytes())
        .await
        .unwrap();
    fifo2
        .write_all(format!("{mic_on}\n").as_bytes())
        .await
        .unwrap();
    fifo2.flush().await.unwrap();
    wait_until(|| h.is_muted(72)).await;
    fifo2
        .write_all(format!("{mic_off}\n").as_bytes())
        .await
        .unwrap();
    fifo2.flush().await.unwrap();
    wait_until(|| !h.is_muted(72)).await;
    assert!(
        h.is_muted(71),
        "monitor reconnect must not unmute user-muted stream"
    );
    drop(fifo2);
    assert!(task2.await.unwrap());
}

#[tokio::test]
async fn row_2533_capture_sink_recorder_does_not_mute_browser() {
    use tokio::io::AsyncWriteExt as _;

    let h = QuietHarness::new("row2533-capture-sink");
    h.set_stream(71, "1.00", false);

    let sound = h.sound();
    let (_call_tx, mut call_rx) = tokio::sync::watch::channel(false);
    let task = tokio::spawn(async move {
        let mut startup_lifted = false;
        run_once(&sound, &mut call_rx, &mut startup_lifted, |_| false).await;
    });

    let mut fifo = tokio::fs::OpenOptions::new()
        .write(true)
        .open(&h.fifo_path)
        .await
        .unwrap();

    // Playing Browser stream + recorders capturing the loudspeaker's own output via
    // stream.capture.sink (bool true, string "true", string "1") and stream.monitor.
    let frame1 = serde_json::json!([
        browser_out(71),
        {
            "id": 90,
            "type": "PipeWire:Interface:Node",
            "info": {
                "state": "running",
                "props": {
                    "media.class": "Stream/Input/Audio",
                    "application.name": "pw-record",
                    "stream.capture.sink": true
                }
            }
        },
        {
            "id": 91,
            "type": "PipeWire:Interface:Node",
            "info": {
                "state": "running",
                "props": {
                    "media.class": "Stream/Input/Audio",
                    "application.name": "parecord",
                    "stream.capture.sink": "true"
                }
            }
        },
        {
            "id": 92,
            "type": "PipeWire:Interface:Node",
            "info": {
                "state": "running",
                "props": {
                    "media.class": "Stream/Input/Audio",
                    "application.name": "pw-cat",
                    "stream.capture.sink": "1"
                }
            }
        },
        {
            "id": 93,
            "type": "PipeWire:Interface:Node",
            "info": {
                "state": "running",
                "props": {
                    "media.class": "Stream/Input/Audio",
                    "application.name": "parecord",
                    "stream.monitor": true
                }
            }
        }
    ]);
    fifo.write_all(format!("{frame1}\n").as_bytes())
        .await
        .unwrap();
    fifo.flush().await.unwrap();
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert!(
        !h.is_muted(71),
        "recorders of the loudspeaker output (stream.capture.sink / stream.monitor) must NOT mute Browser"
    );

    // A delta frame setting stream.monitor=false on node 90 without repeating stream.capture.sink
    // must keep treating node 90 as a sink-output recorder.
    let frame2 = serde_json::json!([
        {
            "id": 90,
            "info": {
                "props": {
                    "stream.monitor": false
                }
            }
        }
    ]);
    fifo.write_all(format!("{frame2}\n").as_bytes())
        .await
        .unwrap();
    fifo.flush().await.unwrap();
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert!(
        !h.is_muted(71),
        "delta with stream.monitor=false must not erase stream.capture.sink=true"
    );

    // Control: a real microphone stream with stream.capture.sink=false MUST still mute Browser
    // and restore it once closed.
    let frame3 = serde_json::json!([
        {
            "id": 94,
            "type": "PipeWire:Interface:Node",
            "info": {
                "state": "running",
                "props": {
                    "media.class": "Stream/Input/Audio",
                    "application.name": "Chromium",
                    "stream.capture.sink": false
                }
            }
        }
    ]);
    fifo.write_all(format!("{frame3}\n").as_bytes())
        .await
        .unwrap();
    fifo.flush().await.unwrap();
    wait_until(|| h.is_muted(71)).await;

    let frame4 = serde_json::json!([{"id": 94, "info": null}]);
    fifo.write_all(format!("{frame4}\n").as_bytes())
        .await
        .unwrap();
    fifo.flush().await.unwrap();
    wait_until(|| !h.is_muted(71)).await;

    // Also verify a standard mic input without stream.capture.sink still quiets Browser and restores.
    let frame5 = serde_json::json!([mic_in(95, "pw-record", "running")]);
    fifo.write_all(format!("{frame5}\n").as_bytes())
        .await
        .unwrap();
    fifo.flush().await.unwrap();
    wait_until(|| h.is_muted(71)).await;

    let frame6 = serde_json::json!([{"id": 95, "info": null}]);
    fifo.write_all(format!("{frame6}\n").as_bytes())
        .await
        .unwrap();
    fifo.flush().await.unwrap();
    wait_until(|| !h.is_muted(71)).await;

    drop(fifo);
    task.await.unwrap();
}
