// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! The calls service with the phone's DSP call bridge, through `answer_call` / `hangup_call`. The sound card and
//! callaudiod are fixture executables in place of `amixer` and `busctl`: the card's controls live in a file the
//! fixture reads and writes the way amixer does, and every callaudiod method call is logged.

use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use super::dsp_bridge::{
    CALLER_CAPTURE_PCM, CALL_PLAYBACK_PCM, MIC_MUX, PERSON_EARPIECE, PERSON_SPEAKER,
    PLAYBACK_MIXER, VOICE_EARPIECE, VOICE_SPEAKER, VOICE_SPEAKER_AMP, VOICE_SPEAKER_LEVELS,
};
use super::mixer::{parse_amixer_contents, MixerValues};
use super::*;
use crate::error::DaemonError;
use crate::test_temp_dir::TestTempDir;

const AMIXER: &str = r#"#!/bin/bash
# amixer stand-in: -c CARD contents | -c CARD -q cset name=NAME VALUE
set -u
dir=$(dirname "$0")
[ "$1" = -c ] || exit 64
shift 2
[ "${1:-}" = -q ] && shift
case "${1:-}" in
contents)
	n=0
	while IFS=$'\t' read -r name type value items; do
		n=$((n + 1))
		echo "numid=$n,iface=MIXER,name='$name'"
		if [ "$type" = ENUMERATED ]; then
			IFS=, read -ra it <<<"$items"
			echo "  ; type=ENUMERATED,access=rw------,values=1,items=${#it[@]}"
			for i in "${!it[@]}"; do echo "  ; Item #$i '${it[$i]}'"; done
		else
			echo "  ; type=BOOLEAN,access=rw------,values=1"
		fi
		echo "  : values=$value"
	done < "$dir/controls.tsv"
	;;
cset)
	name=${2#name=}
	want=$3
	case $name in *" Audio Mixer MultiMedia1") [ -f "$dir/sink.open" ] && echo "$name changed while open" >> "$dir/chip.log" ;; esac
	echo "$name=$want" >> "$dir/cset.log"
    if [ "$want" = ZERO ] && [ -f "$dir/ignore-cut" ]; then echo "$name=cut ignored" >> "$dir/cset.log"; exit 0; fi
    if grep -qxF "$name=$want" "$dir/fail-cset" 2>/dev/null; then echo "amixer: Input/output error" >&2; exit 1; fi
	found=0
	: > "$dir/controls.new"
	while IFS=$'\t' read -r cname type value items; do
		if [[ "$name" == *" Voice Mixer VoiceMMode1" && "$cname" == *" Voice Mixer VoiceMMode1" ]]; then
			# The real chip has one voice output: any write to its switch selects it, "off" too.
			[ "$cname" = "$name" ] && { found=1; value=on; } || value=off
		elif [ "$cname" = "$name" ]; then
			found=1
			if [ "$type" = ENUMERATED ]; then
				IFS=, read -ra it <<<"$items"
				idx=
				for i in "${!it[@]}"; do [ "${it[$i]}" = "$want" ] && idx=$i; done
				[ -n "$idx" ] || { echo "amixer: Invalid value '$want'" >&2; exit 1; }
				value=$idx
			elif [ "$type" = INTEGER ]; then
				value=$want
			else
				case $want in on | off) value=$want ;; *) echo "amixer: Invalid value '$want'" >&2; exit 1 ;; esac
			fi
		fi
		printf '%s\t%s\t%s\t%s\n' "$cname" "$type" "$value" "$items" >> "$dir/controls.new"
	done < "$dir/controls.tsv"
	[ $found = 1 ] || { echo "amixer: Cannot find the given element from control hw:0" >&2; exit 1; }
	mv "$dir/controls.new" "$dir/controls.tsv"
	;;
*) exit 64 ;;
esac
"#;

const BUSCTL: &str = r#"#!/bin/bash
# busctl stand-in for callaudiod: logs the call, answers with the reply file
dir=$(dirname "$0")
echo "$*" >> "$dir/busctl.log"
# Note: like real callaudiod on OnePlus 6, EnableSpeaker does NOT switch the sound card profile!
if [[ "$*" == *"EnableSpeaker b true"* && -f "$dir/daemon-reselect" ]]; then
    echo "Voice Call (Earpiece, Mic)" > "$dir/card.profile"
fi
reply=$(cat "$dir/busctl.reply")
if [ "$reply" = "b true" ]; then
	case "$*" in
	*"MuteMic b true"*)
		echo 1 > "$dir/source.muted"
		if [ -f "$dir/persist-wireplumber-mute" ]; then
			echo 1 > "$dir/hifi.source.muted"
		fi
		;;
	*"MuteMic b false"*)
		if [ -f "$dir/refuse-unmute-mic" ]; then
			echo "b false"
			exit 0
		fi
		echo 0 > "$dir/source.muted"
		;;
	*"SelectMode u 1"*)
		# The "Voice Call" verb of the phone's sound profile puts the microphone on the line.
		if [ -f "$dir/verb-opens-microphone" ]; then
			"$dir/amixer" -c 0 -q cset "name=CDC_IF TX7 MUX" DEC7
		fi
		;;
	*"SelectMode u 0"*)
		echo "HiFi" > "$dir/card.profile"
		if [ -f "$dir/hifi.source.muted" ]; then
			cp "$dir/hifi.source.muted" "$dir/source.muted"
		fi
		;;
	esac
fi
printf '%s\n' "$reply"
"#;

const PACTL: &str = r#"#!/bin/bash
# pactl stand-in for PipeWire/PulseAudio sound card profiles and sinks
set -u
dir=$(dirname "$0")
echo "$*" >> "$dir/pactl.log"
profile=$(cat "$dir/card.profile")
# The chip leaves the close of a stream unanswered: until the driver gives up, the sound server answers nobody.
if [ -f "$dir/chip-busy-until" ]; then
	while [ "$(date +%s%N)" -lt "$(cat "$dir/chip-busy-until")" ]; do sleep 0.05; done
fi
state=SUSPENDED
[ -f "$dir/sink.open" ] && state=RUNNING
case "${1:-} ${2:-}" in
"get-sink-volume "*)
	volume=$(cat "$dir/sink.volume" 2>/dev/null || echo 65536)
	echo "Volume: front-left: $volume /  1% / -1.00 dB,   front-right: $volume /  1% / -1.00 dB"
	echo "        balance 0.00"
	;;
"suspend-sink "*)
	# The sound server lets go of the sound card, or may open it again.
	if [ "$3" = 1 ] && [ -f "$dir/sink-closes-late" ]; then
		(sleep 2; rm -f "$dir/sink.open") > /dev/null 2>&1 &
	elif [ "$3" = 1 ] && [ ! -f "$dir/sink-stays-open" ]; then
		rm -f "$dir/sink.open"
	fi
	;;
"list cards")
	echo "Card #42"
	echo -e "\tName: alsa_card.platform-sound"
	echo -e "\tDriver: alsa"
	echo -e "\tProfiles:"
	echo -e "\t\tHiFi (Mic, Speaker): Play HiFi quality Music (sinks: 1, sources: 1, priority: 8400, available: yes)"
	echo -e "\t\tVoice Call (Earpiece, Mic): Make a phone call (sinks: 1, sources: 1, priority: 4400, available: yes)"
	if [ ! -f "$dir/no-speaker-profile" ]; then
		echo -e "\t\tVoice Call (Mic, Speaker): Make a phone call (sinks: 1, sources: 1, priority: 4300, available: yes)"
	fi
	echo -e "\t\toff: Off (sinks: 0, sources: 0, priority: 0, available: yes)"
	echo -e "\tActive Profile: $profile"
	;;
"list sources")
    if [ "$profile" = "HiFi" ] && [ -f "$dir/hifi-dual-mics" ]; then
        echo -e "53\talsa_input.platform-sound.HiFi__Mic1__source\tPipeWire"
        echo -e "73\talsa_input.platform-sound.HiFi__Mic2__source\tPipeWire"
    else
        echo -e "79\talsa_output.platform-sound.Voice_Call__Speaker__sink.monitor\tPipeWire"
        if [ -f "$dir/wrong-card" ] && [ "$profile" = "Voice Call (Mic, Speaker)" ]; then
            echo -e "80\talsa_input.other.Voice_Call__Mic__source\tPipeWire"
        elif [ ! -f "$dir/missing-source" ] || [ "$profile" = "Voice Call (Earpiece, Mic)" ]; then
            echo -e "80\talsa_input.platform-sound.Voice_Call__Mic__source\tPipeWire"
        fi
    fi
    ;;
"list sinks")
    if [ -f "$dir/revert" ] && [ "$profile" = "Voice Call (Mic, Speaker)" ]; then
        # Late reversal after the original two immediate reads both saw Speaker.
        if [ -f "$dir/seen" ]; then
            echo "Voice Call (Earpiece, Mic)" > "$dir/card.profile"
        fi
        touch "$dir/seen"
    fi
    if [ -f "$dir/no-call-sink" ] || { [ -f "$dir/hifi-only" ] && [ "$profile" = "Voice Call (Mic, Speaker)" ]; }; then
        echo -e "79\talsa_output.platform-sound.HiFi__Speaker__sink\tPipeWire"
	elif [ -f "$dir/stuck-earpiece-sink" ]; then
		echo -e "71\talsa_output.platform-sound.Voice_Call__Earpiece__sink\tPipeWire\ts16le 2ch 48000Hz\tSUSPENDED"
	elif [ "$profile" = "Voice Call (Mic, Speaker)" ]; then
		echo -e "79\talsa_output.platform-sound.Voice_Call__Speaker__sink\tPipeWire\ts16le 2ch 48000Hz\t$state"
	else
		echo -e "71\talsa_output.platform-sound.Voice_Call__Earpiece__sink\tPipeWire\ts16le 2ch 48000Hz\t$state"
	fi
	;;
"set-card-profile alsa_card.platform-sound")
	want="$3"
	if [ -f "$dir/ignore-profile-switch" ]; then
		exit 0
	fi
	printf '%s\n' "$want" > "$dir/card.profile"
	if [ -f "$dir/chip-leaves-a-close" ]; then
		rm "$dir/chip-leaves-a-close"
		echo $(($(date +%s%N) + 5400000000)) > "$dir/chip-busy-until"
	fi
	# A Voice Call UCM profile switch can re-apply SectionVerb and reopen the codec mic mux.
	if [ -f "$dir/reset-mic" ]; then
		"$dir/amixer" -c 0 -q cset "name=CDC_IF TX7 MUX" DEC7
	fi
	;;
"get-default-source ")
	cat "$dir/default.source" 2>/dev/null || echo "alsa_input.platform-sound.HiFi__Mic1__source"
	;;
"set-default-source "*)
	printf '%s\n' "$2" > "$dir/default.source"
	;;
"get-source-mute @DEFAULT_SOURCE@")
	muted=$(cat "$dir/source.muted" 2>/dev/null || echo 0)
	if [ "$muted" = "1" ]; then
		echo "Mute: yes"
	else
		echo "Mute: no"
	fi
	;;
"set-source-mute @DEFAULT_SOURCE@")
	want="$3"
	if [ -f "$dir/refuse-source-unmute" ] && [ "$want" = "0" ]; then
		echo "Failure: Access denied" >&2
		exit 1
	fi
	printf '%s\n' "$want" > "$dir/source.muted"
	if [ -f "$dir/persist-wireplumber-mute" ]; then
		printf '%s\n' "$want" > "$dir/hifi.source.muted"
	fi
	;;
*)
	echo "unexpected pactl args: $*" >&2
	exit 64
	;;
esac
"#;

const MIC_ITEMS: &str = "ZERO,RX_MIX_TX7,DEC7,DEC7_192";

/// The phone's card while it is idle with the call-audio modules: HiFi routes hold MultiMedia4 and MultiMedia5.
const PATCHED_CARD: &[(&str, &str)] = &[
    ("MultiMedia2 Mixer SLIMBUS_0_TX", "on"),
    ("MultiMedia4 Mixer SLIMBUS_1_TX", "on"),
    ("SLIMBUS_1_RX Audio Mixer MultiMedia5", "on"),
    ("MultiMedia6 Mixer SLIMBUS_2_TX", "off"),
    ("MultiMedia14 Mixer SLIMBUS_0_TX", "on"),
    ("MultiMedia6 Mixer VOICE_RECORD_RX", "off"),
    ("MultiMedia5 Mixer VOICE_RECORD_TX", "off"),
    ("VOICE_PLAYBACK_TX Audio Mixer MultiMedia4", "off"),
    ("VoiceMMode1 Incall Record Downlink Switch", "off"),
    ("VoiceMMode1 Incall Record Uplink Switch", "off"),
    ("VoiceMMode1 Incall Playback Switch", "off"),
];

struct Phone {
    dir: TestTempDir,
    socket: Option<std::path::PathBuf>,
}

