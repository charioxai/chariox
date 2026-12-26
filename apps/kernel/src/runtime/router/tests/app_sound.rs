// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 1764 through the kernel's own path: the list of an App, the browser host's answers and a real call.
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::calls::watcher::ModemSignal;
use crate::local::test_support::LocalRouterTestHarness;
use crate::runtime::app_device_sound_broker::SoundCommand;

const APP: &str = "music-installation";

/// A browser host that plays whatever it is told and ends it when the test writes `ended`.
const HOST: &str = r##"set -eu
count() { cat "$1/signal" 2>/dev/null || echo 0; }
told() { printf '{"id":%s,"ok":true,"result":{"state":"%s","position_ms":0,"duration_ms":30000,"signal":%s}}\n' "$2" "$(cat "$1/state" 2>/dev/null || echo stopped)" "$(count "$1")"; }
now() { printf '%s' "$2" > "$1/state"; printf '%s' "$(( $(count "$1") + 1 ))" > "$1/signal.new"; mv "$1/signal.new" "$1/signal"; }
while IFS= read -r request; do
 printf '%s\n' "$request" >> "$1/requests.log"
 id=${request#*:}; id=${id%%,*}
 case "$request" in
  *'"method":"health"'*) printf '{"id":%s,"ok":true,"result":{"state":"ready","process_id":%s,"diagnostic_code":null}}\n' "$id" "$$" ;;
  *'"action":"play"'*) now "$1" playing; told "$1" "$id" ;;
  *'"action":"pause"'*) now "$1" paused; told "$1" "$id" ;;
  *'"action":"stop"'*) now "$1" stopped; told "$1" "$id" ;;
  *'"action":"wait"'*) after=${request#*'"after":'}; after=${after%%[!0-9]*}; ( n=0; while test "$(count "$1")" = "$after" && test "$n" -lt 150; do sleep 0.01; n=$((n+1)); done; told "$1" "$id" ) & ;;
  *'"op":"start"'*) printf 'start\n' >> "$1/starts"; printf '{"id":%s,"ok":true,"result":{"generation":1,"tabs":[]}}\n' "$id" ;;
  *'"method":"shutdown"'*) printf '{"id":%s,"ok":true,"result":{"state":"stopped","process_id":null,"diagnostic_code":null}}\n' "$id"; exit 0 ;;
  *) printf '{"id":%s,"ok":true,"result":{}}\n' "$id" ;;
 esac
done
"##;

struct Player {
    harness: LocalRouterTestHarness,
    root: tempfile::TempDir,
    owner: String,
    grant: String,
}

impl Player {
    fn new() -> Self {
        let harness = LocalRouterTestHarness::new();
        let state = harness.runtime_state();
        let root = tempfile::tempdir().unwrap();
        let songs = root.path().join("songs");
        std::fs::create_dir(&songs).unwrap();
        for name in ["one.wav", "three.wav"] {
            std::fs::write(songs.join(name), "tone").unwrap();
        }
        let script = root.path().join("host.sh");
        std::fs::write(&script, HOST).unwrap();
        let owner = "local-user".to_owned();
        let user = state.provider_account_authority_owner_user_id(&owner);
        state
            .kernel_browser_host_for_test()
            .install_fixture_backend(&user, &script, root.path());
        let grant = state
            .app_control()
            .folder_grants()
            .grant_folder(
                &owner,
                APP,
                None,
                &songs.to_string_lossy(),
                crate::local::AppFolderAccessMode::ReadOnly,
                1,
            )
            .unwrap()
            .grant_id;
        Self {
            harness,
            root,
            owner,
            grant,
        }
    }

    fn path(&self) -> &Path {
        self.root.path()
    }

    fn song(&self, name: &str) -> Value {
        json!({ "id": name, "title": name, "source": { "kind": "song", "grantId": self.grant, "path": format!("{name}.wav") } })
    }

    fn ask(&self, command: Value) -> Result<Value, String> {
        let command: SoundCommand = serde_json::from_value(command).unwrap();
        let (state, owner) = (self.harness.runtime_state(), self.owner.clone());
        self.harness
            .block_on_test_task(async move { state.app_sound(&owner, APP, command).await })
            .map_err(|error| error.code)
    }

    fn until(&self, what: &str, done: impl Fn(&Value) -> bool) -> Value {
        let begun = Instant::now();
        loop {
            let status = self.ask(json!({ "action": "status" })).unwrap();
            if done(&status) {
                return status;
            }
            assert!(
                begun.elapsed() < Duration::from_secs(10),
                "{what}: {status}"
            );
            self.harness
                .block_on_test_task(async { tokio::time::sleep(Duration::from_millis(20)).await });
        }
    }

