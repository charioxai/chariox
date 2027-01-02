//! Sound against stand-ins for `pw-dump` and `wpctl`: two scripts on the tool path that answer in
//! the tools' own formats from a state directory, so every read and change runs a real child
//! process. The `wpctl` stand-in records each change it is asked for.
use super::*;
use crate::local::{RingerState, SoundCommand, SoundDevice, SoundState, SoundTarget};
use crate::test_support::TestTempDir;
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};

/// `DEFAULT_RINGER_VOLUME_PCT` in ringd, which plays the ring. Change both together.
const RINGD_DEFAULT_PERCENT: u8 = 15;

const HEADPHONES: u32 = 46;
const SPEAKER: u32 = 47;
const HEADSET_MICROPHONE: u32 = 48;
const TOP_MICROPHONE: u32 = 49;
const BOTTOM_MICROPHONE: u32 = 50;

const PW_DUMP: &str = r#"#!/bin/sh
state='STATE'
printf '%s %s\n' "$XDG_RUNTIME_DIR" "$LC_ALL" > "$state/asked"
if [ -e "$state/pipewire-stopped" ]; then
  echo "can't connect: Host is down" >&2
  exit 1
fi
if [ -e "$state/hangs" ]; then
  exec sleep 30
fi
if [ -e "$state/garbled" ]; then
  echo 'pw-dump: half a list ['
  exit 0
fi
cat <<EOF
[
$(cat "$state/objects")
  {
    "id": 39,
    "type": "PipeWire:Interface:Metadata",
    "props": { "metadata.name": "default" },
    "metadata": [
      { "subject": 0, "key": "default.configured.audio.sink", "type": "Spa:String:JSON", "value": { "name": "usb-dac-left-at-home" } },
      { "subject": 0, "key": "default.audio.sink", "type": "Spa:String:JSON", "value": { "name": "$(cat "$state/default-sink")" } },
      { "subject": 0, "key": "default.audio.source", "type": "Spa:String:JSON", "value": { "name": "$(cat "$state/default-source")" } }
    ]
  }
]
EOF
"#;

const WPCTL: &str = r#"#!/bin/sh
state='STATE'
case "$1" in
  set-*)
    if [ -e "$state/refuses" ]; then
      echo "Object '$2' not found" >&2
      exit 3
    fi
    echo "$*" >> "$state/changes"
    ;;
esac
case "$1" in
  get-volume)
    if [ -e "$state/transient-fail-once" ]; then
      rm -f "$state/transient-fail-once"
      echo "Object '$2' not found" >&2
      exit 3
    fi
    volume=$(cat "$state/volume-$2") || exit 3
    if [ "$(cat "$state/muted-$2")" = 1 ]; then
      echo "Volume: $volume [MUTED]"
    else
      echo "Volume: $volume"
    fi
    ;;
  set-volume) echo "$3" > "$state/volume-$2" ;;
  set-mute) echo "$3" > "$state/muted-$2" ;;
  set-default) cp "$state/name-$2" "$state/default-$(cat "$state/class-$2")" ;;
  *) exit 2 ;;
esac
"#;

struct Setup {
    /// PipeWire's socket is in the kernel user's runtime directory.
    pipewire: bool,
    /// The tools installed on the machine.
    tools: &'static [&'static str],
    /// The machine has speakers and headphones; without them it only has microphones.
    outputs: bool,
    /// Shortens the wait a test is about.
    shorten: fn(&mut DeviceWaits),
}

impl Default for Setup {
    fn default() -> Self {
        Self {
            pipewire: true,
            tools: &["pw-dump", "wpctl"],
            outputs: true,
            shorten: |_| {},
        }
    }
}

/// A phone playing through its speaker at 40 percent and recording from its bottom microphone,
/// with headphones and a muted headset microphone plugged in. PipeWire also lists a music
/// player's stream, the camera and the sound card itself, which are no outputs or inputs.
struct Phone {
    temp: TestTempDir,
    _pipewire: Option<UnixListener>,
    services: DeviceServices,
}

fn object(id: u32, kind: &str, props: serde_json::Value) -> String {
    let object = serde_json::json!({
        "id": id,
        "type": format!("PipeWire:Interface:{kind}"),
        "version": 3,
        "info": { "state": "suspended", "props": props },
    });
    format!("{object},\n")
}