impl Phone {
    fn new(name: &str, controls: &[(&str, &str)], callaudiod_reply: &str) -> Self {
        let dir = TestTempDir::new(name);
        let mut table = String::new();
        for (control, value) in controls {
            table.push_str(&format!("{control}\tBOOLEAN\t{value}\t\n"));
        }
        table.push_str(&format!("{MIC_MUX}\tENUMERATED\t2\t{MIC_ITEMS}\n"));
        std::fs::write(dir.path().join("controls.tsv"), table).unwrap();
        std::fs::write(dir.path().join("busctl.reply"), callaudiod_reply).unwrap();
        std::fs::write(
            dir.path().join("card.profile"),
            "Voice Call (Earpiece, Mic)\n",
        )
        .unwrap();
        std::fs::write(dir.path().join("source.muted"), "0\n").unwrap();
        for (name, body) in [("amixer", AMIXER), ("busctl", BUSCTL), ("pactl", PACTL)] {
            let path = dir.path().join(name);
            std::fs::write(&path, body).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        Self { dir, socket: None }
    }

    fn bin(&self, name: &str) -> String {
        self.dir.path().join(name).display().to_string()
    }

    fn card_profile(&self) -> String {
        std::fs::read_to_string(self.dir.path().join("card.profile"))
            .unwrap()
            .trim()
            .to_string()
    }

    fn service(&self) -> (Arc<CallService>, Arc<MockModemBackend>) {
        let backend = Arc::new(MockModemBackend::new());
        let mut bridge =
            DspCallBridge::with_binaries(self.bin("amixer"), self.bin("busctl"), self.bin("pactl"));
        bridge.voice_socket = self.socket.clone();
        let bridge = Arc::new(bridge);
        let state = self.dir.path().join("state");
        std::fs::create_dir_all(&state).unwrap();
        (
            CallService::with_parts(state, backend.clone(), bridge),
            backend,
        )
    }

    fn mixer(&self) -> MixerValues {
        let output = std::process::Command::new(self.bin("amixer"))
            .args(["-c", "0", "contents"])
            .output()
            .unwrap();
        parse_amixer_contents(&String::from_utf8_lossy(&output.stdout))
    }

    fn log(&self, name: &str) -> Vec<String> {
        read_lines(&self.dir.path().join(name))
    }

    fn source_muted(&self) -> bool {
        std::fs::read_to_string(self.dir.path().join("source.muted"))
            .unwrap()
            .trim()
            == "1"
    }

    fn set_source_muted(&self, muted: bool) {
        std::fs::write(
            self.dir.path().join("source.muted"),
            if muted { "1\n" } else { "0\n" },
        )
        .unwrap();
    }
}

fn read_lines(path: &Path) -> Vec<String> {
    std::fs::read_to_string(path)
        .map(|text| text.lines().map(str::to_string).collect())
        .unwrap_or_default()
}

fn select_mode(mode: u8) -> String {
    format!(
        "--user --timeout=10 call org.mobian_project.CallAudio /org/mobian_project/CallAudio \
         org.mobian_project.CallAudio SelectMode u {mode}"
    )
}

fn error_code(error: &DaemonError) -> &str {
    match error {
        DaemonError::RelayTransport { code, .. } => code,
        other => panic!("unexpected error {other:?}"),
    }
}

#[tokio::test]
async fn answered_call_owns_the_dsp_routes_and_callaudiod_mode_and_hangup_gives_them_back() {
    let phone = Phone::new("calls-dsp-bridge-owns", PATCHED_CARD, "b true\n");
    let (service, backend) = phone.service();
    let before = phone.mixer();
    let call = backend.simulate_incoming_call("0", "+14155550101").unwrap();

    let (_, handle) = service
        .answer_call("0", &call.id, CallAudioUse::KernelVoice)
        .await
        .expect("answer");
    let handle = handle.expect("call audio");

    assert_eq!(handle.capture_source, CALLER_CAPTURE_PCM);
    assert_eq!(handle.playback_target, CALL_PLAYBACK_PCM);
    assert_eq!(handle.call_audio_mode, CallAudioModeState::Call);
    let during = phone.mixer();
    for control in [
        "MultiMedia6 Mixer VOICE_RECORD_RX",
        "MultiMedia5 Mixer VOICE_RECORD_TX",
        "VOICE_PLAYBACK_TX Audio Mixer MultiMedia4",
        "VoiceMMode1 Incall Record Downlink Switch",
        "VoiceMMode1 Incall Record Uplink Switch",
        "VoiceMMode1 Incall Playback Switch",
    ] {
        assert_eq!(during[control], "on", "{control} during the call");
    }
    assert_eq!(during[MIC_MUX], "ZERO", "microphone cut at the codec");
    // q6routing keeps one back end per front end: the HiFi routes of MultiMedia4/5 are disconnected first.
    assert_eq!(during["MultiMedia4 Mixer SLIMBUS_1_TX"], "off");
    assert_eq!(during["SLIMBUS_1_RX Audio Mixer MultiMedia5"], "off");
    let cset = phone.log("cset.log");
    let position = |entry: &str| cset.iter().position(|line| line == entry).unwrap();
    assert!(
        position("MultiMedia4 Mixer SLIMBUS_1_TX=off")
            < position("VOICE_PLAYBACK_TX Audio Mixer MultiMedia4=on")
    );
    // Routes of other front ends stay as they were.
    assert_eq!(during["MultiMedia2 Mixer SLIMBUS_0_TX"], "on");
    assert_eq!(during["MultiMedia14 Mixer SLIMBUS_0_TX"], "on");
    assert_eq!(phone.log("busctl.log"), vec![select_mode(1)]);

    service.hangup_call("0", &call.id).await.expect("hang up");

    assert_eq!(
        phone.mixer(),
        before,
        "the mixer after the call is the mixer before it"
    );
    assert_eq!(
        phone.log("busctl.log"),
        vec![select_mode(1), select_mode(0)]
    );
    assert!(service.active_calls().is_empty());
}

#[tokio::test]
async fn stock_sound_modules_refuse_the_call_audio_and_change_nothing() {
    let stock: Vec<(&str, &str)> = PATCHED_CARD
        .iter()
        .copied()
        .filter(|(control, _)| !control.contains("VOICE_") && !control.contains("Incall"))
        .collect();
    let phone = Phone::new("calls-dsp-bridge-stock", &stock, "b true\n");
    let (service, backend) = phone.service();
    let before = phone.mixer();
    let call = backend.simulate_incoming_call("0", "+14155550101").unwrap();

    let error = service
        .answer_call("0", &call.id, CallAudioUse::KernelVoice)
        .await
        .expect_err("no in-call path");

    assert_eq!(error_code(&error), "calls_audio_path_missing");
    assert!(error.to_string().contains("call-audio modules"), "{error}");
    assert_eq!(phone.mixer(), before);
    assert!(phone.log("cset.log").is_empty());
    assert!(phone.log("busctl.log").is_empty(), "callaudiod untouched");
    assert_eq!(
        backend.get_call("0", &call.id).unwrap().state,
        ModemCallState::RingingIn,
        "a call without audio is not answered; the person still can"
    );
}

#[tokio::test]
async fn callaudiod_refusing_call_mode_leaves_the_call_on_with_the_refusal_visible() {
    let phone = Phone::new("calls-dsp-bridge-refused", PATCHED_CARD, "b false\n");
    let (service, backend) = phone.service();
    let before = phone.mixer();
    let call = backend.simulate_incoming_call("0", "+14155550101").unwrap();

    let (answered, handle) = service
        .answer_call("0", &call.id, CallAudioUse::KernelVoice)
        .await
        .expect("the agent's audio does not depend on callaudiod");
    let handle = handle.expect("call audio");

    assert_eq!(answered.state, ModemCallState::Active);
    let CallAudioModeState::AudioModeRefused { reason } = &handle.call_audio_mode else {
        panic!("refusal not recorded: {:?}", handle.call_audio_mode);
    };
    assert!(reason.contains("speaker and an earpiece port"), "{reason}");
    let shown = service.active_calls();
    assert_eq!(
        shown[0]
            .bridge
            .as_ref()
            .map(|bridge| &bridge.call_audio_mode),
        Some(&handle.call_audio_mode),
        "the refusal is part of the call's state"
    );
    assert_eq!(
        serde_json::to_value(&handle.call_audio_mode).unwrap()["state"],
        "audio_mode_refused"
    );
    let during = phone.mixer();
    assert_eq!(during["VOICE_PLAYBACK_TX Audio Mixer MultiMedia4"], "on");
    assert_eq!(during[MIC_MUX], "ZERO");

    service
        .hangup_call("0", &call.id)
        .await
        .expect("hang-up does not fail on callaudiod either");

    assert_eq!(phone.mixer(), before);
    assert_eq!(
        phone.log("busctl.log"),
        vec![select_mode(1), select_mode(0)]
    );
}

#[tokio::test]
async fn a_second_call_does_not_take_the_audio_of_the_first() {
    let phone = Phone::new("calls-dsp-bridge-second", PATCHED_CARD, "b true\n");
    let (service, backend) = phone.service();
    let first = backend.simulate_incoming_call("0", "+14155550101").unwrap();
    service
        .answer_call("0", &first.id, CallAudioUse::KernelVoice)
        .await
        .expect("first");
    let during = phone.mixer();
    let second = backend.simulate_incoming_call("0", "+14155550102").unwrap();

    let error = service
        .answer_call("0", &second.id, CallAudioUse::KernelVoice)
        .await
        .expect_err("audio in use");

    assert_eq!(error_code(&error), "calls_bridge_already_active");
    assert_eq!(phone.mixer(), during, "the first call keeps its routes");
    service.hangup_call("0", &first.id).await.expect("hang up");
}

fn person() -> crate::local::CallActor {
    crate::local::CallActor::Person {
        client: "phone".into(),
    }
}

async fn answer_person(service: &CallService, backend: &MockModemBackend) -> String {
    service.watch_modem().await;
    backend.simulate_incoming_call("0", "+14155550101").unwrap();
    let ringing = service.reconcile(600).await.unwrap().remove(0);
    service.answer(&ringing.call_id, person()).await.unwrap();
    ringing.call_id
}

#[tokio::test]
async fn phone_mute_after_answer_cuts_the_codec_and_survives_speaker_switches() {
    let phone = Phone::new("calls-dsp-mute", PATCHED_CARD, "b true\n");
    std::fs::write(phone.dir.path().join("reset-mic"), "").unwrap();
    let (service, backend) = phone.service();
    let before = phone.mixer();
    let id = answer_person(&service, &backend).await;
    // The person's answer returns before the DSP bridge starts. Do not wait for audio_settled.
    let muted = service.set_audio_route(&id, true, false).await.unwrap();
    assert_eq!(
        phone.mixer()[MIC_MUX],
        "ZERO",
        "mute must cut the modem uplink"
    );
    assert!(muted.audio.muted && !muted.audio.speaker);
    assert!(!phone
        .log("busctl.log")
        .iter()
        .any(|entry| entry.contains("EnableSpeaker")));
    for speaker in [true, false] {
        let changed = service.set_audio_route(&id, true, speaker).await.unwrap();
        assert_eq!(phone.mixer()[MIC_MUX], "ZERO");
        assert!(changed.audio.muted);
        assert_eq!(changed.audio.speaker, speaker);
        let expected_profile = if speaker {
            "Voice Call (Mic, Speaker)"
        } else {
            "Voice Call (Earpiece, Mic)"
        };
        assert_eq!(phone.card_profile(), expected_profile);
        assert!(phone
            .log("busctl.log")
            .last()
            .unwrap()
            .ends_with(&format!("EnableSpeaker b {speaker}")));
    }
    let live = service.set_audio_route(&id, false, false).await.unwrap();
    assert!(!live.audio.muted);
    assert_eq!(phone.mixer()[MIC_MUX], before[MIC_MUX]);
    assert!(phone
        .log("busctl.log")
        .last()
        .unwrap()
        .ends_with("MuteMic b false"));
    service.set_audio_route(&id, true, true).await.unwrap();
    let ended = service.hangup(&id, person()).await.unwrap();
    assert!(ended.audio.muted && ended.audio.speaker);
    assert_eq!(phone.mixer(), before);
}

#[tokio::test]
async fn phone_mute_does_not_depend_on_callaudiod_or_a_speaker_port() {
    let phone = Phone::new("calls-dsp-no-daemon", PATCHED_CARD, "b false\n");
    std::fs::write(phone.dir.path().join("no-speaker-profile"), "").unwrap();
    let (service, backend) = phone.service();
    let id = answer_person(&service, &backend).await;
    let muted = service.set_audio_route(&id, true, false).await.unwrap();
    assert!(muted.audio.muted);
    assert_eq!(phone.mixer()[MIC_MUX], "ZERO");
    let error = service.set_audio_route(&id, true, true).await.unwrap_err();
    assert_eq!(error_code(&error), "call_audio_route_refused");
    assert_eq!(service.open_call(&id).unwrap().audio, muted.audio);
    assert_eq!(phone.mixer()[MIC_MUX], "ZERO");
    service.set_audio_route(&id, false, false).await.unwrap();
    assert_eq!(phone.mixer()[MIC_MUX], "DEC7");
    service.hangup(&id, person()).await.unwrap();
}

#[tokio::test]
async fn speaker_switch_moves_card_profile_and_sink_even_when_callaudiod_refuses_enable_speaker() {
    let phone = Phone::new("calls-dsp-speaker-direct", PATCHED_CARD, "b false\n");
    let (service, backend) = phone.service();
    let id = answer_person(&service, &backend).await;
    assert_eq!(phone.card_profile(), "Voice Call (Earpiece, Mic)");

    let on = service.set_audio_route(&id, false, true).await.unwrap();
    assert!(on.audio.speaker);
    assert_eq!(phone.card_profile(), "Voice Call (Mic, Speaker)");
    assert!(phone
        .log("pactl.log")
        .iter()
        .any(|line| line == "set-card-profile alsa_card.platform-sound Voice Call (Mic, Speaker)"));

    let off = service.set_audio_route(&id, false, false).await.unwrap();
    assert!(!off.audio.speaker);
    assert_eq!(phone.card_profile(), "Voice Call (Earpiece, Mic)");
    assert!(
        phone
            .log("pactl.log")
            .iter()
            .any(|line| line
                == "set-card-profile alsa_card.platform-sound Voice Call (Earpiece, Mic)")
    );

    service.hangup(&id, person()).await.unwrap();
}

#[tokio::test]
async fn speaker_switch_refuses_when_card_profile_or_sink_stays_on_earpiece() {
    let phone = Phone::new("calls-dsp-speaker-stuck", PATCHED_CARD, "b true\n");
    std::fs::write(phone.dir.path().join("ignore-profile-switch"), "").unwrap();
    let (service, backend) = phone.service();
    let id = answer_person(&service, &backend).await;

    let error = service.set_audio_route(&id, false, true).await.unwrap_err();
    assert_eq!(error_code(&error), "call_audio_route_refused");
    assert!(
        !service.open_call(&id).unwrap().audio.speaker,
        "speaker must stay false when the sound card did not switch profiles"
    );
    assert_eq!(phone.card_profile(), "Voice Call (Earpiece, Mic)");

    // Even if the profile label updates, a sink stuck on Earpiece must still fail verification.
    std::fs::remove_file(phone.dir.path().join("ignore-profile-switch")).unwrap();
    std::fs::write(phone.dir.path().join("stuck-earpiece-sink"), "").unwrap();
    let sink_error = service.set_audio_route(&id, false, true).await.unwrap_err();
    assert_eq!(error_code(&sink_error), "call_audio_route_refused");
    assert!(!service.open_call(&id).unwrap().audio.speaker);
    assert_eq!(phone.card_profile(), "Voice Call (Earpiece, Mic)");

    service.hangup(&id, person()).await.unwrap();
}

#[tokio::test]
async fn phone_mute_requires_codec_readback_and_rolls_back_a_failed_change() {
    let phone = Phone::new("calls-dsp-mute-readback", PATCHED_CARD, "b true\n");
    let (service, backend) = phone.service();
    std::fs::write(phone.dir.path().join("ignore-cut"), "").unwrap();
    let id = answer_person(&service, &backend).await;
    let error = service.set_audio_route(&id, true, true).await.unwrap_err();
    assert_eq!(error_code(&error), "call_audio_route_refused");
    let route = service.open_call(&id).unwrap().audio;
    assert!(!route.muted && !route.speaker);
    assert_eq!(phone.card_profile(), "Voice Call (Earpiece, Mic)");
    assert_eq!(phone.mixer()[MIC_MUX], "DEC7");
    let log = phone.log("busctl.log");
    assert!(log
        .iter()
        .any(|line| line.ends_with("EnableSpeaker b false")));
    assert!(log.iter().any(|line| line.ends_with("MuteMic b false")));
    service.hangup(&id, person()).await.unwrap();
}

#[tokio::test]
async fn a_person_answers_with_the_phone_microphone_and_sets_mute_and_speaker_through_callaudiod() {
    let phone = Phone::new("calls-dsp-bridge-person", PATCHED_CARD, "b true\n");
    let (service, backend) = phone.service();
    let before = phone.mixer();
    let call = backend.simulate_incoming_call("0", "+14155550101").unwrap();

    let (_, handle) = service
        .answer_call("0", &call.id, CallAudioUse::Person)
        .await
        .expect("answer");
    assert!(
        handle.is_none(),
        "the person's call audio starts after the answer"
    );
    service.audio_settled().await;

    let started = service.active_calls().remove(0).bridge;
    assert_eq!(started.expect("call audio").audio_use, CallAudioUse::Person);
    let during = phone.mixer();
    assert_eq!(
        during[MIC_MUX], before[MIC_MUX],
        "the person's microphone stays live"
    );
    assert_eq!(during["VoiceMMode1 Incall Playback Switch"], "on");
    service
        .bridge
        .set_audio_route(&call.id, true, true)
        .expect("mute and speaker");
    assert_eq!(phone.card_profile(), "Voice Call (Mic, Speaker)");
    let route = |method: &str, value: &str| {
        format!(
            "--user --timeout=10 call org.mobian_project.CallAudio /org/mobian_project/CallAudio \
             org.mobian_project.CallAudio {method} b {value}"
        )
    };
    assert_eq!(
        phone.log("busctl.log"),
        vec![
            select_mode(1),
            route("MuteMic", "true"),
            route("EnableSpeaker", "true")
        ]
    );
    let other = service
        .bridge
        .set_audio_route("99", false, false)
        .expect_err("not this phone's call");
    assert_eq!(error_code(&other), "calls_bridge_inactive");

    service.hangup_call("0", &call.id).await.expect("hang up");
    assert_eq!(phone.mixer(), before);
}

#[test]
fn amixer_contents_parse_switches_enumerations_and_multi_value_controls() {
    let text = "numid=1258,iface=MIXER,name='CDC_IF TX7 MUX'\n  ; type=ENUMERATED,access=rw------,values=1,items=4\n  ; Item #0 'ZERO'\n  ; Item #1 'RX_MIX_TX7'\n  ; Item #2 'DEC7'\n  ; Item #3 'DEC7_192'\n  : values=2\nnumid=1028,iface=MIXER,name='MultiMedia6 Mixer VOICE_RECORD_RX'\n  ; type=BOOLEAN,access=rw------,values=1\n  : values=off\nnumid=21,iface=MIXER,name='RX0 Digital Volume'\n  ; type=INTEGER,access=rw---R--,values=2,min=0,max=124,step=0\n  : values=101,99\n  | dBscale-min=-84.00dB,step=1.00dB,mute=1\n";

    let values = parse_amixer_contents(text);

    assert_eq!(values["CDC_IF TX7 MUX"], "DEC7");
    assert_eq!(values["MultiMedia6 Mixer VOICE_RECORD_RX"], "off");
    assert_eq!(values["RX0 Digital Volume"], "101,99");
    assert_eq!(values.len(), 3);
}

#[tokio::test]
async fn speaker_switch_writes_the_profile_after_the_daemon_reselects_earpiece() {
    let phone = Phone::new("calls-dsp-speaker-reselect", PATCHED_CARD, "b true\n");
    std::fs::write(phone.dir.path().join("daemon-reselect"), "").unwrap();
    let (service, backend) = phone.service();
    let id = answer_person(&service, &backend).await;
    let on = service.set_audio_route(&id, false, true).await.unwrap();
    assert!(on.audio.speaker);
    assert_eq!(phone.card_profile(), "Voice Call (Mic, Speaker)");
    service.hangup(&id, person()).await.unwrap();
}

#[tokio::test]
async fn speaker_switch_requires_a_real_capture_source_and_stable_profile() {
    for fault in ["revert", "missing-source", "wrong-card", "hifi-only"] {
        let phone = Phone::new("calls-dsp-speaker-input", PATCHED_CARD, "b true\n");
        std::fs::write(phone.dir.path().join(fault), "").unwrap();
        let (service, backend) = phone.service();
        let id = answer_person(&service, &backend).await;
        let err = service.set_audio_route(&id, false, true).await.unwrap_err();
        assert_eq!(error_code(&err), "call_audio_route_refused");
        assert!(!service.open_call(&id).unwrap().audio.speaker);
        assert_eq!(phone.card_profile(), "Voice Call (Earpiece, Mic)");
        service.hangup(&id, person()).await.unwrap();
    }
}

/// A voice stream owner on a short socket path: it answers each reopen with the next reply
/// (`None` = accept and never answer) and records the card profile it saw.
struct VoiceOwner {
    _directory: std::fs::File,
    path: std::path::PathBuf,
}

impl VoiceOwner {
    fn bind(phone: &Phone) -> (Self, std::os::unix::net::UnixListener) {
        // A deeply nested test root can exceed the Unix socket path limit.
        let directory = std::fs::File::open(phone.dir.path()).unwrap();
        let path = std::path::PathBuf::from(format!(
            "/proc/self/fd/{}/reopen",
            std::os::fd::AsRawFd::as_raw_fd(&directory)
        ));
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        listener.set_nonblocking(true).unwrap();
        (
            Self {
                _directory: directory,
                path,
            },
            listener,
        )
    }