    fn plays(&self) -> Vec<String> {
        std::fs::read_to_string(self.path().join("requests.log"))
            .unwrap()
            .lines()
            .filter(|line| line.contains("\"action\":\"play\""))
            .map(|line| {
                let request: Value = serde_json::from_str(line).unwrap();
                let source = &request["params"]["source"];
                assert!(request["params"]["run"].is_u64(), "in its order: {request}");
                assert!(source["inode"].is_string(), "the very file: {source}");
                Path::new(source["path"].as_str().unwrap())
                    .file_stem()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect()
    }

    /// What the browser host was told since its last Play, in its order.
    fn after_play(&self) -> Vec<String> {
        let mut told: Vec<String> = Vec::new();
        for line in std::fs::read_to_string(self.path().join("requests.log"))
            .unwrap()
            .lines()
        {
            let request: Value = serde_json::from_str(line).unwrap();
            match request["params"]["action"].as_str() {
                Some("play") => told.clear(),
                Some("wait") | None => {}
                Some(action) => told.push(action.into()),
            }
        }
        told
    }

    fn song_ends(&self) {
        let signal: u64 = std::fs::read_to_string(self.path().join("signal"))
            .unwrap()
            .parse()
            .unwrap();
        std::fs::write(self.path().join("state"), "ended").unwrap();
        std::fs::write(self.path().join("signal.test"), (signal + 1).to_string()).unwrap();
        std::fs::rename(self.path().join("signal.test"), self.path().join("signal")).unwrap();
    }

    fn calls(&self, signal: ModemSignal) {
        let state = self.harness.runtime_state();
        self.harness
            .block_on_test_task(async move { state.reconcile_calls(signal).await });
    }
}

#[test]
fn a_list_goes_on_by_itself_and_leaves_out_a_missing_song() {
    let player = Player::new();
    let status = player
        .ask(json!({ "action": "play", "list": { "items": [player.song("one"), player.song("two"), player.song("three")], "volume": 0.15 } }))
        .unwrap();
    assert_eq!(status["state"], "playing");
    assert_eq!(status["item"]["title"], "one");
    assert_eq!(status["durationMs"], 30_000);
    assert_eq!(
        std::fs::read_to_string(player.path().join("starts")).unwrap(),
        "start\n",
        "the browser was started once"
    );
    player.song_ends();
    let status = player.until("the third song", |status| {
        status["index"] == 2 && status["state"] == "playing"
    });
    assert_eq!(status["volume"], 0.15);
    assert_eq!(player.plays(), ["one", "three"]);
    player.song_ends();
    player.until("the end of the list", |status| status["state"] == "ended");
    // The App is gone: nothing of it is left.
    player.ask(json!({ "action": "stop" })).unwrap();
    assert_eq!(
        player.ask(json!({ "action": "pause" })),
        Err("NOTHING_PLAYS".into())
    );
}

#[test]
fn a_song_that_cannot_play_ends_the_one_before_it_at_once() {
    let player = Player::new();
    player
        .ask(json!({ "action": "play", "list": { "items": [player.song("one")] } }))
        .unwrap();
    let status = player
        .ask(json!({ "action": "play", "list": { "items": [player.song("two")] } }))
        .unwrap();
    assert_eq!(
        (status["state"].as_str(), status["reason"].as_str()),
        (Some("failed"), Some("file_missing"))
    );
    assert_eq!(
        std::fs::read_to_string(player.path().join("state")).unwrap(),
        "stopped",
        "the old song is silent when the App hears of the failure"
    );
    assert_eq!(player.plays(), ["one"]);
}

#[test]
fn taking_the_folder_back_ends_its_songs_and_no_others() {
    let player = Player::new();
    let revoke = |grant: &str| {
        let (state, owner) = (player.harness.runtime_state(), player.owner.clone());
        let request = crate::local::RevokeAppFolderGrantRequest {
            installation_id: APP.into(),
            grant_id: grant.into(),
        };
        player.harness.block_on_test_task(async move {
            state
                .revoke_app_folder_grant(owner, APP.into(), request)
                .await
                .map(|_| ())
        })
    };
    let other = player.path().join("other");
    std::fs::create_dir(&other).unwrap();
    let state = player.harness.runtime_state();
    let other = state
        .app_control()
        .folder_grants()
        .grant_folder(
            &player.owner,
            APP,
            None,
            &other.to_string_lossy(),
            crate::local::AppFolderAccessMode::ReadOnly,
            2,
        )
        .unwrap()
        .grant_id;
    player
        .ask(json!({ "action": "play", "list": { "items": [player.song("one"), player.song("three")] } }))
        .unwrap();
    revoke(&other).unwrap();
    let status = player.ask(json!({ "action": "status" })).unwrap();
    assert_eq!(status["state"], "playing", "another folder is not its own");
    // A paused song would keep its file open.
    player.ask(json!({ "action": "pause" })).unwrap();
    revoke(&player.grant).unwrap();
    let status = player.ask(json!({ "action": "status" })).unwrap();
    assert_eq!(status["state"], "stopped");
    assert!(player.after_play().contains(&"stop".to_owned()));
    let status = player
        .ask(json!({ "action": "play", "list": { "items": [player.song("one")] } }))
        .unwrap();
    assert_eq!(status["reason"], "file_missing");
    assert_eq!(player.plays(), ["one"]);
}

#[test]
fn row_2098_revoking_one_folder_in_mixed_list_keeps_other_folder_playing_and_advances_cleanly() {
    let player = Player::new();
    let other_dir = player.path().join("other_mixed");
    std::fs::create_dir(&other_dir).unwrap();
    for name in ["other_one.wav", "other_two.wav"] {
        std::fs::write(other_dir.join(name), "tone").unwrap();
    }
    let state = player.harness.runtime_state();
    let other_grant = state
        .app_control()
        .folder_grants()
        .grant_folder(
            &player.owner,
            APP,
            None,
            &other_dir.to_string_lossy(),
            crate::local::AppFolderAccessMode::ReadOnly,
            2,
        )
        .unwrap()
        .grant_id;
    let other_song = |name: &str| json!({ "id": name, "title": name, "source": { "kind": "song", "grantId": other_grant, "path": format!("{name}.wav") } });
    let revoke = |grant: &str| {
        let (state, owner) = (player.harness.runtime_state(), player.owner.clone());
        let request = crate::local::RevokeAppFolderGrantRequest {
            installation_id: APP.into(),
            grant_id: grant.into(),
        };
        player.harness.block_on_test_task(async move {
            state
                .revoke_app_folder_grant(owner, APP.into(), request)
                .await
                .map(|_| ())
        })
    };

    // Mixed list across two folders; currently playing a song from `other_grant`.
    let status = player
        .ask(json!({
            "action": "play",
            "list": {
                "items": [
                    player.song("one"),
                    other_song("other_one"),
                    player.song("three"),
                    other_song("other_two"),
                ],
                "index": 1
            }
        }))
        .unwrap();
    assert_eq!(status["state"], "playing");
    assert_eq!(status["item"]["id"], "other_one");
    assert_eq!(status["index"], 1);
    assert_eq!(status["count"], 4);

    // Revoking `player.grant` must NOT stop `other_one`; it prunes the revoked folder's entries.
    revoke(&player.grant).unwrap();
    let status = player.ask(json!({ "action": "status" })).unwrap();
    assert_eq!(status["state"], "playing");
    assert_eq!(status["item"]["id"], "other_one");
    assert_eq!(status["index"], 0);
    assert_eq!(status["count"], 2);
    assert!(!player.after_play().contains(&"stop".to_owned()));

    // Advancing skips the removed `three.wav` and plays `other_two.wav`, then ends cleanly.
    player.song_ends();
    let status = player.until("other_two", |status| {
        status["item"]["id"] == "other_two" && status["state"] == "playing"
    });
    assert_eq!(status["index"], 1);
    assert_eq!(player.plays(), ["other_one", "other_two"]);
    player.song_ends();
    player.until("clean end", |status| status["state"] == "ended");

    // Revoking `other_grant` while playing from it stops immediately.
    let status = player
        .ask(json!({ "action": "play", "list": { "items": [other_song("other_one")] } }))
        .unwrap();
    assert_eq!(status["state"], "playing");
    revoke(&other_grant).unwrap();
    let status = player.ask(json!({ "action": "status" })).unwrap();
    assert_eq!(status["state"], "stopped");
    assert!(player.after_play().contains(&"stop".to_owned()));
}

#[test]
fn what_the_person_paused_before_a_call_stays_paused_after_it() {
    let player = Player::new();
    player.calls(ModemSignal::Modems);
    player
        .ask(json!({ "action": "play", "list": { "items": [player.song("one")] } }))
        .unwrap();
    player.ask(json!({ "action": "pause" })).unwrap();
    let state = player.harness.runtime_state();
    let (modem, _) = state.calls().test_parts();
    let call = modem.simulate_incoming_call("0", "+491705550101").unwrap();
    player.calls(ModemSignal::Calls);
    player.until("the call", |status| status["inCall"] == true);
    modem.remote_hangup("0", &call.id).unwrap();
    player.calls(ModemSignal::Calls);
    let status = player.until("the end of the call", |status| status["inCall"] == false);
    assert_eq!(status["state"], "paused");
    assert_eq!(player.plays(), ["one"]);
}

#[test]
fn a_ringing_call_pauses_the_sound_and_it_goes_on_after_the_call() {
    let player = Player::new();
    player.calls(ModemSignal::Modems);
    player
        .ask(json!({ "action": "play", "list": { "items": [player.song("one"), player.song("three")] } }))
        .unwrap();
    let state = player.harness.runtime_state();
    let (modem, _) = state.calls().test_parts();
    let call = modem.simulate_incoming_call("0", "+491705550101").unwrap();
    player.calls(ModemSignal::Calls);
    let status = player.until("the pause", |status| status["state"] == "paused");
    assert_eq!(status["reason"], "in_call");
    player.until("the host's pause", |_| {
        std::fs::read_to_string(player.path().join("state")).unwrap() == "paused"
    });
    let status = player.ask(json!({ "action": "next" })).unwrap();
    assert_eq!(
        (status["state"].as_str(), status["item"]["id"].as_str()),
        (Some("paused"), Some("three")),
        "a press during the call sounds after it"
    );
    assert_eq!(player.plays(), ["one"]);
    modem.remote_hangup("0", &call.id).unwrap();
    player.calls(ModemSignal::Calls);
    player.until("the song after the call", |status| {
        status["state"] == "playing"
    });
    assert_eq!(player.plays(), ["one", "three"]);
}
