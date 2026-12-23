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