    fn serve(
        listener: std::os::unix::net::UnixListener,
        profile: std::path::PathBuf,
        replies: Vec<Option<&'static [u8]>>,
    ) -> std::thread::JoinHandle<Vec<String>> {
        use std::io::{BufRead, Write};
        std::thread::spawn(move || {
            let mut seen = Vec::new();
            let mut held = Vec::new();
            for reply in replies {
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
                let client = loop {
                    match listener.accept() {
                        Ok((client, _)) => break client,
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            assert!(std::time::Instant::now() < deadline, "missing voice reopen");
                            std::thread::sleep(std::time::Duration::from_millis(5));
                        }
                        Err(error) => panic!("voice socket: {error}"),
                    }
                };
                client.set_nonblocking(false).unwrap();
                let mut request = String::new();
                std::io::BufReader::new(&client)
                    .read_line(&mut request)
                    .unwrap();
                assert!(request.starts_with("reopen "), "request: {request:?}");
                seen.push(std::fs::read_to_string(&profile).unwrap().trim().to_owned());
                match reply {
                    Some(reply) => (&client).write_all(reply).unwrap(),
                    None => held.push(client),
                }
            }
            seen
        })
    }
}

const SPEAKER_PROFILE: &str = "Voice Call (Mic, Speaker)";
const EAR_PROFILE: &str = "Voice Call (Earpiece, Mic)";

#[tokio::test]
async fn speaker_switch_reopens_after_routing_and_recovers_on_earpiece() {
    let mut phone = Phone::new("q6", PATCHED_CARD, "b true\n");
    let (owner, listener) = VoiceOwner::bind(&phone);
    phone.socket = Some(owner.path.clone());
    let (service, backend) = phone.service();
    let id = answer_person(&service, &backend).await;
    let profile = phone.dir.path().join("card.profile");
    // Fail once in each direction. A failed move to the loudspeaker reacquires the earpiece; a
    // failed return to the earpiece retries on the earpiece and never turns the loudspeaker on.
    let replies: Vec<Option<&[u8]>> =
        vec![Some(b"0"), Some(b"1"), Some(b"1"), Some(b"0"), Some(b"1")];
    let served = VoiceOwner::serve(listener, profile, replies);
    let _ = service.set_audio_route(&id, true, false).await.unwrap();
    let error = service.set_audio_route(&id, true, true).await.unwrap_err();
    assert_eq!(error_code(&error), "calls_audio_stream_failed");
    let audio = service.open_call(&id).unwrap().audio;
    assert!(!audio.speaker && audio.muted);
    assert_eq!(phone.card_profile(), EAR_PROFILE);
    assert_eq!(phone.mixer()[MIC_MUX], "ZERO");
    assert!(
        service
            .set_audio_route(&id, true, true)
            .await
            .unwrap()
            .audio
            .speaker
    );
    let error = service.set_audio_route(&id, true, false).await.unwrap_err();
    assert_eq!(error_code(&error), "calls_audio_stream_failed");
    let audio = service.open_call(&id).unwrap().audio;
    assert!(!audio.speaker && audio.muted);
    assert_eq!(phone.card_profile(), EAR_PROFILE);
    assert_eq!(phone.mixer()[MIC_MUX], "ZERO");
    assert_eq!(
        served.join().unwrap(),
        [
            SPEAKER_PROFILE,
            EAR_PROFILE,
            SPEAKER_PROFILE,
            EAR_PROFILE,
            EAR_PROFILE
        ]
    );
    service.hangup(&id, person()).await.unwrap();
}

#[tokio::test]
async fn unmuting_to_the_earpiece_keeps_the_microphone_cut_until_the_path_is_confirmed() {
    let mut phone = Phone::new("q6", PATCHED_CARD, "b true\n");
    let (owner, listener) = VoiceOwner::bind(&phone);
    phone.socket = Some(owner.path.clone());
    let (service, backend) = phone.service();
    let id = answer_person(&service, &backend).await;
    let profile = phone.dir.path().join("card.profile");
    // Muted on the loudspeaker, then unmuted to the earpiece while both reopens fail.
    let replies: Vec<Option<&[u8]>> = vec![Some(b"1"), Some(b"0"), Some(b"0")];
    let served = VoiceOwner::serve(listener, profile, replies);
    assert!(
        service
            .set_audio_route(&id, true, true)
            .await
            .unwrap()
            .audio
            .speaker
    );
    let error = service
        .set_audio_route(&id, false, false)
        .await
        .unwrap_err();
    assert_eq!(error_code(&error), "calls_audio_not_restored");
    // Nothing reaches the far end: the codec stays cut and every client sees it muted on the
    // earpiece the card really holds.
    assert_eq!(phone.mixer()[MIC_MUX], "ZERO");
    let audio = service.open_call(&id).unwrap().audio;
    assert!(audio.muted && !audio.speaker);
    assert_eq!(phone.card_profile(), EAR_PROFILE);
    assert_eq!(
        served.join().unwrap(),
        [SPEAKER_PROFILE, EAR_PROFILE, EAR_PROFILE]
    );
    service.hangup(&id, person()).await.unwrap();
}

#[tokio::test]
async fn a_lost_reopen_reply_is_a_refusal_and_the_microphone_stays_cut() {
    let mut phone = Phone::new("q6", PATCHED_CARD, "b true\n");
    let (owner, listener) = VoiceOwner::bind(&phone);
    phone.socket = Some(owner.path.clone());
    let (service, backend) = phone.service();
    let id = answer_person(&service, &backend).await;
    let profile = phone.dir.path().join("card.profile");
    // The owner takes the request to the loudspeaker but never answers; the return works.
    let replies: Vec<Option<&[u8]>> = vec![None, Some(b"1")];
    let served = VoiceOwner::serve(listener, profile, replies);
    let started = std::time::Instant::now();
    let error = service.set_audio_route(&id, false, true).await.unwrap_err();
    assert_eq!(error_code(&error), "calls_audio_stream_failed");
    assert!(started.elapsed() < std::time::Duration::from_secs(8));
    let audio = service.open_call(&id).unwrap().audio;
    assert!(!audio.speaker && !audio.muted);
    assert_eq!(phone.card_profile(), EAR_PROFILE);
    assert_eq!(served.join().unwrap(), [SPEAKER_PROFILE, EAR_PROFILE]);
    service.hangup(&id, person()).await.unwrap();
}

#[tokio::test]
async fn hangup_goes_through_while_a_route_change_waits_on_the_voice_stream() {
    let mut phone = Phone::new("q6", PATCHED_CARD, "b true\n");
    let (owner, listener) = VoiceOwner::bind(&phone);
    phone.socket = Some(owner.path.clone());
    let (service, backend) = phone.service();
    let id = answer_person(&service, &backend).await;
    let profile = phone.dir.path().join("card.profile");
    let replies: Vec<Option<&[u8]>> = vec![None, None];
    let served = VoiceOwner::serve(listener, profile, replies);
    let routing = {
        let service = Arc::clone(&service);
        let id = id.clone();
        tokio::spawn(async move { service.set_audio_route(&id, false, true).await })
    };
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let ended = service.hangup(&id, person()).await.unwrap();
    assert!(matches!(ended.state, crate::local::CallState::Ended { .. }));
    assert!(routing.await.unwrap().is_err());
    served.join().unwrap();
}

/// The phone's card in a call on the earpiece, with the call's own output switches. The table holds switches; the
/// loudspeaker's two levels are written and read the same way.
fn card_with_voice_outputs() -> Vec<(&'static str, &'static str)> {
    let mut controls = PATCHED_CARD.to_vec();
    controls.extend([
        (VOICE_EARPIECE, "on"),
        (VOICE_SPEAKER, "off"),
        (VOICE_SPEAKER_AMP, "off"),
    ]);
    controls
}

fn phone_that_moves_calls_itself(name: &str) -> Phone {
    let phone = Phone::new(name, &card_with_voice_outputs(), "b true\n");
    let mut table = std::fs::read_to_string(phone.dir.path().join("controls.tsv")).unwrap();
    for (level, value) in VOICE_SPEAKER_LEVELS.iter().zip(["5", "56"]) {
        table.push_str(&format!("{level}\tINTEGER\t{value}\t\n"));
    }
    std::fs::write(phone.dir.path().join("controls.tsv"), table).unwrap();
    phone
}

fn changes_since(phone: &Phone, seen: &mut usize) -> Vec<String> {
    let log = phone.log("cset.log");
    let new = log[*seen..].to_vec();
    *seen = log.len();
    new
}

#[tokio::test]
async fn row_2238_the_loudspeaker_comes_on_and_goes_off_without_the_sound_server() {
    let mut phone = phone_that_moves_calls_itself("q6-voice");
    let (owner, listener) = VoiceOwner::bind(&phone);
    phone.socket = Some(owner.path.clone());
    let before = phone.mixer();
    let (service, backend) = phone.service();
    let id = answer_person(&service, &backend).await;
    // The start of the call's sound still asks the sound server; a press waits for that start.
    service.audio_settled().await;
    let served = VoiceOwner::serve(
        listener,
        phone.dir.path().join("controls.tsv"),
        vec![Some(b"1"); 40],
    );
    // The sound server answers nobody for the rest of the call.
    std::fs::write(
        phone.dir.path().join("chip-busy-until"),
        "9000000000000000000",
    )
    .unwrap();
    let asked = phone.log("pactl.log").len();
    let mut seen = phone.log("cset.log").len();
    for _ in 0..20 {
        let started = std::time::Instant::now();
        let on = service.set_audio_route(&id, false, true).await.unwrap();
        assert!(on.audio.speaker && !on.audio.muted);
        assert_eq!(
            changes_since(&phone, &mut seen),
            [
                format!("{MIC_MUX}=ZERO"),
                "Speaker Volume=0".into(),
                "Digital Volume=0".into(),
                format!("{VOICE_SPEAKER}=on"),
                format!("{VOICE_SPEAKER_AMP}=on"),
                format!("{MIC_MUX}=DEC7"),
            ]
        );
        assert_eq!(phone.mixer()[MIC_MUX], "DEC7");
        let off = service.set_audio_route(&id, false, false).await.unwrap();
        assert!(!off.audio.speaker && !off.audio.muted);
        assert_eq!(
            changes_since(&phone, &mut seen),
            [
                format!("{MIC_MUX}=ZERO"),
                format!("{VOICE_EARPIECE}=on"),
                format!("{VOICE_SPEAKER_AMP}=off"),
                "Speaker Volume=5".into(),
                "Digital Volume=56".into(),
                format!("{MIC_MUX}=DEC7"),
            ]
        );
        assert!(started.elapsed() < std::time::Duration::from_secs(4));
    }
    assert_eq!(phone.log("pactl.log").len(), asked);
    // Each time the voice stream opened with the new output already set.
    for (index, table) in served.join().unwrap().iter().enumerate() {
        let on = if index % 2 == 0 {
            VOICE_SPEAKER
        } else {
            VOICE_EARPIECE
        };
        assert!(table.contains(&format!("{on}\tBOOLEAN\ton")), "{table}");
        assert!(
            table.contains(&format!("{MIC_MUX}\tENUMERATED\t0")),
            "{table}"
        );
    }
    assert!(
        !phone
            .log("busctl.log")
            .iter()
            .any(|line| line.contains("EnableSpeaker")),
        "callaudiod could close a stream for it"
    );
    std::fs::remove_file(phone.dir.path().join("chip-busy-until")).unwrap();
    service.hangup(&id, person()).await.unwrap();
    assert_eq!(phone.mixer(), before);
}

