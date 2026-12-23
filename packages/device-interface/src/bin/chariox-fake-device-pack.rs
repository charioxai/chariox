// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0

//! Runs the fake device pack for drills on a machine without the hardware.
//!
//! `chariox-fake-device-pack <socket-dir> <manifest-file>` listens on `<socket-dir>/<service>.sock` for every v1
//! service, writes its manifest to `<manifest-file>` and then reads commands from standard input, one per line:
//! `ring <number>`, `sms <number> <text>`, `near` / `far`, `blank` / `unblank`, `state`. It ends at end of input.

#[cfg(unix)]
fn main() -> std::process::ExitCode {
    use chariox_device_interface::fake::FakePack;
    use std::io::BufRead;

    let args: Vec<String> = std::env::args().skip(1).collect();
    let [socket_dir, manifest_file] = args.as_slice() else {
        eprintln!("usage: chariox-fake-device-pack <socket-dir> <manifest-file>");
        return std::process::ExitCode::from(2);
    };
    let socket_dir = std::path::Path::new(socket_dir);
    if let Err(error) = std::fs::create_dir_all(socket_dir) {
        eprintln!("cannot create {}: {error}", socket_dir.display());
        return std::process::ExitCode::FAILURE;
    }
    let running = match FakePack::new().listen(socket_dir) {
        Ok(running) => running,
        Err(error) => {
            eprintln!("cannot listen in {}: {error}", socket_dir.display());
            return std::process::ExitCode::FAILURE;
        }
    };
    let manifest = running.manifest.to_json().to_string();
    if let Err(error) = std::fs::write(manifest_file, manifest + "\n") {
        eprintln!("cannot write {manifest_file}: {error}");
        return std::process::ExitCode::FAILURE;
    }
    println!("ready {}", socket_dir.display());
    let pack = running.pack.clone();
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let mut words = line.splitn(3, ' ');
        match (words.next(), words.next(), words.next()) {
            (Some("ring"), Some(number), _) => println!("call {}", pack.ring_in(number)),
            (Some("sms"), Some(number), Some(text)) => pack.receive_sms(number, text),
            (Some("near"), ..) => pack.set_proximity(true),
            (Some("far"), ..) => pack.set_proximity(false),
            (Some("blank"), ..) => pack.set_blanked(true),
            (Some("unblank"), ..) => pack.set_blanked(false),
            (Some("state"), ..) => {
                let state = pack.state();
                println!(
                    "calls={} sent_sms={} call_audio={:?} feedback={} boosts={} torch={} blanked={}",
                    state.calls.len(),
                    state.sent.len(),
                    state.audio_log,
                    state.feedback.len(),
                    state.boosts.len(),
                    state.torch,
                    state.blanked
                );
            }
            _ => eprintln!("unknown command: {line}"),
        }
    }
    drop(running);
    std::process::ExitCode::SUCCESS
}

#[cfg(not(unix))]
fn main() {
    eprintln!("chariox-fake-device-pack needs Unix sockets");
}