fn phone(setup: Setup) -> Phone {
    let temp = TestTempDir::new("device-sound");
    let state = temp.path().join("state");
    let tools = temp.path().join("tools");
    let runtime = temp.path().join("runtime");
    for dir in [&state, &tools, &runtime] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let pipewire = setup
        .pipewire
        .then(|| UnixListener::bind(runtime.join("pipewire-0")).unwrap());
    for (tool, script) in [("pw-dump", PW_DUMP), ("wpctl", WPCTL)] {
        if setup.tools.contains(&tool) {
            let file = tools.join(tool);
            let script = script.replace("STATE", state.to_str().unwrap());
            std::fs::write(&file, script).unwrap();
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    let mut objects = String::new();
    let mut device = |id: u32, class: &str, name: &str, description: &str, volume: &str| {
        objects.push_str(&object(
            id,
            "Node",
            serde_json::json!({
                "node.name": name,
                "node.description": description,
                "media.class": format!("Audio/{class}"),
            }),
        ));
        let class = class.to_lowercase();
        for (file, content) in [
            ("name", name),
            ("class", class.as_str()),
            ("volume", volume),
        ] {
            std::fs::write(state.join(format!("{file}-{id}")), content).unwrap();
        }
        let muted = if id == HEADSET_MICROPHONE { "1" } else { "0" };
        std::fs::write(state.join(format!("muted-{id}")), muted).unwrap();
    };
    if setup.outputs {
        device(
            HEADPHONES,
            "Sink",
            "alsa_output.HiFi__Headphones__sink",
            "Built-in Audio Headphones",
            "0.74",
        );
        device(
            SPEAKER,
            "Sink",
            "alsa_output.HiFi__Speaker__sink",
            "Built-in Audio Speaker",
            "0.40",
        );
    }
    device(
        HEADSET_MICROPHONE,
        "Source",
        "alsa_input.HiFi__Headset__source",
        "Built-in Audio Headset Microphone",
        "1.00",
    );
    device(
        TOP_MICROPHONE,
        "Source",
        "alsa_input.HiFi__Mic2__source",
        "Built-in Audio Top Microphone",
        "0.85",
    );
    device(
        BOTTOM_MICROPHONE,
        "Source",
        "alsa_input.HiFi__Mic1__source",
        "Built-in Audio Bottom Microphone",
        "0.85",
    );
    objects.push_str(&object(
        61,
        "Node",
        serde_json::json!({"node.name": "Music", "media.class": "Stream/Output/Audio"}),
    ));
    objects.push_str(&object(
        62,
        "Node",
        serde_json::json!({"node.name": "camera", "node.description": "Camera", "media.class": "Video/Source"}),
    ));
    objects.push_str(&object(
        40,
        "Device",
        serde_json::json!({"device.description": "Built-in Audio", "media.class": "Audio/Device"}),
    ));
    std::fs::write(state.join("objects"), objects).unwrap();
    let speaker = if setup.outputs {
        "alsa_output.HiFi__Speaker__sink"
    } else {
        ""
    };
    std::fs::write(state.join("default-sink"), speaker).unwrap();
    std::fs::write(
        state.join("default-source"),
        "alsa_input.HiFi__Mic1__source",
    )
    .unwrap();

    // The tools are found wherever they are on the path, not only in its first directory.
    let empty = temp.path().join("no-tools-here");
    std::fs::create_dir_all(&empty).unwrap();
    let mut environment = DeviceEnvironment {
        runtime_dir: Some(runtime),
        tool_path: Some(std::env::join_paths([empty, tools]).unwrap()),
        ..DeviceEnvironment::without_buses(temp.path())
    };
    (setup.shorten)(&mut environment.waits);
    Phone {
        temp,
        _pipewire: pipewire,
        services: DeviceServices::new(environment),
    }
}

impl Phone {
    async fn sound(&self, command: SoundCommand) -> Result<SoundState, DaemonError> {
        match self.services.handle(DeviceCommand::Sound(command)).await? {
            DeviceResult::Sound { sound } => Ok(sound),
            other => panic!("expected the sound state, got {other:?}"),
        }
    }

    fn state(&self, file: &str) -> PathBuf {
        self.temp.path().join("state").join(file)
    }

    /// Puts the stand-ins in the state `flag` names.
    fn now(&self, flag: &str) {
        std::fs::write(self.state(flag), "").unwrap();
    }

    /// The changes `wpctl` was asked for, in order.
    fn changes(&self) -> Vec<String> {
        std::fs::read_to_string(self.state("changes"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }
}

fn device(id: u32, name: &str, default: bool, volume_percent: u8, muted: bool) -> SoundDevice {
    SoundDevice {
        id,
        name: name.to_owned(),
        default,
        volume_percent,
        muted,
    }
}

fn outputs(speaker: (bool, u8, bool), headphones: (bool, u8, bool)) -> Vec<SoundDevice> {
    let speaker = device(
        SPEAKER,
        "Built-in Audio Speaker",
        speaker.0,
        speaker.1,
        speaker.2,
    );
    let headphones = device(
        HEADPHONES,
        "Built-in Audio Headphones",
        headphones.0,
        headphones.1,
        headphones.2,
    );
    if headphones.default {
        vec![headphones, speaker]
    } else {
        vec![speaker, headphones]
    }
}

fn inputs(bottom_percent: u8) -> Vec<SoundDevice> {
    vec![
        device(
            BOTTOM_MICROPHONE,
            "Built-in Audio Bottom Microphone",
            true,
            bottom_percent,
            false,
        ),
        device(
            HEADSET_MICROPHONE,
            "Built-in Audio Headset Microphone",
            false,
            100,
            true,
        ),
        device(
            TOP_MICROPHONE,
            "Built-in Audio Top Microphone",
            false,
            85,
            false,
        ),
    ]
}

fn code(error: DaemonError) -> (String, String) {
    match error {
        DaemonError::MachineRequest { code, message } => (code, message),
        other => panic!("expected a machine request refusal, got {other:?}"),
    }
}

fn refusal(code: &str, message: &str) -> (String, String) {
    (code.to_owned(), message.to_owned())
}

fn sound_area(result: DeviceResult) -> DeviceAvailability {
    let DeviceResult::Areas { areas } = result else {
        panic!("expected the areas");
    };
    areas
        .into_iter()
        .find(|status| status.area == DeviceArea::Sound)
        .expect("sound is an area")
        .availability
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn status_lists_outputs_and_inputs_with_the_default_first() {
    let phone = phone(Setup::default());

    let sound = phone.sound(SoundCommand::Status).await.unwrap();

    assert_eq!(
        sound,
        SoundState {
            outputs: outputs((true, 40, false), (false, 74, false)),
            inputs: inputs(85),
            ringer: Some(RingerState {
                volume_percent: RINGD_DEFAULT_PERCENT,
                muted: false,
            }),
            vibration: None,
            vibration_error: None,
        }
    );
    assert!(phone.changes().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_tools_talk_to_the_kernel_users_pipewire_in_the_c_locale() {
    let phone = phone(Setup::default());

    phone.sound(SoundCommand::Status).await.unwrap();

    let runtime = phone.temp.path().join("runtime");
    assert_eq!(
        std::fs::read_to_string(phone.state("asked")).unwrap(),
        format!("{} C\n", runtime.display())
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_boosted_volume_reads_as_100_percent() {
    let phone = phone(Setup::default());
    std::fs::write(phone.state(&format!("volume-{SPEAKER}")), "1.35").unwrap();

    let sound = phone.sound(SoundCommand::Status).await.unwrap();

    assert_eq!(
        sound.outputs,
        outputs((true, 100, false), (false, 74, false))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn set_volume_changes_the_default_output_and_nothing_else() {
    let phone = phone(Setup::default());

    let sound = phone
        .sound(SoundCommand::SetVolume {
            target: SoundTarget::Output,
            percent: 55,
        })
        .await
        .unwrap();

    assert_eq!(phone.changes(), [format!("set-volume {SPEAKER} 0.55")]);
    assert_eq!(
        sound,
        SoundState {
            outputs: outputs((true, 55, false), (false, 74, false)),
            inputs: inputs(85),
            ringer: Some(RingerState {
                volume_percent: RINGD_DEFAULT_PERCENT,
                muted: false,
            }),
            vibration: None,
            vibration_error: None,
        }
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn set_volume_reaches_both_ends_of_the_scale() {
    let phone = phone(Setup::default());
    let volume = |percent| SoundCommand::SetVolume {
        target: SoundTarget::Output,
        percent,
    };

    let silent = phone.sound(volume(0)).await.unwrap();
    let full = phone.sound(volume(100)).await.unwrap();

    assert_eq!(
        phone.changes(),
        [
            format!("set-volume {SPEAKER} 0.00"),
            format!("set-volume {SPEAKER} 1.00")
        ]
    );
    // Silent is not muted: the two switches stay apart, as in the shell.
    assert_eq!(
        silent.outputs[0],
        device(SPEAKER, "Built-in Audio Speaker", true, 0, false)
    );
    assert_eq!(full.outputs[0].volume_percent, 100);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn set_volume_for_the_input_changes_the_default_microphone() {
    let phone = phone(Setup::default());

    let sound = phone
        .sound(SoundCommand::SetVolume {
            target: SoundTarget::Input,
            percent: 30,
        })
        .await
        .unwrap();

    assert_eq!(
        phone.changes(),
        [format!("set-volume {BOTTOM_MICROPHONE} 0.30")]
    );
    assert_eq!(sound.inputs, inputs(30));
    assert_eq!(
        sound.outputs,
        outputs((true, 40, false), (false, 74, false))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_volume_above_100_percent_is_refused_before_anything_changes() {
    let phone = phone(Setup::default());

    let refused = phone
        .sound(SoundCommand::SetVolume {
            target: SoundTarget::Output,
            percent: 101,
        })
        .await
        .unwrap_err();

    assert_eq!(
        code(refused),
        refusal(
            "sound_volume_invalid",
            "Volume is 0 to 100 percent. Send a percent in that range."
        )
    );
    assert!(phone.changes().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn set_muted_mutes_and_unmutes_the_default_output_and_keeps_its_volume() {
    let phone = phone(Setup::default());
    let muted = |muted| SoundCommand::SetMuted {
        target: SoundTarget::Output,
        muted,
    };

    let quiet = phone.sound(muted(true)).await.unwrap();
    let loud = phone.sound(muted(false)).await.unwrap();

    assert_eq!(
        phone.changes(),
        [
            format!("set-mute {SPEAKER} 1"),
            format!("set-mute {SPEAKER} 0")
        ]
    );
    assert_eq!(quiet.outputs, outputs((true, 40, true), (false, 74, false)));
    assert_eq!(loud.outputs, outputs((true, 40, false), (false, 74, false)));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn set_default_moves_the_sound_and_later_volume_changes_follow_it() {
    let phone = phone(Setup::default());

    let moved = phone
        .sound(SoundCommand::SetDefault {
            target: SoundTarget::Output,
            id: HEADPHONES,
        })
        .await
        .unwrap();
    let quieter = phone
        .sound(SoundCommand::SetVolume {
            target: SoundTarget::Output,
            percent: 20,
        })
        .await
        .unwrap();

    assert_eq!(
        phone.changes(),
        [
            format!("set-default {HEADPHONES}"),
            format!("set-volume {HEADPHONES} 0.20")
        ]
    );
    assert_eq!(
        moved.outputs,
        outputs((false, 40, false), (true, 74, false))
    );
    assert_eq!(
        quieter.outputs,
        outputs((false, 40, false), (true, 20, false))
    );
    assert_eq!(quieter.inputs, inputs(85));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn set_default_takes_only_an_id_of_its_own_side() {
    let phone = phone(Setup::default());
    let default = |target, id| SoundCommand::SetDefault { target, id };

    let microphone_as_output = phone
        .sound(default(SoundTarget::Output, TOP_MICROPHONE))
        .await
        .unwrap_err();
    let gone = phone
        .sound(default(SoundTarget::Input, 99))
        .await
        .unwrap_err();
    let input = phone
        .sound(default(SoundTarget::Input, TOP_MICROPHONE))
        .await
        .unwrap();

    assert_eq!(
        code(microphone_as_output),
        refusal(
            "sound_device_unknown",
            "No sound output has the id 49. Read the sound status and use an id it shows."
        )
    );
    assert_eq!(
        code(gone),
        refusal(
            "sound_device_unknown",
            "No sound input has the id 99. Read the sound status and use an id it shows."
        )
    );
    assert_eq!(phone.changes(), [format!("set-default {TOP_MICROPHONE}")]);
    assert_eq!(
        input.inputs[0],
        device(
            TOP_MICROPHONE,
            "Built-in Audio Top Microphone",
            true,
            85,
            false
        )
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_machine_without_an_output_says_so_and_still_sets_its_microphone() {
    let phone = phone(Setup {
        outputs: false,
        ..Setup::default()
    });

    let status = phone.sound(SoundCommand::Status).await.unwrap();
    let volume = phone
        .sound(SoundCommand::SetVolume {
            target: SoundTarget::Output,
            percent: 50,
        })
        .await
        .unwrap_err();
    let mute = phone
        .sound(SoundCommand::SetMuted {
            target: SoundTarget::Output,
            muted: true,
        })
        .await
        .unwrap_err();
    let microphone = phone
        .sound(SoundCommand::SetMuted {
            target: SoundTarget::Input,
            muted: true,
        })
        .await
        .unwrap();

    assert!(status.outputs.is_empty());
    assert_eq!(status.inputs, inputs(85));
    let no_output = refusal(
        "sound_no_device",
        "This machine has no sound output right now. Connect one, then try again.",
    );
    assert_eq!(code(volume), no_output);
    assert_eq!(code(mute), no_output);
    assert_eq!(phone.changes(), [format!("set-mute {BOTTOM_MICROPHONE} 1")]);
    assert!(microphone.inputs[0].muted);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_machine_without_pipewire_has_no_sound() {
    let phone = phone(Setup {
        pipewire: false,
        ..Setup::default()
    });

    let refused = phone.sound(SoundCommand::Status).await.unwrap_err();
    let area = sound_area(phone.services.handle(DeviceCommand::Areas).await.unwrap());

    assert_eq!(
        code(refused),
        refusal(
            "sound_absent",
            "This machine has no sound, so there is nothing to set here."
        )
    );
    assert_eq!(
        area,
        DeviceAvailability::Absent {
            reason: "PipeWire is not running for this kernel's user.".to_owned()
        }
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_machine_missing_either_tool_says_what_to_install() {
    for tools in [&["pw-dump"][..], &["wpctl"][..], &[][..]] {
        let phone = phone(Setup {
            tools,
            ..Setup::default()
        });

        let refused = phone
            .sound(SoundCommand::SetMuted {
                target: SoundTarget::Output,
                muted: true,
            })
            .await
            .unwrap_err();
        let area = sound_area(phone.services.handle(DeviceCommand::Areas).await.unwrap());

        assert_eq!(
            code(refused),
            refusal(
                "sound_absent",
                "This machine lacks the programs Chariox needs to change its sound. Ask an agent to install them, then try again."
            ),
            "{tools:?}"
        );
        assert_eq!(
            area,
            DeviceAvailability::Absent {
                reason: "The PipeWire tools pw-dump and wpctl are not installed on this machine."
                    .to_owned()
            },
            "{tools:?}"
        );
        assert!(phone.changes().is_empty());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sound_is_an_available_area_with_pipewire_and_both_tools() {
    let phone = phone(Setup::default());

    let area = sound_area(phone.services.handle(DeviceCommand::Areas).await.unwrap());

    assert_eq!(
        area,
        DeviceAvailability::Available {
            service: "PipeWire".to_owned()
        }
    );
}

const UNAVAILABLE: &str = "The sound service of this machine does not answer. Try again, and restart the machine if it stays this way.";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pipewire_that_cannot_be_reached_says_so_in_plain_words() {
    let log = crate::logging::capture::start();
    let phone = phone(Setup::default());
    phone.now("pipewire-stopped");

    let refused = phone.sound(SoundCommand::Status).await.unwrap_err();

    assert_eq!(code(refused), refusal("sound_unavailable", UNAVAILABLE));
    assert!(
        logged(
            &log,
            "a PipeWire tool could not read the sound state",
            "can't connect: Host is down"
        ),
        "{:?}",
        log.records()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_list_that_is_not_json_is_not_guessed_at() {
    let phone = phone(Setup::default());
    phone.now("garbled");

    let refused = phone
        .sound(SoundCommand::SetVolume {
            target: SoundTarget::Output,
            percent: 10,
        })
        .await
        .unwrap_err();

    assert_eq!(code(refused), refusal("sound_unavailable", UNAVAILABLE));
    assert!(phone.changes().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_device_whose_volume_cannot_be_read_fails_the_status() {
    let phone = phone(Setup::default());
    std::fs::remove_file(phone.state(&format!("volume-{HEADPHONES}"))).unwrap();

    let refused = phone.sound(SoundCommand::Status).await.unwrap_err();

    assert_eq!(code(refused), refusal("sound_unavailable", UNAVAILABLE));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_change_wireplumber_refuses_is_reported_without_its_raw_words() {
    let log = crate::logging::capture::start();
    let phone = phone(Setup::default());
    phone.now("refuses");

    let refused = phone
        .sound(SoundCommand::SetVolume {
            target: SoundTarget::Output,
            percent: 10,
        })
        .await
        .unwrap_err();
    let after = phone.sound(SoundCommand::Status).await.unwrap();

    assert_eq!(
        code(refused),
        refusal(
            "sound_refused",
            "The sound service of this machine refused it. Try again."
        )
    );
    assert!(
        logged(
            &log,
            "wpctl refused a sound change",
            &format!("Object '{SPEAKER}' not found")
        ),
        "{:?}",
        log.records()
    );
    assert_eq!(
        after.outputs,
        outputs((true, 40, false), (false, 74, false))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tool_that_never_ends_is_stopped_and_the_request_answers() {
    let phone = phone(Setup {
        shorten: |waits| waits.call = Duration::from_millis(300),
        ..Setup::default()
    });
    phone.now("hangs");
    let log = crate::logging::capture::start();
    let started = std::time::Instant::now();

    let refused = phone.sound(SoundCommand::Status).await.unwrap_err();

    assert_eq!(
        code(refused),
        refusal(
            "sound_unavailable",
            "The sound service of this machine did not answer in time. Try again."
        )
    );
    assert!(
        logged(&log, "the service did not answer in time", "PipeWire"),
        "{:?}",
        log.records()
    );
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[test]
fn the_tools_are_looked_up_on_the_environments_path_only() {
    let temp = TestTempDir::new("device-sound-path");
    let runtime: &Path = temp.path();
    let _pipewire = UnixListener::bind(runtime.join("pipewire-0")).unwrap();

    let without_path = sound::Sound::find(Some(runtime), None, Duration::from_secs(1), None);

    assert_eq!(without_path.err(), Some(sound::Missing::Tools));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ringer_volume_and_mute_persist_without_clobbering_call_routes_or_wpctl() {
    let phone = phone(Setup::default());
    let call_vol_path = phone.temp.path().join("call-volume.json");
    std::fs::write(&call_vol_path, r#"{"earpiece":30,"speaker":80}"#).unwrap();

    // Without a ringer key, Settings shows what ringd rings at.
    let initial = phone.sound(SoundCommand::Status).await.unwrap();
    assert_eq!(
        initial.ringer,
        Some(RingerState {
            volume_percent: RINGD_DEFAULT_PERCENT,
            muted: false,
        })
    );
    assert!(phone.changes().is_empty());

    // Setting ringer volume and mute updates call-volume.json without touching wpctl or earpiece/speaker.
    let updated = phone
        .sound(SoundCommand::SetVolume {
            target: SoundTarget::Ringer,
            percent: 60,
        })
        .await
        .unwrap();
    assert_eq!(
        updated.ringer,
        Some(RingerState {
            volume_percent: 60,
            muted: false,
        })
    );
    let muted = phone
        .sound(SoundCommand::SetMuted {
            target: SoundTarget::Ringer,
            muted: true,
        })
        .await
        .unwrap();
    assert_eq!(
        muted.ringer,
        Some(RingerState {
            volume_percent: 60,
            muted: true,
        })
    );
    assert!(
        phone.changes().is_empty(),
        "ringer updates must not run wpctl on media/call sinks"
    );

    let saved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&call_vol_path).unwrap()).unwrap();
    assert_eq!(saved["earpiece"], 30);
    assert_eq!(saved["speaker"], 80);
    assert_eq!(saved["ringer"], 60);
    assert_eq!(saved["ringer_muted"], true);

    // Invalid ringer percent and SetDefault on Ringer are refused cleanly.
    let bad_pct = phone
        .sound(SoundCommand::SetVolume {
            target: SoundTarget::Ringer,
            percent: 101,
        })
        .await
        .unwrap_err();
    assert_eq!(
        code(bad_pct),
        refusal(
            "sound_volume_invalid",
            "Volume is 0 to 100 percent. Send a percent in that range."
        )
    );

    let bad_default = phone
        .sound(SoundCommand::SetDefault {
            target: SoundTarget::Ringer,
            id: SPEAKER,
        })
        .await
        .unwrap_err();
    assert_eq!(
        code(bad_default),
        refusal(
            "sound_target_unsupported",
            "Ringer volume has no selectable device. Choose an output or input device instead."
        )
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn default_input_muted_tracks_pipewire_source_mute_and_unmute() {
    let device = phone(Setup::default());
    assert_eq!(device.services.default_input_muted().await, Some(false));

    device
        .sound(SoundCommand::SetMuted {
            target: SoundTarget::Input,
            muted: true,
        })
        .await
        .unwrap();
    assert_eq!(device.services.default_input_muted().await, Some(true));

    device
        .sound(SoundCommand::SetMuted {
            target: SoundTarget::Input,
            muted: false,
        })
        .await
        .unwrap();
    assert_eq!(device.services.default_input_muted().await, Some(false));

    let without_pipewire = phone(Setup {
        pipewire: false,
        ..Setup::default()
    });
    assert_eq!(without_pipewire.services.default_input_muted().await, None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn status_retries_transient_wpctl_node_teardown_during_profile_switch() {
    let device = phone(Setup::default());
    device.now("transient-fail-once");
    let state = device.sound(SoundCommand::Status).await.expect(
        "transient wpctl node teardown during HiFi <-> Voice Call switch must recover on retry",
    );
    assert_eq!(state.outputs.len(), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ringer_refuses_to_replace_unreadable_route_state() {
    let phone = phone(Setup::default());
    let path = phone.temp.path().join("call-volume.json");
    for invalid in [
        r#"{"earpiece":30,"speaker":"#,
        "[]",
        r#"{"ringer_muted":"yes"}"#,
        r#"{"ringer":101}"#,
    ] {
        std::fs::write(&path, invalid).unwrap();
        let err = phone
            .sound(SoundCommand::SetMuted {
                target: SoundTarget::Ringer,
                muted: true,
            })
            .await
            .unwrap_err();
        assert_eq!(code(err).0, "sound_unavailable");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), invalid);
        assert!(phone.changes().is_empty());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_update_keeps_the_ringer_level_somebody_set() {
    for level in [10, 35, 100] {
        let phone = phone(Setup::default());
        let path = phone.temp.path().join("call-volume.json");
        let saved = format!(r#"{{"ringer":{level},"ringer_muted":false}}"#);
        std::fs::write(&path, &saved).unwrap();

        let sound = phone.sound(SoundCommand::Status).await.unwrap();

        assert_eq!(sound.ringer.unwrap().volume_percent, level);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), saved);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn muting_the_ringer_does_not_save_the_default_as_a_chosen_level() {
    let phone = phone(Setup::default());

    let sound = phone
        .sound(SoundCommand::SetMuted {
            target: SoundTarget::Ringer,
            muted: true,
        })
        .await
        .unwrap();

    assert_eq!(
        sound.ringer,
        Some(RingerState {
            volume_percent: RINGD_DEFAULT_PERCENT,
            muted: true,
        })
    );
    let saved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(phone.temp.path().join("call-volume.json")).unwrap())
            .unwrap();
    assert_eq!(saved, serde_json::json!({ "ringer_muted": true }));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ringer_waits_for_ringd_file_lock_and_merges_the_written_route() {
    use std::process::Stdio;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let phone = phone(Setup::default());
    let path = phone.temp.path().join("call-volume.json");
    std::fs::write(&path, r#"{"earpiece":30,"speaker":40,"ringer":25}"#).unwrap();

    // Hold the same flock as ringd across a simulated Volume Down and atomic rename.
    let mut writer = tokio::process::Command::new("python3")
        .args([
            "-c",
            r#"
import fcntl, json, os, sys
path = sys.argv[1]
with open(path + ".lock", "a") as lock:
    fcntl.flock(lock, fcntl.LOCK_EX)
    with open(path) as src:
        state = json.load(src)
    print("locked", flush=True)
    assert input() == "commit"
    state["earpiece"] = 20
    with open(path + ".tmp", "w") as out:
        json.dump(state, out)
    os.replace(path + ".tmp", path)
"#,
        ])
        .arg(&path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(writer.stdout.take().unwrap()).lines();
    assert_eq!(lines.next_line().await.unwrap().as_deref(), Some("locked"));
    let change = phone.sound(SoundCommand::SetMuted {
        target: SoundTarget::Ringer,
        muted: true,
    });
    tokio::pin!(change);
    assert!(
        tokio::time::timeout(Duration::from_millis(250), &mut change)
            .await
            .is_err(),
        "kernel wrote while ringd held call-volume.json.lock"
    );
    writer
        .stdin
        .take()
        .unwrap()
        .write_all(b"commit\n")
        .await
        .unwrap();
    assert!(writer.wait().await.unwrap().success());
    assert!(change.await.unwrap().ringer.unwrap().muted);
    let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    assert_eq!(
        saved,
        serde_json::json!({
            "earpiece": 20, "speaker": 40, "ringer": 25, "ringer_muted": true,
        })
    );
    assert!(phone.changes().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ringer_reports_unreadable_state_instead_of_defaulting_to_unmuted() {
    let phone = phone(Setup::default());
    let path = phone.temp.path().join("call-volume.json");
    std::fs::create_dir(&path).unwrap();
    let err = phone.sound(SoundCommand::Status).await.unwrap_err();
    assert_eq!(code(err).0, "sound_unavailable");
    assert!(path.is_dir());
}

#[test]
fn ringer_uses_ringd_home_and_only_appears_when_installed() {
    let temp = TestTempDir::new("ringer-location");
    let home = temp.path();
    let daemon = home.join("chariox-ringd");
    assert_eq!(ringer_volume_path(home, &daemon), None);
    std::fs::write(&daemon, "").unwrap();
    assert_eq!(
        ringer_volume_path(home, &daemon),
        Some(home.join(".config/chariox/call-volume.json"))
    );
}

const GSETTINGS: &str = r#"#!/bin/sh
state='STATE'
if [ -e "$state/no-feedbackd-schema" ]; then
  echo "No such schema 'org.sigxcpu.feedbackd'" >&2
  exit 1
fi
if [ -e "$state/no-schemas-installed" ]; then
  echo "No schemas installed" >&2
  exit 1
fi
if [ -e "$state/gsettings-hangs" ]; then
  exec sleep 30
fi
if [ -e "$state/gsettings-refuses" ]; then
  echo "dconf refused" >&2
  exit 1
fi
case "$1" in
  get)
    [ "$2" = "org.sigxcpu.feedbackd" ] && [ "$3" = "max-haptic-strength" ] || exit 2
    cat "$state/max-haptic-strength"
    ;;
  set)
    [ "$2" = "org.sigxcpu.feedbackd" ] && [ "$3" = "max-haptic-strength" ] || exit 2
    echo "$*" >> "$state/gsettings-changes"
    if [ ! -e "$state/gsettings-ignores-write" ]; then
      printf '%s\n' "$4" > "$state/max-haptic-strength"
    fi
    ;;
  *) exit 2 ;;
esac
"#;

impl Phone {
    fn install_gsettings(&self, initial_strength: &str) {
        let state = self.temp.path().join("state");
        std::fs::write(
            state.join("max-haptic-strength"),
            format!("{initial_strength}\n"),
        )
        .unwrap();
        let file = self.temp.path().join("tools/gsettings");
        let script = GSETTINGS.replace("STATE", state.to_str().unwrap());
        std::fs::write(&file, script).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn install_vibration_motor(&self, ff_mask: &str) {
        let caps = self.temp.path().join("no-input-class/input0/capabilities");
        std::fs::create_dir_all(&caps).unwrap();
        std::fs::write(caps.join("ff"), format!("{ff_mask}\n")).unwrap();
    }

    fn gsettings_changes(&self) -> Vec<String> {
        std::fs::read_to_string(self.state("gsettings-changes"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row_2666_vibration_reads_off_without_writing_and_toggles_max_haptic_strength() {
    let phone = phone(Setup::default());
    phone.install_vibration_motor("10000 0");
    phone.install_gsettings("0.0");

    // On a phone where vibration is already off (0.0), status reads false and writes nothing.
    let initial = phone.sound(SoundCommand::Status).await.unwrap();
    assert_eq!(initial.vibration, Some(false));
    assert!(phone.gsettings_changes().is_empty());

    // Turning vibration on writes 1.0 and reads back true.
    let turned_on = phone
        .sound(SoundCommand::SetVibration { enabled: true })
        .await
        .unwrap();
    assert_eq!(turned_on.vibration, Some(true));
    assert_eq!(
        phone.gsettings_changes(),
        ["set org.sigxcpu.feedbackd max-haptic-strength 1.0"]
    );

    // Turning vibration off writes 0.0 and reads back false.
    let turned_off = phone
        .sound(SoundCommand::SetVibration { enabled: false })
        .await
        .unwrap();
    assert_eq!(turned_off.vibration, Some(false));
    assert_eq!(
        phone.gsettings_changes(),
        [
            "set org.sigxcpu.feedbackd max-haptic-strength 1.0",
            "set org.sigxcpu.feedbackd max-haptic-strength 0.0",
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row_2666_vibration_omitted_and_refused_without_motor_or_feedbackd() {
    let phone = phone(Setup::default());
    // Without vibration motor even when feedbackd schema + gsettings are installed: omitted and refused cleanly.
    phone.install_gsettings("0.0");
    assert_eq!(
        phone.sound(SoundCommand::Status).await.unwrap().vibration,
        None
    );
    let err = phone
        .sound(SoundCommand::SetVibration { enabled: false })
        .await
        .unwrap_err();
    assert_eq!(
        code(err),
        refusal(
            "sound_vibration_unsupported",
            "This machine does not have vibration control."
        )
    );

    // Input device with zero force-feedback mask (e.g. touchscreen or power key) still counts as no motor.
    phone.install_vibration_motor("0");
    assert_eq!(
        phone.sound(SoundCommand::Status).await.unwrap().vibration,
        None
    );

    // With vibration motor present but feedbackd schema absent: omitted and refused with one plain sentence.
    phone.install_vibration_motor("10000 0");
    phone.now("no-feedbackd-schema");
    assert_eq!(
        phone.sound(SoundCommand::Status).await.unwrap().vibration,
        None
    );
    let err = phone
        .sound(SoundCommand::SetVibration { enabled: false })
        .await
        .unwrap_err();
    assert_eq!(
        code(err),
        refusal(
            "sound_vibration_unsupported",
            "This machine does not have vibration control."
        )
    );
    std::fs::remove_file(phone.state("no-feedbackd-schema")).unwrap();

    // Minimal Linux machines with gsettings installed but zero GSettings schemas ("No schemas installed").
    phone.now("no-schemas-installed");
    assert_eq!(
        phone.sound(SoundCommand::Status).await.unwrap().vibration,
        None
    );
    let err = phone
        .sound(SoundCommand::SetVibration { enabled: false })
        .await
        .unwrap_err();
    assert_eq!(
        code(err),
        refusal(
            "sound_vibration_unsupported",
            "This machine does not have vibration control."
        )
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row_2666_vibration_refuses_when_phone_does_not_take_value() {
    let phone = phone(Setup::default());
    phone.install_vibration_motor("10000 0");
    phone.install_gsettings("0.0");

    // Case 1: gsettings exits non-zero.
    phone.now("gsettings-refuses");
    let err = phone
        .sound(SoundCommand::SetVibration { enabled: true })
        .await
        .unwrap_err();
    assert_eq!(
        code(err),
        refusal(
            "sound_refused",
            "The phone did not take the vibration change. Try again."
        )
    );
    std::fs::remove_file(phone.state("gsettings-refuses")).unwrap();

    // Case 2: gsettings exits 0, but read-back still shows 0.0 (locked dconf key / silent ignore).
    phone.now("gsettings-ignores-write");
    let err = phone
        .sound(SoundCommand::SetVibration { enabled: true })
        .await
        .unwrap_err();
    assert_eq!(
        code(err),
        refusal(
            "sound_refused",
            "The phone did not take the vibration change. Try again."
        )
    );
    // True state read from the phone is still off.
    assert_eq!(
        phone.sound(SoundCommand::Status).await.unwrap().vibration,
        Some(false)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row_2666_vibration_read_failure_preserves_sound_state_without_retrying() {
    let phone = phone(Setup {
        shorten: |waits| waits.call = Duration::from_millis(120),
        ..Setup::default()
    });
    phone.install_vibration_motor("10000 0");
    phone.install_gsettings("0.0");

    // Case 1: gsettings exits non-zero while a motor is present.
    phone.now("gsettings-refuses");
    let state = phone
        .sound(SoundCommand::Status)
        .await
        .expect("gsettings error must not fail the whole Sound page");
    assert_eq!(state.outputs.len(), 2);
    assert_eq!(state.inputs.len(), 3);
    assert!(state.ringer.is_some());
    assert_eq!(state.vibration, None);
    assert_eq!(
        state.vibration_error.as_deref(),
        Some("Couldn’t read the vibration setting.")
    );
    std::fs::remove_file(phone.state("gsettings-refuses")).unwrap();

    // Case 2: gsettings prints something that is not a number.
    std::fs::write(phone.state("max-haptic-strength"), "not-a-number\n").unwrap();
    let state = phone
        .sound(SoundCommand::Status)
        .await
        .expect("malformed gsettings output must not fail the whole Sound page");
    assert_eq!(state.outputs.len(), 2);
    assert_eq!(state.inputs.len(), 3);
    assert!(state.ringer.is_some());
    assert_eq!(state.vibration, None);
    assert_eq!(
        state.vibration_error.as_deref(),
        Some("Couldn’t read the vibration setting.")
    );
    std::fs::write(phone.state("max-haptic-strength"), "0.0\n").unwrap();

    // Case 3: gsettings hangs / times out — Sound status must return after one timeout, not 6 retries.
    phone.now("gsettings-hangs");
    let started = std::time::Instant::now();
    let state = phone
        .sound(SoundCommand::Status)
        .await
        .expect("slow/hung gsettings must not fail the whole Sound page");
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_millis(600),
        "vibration timeout must not trigger 6x PROFILE_SWITCH_RETRIES (took {elapsed:?})"
    );
    assert_eq!(state.outputs.len(), 2);
    assert_eq!(state.inputs.len(), 3);
    assert!(state.ringer.is_some());
    assert_eq!(state.vibration, None);
    assert_eq!(
        state.vibration_error.as_deref(),
        Some("Reading the vibration setting timed out.")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row_2666_no_motor_never_watches_xdg_config_for_dconf() {
    let temp = TestTempDir::new("vibration-no-motor-watch");
    let runtime = temp.path().join("run");
    std::fs::create_dir_all(&runtime).unwrap();
    let cfg = temp.path().join("cfg");
    std::fs::create_dir_all(cfg.join("other-app/nested")).unwrap();
    let no_motor = temp.path().join("no-input-class");

    let prev = std::env::var_os("XDG_CONFIG_HOME");
    std::env::set_var("XDG_CONFIG_HOME", &cfg);
    struct Restore(Option<std::ffi::OsString>);
    impl Drop for Restore {
        fn drop(&mut self) {
            match &self.0 {
                Some(v) => std::env::set_var("XDG_CONFIG_HOME", v),
                None => std::env::remove_var("XDG_CONFIG_HOME"),
            }
        }
    }
    let _restore = Restore(prev);

    let (tx, mut rx) = tokio::sync::mpsc::channel(4);
    let tell = crate::device::Tell::from_sender(tx);
    let rt = runtime.clone();
    let nm = no_motor.clone();
    let handle = tokio::spawn(async move {
        crate::device::sound::follow(
            Some(&rt),
            None,
            Duration::from_millis(200),
            None,
            &nm,
            &tell,
        )
        .await;
    });
    tokio::time::sleep(Duration::from_millis(120)).await;
    // On a machine without a vibration motor, creating dconf/user must NOT trigger any sound watch.
    std::fs::create_dir_all(cfg.join("dconf")).unwrap();
    std::fs::write(cfg.join("dconf/user"), b"v1").unwrap();
    let notified = tokio::time::timeout(Duration::from_millis(350), rx.recv()).await;
    handle.abort();
    assert!(
        notified.is_err(),
        "machine without a vibration motor must not watch XDG_CONFIG_HOME for dconf"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row_2666_motor_watches_only_dconf_non_recursively_and_drops_config_watch() {
    let temp = TestTempDir::new("vibration-motor-nonrecursive-watch");
    let cfg = temp.path().join("cfg");
    std::fs::create_dir_all(cfg.join("other-app/nested")).unwrap();
    let input_dir = temp.path().join("input-class");
    let caps = input_dir.join("input0/capabilities");
    std::fs::create_dir_all(&caps).unwrap();
    std::fs::write(caps.join("ff"), "10000 0\n").unwrap();

    // Without a motor, watch_dconf_in returns None directly.
    let (tx_none, _rx_none) = tokio::sync::mpsc::channel(4);
    let tell_none = crate::device::Tell::from_sender(tx_none);
    assert!(sound::vibration::watch_dconf_in(
        &temp.path().join("no-motor"),
        Some(&cfg),
        &tell_none
    )
    .is_none());

    // With a motor and no dconf/ yet: nested changes in other folders below ~/.config are NOT watched.
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    let tell = crate::device::Tell::from_sender(tx);
    let _watcher = sound::vibration::watch_dconf_in(&input_dir, Some(&cfg), &tell)
        .expect("motor with existing config dir must start a non-recursive watch");
    tokio::time::sleep(Duration::from_millis(80)).await;

    std::fs::write(cfg.join("other-app/nested/noise.txt"), b"hello").unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(250), rx.recv())
            .await
            .is_err(),
        "nested files below ~/.config must never trigger notifications"
    );

    // Creating dconf/ notifies once and switches the single watch onto ~/.config/dconf only.
    std::fs::create_dir_all(cfg.join("dconf")).unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(1000), rx.recv())
            .await
            .is_ok(),
        "creating ~/.config/dconf must notify subscribers"
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
    while rx.try_recv().is_ok() {}

    // Writing an unrelated file in ~/.config after dconf exists must NOT notify (parent watch dropped).
    std::fs::write(cfg.join("unrelated-file"), b"noise").unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(250), rx.recv())
            .await
            .is_err(),
        "~/.config watch must be released once ~/.config/dconf exists"
    );

    // Writing ~/.config/dconf/user notifies cleanly.
    std::fs::write(cfg.join("dconf/user"), b"dconf-v1").unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(1000), rx.recv())
            .await
            .is_ok(),
        "writing ~/.config/dconf/user must notify subscribers"
    );
}