#[tokio::test]
async fn row_2238_a_loudspeaker_pressed_while_the_calls_sound_starts_comes_late_and_is_not_refused()
{
    let mut phone = phone_that_moves_calls_itself("q6-early");
    let (owner, listener) = VoiceOwner::bind(&phone);
    phone.socket = Some(owner.path.clone());
    let before = phone.mixer();
    let (service, backend) = phone.service();
    service.watch_modem().await;
    backend.simulate_incoming_call("0", "+14155550101").unwrap();
    let ringing = service.reconcile(600).await.unwrap().remove(0);
    // The sound server answers nobody from before the answer on.
    let busy = phone.dir.path().join("chip-busy-until");
    std::fs::write(&busy, "9000000000000000000").unwrap();
    service.answer(&ringing.call_id, person()).await.unwrap();
    let pressed = std::time::Instant::now();
    let (on, served) = tokio::join!(
        service.set_audio_route(&ringing.call_id, false, true),
        async {
            // The stand-in gives up after 10 s; the phone's owner is there all the time.
            tokio::time::sleep(std::time::Duration::from_secs(6)).await;
            VoiceOwner::serve(
                listener,
                phone.dir.path().join("controls.tsv"),
                vec![Some(b"1")],
            )
        }
    );
    println!(
        "the loudspeaker came {} ms after the press",
        pressed.elapsed().as_millis()
    );
    let on = on.unwrap();
    assert!(on.audio.speaker && !on.audio.muted);
    let mixer = phone.mixer();
    assert_eq!(
        [mixer[VOICE_SPEAKER].as_str(), mixer[MIC_MUX].as_str()],
        ["on", "DEC7"]
    );
    assert_eq!(served.join().unwrap().len(), 1);
    std::fs::remove_file(&busy).unwrap();
    service.hangup(&ringing.call_id, person()).await.unwrap();
    assert_eq!(phone.mixer(), before);
}

#[tokio::test]
async fn row_2238_a_call_that_ends_on_the_loudspeaker_gives_the_outputs_back() {
    // The amplifier can already be on at the ear, as on the phone between calls.
    for amp in ["off", "on"] {
        let phone = phone_that_moves_calls_itself("q6-voice-end");
        let table = phone.dir.path().join("controls.tsv");
        let set = std::fs::read_to_string(&table).unwrap().replace(
            &format!("{VOICE_SPEAKER_AMP}\tBOOLEAN\toff"),
            &format!("{VOICE_SPEAKER_AMP}\tBOOLEAN\t{amp}"),
        );
        std::fs::write(&table, set).unwrap();
        let before = phone.mixer();
        assert_eq!(before[VOICE_SPEAKER_AMP], amp);
        let (service, backend) = phone.service();
        let id = answer_person(&service, &backend).await;
        service.set_audio_route(&id, false, true).await.unwrap();
        service.hangup(&id, person()).await.unwrap();
        assert_eq!(phone.mixer(), before);
    }
}

#[tokio::test]
async fn row_2238_a_refused_loudspeaker_leaves_the_microphone_as_it_was() {
    for fault in [
        format!("{VOICE_SPEAKER}=on"),
        format!("{VOICE_SPEAKER_AMP}=on"),
        "Speaker Volume=0".to_string(),
    ] {
        let phone = phone_that_moves_calls_itself("q6-voice-refused");
        let (service, backend) = phone.service();
        let id = answer_person(&service, &backend).await;
        std::fs::write(phone.dir.path().join("fail-cset"), format!("{fault}\n")).unwrap();
        for muted in [false, true] {
            service.set_audio_route(&id, muted, false).await.unwrap();
            let error = service.set_audio_route(&id, muted, true).await.unwrap_err();
            assert_eq!(error_code(&error), "call_audio_route_refused", "{fault}");
            let audio = service.open_call(&id).unwrap().audio;
            assert_eq!((audio.muted, audio.speaker), (muted, false), "{fault}");
            let mixer = phone.mixer();
            assert_eq!(mixer[MIC_MUX], if muted { "ZERO" } else { "DEC7" });
            assert_eq!(mixer[VOICE_EARPIECE], "on");
            assert_eq!(mixer[VOICE_SPEAKER], "off");
        }
        service.hangup(&id, person()).await.unwrap();
    }
}

#[tokio::test]
async fn row_2238_the_microphone_comes_back_when_the_voice_stream_does_not_answer() {
    let mut phone = phone_that_moves_calls_itself("q6-voice-lost");
    let (owner, listener) = VoiceOwner::bind(&phone);
    phone.socket = Some(owner.path.clone());
    let (service, backend) = phone.service();
    let id = answer_person(&service, &backend).await;
    let served = VoiceOwner::serve(
        listener,
        phone.dir.path().join("card.profile"),
        vec![Some(b"0"), Some(b"0")],
    );
    let error = service.set_audio_route(&id, false, true).await.unwrap_err();
    // Neither output was confirmed: the person is told, and is still heard.
    assert_eq!(error_code(&error), "calls_audio_not_restored");
    assert_eq!(phone.mixer()[MIC_MUX], "DEC7");
    let audio = service.open_call(&id).unwrap().audio;
    assert!(!audio.muted && !audio.speaker);
    served.join().unwrap();
    service.hangup(&id, person()).await.unwrap();
}

#[tokio::test]
async fn row_2238_a_microphone_that_stays_off_is_said() {
    let phone = phone_that_moves_calls_itself("q6-voice-mic");
    let (service, backend) = phone.service();
    let id = answer_person(&service, &backend).await;
    std::fs::write(
        phone.dir.path().join("fail-cset"),
        format!("{VOICE_SPEAKER}=on\n{MIC_MUX}=DEC7\n"),
    )
    .unwrap();
    let error = service.set_audio_route(&id, false, true).await.unwrap_err();
    assert_eq!(error_code(&error), "calls_audio_not_restored");
    let audio = service.open_call(&id).unwrap().audio;
    assert!(audio.muted, "the screen shows the microphone as it is");
    std::fs::remove_file(phone.dir.path().join("fail-cset")).unwrap();
    let audio = service
        .set_audio_route(&id, false, false)
        .await
        .unwrap()
        .audio;
    assert!(!audio.muted);
    assert_eq!(phone.mixer()[MIC_MUX], "DEC7");
    service.hangup(&id, person()).await.unwrap();
}

#[test]
fn row_2238_the_agents_voice_follows_a_call_the_chip_moved() {
    let mut phone = phone_that_moves_calls_itself("q6-voice-agent");
    let mut table = std::fs::read_to_string(phone.dir.path().join("controls.tsv")).unwrap();
    table.push_str(&format!(
        "{PERSON_EARPIECE}\tBOOLEAN\ton\t\n{PERSON_SPEAKER}\tBOOLEAN\toff\t\n"
    ));
    std::fs::write(phone.dir.path().join("controls.tsv"), table).unwrap();
    let before = phone.mixer();
    let (owner, listener) = VoiceOwner::bind(&phone);
    phone.socket = Some(owner.path.clone());
    let served = VoiceOwner::serve(
        listener,
        phone.dir.path().join("card.profile"),
        vec![Some(b"1"); 2],
    );
    let bridge = agent_bridge(&phone);
    let handle = bridge.start_bridge("7", CallAudioUse::KernelVoice).unwrap();
    let person = bridge.open_person_output(&handle).expect("the ear");
    person.write_16khz_pcm(&[1; 640]).unwrap();
    wait_until("the ear plays", || heard(&phone, EAR_SINK).len() == 640);

    bridge.set_audio_route("7", false, true).unwrap();
    let mixer = phone.mixer();
    assert_eq!(
        (&*mixer[VOICE_SPEAKER], &*mixer[PERSON_SPEAKER]),
        ("on", "on")
    );
    assert_eq!(mixer[PERSON_EARPIECE], "off");
    assert_eq!(mixer[MIC_MUX], "ZERO");
    person.write_16khz_pcm(&[2; 640]).unwrap();
    wait_until("the loudspeaker plays", || {
        heard(&phone, EAR_SINK).len() == 1280
    });

    bridge.set_audio_route("7", false, false).unwrap();
    let mixer = phone.mixer();
    assert_eq!(
        (&*mixer[VOICE_EARPIECE], &*mixer[PERSON_EARPIECE]),
        ("on", "on")
    );
    assert_eq!(mixer[MIC_MUX], "ZERO");
    assert_eq!(served.join().unwrap(), [EAR_PROFILE, EAR_PROFILE]);
    bridge.stop_bridge("7").unwrap();
    assert_eq!(phone.mixer(), before);
    assert_eq!(phone.log("chip.log"), [""; 0]);
}

#[tokio::test]
async fn row_2238_a_card_without_the_switches_waits_for_a_close_the_chip_leaves_unanswered() {
    let phone = Phone::new("q6-voice-profile", PATCHED_CARD, "b true\n");
    let (service, backend) = phone.service();
    let id = answer_person(&service, &backend).await;
    std::fs::write(phone.dir.path().join("chip-leaves-a-close"), "").unwrap();
    let on = service.set_audio_route(&id, false, true).await.unwrap();
    assert!(on.audio.speaker && !on.audio.muted);
    assert_eq!(phone.card_profile(), SPEAKER_PROFILE);
    assert_eq!(phone.mixer()[MIC_MUX], "DEC7");
    service.hangup(&id, person()).await.unwrap();
}

#[test]
fn a_full_voice_stream_queue_fails_at_once() {
    let dir = TestTempDir::new("calls-voice-queue");
    let directory = std::fs::File::open(dir.path()).unwrap();
    let path = std::path::PathBuf::from(format!(
        "/proc/self/fd/{}/reopen",
        std::os::fd::AsRawFd::as_raw_fd(&directory)
    ));
    let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
    // Shrink the queue to one pending connection and fill it; nobody accepts.
    assert_eq!(
        unsafe { libc::listen(std::os::fd::AsRawFd::as_raw_fd(&listener), 0) },
        0
    );
    let mut pending = Vec::new();
    let started = std::time::Instant::now();
    let refused = loop {
        match super::voice_stream::reopen(&path, std::time::Duration::from_millis(200)) {
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break true,
            Err(error) if error.kind() == std::io::ErrorKind::TimedOut => {
                pending.push(error);
                assert!(pending.len() < 4, "the queue never filled");
            }
            other => panic!("unexpected reopen outcome: {other:?}"),
        }
        if started.elapsed() > std::time::Duration::from_secs(20) {
            break false;
        }
    };
    assert!(refused);
    drop(listener);
}

#[test]
fn row_1406_agent_call_speaker_switches_output_while_keeping_handset_mic_cut_and_respects_mute_on_takeover(
) {
    let mut phone = Phone::new("q6-agent-route", PATCHED_CARD, "b true\n");
    std::fs::write(phone.dir.path().join("reset-mic"), "").unwrap();
    let (owner, listener) = VoiceOwner::bind(&phone);
    phone.socket = Some(owner.path.clone());
    let profile = phone.dir.path().join("card.profile");
    let served = VoiceOwner::serve(listener, profile, vec![Some(b"1"), Some(b"1")]);

    let before = phone.mixer();
    let mut bridge =
        DspCallBridge::with_binaries(phone.bin("amixer"), phone.bin("busctl"), phone.bin("pactl"));
    bridge.voice_socket = phone.socket.clone();

    bridge
        .start_bridge("7", CallAudioUse::KernelVoice)
        .expect("start kernel-voice bridge");
    assert_eq!(phone.mixer()[MIC_MUX], "ZERO");

    // Switching speaker ON during an agent call switches the profile and reopens VoiceMMode1
    // while keeping the handset mic cut at ZERO even though UCM tries to reopen it.
    bridge
        .set_audio_route("7", false, true)
        .expect("enable speaker on agent call");
    assert_eq!(phone.card_profile(), SPEAKER_PROFILE);
    assert_eq!(
        phone.mixer()[MIC_MUX],
        "ZERO",
        "enabling speaker on an agent call must never open the handset mic"
    );
    assert_eq!(
        bridge.audio_route("7"),
        Some(crate::local::CallAudioRoute {
            muted: false,
            speaker: true,
        })
    );

    // Muting and returning to earpiece keeps the handset mic cut and records muted=true.
    bridge
        .set_audio_route("7", true, false)
        .expect("mute and return to earpiece on agent call");
    assert_eq!(phone.card_profile(), EAR_PROFILE);
    assert_eq!(phone.mixer()[MIC_MUX], "ZERO");
    assert_eq!(
        bridge.audio_route("7"),
        Some(crate::local::CallAudioRoute {
            muted: true,
            speaker: false,
        })
    );

    // Taking over while muted keeps the handset mic cut until the person explicitly unmutes.
    bridge
        .hand_to_person("7")
        .expect("hand muted agent call to person");
    assert_eq!(
        phone.mixer()[MIC_MUX],
        "ZERO",
        "takeover while muted must not hot-mic the handset"
    );

    bridge
        .set_audio_route("7", false, false)
        .expect("person unmutes after takeover");
    assert_eq!(phone.mixer()[MIC_MUX], before[MIC_MUX]);

    bridge.stop_bridge("7").expect("stop bridge");
    assert_eq!(served.join().unwrap(), [SPEAKER_PROFILE, EAR_PROFILE]);
    assert_eq!(phone.mixer(), before);
}

#[test]
fn row_1406_p2_reconciles_daemon_muted_and_handset_mic_across_kernel_voice_handback() {
    let phone = Phone::new("q6-handback-mute", PATCHED_CARD, "b true\n");
    let before = phone.mixer();
    let mut bridge =
        DspCallBridge::with_binaries(phone.bin("amixer"), phone.bin("busctl"), phone.bin("pactl"));
    bridge.voice_socket = None;

    // 1. Mute on phone (daemon_muted=true) -> move to KernelVoice -> unmute -> hand back to phone:
    // hand_to_person must unmute callaudiod and reopen MIC_MUX.
    bridge
        .start_bridge("8", CallAudioUse::Person)
        .expect("start person bridge");
    bridge
        .set_audio_route("8", true, false)
        .expect("mute on phone");
    assert_eq!(phone.mixer()[MIC_MUX], "ZERO");
    assert!(phone
        .log("busctl.log")
        .last()
        .unwrap()
        .ends_with("MuteMic b true"));

    bridge
        .hand_to_kernel_voice("8")
        .expect("move to kernel voice");
    bridge
        .set_audio_route("8", false, false)
        .expect("unmute remotely without speaker switch");
    assert_eq!(
        phone.mixer()[MIC_MUX],
        "ZERO",
        "handset mic stays cut while in KernelVoice"
    );

    bridge
        .hand_to_person("8")
        .expect("hand unmuted call back to phone");
    assert!(
        phone
            .log("busctl.log")
            .last()
            .unwrap()
            .ends_with("MuteMic b false"),
        "hand_to_person must reconcile callaudiod daemon_muted back to false"
    );
    assert_eq!(phone.mixer()[MIC_MUX], before[MIC_MUX]);

    // 2. Unmuted on phone -> move to KernelVoice -> mute remotely -> hand back to phone:
    // hand_to_person must keep MIC_MUX cut (no hot-mic) and sync callaudiod mute.
    bridge
        .hand_to_kernel_voice("8")
        .expect("move back to kernel voice");
    bridge
        .set_audio_route("8", true, false)
        .expect("mute remotely without speaker switch");
    bridge
        .hand_to_person("8")
        .expect("hand muted call back to phone");
    assert_eq!(
        phone.mixer()[MIC_MUX],
        "ZERO",
        "hand_to_person must not hot-mic a remotely muted call"
    );
    assert!(phone
        .log("busctl.log")
        .last()
        .unwrap()
        .ends_with("MuteMic b true"));

    bridge.stop_bridge("8").expect("stop bridge");
    assert_eq!(phone.mixer(), before);
}

#[tokio::test]
async fn call_mute_and_hangup_restores_unmuted_pipewire_default_source() {
    let phone = Phone::new("calls-dsp-mute-restore-unmuted", PATCHED_CARD, "b true\n");
    // Simulate WirePlumber persisting Mic2 "mute": true onto the HiFi route when callaudiod mutes
    // during a call and restoring it when SelectMode(0) switches back to HiFi.
    std::fs::write(phone.dir.path().join("persist-wireplumber-mute"), "").unwrap();
    let (service, backend) = phone.service();
    let id = answer_person(&service, &backend).await;
    assert!(!phone.source_muted());

    service.set_audio_route(&id, true, false).await.unwrap();
    assert!(phone.source_muted(), "callaudiod MuteMic muted Mic2");

    service.hangup(&id, person()).await.unwrap();
    assert!(
        !phone.source_muted(),
        "hangup must restore the pre-call unmuted PipeWire default source after SelectMode(0)"
    );
    assert!(
        phone
            .log("pactl.log")
            .iter()
            .any(|line| line == "set-source-mute @DEFAULT_SOURCE@ 0"),
        "expected pactl unmute restore after hangup: {:?}",
        phone.log("pactl.log")
    );
}

#[tokio::test]
async fn call_hangup_preserves_pre_call_muted_source_when_muted_before_call() {
    let phone = Phone::new("calls-dsp-mute-restore-muted", PATCHED_CARD, "b true\n");
    phone.set_source_muted(true);
    let (service, backend) = phone.service();
    let id = answer_person(&service, &backend).await;

    service.set_audio_route(&id, true, false).await.unwrap();
    service.hangup(&id, person()).await.unwrap();

    assert!(
        phone.source_muted(),
        "hangup must restore the pre-call muted state it found"
    );
}

#[tokio::test]
async fn call_unmute_opens_persisted_pipewire_mute_and_refuses_clearly_if_still_muted() {
    let phone = Phone::new("calls-dsp-unmute-pipewire", PATCHED_CARD, "b true\n");
    phone.set_source_muted(true);
    let (service, backend) = phone.service();
    let id = answer_person(&service, &backend).await;

    // Unmuting an active call when PipeWire was muted beforehand must unmute the PipeWire source.
    service.set_audio_route(&id, false, false).await.unwrap();
    assert!(
        !phone.source_muted(),
        "unmuting a call must also clear persisted PipeWire source mute"
    );

    // If PipeWire refuses to unmute, surface a clear Microphone is muted error instead of silent uplink.
    phone.set_source_muted(true);
    std::fs::write(phone.dir.path().join("refuse-source-unmute"), "").unwrap();
    std::fs::write(phone.dir.path().join("refuse-unmute-mic"), "").unwrap();
    let error = service
        .set_audio_route(&id, false, false)
        .await
        .unwrap_err();
    assert_eq!(error_code(&error), "calls_mic_muted");
    assert!(
        error.to_string().contains("Microphone is muted"),
        "expected Microphone is muted error, got: {error}"
    );
    service.hangup(&id, person()).await.unwrap();
}

#[tokio::test]
async fn call_hangup_switches_default_hifi_mic2_top_to_mic1_bottom_and_preserves_external_mic() {
    // 1. Phone pinned to internal HiFi__Mic2__source (Top Mic) with HiFi__Mic1__source (Bottom
    //    Mic) present: call hangup must restore HiFi__Mic1__source as the default speech mic.
    let phone = Phone::new("calls-dsp-hifi-mic1-restore", PATCHED_CARD, "b true\n");
    std::fs::write(phone.dir.path().join("hifi-dual-mics"), "").unwrap();
    std::fs::write(
        phone.dir.path().join("default.source"),
        "alsa_input.platform-sound.HiFi__Mic2__source\n",
    )
    .unwrap();
    let (service, backend) = phone.service();
    let id = answer_person(&service, &backend).await;
    service.set_audio_route(&id, false, false).await.unwrap();
    service.hangup(&id, person()).await.unwrap();
    let default_after = std::fs::read_to_string(phone.dir.path().join("default.source"))
        .unwrap()
        .trim()
        .to_string();
    assert_eq!(
        default_after, "alsa_input.platform-sound.HiFi__Mic1__source",
        "hangup must switch internal Top Mic (Mic2) back to Bottom Mic (Mic1)"
    );
    assert!(
        phone
            .log("pactl.log")
            .iter()
            .any(|line| line == "set-default-source alsa_input.platform-sound.HiFi__Mic1__source"),
        "expected pactl set-default-source to HiFi__Mic1__source: {:?}",
        phone.log("pactl.log")
    );

    // 2. External Bluetooth/headset microphone must never be overridden on hangup.
    let bt_phone = Phone::new("calls-dsp-hifi-bt-preserve", PATCHED_CARD, "b true\n");
    std::fs::write(bt_phone.dir.path().join("hifi-dual-mics"), "").unwrap();
    std::fs::write(
        bt_phone.dir.path().join("default.source"),
        "bluez_input.AA_BB_CC_DD_EE_FF.0\n",
    )
    .unwrap();
    let (bt_service, bt_backend) = bt_phone.service();
    let bt_id = answer_person(&bt_service, &bt_backend).await;
    bt_service
        .set_audio_route(&bt_id, false, false)
        .await
        .unwrap();
    bt_service.hangup(&bt_id, person()).await.unwrap();
    let bt_after = std::fs::read_to_string(bt_phone.dir.path().join("default.source"))
        .unwrap()
        .trim()
        .to_string();
    assert_eq!(
        bt_after, "bluez_input.AA_BB_CC_DD_EE_FF.0",
        "hangup must preserve external Bluetooth/headset default source"
    );
    assert!(
        !bt_phone
            .log("pactl.log")
            .iter()
            .any(|line| line.starts_with("set-default-source ")),
        "must not override external default source: {:?}",
        bt_phone.log("pactl.log")
    );
}

#[tokio::test]
async fn agent_call_mute_silences_playback_mixer_and_pre_arms_handset_mute_for_take_over() {
    let phone = Phone::new("calls-dsp-agent-mute", PATCHED_CARD, "b true\n");
    let before = phone.mixer();
    let mut bridge =
        DspCallBridge::with_binaries(phone.bin("amixer"), phone.bin("busctl"), phone.bin("pactl"));
    bridge.voice_socket = phone.socket.clone();

    bridge
        .start_bridge("9", CallAudioUse::KernelVoice)
        .expect("start kernel voice bridge");
    assert_eq!(phone.mixer()[PLAYBACK_MIXER], "on");
    assert_eq!(phone.mixer()[MIC_MUX], "ZERO");

    // Muting an active agent call silences MultiMedia4 uplink playback and keeps handset mic cut.
    bridge
        .set_audio_route("9", true, false)
        .expect("mute agent call");
    assert_eq!(
        phone.mixer()[PLAYBACK_MIXER],
        "off",
        "muting an active agent call must cut agent uplink playback at the DSP"
    );
    assert_eq!(phone.mixer()[MIC_MUX], "ZERO");

    // Unmuting restores agent uplink playback while keeping handset mic cut.
    bridge
        .set_audio_route("9", false, false)
        .expect("unmute agent call");
    assert_eq!(
        phone.mixer()[PLAYBACK_MIXER],
        "on",
        "unmuting an active agent call must restore agent uplink playback"
    );
    assert_eq!(phone.mixer()[MIC_MUX], "ZERO");

    // Muting again and taking over keeps the handset mic cut (pre-armed mute).
    bridge
        .set_audio_route("9", true, false)
        .expect("re-mute before take over");
    assert_eq!(phone.mixer()[PLAYBACK_MIXER], "off");
    bridge.hand_to_person("9").expect("take over while muted");
    assert_eq!(
        phone.mixer()[MIC_MUX],
        "ZERO",
        "take over after muting an agent call must keep the handset mic muted"
    );
    bridge.stop_bridge("9").expect("stop bridge");
    assert_eq!(phone.mixer(), before);
}

/// `aplay` in place of the sound card: every device plays into its own file, and a start is one line of `aplay.log`. The
/// chip behind it loses an output that two streams share with the first of them that closes, and refuses every stream
/// from then on (`chip.log`), as the OnePlus 6 did (row 2237).
const APLAY: &str = r#"#!/bin/bash
dir=$(dirname "$0")
echo "$2" >> "$dir/aplay.log"
[ -f "$dir/busy-$2" ] && { echo "aplay: audio open error: Device or resource busy" >&2; exit 1; }
for shared in "$dir"/shared-*; do
	[ -e "$shared" ] || continue
	kill -0 "${shared##*-}" 2>/dev/null || { echo "$2 refused" >> "$dir/chip.log"; exit 1; }
done
[ "$2" = hw:0,2 ] && [ -f "$dir/sink.open" ] && touch "$dir/shared-$$"
exec cat >> "$dir/heard-$2"
"#;

/// `pacat` in place of the sound server: a start is one line of `pacat.log`, and the server's own stream opens the card.
const PACAT: &str = r#"#!/bin/bash
dir=$(dirname "$0")
for arg in "$@"; do case $arg in --device=*) sink=${arg#--device=} ;; esac; done
echo "$sink" >> "$dir/pacat.log"
echo "$*" >> "$dir/pacat.args"
[ -f "$dir/busy-$sink" ] && { echo "Stream error: No such entity" >&2; exit 1; }
touch "$dir/sink.open"
exec cat >> "$dir/heard-$sink"
"#;

const EAR_SINK: &str = "alsa_output.platform-sound.Voice_Call__Earpiece__sink";
const SPEAKER_SINK: &str = "alsa_output.platform-sound.Voice_Call__Speaker__sink";

/// The card with the sound server's call sound, which the "Voice Call" verb sends to the ear.
fn card_with_person_output(earpiece: &'static str) -> Vec<(&'static str, &'static str)> {
    let mut controls = PATCHED_CARD.to_vec();
    controls.push((PERSON_EARPIECE, earpiece));
    controls.push((PERSON_SPEAKER, "off"));
    controls
}

fn agent_bridge(phone: &Phone) -> DspCallBridge {
    for (name, body) in [("aplay", APLAY), ("pacat", PACAT)] {
        let path = phone.dir.path().join(name);
        std::fs::write(&path, body).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let mut bridge =
        DspCallBridge::with_binaries(phone.bin("amixer"), phone.bin("busctl"), phone.bin("pactl"));
    bridge.voice_socket = phone.socket.clone();
    bridge.players = AlsaCallBridge::with_binaries("arecord", phone.bin("aplay"))
        .with_sound_server_player(phone.bin("pacat"));
    bridge
}

fn heard(phone: &Phone, device: &str) -> Vec<u8> {
    std::fs::read(phone.dir.path().join(format!("heard-{device}"))).unwrap_or_default()
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !done() {
        assert!(std::time::Instant::now() < deadline, "{what}");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

#[test]
fn row_1845_the_person_hears_the_agent_at_the_ear_and_on_the_speaker_until_they_take_over() {
    for earpiece in ["on", "off"] {
        let phone = Phone::new(
            "q6-person-hears",
            &card_with_person_output(earpiece),
            "b true\n",
        );
        std::fs::write(phone.dir.path().join("reset-mic"), "").unwrap();
        let before = phone.mixer();
        let bridge = agent_bridge(&phone);
        let handle = bridge.start_bridge("7", CallAudioUse::Person).unwrap();
        assert_eq!(
            phone.mixer()[PERSON_EARPIECE],
            earpiece,
            "a person's own call leaves the phone's call sound alone"
        );

        bridge
            .hand_over("7", CallAudioUse::KernelVoice, false)
            .unwrap();
        let person = bridge.open_person_output(&handle).expect("the ear");
        assert_eq!(phone.mixer()[PERSON_EARPIECE], "on");
        assert_eq!(phone.mixer()[PERSON_SPEAKER], "off");
        assert_eq!(phone.mixer()[MIC_MUX], "ZERO");
        person.write_16khz_pcm(&[1; 640]).unwrap();
        wait_until("the ear plays", || heard(&phone, EAR_SINK).len() == 640);

        // The loudspeaker: the same sound moves over, the microphone stays cut.
        bridge.set_audio_route("7", false, true).unwrap();
        assert_eq!(phone.mixer()[PERSON_EARPIECE], "off");
        assert_eq!(phone.mixer()[PERSON_SPEAKER], "on");
        assert_eq!(phone.mixer()[MIC_MUX], "ZERO");
        person.write_16khz_pcm(&[2; 640]).unwrap();
        wait_until("the loudspeaker plays", || {
            heard(&phone, SPEAKER_SINK).len() == 640
        });
        assert_eq!(
            phone.log("pacat.log"),
            [EAR_SINK, SPEAKER_SINK],
            "the player starts again on the new output"
        );

        // A muted agent stays audible to the person.
        bridge.set_audio_route("7", true, true).unwrap();
        assert_eq!(phone.mixer()[PLAYBACK_MIXER], "off");
        assert_eq!(phone.mixer()[PERSON_SPEAKER], "on");

        // Take over: the agent is off the phone's output before the microphone opens, and stays off.
        bridge.hand_over("7", CallAudioUse::Person, false).unwrap();
        assert_eq!(
            phone.mixer()[MIC_MUX],
            before[MIC_MUX],
            "a muted agent is not a muted microphone"
        );
        let writes = phone.log("cset.log");
        let last = |entry: &str| writes.iter().rposition(|line| line == entry).unwrap();
        assert!(last(&format!("{PERSON_SPEAKER}=off")) < last(&format!("{MIC_MUX}=DEC7")));
        person.write_16khz_pcm(&[3; 640]).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert_eq!(heard(&phone, SPEAKER_SINK).len(), 640);

        bridge.stop_bridge("7").unwrap();
        assert_eq!(phone.mixer(), before, "the call sound has its outputs back");
        assert_eq!(
            phone.log("chip.log"),
            [""; 0],
            "outputs change only while nothing has them open"
        );
    }
}

#[test]
fn row_1845_a_muted_microphone_is_no_muted_agent_and_is_muted_again_after_take_over() {
    let phone = Phone::new("q6-own-mutes", &card_with_person_output("on"), "b true\n");
    let before = phone.mixer();
    let bridge = agent_bridge(&phone);
    bridge.start_bridge("7", CallAudioUse::Person).unwrap();
    bridge.set_audio_route("7", true, false).unwrap();

    bridge
        .hand_over("7", CallAudioUse::KernelVoice, false)
        .unwrap();
    assert_eq!(
        phone.mixer()[PLAYBACK_MIXER],
        "on",
        "the caller hears the agent"
    );
    assert_eq!(phone.mixer()[MIC_MUX], "ZERO");

    let writes = phone.log("cset.log").len();
    bridge.hand_over("7", CallAudioUse::Person, true).unwrap();
    assert_eq!(phone.mixer()[MIC_MUX], "ZERO");
    assert!(
        !phone.log("cset.log")[writes..].contains(&format!("{MIC_MUX}=DEC7")),
        "a muted microphone never opens on the way back"
    );
    bridge.stop_bridge("7").unwrap();
    assert_eq!(phone.mixer(), before);
}

#[test]
fn row_1845_a_phone_output_that_fails_leaves_the_call_alone_and_is_not_started_in_a_loop() {
    let phone = Phone::new("q6-person-busy", &card_with_person_output("on"), "b true\n");
    std::fs::write(phone.dir.path().join(format!("busy-{EAR_SINK}")), "").unwrap();
    let bridge = agent_bridge(&phone);
    let handle = bridge.start_bridge("7", CallAudioUse::KernelVoice).unwrap();
    let person = bridge.open_person_output(&handle).unwrap();
    let started = std::time::Instant::now();
    while started.elapsed() < std::time::Duration::from_millis(600) {
        person.write_16khz_pcm(&[1; 640]).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let starts = phone.log("pacat.log").len();
    assert!((1..=3).contains(&starts), "{starts} starts in 600 ms");
    bridge.stop_bridge("7").unwrap();

    // A sound driver without the front end: no output, the call goes on.
    let stock = Phone::new("q6-person-none", PATCHED_CARD, "b true\n");
    let before = stock.mixer();
    let bridge = agent_bridge(&stock);
    let handle = bridge.start_bridge("8", CallAudioUse::KernelVoice).unwrap();
    assert!(bridge.open_person_output(&handle).is_none());
    bridge.set_audio_route("8", false, true).unwrap();
    bridge.stop_bridge("8").unwrap();
    assert_eq!(stock.mixer(), before);
}

/// The agent cannot have the call's sound: the person keeps the call with their microphone as it was, and muting and
/// unmuting it goes on working (row 1845).
#[test]
fn row_1845_a_refused_hand_over_gives_the_person_their_microphone_back() {
    for muted in [true, false] {
        let phone = Phone::new(
            "q6-hand-over-refused",
            &card_with_person_output("on"),
            "b true\n",
        );
        let before = phone.mixer();
        let bridge = agent_bridge(&phone);
        bridge.start_bridge("7", CallAudioUse::Person).unwrap();
        bridge.set_audio_route("7", muted, false).unwrap();
        let fails = phone.dir.path().join("fail-cset");
        std::fs::write(&fails, format!("{PLAYBACK_MIXER}=on\n")).unwrap();

        assert!(bridge
            .hand_over("7", CallAudioUse::KernelVoice, false)
            .is_err());
        let microphone = |muted: bool| {
            if muted {
                "ZERO"
            } else {
                before[MIC_MUX].as_str()
            }
        };
        assert_eq!(phone.mixer()[MIC_MUX], microphone(muted), "muted {muted}");
        assert_eq!(bridge.audio_route("7").unwrap().muted, muted);
        for muted in [false, true, false] {
            bridge.set_audio_route("7", muted, false).unwrap();
            assert_eq!(phone.mixer()[MIC_MUX], microphone(muted));
        }

        std::fs::remove_file(fails).unwrap();
        bridge
            .hand_over("7", CallAudioUse::KernelVoice, false)
            .expect("the next press works");
        assert_eq!(phone.mixer()[MIC_MUX], "ZERO");
        assert_eq!(phone.mixer()[PLAYBACK_MIXER], "on");
        bridge.stop_bridge("7").unwrap();
        assert_eq!(phone.mixer(), before);
    }
}

/// The person takes the call over while the agent's voice still opens: nothing of the agent opens on the phone.
#[test]
fn row_1845_no_agent_sound_opens_on_a_call_the_person_has_taken_over() {
    let phone = Phone::new(
        "q6-person-took-over",
        &card_with_person_output("on"),
        "b true\n",
    );
    let before = phone.mixer();
    let bridge = agent_bridge(&phone);
    let handle = bridge.start_bridge("7", CallAudioUse::KernelVoice).unwrap();
    bridge.hand_over("7", CallAudioUse::Person, false).unwrap();
    assert!(bridge.open_person_output(&handle).is_none());
    assert_eq!(phone.log("pacat.log"), [""; 0]);
    bridge.stop_bridge("7").unwrap();
    assert_eq!(phone.mixer(), before);
}

/// Between two replies the person's player closes; the next reply starts it again at once and loses nothing.
#[test]
fn row_1845_the_persons_player_closes_between_two_replies() {
    let phone = Phone::new(
        "q6-person-turns",
        &card_with_person_output("on"),
        "b true\n",
    );
    let bridge = agent_bridge(&phone);
    let handle = bridge.start_bridge("7", CallAudioUse::KernelVoice).unwrap();
    let person = bridge.open_person_output(&handle).unwrap();
    for reply in 1..=3 {
        for _ in 0..2 {
            person.write_16khz_pcm(&[1; 640]).unwrap();
        }
        person.finish_turn_playback().unwrap();
        wait_until("the reply plays whole", || {
            heard(&phone, EAR_SINK).len() == reply * 1280
        });
        assert_eq!(phone.log("pacat.log").len(), reply, "one player per reply");
    }
    bridge.stop_bridge("7").unwrap();
}

/// A reply can end before its player runs, as after a change between ear and loudspeaker on a busy phone. The player of
/// the next reply is then no player that starts too soon: the person hears every reply whole (row 2238).
#[test]
fn row_2238_a_player_that_starts_at_the_end_of_a_reply_costs_the_person_nothing() {
    let phone = Phone::new("q6-person-tail", &card_with_person_output("on"), "b true\n");
    let bridge = agent_bridge(&phone);
    let handle = bridge.start_bridge("7", CallAudioUse::KernelVoice).unwrap();
    let person = bridge.open_person_output(&handle).unwrap();
    let mut said = 0;
    for frames in [1, 5, 1, 5, 1, 5] {
        for _ in 0..frames {
            person.write_16khz_pcm(&[1; 640]).unwrap();
            said += 640;
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        person.finish_turn_playback().unwrap();
        wait_until("the person hears the reply whole", || {
            heard(&phone, EAR_SINK).len() == said
        });
    }
    assert_eq!(phone.log("pacat.log").len(), 6, "one player per reply");
    bridge.stop_bridge("7").unwrap();
}

/// Row 2237: the phone's own call sound is open on the ear, and the caller interrupts the agent again and again. The chip
/// refuses nothing: every reply reaches the caller and the ear.
#[test]
fn row_2237_interruptions_beside_the_phones_own_call_sound_silence_nobody() {
    let phone = Phone::new("q6-interrupted", &card_with_person_output("on"), "b true\n");
    std::fs::write(phone.dir.path().join("sink.open"), "").unwrap();
    let before = phone.mixer();
    let bridge = agent_bridge(&phone);
    let handle = bridge.start_bridge("7", CallAudioUse::KernelVoice).unwrap();
    let line = bridge.players.open_sink(&handle).unwrap();
    let person = bridge.open_person_output(&handle).unwrap();
    for reply in 1..=6 {
        for _ in 0..2 {
            line.write_16khz_pcm(&[1; 640]).unwrap();
            person.write_16khz_pcm(&[1; 640]).unwrap();
        }
        wait_until("the caller hears the reply", || {
            heard(&phone, CALL_PLAYBACK_PCM).len() == reply * 1280
        });
        wait_until("the ear hears the reply", || {
            heard(&phone, EAR_SINK).len() == reply * 1280
        });
        line.stop_playback().unwrap();
        person.stop_playback().unwrap();
    }
    drop(line);
    bridge.stop_bridge("7").unwrap();
    assert_eq!(phone.log("chip.log"), [""; 0]);
    assert!(
        phone
            .log("aplay.log")
            .iter()
            .all(|device| device == CALL_PLAYBACK_PCM),
        "the kernel opens the caller's output of the card and no other"
    );
    assert!(
        !phone
            .log("pactl.log")
            .iter()
            .any(|line| line.starts_with("suspend-sink")),
        "the ear needs no pause of the phone's own sound"
    );
    assert_eq!(phone.mixer(), before);
}

/// The loudspeaker needs another output of the card. It changes only once the sound server has let go of the card, read
/// back; a server that does not costs the person the agent's sound and nobody else anything. The pause always ends.
#[test]
fn row_2237_the_output_changes_only_after_the_sound_server_let_go_of_it() {
    for stays_open in [false, true] {
        let phone = Phone::new("q6-let-go", &card_with_person_output("on"), "b true\n");
        let bridge = agent_bridge(&phone);
        let handle = bridge.start_bridge("7", CallAudioUse::KernelVoice).unwrap();
        let person = bridge.open_person_output(&handle).unwrap();
        person.write_16khz_pcm(&[1; 640]).unwrap();
        wait_until("the ear plays", || heard(&phone, EAR_SINK).len() == 640);
        if stays_open {
            std::fs::write(phone.dir.path().join("sink-stays-open"), "").unwrap();
        }
        bridge.set_audio_route("7", false, true).unwrap();
        person.write_16khz_pcm(&[2; 640]).unwrap();
        if stays_open {
            std::thread::sleep(std::time::Duration::from_millis(50));
            assert_eq!(phone.mixer()[PERSON_SPEAKER], "off");
            assert_eq!(phone.log("pacat.log"), [EAR_SINK]);
        } else {
            wait_until("the loudspeaker plays", || {
                heard(&phone, SPEAKER_SINK).len() == 640
            });
        }
        assert_eq!(phone.log("chip.log"), [""; 0]);
        let paused: Vec<String> = phone
            .log("pactl.log")
            .into_iter()
            .filter(|line| line.starts_with("suspend-sink"))
            .collect();
        assert_eq!(
            paused,
            [
                format!("suspend-sink {SPEAKER_SINK} 1"),
                format!("suspend-sink {SPEAKER_SINK} 0")
            ]
        );
        bridge.stop_bridge("7").unwrap();
    }
}

/// The sound driver can hold a closing stream for seconds while the sound server already answers. The agent's voice waits
/// for it and then plays on the loudspeaker.
#[test]
fn row_2238_the_agent_waits_for_an_output_that_closes_late() {
    let phone = Phone::new("q6-late", &card_with_person_output("on"), "b true\n");
    let bridge = agent_bridge(&phone);
    let handle = bridge.start_bridge("7", CallAudioUse::KernelVoice).unwrap();
    let person = bridge.open_person_output(&handle).unwrap();
    person.write_16khz_pcm(&[1; 640]).unwrap();
    wait_until("the ear plays", || heard(&phone, EAR_SINK).len() == 640);
    std::fs::write(phone.dir.path().join("sink-closes-late"), "").unwrap();
    bridge.set_audio_route("7", false, true).unwrap();
    assert_eq!(phone.mixer()[PERSON_SPEAKER], "on");
    person.write_16khz_pcm(&[2; 640]).unwrap();
    wait_until("the loudspeaker plays", || {
        heard(&phone, SPEAKER_SINK).len() == 640
    });
    assert_eq!(phone.log("chip.log"), [""; 0]);
    bridge.stop_bridge("7").unwrap();
}

/// The phone's volume keys set the codec and the sink. The agent passes both and the caller only the codec, so the
/// sink's part is taken out of the agent's stream (real PipeWire 1.4.2: 30 % of the sink becomes a factor of 1.000).
#[test]
fn row_2237_the_agent_at_the_ear_is_as_loud_as_the_calls_volume() {
    for (sink, stream) in [
        (19_661, Some(218_451)),
        (65_536, None),
        (0, None),
        (1_000, Some(655_360)),
    ] {
        let phone = Phone::new("q6-ear-loud", &card_with_person_output("on"), "b true\n");
        std::fs::write(phone.dir.path().join("sink.volume"), sink.to_string()).unwrap();
        let bridge = agent_bridge(&phone);
        let handle = bridge.start_bridge("7", CallAudioUse::KernelVoice).unwrap();
        let person = bridge.open_person_output(&handle).unwrap();
        person.write_16khz_pcm(&[1; 640]).unwrap();
        wait_until("the ear plays", || heard(&phone, EAR_SINK).len() == 640);
        let started = phone.log("pacat.args").remove(0);
        let given = started
            .split_whitespace()
            .find_map(|word| word.strip_prefix("--volume=")?.parse::<u64>().ok());
        assert_eq!(given, stream, "sink at {sink}: {started}");
        bridge.stop_bridge("7").unwrap();
    }
}

/// Without a call sink the agent's voice would come out of the sound server's other output, the loudspeaker.
#[test]
fn row_2237_without_a_call_sink_the_agent_is_heard_by_the_caller_only() {
    let phone = Phone::new("q6-no-sink", &card_with_person_output("on"), "b true\n");
    std::fs::write(phone.dir.path().join("no-call-sink"), "").unwrap();
    let before = phone.mixer();
    let bridge = agent_bridge(&phone);
    let handle = bridge.start_bridge("7", CallAudioUse::KernelVoice).unwrap();
    let line = bridge.players.open_sink(&handle).unwrap();
    let person = bridge.open_person_output(&handle).unwrap();
    line.write_16khz_pcm(&[1; 640]).unwrap();
    person.write_16khz_pcm(&[1; 640]).unwrap();
    wait_until("the caller hears the agent", || {
        heard(&phone, CALL_PLAYBACK_PCM).len() == 640
    });
    drop(line);
    bridge.stop_bridge("7").unwrap();
    assert_eq!(phone.log("pacat.log"), [""; 0]);
    assert_eq!(phone.mixer(), before);
}

/// A chip that refuses the caller's side for good is a failure within seconds, after a few tries with rests between
/// them, and never a call that counts words nobody hears. A chip that is well again after the first try costs a moment.
#[test]
fn row_2237_a_refused_line_is_a_failure_and_a_short_refusal_is_not() {
    for well_again in [false, true] {
        let phone = Phone::new("q6-line-refused", PATCHED_CARD, "b true\n");
        let busy = phone.dir.path().join(format!("busy-{CALL_PLAYBACK_PCM}"));
        std::fs::write(&busy, "").unwrap();
        let bridge = agent_bridge(&phone);
        let handle = bridge.start_bridge("7", CallAudioUse::KernelVoice).unwrap();
        let line = bridge.players.open_sink(&handle).unwrap();
        let started = std::time::Instant::now();
        let mut failed = false;
        while !failed && started.elapsed() < std::time::Duration::from_secs(5) {
            failed = line.write_16khz_pcm(&[1; 640]).is_err();
            if well_again && phone.log("aplay.log").len() == 1 {
                let _ = std::fs::remove_file(&busy);
            }
            if heard(&phone, CALL_PLAYBACK_PCM).len() >= 6400 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(failed, !well_again);
        let starts = phone.log("aplay.log").len();
        assert_eq!(starts, if well_again { 2 } else { 3 });
        drop(line);
        bridge.stop_bridge("7").unwrap();
    }
}

/// One word per reply, with a pause after it: the kernel looks at a player only long after it gave up. That is still no
/// player that played, also when each reply is let finish. A reply that was heard in between counts.
#[test]
fn row_2237_short_replies_do_not_hide_a_refused_line() {
    let replies = |name: &str, finish: bool, pause_ms: u64, heard_at: &[usize], count: usize| {
        let phone = Phone::new(name, PATCHED_CARD, "b true\n");
        let busy = phone.dir.path().join(format!("busy-{CALL_PLAYBACK_PCM}"));
        let bridge = agent_bridge(&phone);
        let handle = bridge.start_bridge("7", CallAudioUse::KernelVoice).unwrap();
        let line = bridge.players.open_sink(&handle).unwrap();
        let failed = (0..count).any(|reply| {
            if heard_at.contains(&reply) {
                std::fs::remove_file(&busy).unwrap();
            } else {
                std::fs::write(&busy, "").unwrap();
            }
            let refused = line.write_16khz_pcm(&[1; 640]).is_err();
            if finish {
                line.finish_turn_playback().unwrap();
            }
            std::thread::sleep(std::time::Duration::from_millis(pause_ms));
            refused
        });
        drop(line);
        bridge.stop_bridge("7").unwrap();
        failed
    };
    std::thread::scope(|scope| {
        let left_open = scope.spawn(|| replies("q6-line-left-open", false, 1_100, &[], 7));
        let finished = scope.spawn(|| replies("q6-line-finished", true, 700, &[], 4));
        let between = scope.spawn(|| replies("q6-line-between", true, 700, &[2, 5], 6));
        assert!(left_open.join().unwrap(), "the line stays open");
        assert!(finished.join().unwrap(), "each reply is let finish");
        assert!(!between.join().unwrap(), "heard after two refusals");
    });
}

/// A player that gives up while the kernel writes to it breaks the pipe. That is one lost player like any other.
#[test]
fn row_2237_a_pipe_that_breaks_once_does_not_end_the_call() {
    let phone = Phone::new("q6-line-pipe", PATCHED_CARD, "b true\n");
    let bridge = agent_bridge(&phone);
    let gives_up = "#!/bin/bash\ndir=$(dirname \"$0\")\necho \"$2\" >> \"$dir/aplay.log\"\n\
        [ \"$(wc -l < \"$dir/aplay.log\")\" -gt 1 ] || { exec 0<&-; sleep 0.5; exit 1; }\n\
        exec cat >> \"$dir/heard-$2\"\n";
    std::fs::write(phone.dir.path().join("aplay"), gives_up).unwrap();
    let handle = bridge.start_bridge("7", CallAudioUse::KernelVoice).unwrap();
    let line = bridge.players.open_sink(&handle).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while heard(&phone, CALL_PLAYBACK_PCM).len() < 6400 {
        assert!(
            std::time::Instant::now() < deadline,
            "the line stays silent"
        );
        line.write_16khz_pcm(&[1; 640]).expect("one lost player");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(phone.log("aplay.log").len(), 2);
    drop(line);
    bridge.stop_bridge("7").unwrap();
}

/// The modem of [`MockModemBackend`], writing what it does with a call into the log of the sound card's switches, so that
/// both stand in one order.
struct ModemOnTheCardsLog {
    inner: Arc<MockModemBackend>,
    log: std::path::PathBuf,
    accept: Accept,
    /// The phone service answers nothing, whatever it is asked.
    silent: std::sync::atomic::AtomicBool,
    /// The modem itself can be told to reject a call, past the phone service (a Qualcomm phone).
    direct_reject: std::sync::atomic::AtomicBool,
}

/// What becomes of "accept".
#[derive(Clone, Copy, PartialEq)]
enum Accept {
    Taken,
    /// The modem refuses; the call rings on.
    Refused,
    /// The modem connects the call and the answer gets lost.
    AnswerLost,
    /// As before, and from then on the phone service is silent.
    ThenSilent,
    /// The wait for the answer ends first; the modem connects the call right after the next look at it.
    ComesLate,
}

const ASKED: &str = "modem: asked to accept";
const ACCEPTED: &str = "modem: accepted";
const ENDED: &str = "modem: ended";

impl ModemOnTheCardsLog {
    fn reachable(&self) -> Result<(), DaemonError> {
        if self.silent.load(Ordering::SeqCst) {
            return Err(super::refuse(
                "calls_modem_unavailable",
                "Phone service is unavailable.",
                true,
            ));
        }
        Ok(())
    }

    fn write(log: &Path, line: &str) {
        use std::io::Write as _;
        writeln!(
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(log)
                .unwrap(),
            "{line}"
        )
        .unwrap();
    }
}

impl ModemBackend for ModemOnTheCardsLog {
    fn list_modems(&self) -> ModemFuture<'_, Vec<ModemInfo>> {
        self.inner.list_modems()
    }
    fn list_calls(&self, modem_id: &str) -> ModemFuture<'_, Vec<ModemCall>> {
        let modem_id = modem_id.to_string();
        Box::pin(async move {
            let mut seen = Vec::new();
            for call_id in self.list_call_ids(&modem_id).await? {
                seen.push(self.read_call(&modem_id, &call_id).await?);
            }
            Ok(seen)
        })
    }
    fn list_call_ids(&self, modem_id: &str) -> ModemFuture<'_, Vec<String>> {
        let modem_id = modem_id.to_string();
        Box::pin(async move {
            self.reachable()?;
            self.inner.list_call_ids(&modem_id).await
        })
    }
    fn try_network_reject_incoming(
        &self,
        modem_id: &str,
        call_id: &str,
        _number: Option<&str>,
        _deadline: std::time::Instant,
        _retry_delays: &'static [std::time::Duration],
    ) -> ModemFuture<'_, Option<Result<(), DaemonError>>> {
        let (modem_id, call_id) = (modem_id.to_string(), call_id.to_string());
        Box::pin(async move {
            if !self.direct_reject.load(Ordering::SeqCst) {
                return Ok(None);
            }
            self.inner.hangup_call(&modem_id, &call_id).await?;
            Self::write(&self.log, ENDED);
            Ok(Some(Ok(())))
        })
    }
    fn read_call(&self, modem_id: &str, call_id: &str) -> ModemFuture<'_, ModemCall> {
        let (modem_id, call_id) = (modem_id.to_string(), call_id.to_string());
        Box::pin(async move {
            self.reachable()?;
            let seen = self.inner.read_call(&modem_id, &call_id).await?;
            if self.accept == Accept::ComesLate && seen.state == ModemCallState::RingingIn {
                Self::write(&self.log, ACCEPTED);
                self.inner.accept_call(&modem_id, &call_id).await?;
            }
            Ok(seen)
        })
    }
    fn delete_call(&self, modem_id: &str, call_id: &str) -> ModemFuture<'_, ()> {
        self.inner.delete_call(modem_id, call_id)
    }
    fn create_and_start_call(&self, modem_id: &str, number: &str) -> ModemFuture<'_, ModemCall> {
        self.inner.create_and_start_call(modem_id, number)
    }
    fn accept_call(&self, modem_id: &str, call_id: &str) -> ModemFuture<'_, ModemCall> {
        let (modem_id, call_id) = (modem_id.to_string(), call_id.to_string());
        Box::pin(async move {
            Self::write(&self.log, ASKED);
            let code = match self.accept {
                Accept::Refused => "calls_modem_command_failed",
                Accept::ComesLate => "calls_modem_unavailable",
                Accept::Taken | Accept::AnswerLost | Accept::ThenSilent => {
                    let call = self.inner.accept_call(&modem_id, &call_id).await?;
                    Self::write(&self.log, ACCEPTED);
                    if self.accept == Accept::Taken {
                        return Ok(call);
                    }
                    self.silent
                        .store(self.accept == Accept::ThenSilent, Ordering::SeqCst);
                    "calls_modem_unavailable"
                }
            };
            Err(super::refuse(code, "accept did not go through", true))
        })
    }
    fn hangup_call(&self, modem_id: &str, call_id: &str) -> ModemFuture<'_, ()> {
        let (modem_id, call_id) = (modem_id.to_string(), call_id.to_string());
        Box::pin(async move {
            self.reachable()?;
            self.inner.hangup_call(&modem_id, &call_id).await?;
            Self::write(&self.log, ENDED);
            Ok(())
        })
    }
    fn send_dtmf(&self, modem_id: &str, call_id: &str, tones: &str) -> ModemFuture<'_, ()> {
        self.inner.send_dtmf(modem_id, call_id, tones)
    }
}

impl Phone {
    /// A phone whose "Voice Call" sound profile puts the microphone on the line, as the OnePlus 6's does.
    fn with_live_profile(name: &str) -> Self {
        let phone = Self::new(name, PATCHED_CARD, "b true\n");
        std::fs::write(phone.dir.path().join("verb-opens-microphone"), "").unwrap();
        phone
    }

    fn service_on_one_log(
        &self,
        accept: Accept,
    ) -> (
        Arc<CallService>,
        Arc<MockModemBackend>,
        Arc<ModemOnTheCardsLog>,
    ) {
        self.service_trying_again(accept, UNACCEPTED_RETRY_DELAYS)
    }

    fn service_trying_again(
        &self,
        accept: Accept,
        retry_delays: &'static [std::time::Duration],
    ) -> (
        Arc<CallService>,
        Arc<MockModemBackend>,
        Arc<ModemOnTheCardsLog>,
    ) {
        let inner = Arc::new(MockModemBackend::new());
        let backend = Arc::new(ModemOnTheCardsLog {
            inner: Arc::clone(&inner),
            log: self.dir.path().join("cset.log"),
            accept,
            silent: Default::default(),
            direct_reject: Default::default(),
        });
        let mut bridge =
            DspCallBridge::with_binaries(self.bin("amixer"), self.bin("busctl"), self.bin("pactl"));
        bridge.voice_socket = None;
        let state = self.dir.path().join("state");
        std::fs::create_dir_all(&state).unwrap();
        let mut service = CallService::build(
            state,
            Arc::clone(&backend) as Arc<dyn ModemBackend>,
            Arc::new(bridge),
        );
        service.unaccepted_retry_delays = retry_delays;
        (service.into_arc(), inner, backend)
    }

    /// For each time the modem was asked to accept a call: whether the microphone was on.
    fn microphone_when_asked(&self) -> Vec<bool> {
        let switch = format!("{MIC_MUX}=");
        let (mut on, mut asked) = (true, Vec::new());
        for line in self.log("cset.log") {
            match line.strip_prefix(&switch) {
                Some("ZERO") => on = false,
                Some("cut ignored") => {}
                Some(_) => on = true,
                None if line == ASKED => asked.push(on),
                None => {}
            }
        }
        asked
    }

    /// The moments from accepting to the end at which the microphone was on the line, each with what put it there.
    fn microphone_on_the_line(&self) -> Vec<String> {
        let switch = format!("{MIC_MUX}=");
        let (mut on, mut connected, mut moments) = (true, false, Vec::new());
        for line in self.log("cset.log") {
            match line.as_str() {
                ACCEPTED => connected = true,
                ENDED => connected = false,
                _ => match line.strip_prefix(&switch) {
                    Some("ZERO") => on = false,
                    Some("cut ignored") | None => {}
                    Some(_) => on = true,
                },
            }
            if on && connected {
                moments.push(line);
            }
        }
        moments
    }
}

#[tokio::test]
async fn row_1904_the_microphone_is_never_on_the_line_when_the_agent_answers() {
    let phone = Phone::with_live_profile("calls-1904-answer");
    let (service, modem, _) = phone.service_on_one_log(Accept::Taken);
    let before = phone.mixer();
    let call = modem.simulate_incoming_call("0", "+14155550101").unwrap();

    service
        .answer_call("0", &call.id, CallAudioUse::KernelVoice)
        .await
        .expect("answer");
    // The person changes the agent's part on the way: Mute, Speaker, and back.
    for (muted, speaker) in [(true, false), (true, true), (false, true), (false, false)] {
        service
            .bridge
            .set_audio_route(&call.id, muted, speaker)
            .expect("route");
    }
    assert_eq!(phone.mixer()[MIC_MUX], "ZERO");
    service.hangup_call("0", &call.id).await.expect("hang up");

    assert!(phone.log("cset.log").iter().any(|line| line == ACCEPTED));
    assert_eq!(phone.microphone_on_the_line(), Vec::<String>::new());
    assert_eq!(phone.mixer(), before, "given back after the end");
}

#[tokio::test]
async fn row_1904_a_microphone_that_stays_on_leaves_the_call_ringing() {
    let phone = Phone::with_live_profile("calls-1904-stays-on");
    std::fs::write(phone.dir.path().join("ignore-cut"), "").unwrap();
    let (service, modem, _) = phone.service_on_one_log(Accept::Taken);
    let before = phone.mixer();
    let call = modem.simulate_incoming_call("0", "+14155550101").unwrap();

    let error = service
        .answer_call("0", &call.id, CallAudioUse::KernelVoice)
        .await
        .expect_err("the caller would hear the room");

    assert_eq!(error_code(&error), MICROPHONE_STAYED_ON);
    assert!(!phone.log("cset.log").iter().any(|line| line == ACCEPTED));
    assert_eq!(
        modem.get_call("0", &call.id).unwrap().state,
        ModemCallState::RingingIn
    );
    assert_eq!(phone.mixer(), before);
    assert_eq!(
        phone.log("busctl.log"),
        vec![select_mode(1), select_mode(0)],
        "the phone is out of call mode, so it rings on"
    );
    assert!(service.active_calls().is_empty());

    // The person can still take it themselves.
    service
        .answer_call("0", &call.id, CallAudioUse::Person)
        .await
        .expect("the person answers");
    service.audio_settled().await;
    assert_eq!(phone.mixer()[MIC_MUX], "DEC7");
}

#[tokio::test]
async fn row_1904_a_lost_accept_ends_the_call_before_the_microphone_comes_back() {
    let phone = Phone::with_live_profile("calls-1904-lost-accept");
    let (service, modem, _) = phone.service_on_one_log(Accept::AnswerLost);
    let before = phone.mixer();
    let call = modem.simulate_incoming_call("0", "+14155550101").unwrap();

    service
        .answer_call("0", &call.id, CallAudioUse::KernelVoice)
        .await
        .expect_err("no answer from the modem");

    assert_eq!(
        modem.get_call("0", &call.id).unwrap().state,
        ModemCallState::Terminated
    );
    assert_eq!(phone.microphone_on_the_line(), Vec::<String>::new());
    assert_eq!(phone.mixer(), before);
}

#[tokio::test]
async fn row_1904_a_refused_accept_leaves_the_call_ringing_with_the_sound_given_back() {
    let phone = Phone::with_live_profile("calls-1904-refused-accept");
    let (service, modem, _) = phone.service_on_one_log(Accept::Refused);
    let before = phone.mixer();
    let call = modem.simulate_incoming_call("0", "+14155550101").unwrap();

    service
        .answer_call("0", &call.id, CallAudioUse::KernelVoice)
        .await
        .expect_err("refused");

    assert_eq!(
        modem.get_call("0", &call.id).unwrap().state,
        ModemCallState::RingingIn
    );
    assert_eq!(phone.mixer(), before);
    assert_eq!(
        phone.log("busctl.log"),
        vec![select_mode(1), select_mode(0)]
    );
}

/// The modem refuses a tap that came too early and lists the call again (row 1794): the microphone is off at both tries,
/// and Mute and Hang up reach the audio of the call that was accepted.
#[tokio::test]
async fn row_1904_the_microphone_is_off_at_the_second_try_too() {
    let phone = Phone::with_live_profile("calls-1904-second-try");
    let (service, modem, _) = phone.service_on_one_log(Accept::Taken);
    let before = phone.mixer();
    let (call_id, first) = ring_known(&service, &modem).await;
    modem.refuse_accepts([listed_again()]);

    let mut tracked = service.begin_answer(&call_id).unwrap();
    let (accepted, bridge) = service
        .answer_ringing(&call_id, &mut tracked, CallAudioUse::KernelVoice)
        .await
        .expect("the second try");

    assert_ne!(accepted.id, first);
    assert_eq!(modem.accept_history(), [first, accepted.id.clone()]);
    assert_eq!(bridge.unwrap().call_id, accepted.id);
    assert_eq!(phone.microphone_when_asked(), [false, false]);
    service
        .bridge
        .set_audio_route(&accepted.id, true, false)
        .expect("Mute reaches the call");
    service
        .hangup_call("0", &accepted.id)
        .await
        .expect("hang up");
    assert_eq!(phone.microphone_on_the_line(), Vec::<String>::new());
    assert_eq!(phone.mixer(), before, "given back after the end");
}

/// Refused twice and listed once more: the call rings on, and its sound is given back.
#[tokio::test]
async fn row_1904_a_call_refused_twice_rings_on_with_the_sound_given_back() {
    let phone = Phone::with_live_profile("calls-1904-refused-twice");
    let (service, modem, _) = phone.service_on_one_log(Accept::Taken);
    let before = phone.mixer();
    let (call_id, _) = ring_known(&service, &modem).await;
    modem.refuse_accepts([listed_again(), listed_again()]);

    let mut tracked = service.begin_answer(&call_id).unwrap();
    service
        .answer_ringing(&call_id, &mut tracked, CallAudioUse::KernelVoice)
        .await
        .expect_err("no third try");

    assert_eq!(phone.microphone_when_asked(), [false, false]);
    assert_eq!(phone.mixer(), before);
    assert_eq!(
        modem.get_call("0", &tracked.modem_call_id).unwrap().state,
        ModemCallState::RingingIn
    );
    assert!(service.active_calls().is_empty());
}

async fn ring_known(service: &CallService, modem: &MockModemBackend) -> (String, String) {
    service.watch_modem().await;
    let call = modem.simulate_incoming_call("0", "+14155550101").unwrap();
    let changed = service.reconcile(12 * 60).await.unwrap();
    assert_eq!(changed.len(), 1, "{changed:?}");
    (changed[0].call_id.clone(), call.id)
}

fn listed_again() -> super::modem::AcceptRefusal {
    super::modem::AcceptRefusal {
        ends_entry: true,
        lists: vec!["+14155550101".to_string()],
    }
}

/// The wait for "accept" ends while the modem still works on it: a call that rings now may be connected in a moment.
#[tokio::test]
async fn row_1904_a_call_that_may_still_be_accepted_is_ended_first() {
    let phone = Phone::with_live_profile("calls-1904-late-accept");
    let (service, modem, _) = phone.service_on_one_log(Accept::ComesLate);
    let before = phone.mixer();
    let call = modem.simulate_incoming_call("0", "+14155550101").unwrap();

    service
        .answer_call("0", &call.id, CallAudioUse::KernelVoice)
        .await
        .expect_err("no answer in time");

    assert_eq!(phone.microphone_on_the_line(), Vec::<String>::new());
    assert_eq!(
        modem.get_call("0", &call.id).unwrap().state,
        ModemCallState::Terminated
    );
    assert_eq!(phone.mixer(), before);
    assert!(service.active_calls().is_empty());
}

/// The phone service falls silent with the call connected: nothing says that it ended, so the microphone stays off.
/// The phone tries again by itself, without a signal of the modem, and gives the microphone back after the end.
#[tokio::test]
async fn row_1904_the_microphone_stays_off_while_the_end_of_the_call_is_not_known() {
    let phone = Phone::with_live_profile("calls-1904-silent-service");
    let (service, modem, backend) = phone.service_on_one_log(Accept::ThenSilent);
    let before = phone.mixer();
    let call = answered_into_silence(&phone, &service, &modem).await;
    assert!(service.active_calls()[0].unaccepted);
    let error = service
        .answer_call("0", &call.id, CallAudioUse::Person)
        .await
        .expect_err("the call is being ended");
    assert_eq!(error_code(&error), "call_ending");

    backend.silent.store(false, Ordering::SeqCst);
    for _ in 0..300 {
        if service.open_calls().is_empty() && service.active_calls().is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(service.open_calls().is_empty(), "ended by the phone itself");
    assert!(service.active_calls().is_empty());
    service.audio_settled().await;

    assert_eq!(
        modem.get_call("0", &call.id).unwrap().state,
        ModemCallState::Terminated
    );
    assert_eq!(phone.microphone_on_the_line(), Vec::<String>::new());
    assert_eq!(phone.mixer(), before, "given back after the end");
    assert_eq!(service.take_unpublished().len(), 1, "stored and shown");
}

/// Far longer than a test: here only the person ends the call.
const NOT_BY_ITSELF: &[std::time::Duration] = &[std::time::Duration::from_secs(600)];

/// A ringing call the agent took while the phone service fell silent.
async fn answered_into_silence(
    phone: &Phone,
    service: &Arc<CallService>,
    modem: &MockModemBackend,
) -> ModemCall {
    service.watch_modem().await;
    let call = modem.simulate_incoming_call("0", "+14155550101").unwrap();
    service.reconcile(0).await.expect("the call rings");
    service
        .answer_call("0", &call.id, CallAudioUse::KernelVoice)
        .await
        .expect_err("the phone service is silent");
    assert_eq!(phone.mixer()[MIC_MUX], "ZERO");
    call
}

/// Decline goes past the silent phone service to the modem: the call is over, so its audio is too.
#[tokio::test]
async fn row_1904_declining_a_call_that_is_being_ended_gives_the_microphone_back() {
    let phone = Phone::with_live_profile("calls-1904-decline");
    let (service, modem, backend) = phone.service_trying_again(Accept::ThenSilent, NOT_BY_ITSELF);
    let before = phone.mixer();
    answered_into_silence(&phone, &service, &modem).await;
    let open = service.open_calls().remove(0);

    backend.direct_reject.store(true, Ordering::SeqCst);
    let declined = service
        .decline(&open.call_id, person())
        .await
        .expect("the modem rejects the call itself");
    assert_eq!(
        declined.state,
        crate::local::CallState::Ended {
            reason: crate::local::CallEndReason::Declined
        }
    );
    service.audio_settled().await;
    assert!(service.active_calls().is_empty());
    assert_eq!(phone.microphone_on_the_line(), Vec::<String>::new());
    assert_eq!(phone.mixer(), before);

    // The next call gets its audio.
    let next = modem.simulate_incoming_call("0", "+14155550102").unwrap();
    // The stand-in loses this answer too: the audio was set up before it, and is given back after the end.
    let error = service
        .answer_call("0", &next.id, CallAudioUse::KernelVoice)
        .await
        .expect_err("the answer is lost");
    assert_eq!(error_code(&error), "calls_modem_unavailable");
    assert_eq!(
        phone.log("busctl.log"),
        vec![
            select_mode(1),
            select_mode(0),
            select_mode(1),
            select_mode(0)
        ]
    );
    assert_eq!(phone.mixer(), before);
}

/// The person can hang up a call that is being ended, although it still counts as ringing; while the phone service is
/// silent they are told that it is not over.
#[tokio::test]
async fn row_1904_the_person_can_hang_up_a_call_that_is_being_ended() {
    let phone = Phone::with_live_profile("calls-1904-hang-up");
    let (service, modem, backend) = phone.service_trying_again(Accept::ThenSilent, NOT_BY_ITSELF);
    let before = phone.mixer();
    answered_into_silence(&phone, &service, &modem).await;
    let open = service.open_calls().remove(0);

    let error = service
        .hangup(&open.call_id, person())
        .await
        .expect_err("nobody knows whether the call is over");
    assert_eq!(error_code(&error), "call_ending");
    assert_eq!(phone.mixer()[MIC_MUX], "ZERO");

    backend.silent.store(false, Ordering::SeqCst);
    service
        .hangup(&open.call_id, person())
        .await
        .expect("the call ends");
    service.audio_settled().await;
    assert!(service.open_calls().is_empty());
    assert!(service.active_calls().is_empty());
    assert_eq!(phone.microphone_on_the_line(), Vec::<String>::new());
    assert_eq!(phone.mixer(), before);
}

/// The hand-over in the middle of a call: the microphone goes off once and stays off to the end; when it does not go
/// off, the person keeps the call.
#[test]
fn row_1904_a_hand_over_never_leaves_the_microphone_on() {
    let phone = Phone::with_live_profile("calls-1904-hand-over");
    let mut bridge =
        DspCallBridge::with_binaries(phone.bin("amixer"), phone.bin("busctl"), phone.bin("pactl"));
    bridge.voice_socket = None;
    bridge
        .start_bridge("7", CallAudioUse::Person)
        .expect("the person's call");

    std::fs::write(phone.dir.path().join("ignore-cut"), "").unwrap();
    let error = bridge
        .hand_over("7", CallAudioUse::KernelVoice, false)
        .expect_err("the microphone stayed on");
    assert_eq!(error_code(&error), MICROPHONE_STAYED_ON);
    assert_eq!(phone.mixer()[MIC_MUX], "DEC7", "the person talks on");
    std::fs::remove_file(phone.dir.path().join("ignore-cut")).unwrap();

    for person_muted in [false, true] {
        bridge
            .set_audio_route("7", person_muted, false)
            .expect("the person's own mute");
        let from = phone.log("cset.log").len();
        bridge
            .hand_over("7", CallAudioUse::KernelVoice, false)
            .expect("hand over");
        for (muted, speaker) in [(false, true), (true, true), (true, false), (false, false)] {
            bridge.set_audio_route("7", muted, speaker).expect("route");
        }
        let log = phone.log("cset.log");
        let switched: Vec<&String> = log[from..]
            .iter()
            .filter(|line| line.starts_with(MIC_MUX))
            .collect();
        assert!(!switched.is_empty());
        assert!(
            switched.iter().all(|line| line.ends_with("=ZERO")),
            "{switched:?}"
        );
        bridge
            .hand_over("7", CallAudioUse::Person, person_muted)
            .expect("take over");
    }
    bridge.stop_bridge("7").expect("stop");
}

/// Speaker on the agent's calls, through the service as the phone's button goes: on a call it answers, on one it makes
/// and on one it takes over, pressed at once and again later. The agent is heard on the chosen output each time.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn row_2267_speaker_works_alike_on_every_call_of_the_agent() {
    for way in ["answers", "calls", "takes over"] {
        let mut phone = phone_that_moves_calls_itself("q6-agent-speaker");
        let mut table = std::fs::read_to_string(phone.dir.path().join("controls.tsv")).unwrap();
        table.push_str(&format!(
            "{PERSON_EARPIECE}\tBOOLEAN\ton\t\n{PERSON_SPEAKER}\tBOOLEAN\toff\t\n"
        ));
        std::fs::write(phone.dir.path().join("controls.tsv"), table).unwrap();
        let before = phone.mixer();
        let (owner, listener) = VoiceOwner::bind(&phone);
        phone.socket = Some(owner.path.clone());
        let served = VoiceOwner::serve(
            listener,
            phone.dir.path().join("card.profile"),
            vec![Some(b"1"); 3],
        );
        let bridge = Arc::new(agent_bridge(&phone));
        let service = CallService::with_test_bridge(
            phone.dir.path().join("calls"),
            Arc::new(LoopbackCallBridge::new()),
            bridge.clone(),
        );
        let (modem, _) = service.test_parts();
        *service.test_voice().person_bridge.lock().unwrap() = Some(bridge);
        service.watch_modem().await;
        let binding = agent_book::AgentBinding {
            owner_id: "owner-1".into(),
            live_voice: Default::default(),
            session_id: "room-1".into(),
            agent_id: "agent-1".into(),
            instruction: "Take a message.".into(),
            opening: None,
            context: Default::default(),
            system_prompt_additions: None,
        };
        let id = if way == "calls" {
            let placed = service
                .place_for_agent("0170 1234567", binding, person())
                .await
                .unwrap();
            let PlaceOutcome::Placed(placed) = placed else {
                panic!("dialled");
            };
            let dialled = modem.list_calls("0").await.unwrap().remove(0);
            modem.remote_answer("0", &dialled.id).unwrap();
            service.reconcile(600).await.unwrap();
            placed.call_id
        } else {
            modem.simulate_incoming_call("0", "+14155550101").unwrap();
            let id = service.reconcile(600).await.unwrap().remove(0).call_id;
            if way == "answers" {
                service
                    .answer_by_agent(&id, binding, person())
                    .await
                    .unwrap();
            } else {
                service.answer(&id, person()).await.unwrap();
                service.audio_settled().await;
                service.hand_to_agent(&id, binding, person()).await.unwrap();
            }
            id
        };
        let conversation = service.conversation(&id).unwrap();
        for (press, loud) in [true, false, true].into_iter().enumerate() {
            let on = service.set_audio_route(&id, false, loud).await.unwrap();
            assert_eq!(on.audio.speaker, loud, "{way}, press {press}");
            assert_eq!(phone.mixer()[MIC_MUX], "ZERO", "{way}, press {press}");
            // What was being said when the button was pressed ends first.
            let voice = service.test_voice();
            wait_until("the words before", || {
                !voice.spoken().is_empty() && !conversation.is_agent_speaking()
            });
            // The sound service keeps its one stream; the card's switches say where it plays.
            let output = EAR_SINK;
            let on = |switch: &str| phone.mixer()[switch] == "on";
            assert_eq!(
                (on(PERSON_SPEAKER), on(PERSON_EARPIECE)),
                (loud, !loud),
                "{way}, press {press}: the agent's output"
            );
            // The agent speaks again once the caller has answered what it said before.
            voice.caller_says("And when do you open?");
            assert!(matches!(
                conversation.speak("", true).await.0,
                agent_call::Heard::Reply(_)
            ));
            // Nothing of the earlier words comes any more, so what comes now is the reply.
            let mut said = usize::MAX;
            wait_until("the end of the words before", || {
                let before = std::mem::replace(&mut said, heard(&phone, output).len());
                std::thread::sleep(std::time::Duration::from_millis(100));
                before == said
            });
            let (_, taken) = conversation.speak("The shop opens at nine.", false).await;
            assert!(taken > 0, "{way}, press {press}: the words were refused");
            wait_until(&format!("{way}, press {press}: the reply"), || {
                heard(&phone, output).len() >= said + super::voice_fixture::SENTENCE_BYTES
            });
        }
        service.hangup(&id, person()).await.unwrap();
        assert_eq!(served.join().unwrap().len(), 3);
        assert_eq!(phone.mixer(), before, "{way}");
        assert_eq!(phone.log("chip.log"), [""; 0], "{way}");
    }
}
