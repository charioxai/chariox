//! Row 497: whether this kernel's native video codec loads on its host. That belongs to the kernel build and the
//! host, not to a controller: the kernel asks its own bounded probe once per process, in the background at start.
//! Controller start never runs or waits for it; health names the missing codec once the probe has said so.
use std::sync::OnceLock;
#[cfg(any(test, all(feature = "native-display", target_os = "linux")))]
use std::{process::Stdio, time::Duration};

/// Set once the kernel's probe found that its codec library does not load here; unset while the probe runs, when the
/// codec loads, and when the probe could not tell (it timed out or did not run).
static UNAVAILABLE: OnceLock<()> = OnceLock::new();

/// This kernel's native video codec does not load on its host: every region and page video is refused, so the Room
/// Browser shows stills.
pub(crate) fn native_codec_unavailable() -> bool {
    UNAVAILABLE.get().is_some()
}

/// Kernel start: probe this kernel's codec in the background, with the environment its browser workers get.
#[cfg(all(feature = "native-display", target_os = "linux"))]
pub(crate) fn start_native_codec_probe() {
    // Production probes this exact kernel ELF. Test harnesses name the separately built production ELF because libtest
    // owns their entry.
    let executable = if cfg!(test) {
        std::env::var_os("CHARIOX_BROWSER_DISPLAY_NATIVE_WORKER").map(std::path::PathBuf::from)
    } else {
        std::env::current_exe().ok()
    };
    let Some(executable) = executable else {
        crate::logging::warn_with_fields(
            "daemon.browser_controller",
            "native video codec probe could not run: this kernel's executable is unknown; video health stays unknown",
            serde_json::json!({}),
        );
        return;
    };
    probe_in_background(move || {
        let mut load = std::process::Command::new(executable);
        load.arg("--display-native-codec-load");
        run_native_codec_probe(load, std::env::vars_os(), NATIVE_CODEC_PROBE_DEADLINE)
    });
}

/// Runs `probe` (exit status, stdout, stderr of the kernel's bounded probe) on its own thread and records its answer.
#[cfg(any(test, all(feature = "native-display", target_os = "linux")))]
pub(crate) fn probe_in_background(
    probe: impl FnOnce() -> (i32, Vec<u8>, Vec<u8>) + Send + 'static,
) -> Option<std::thread::JoinHandle<()>> {
    let spawned = std::thread::Builder::new()
        .name("native-codec-probe".into())
        .spawn(move || {
            let (status, _, stderr) = probe();
            if codec_does_not_load(status, &String::from_utf8_lossy(&stderr)) {
                let _ = UNAVAILABLE.set(());
            }
        });
    match spawned {
        Ok(thread) => Some(thread),
        Err(error) => {
            crate::logging::warn_with_fields(
                "daemon.browser_controller",
                "native video codec probe could not run; video health stays unknown",
                serde_json::json!({ "error": error.to_string() }),
            );
            None
        }
    }
}

/// The probe's answer: only a refusal naming a codec library is a codec that does not load. A missing OpenH264 is not
/// one (the controller installs it on first use), and a timed-out probe says nothing about the codec.
#[cfg(any(test, all(feature = "native-display", target_os = "linux")))]
fn codec_does_not_load(status: i32, stderr: &str) -> bool {
    if status == 0 {
        return false;
    }
    if status == NATIVE_CODEC_PROBE_TIMED_OUT {
        crate::logging::warn_with_fields(
            "daemon.browser_controller",
            "native video codec probe timed out; video health stays unknown",
            serde_json::json!({ "deadline_secs": NATIVE_CODEC_PROBE_DEADLINE.as_secs() }),
        );
        return false;
    }
    if !stderr
        .lines()
        .any(|line| line.trim() == "MD-DISPLAY: native stage native_codec_incompatible")
    {
        return false;
    }
    let reason = stderr
        .lines()
        .find(|line| line.starts_with("MD-DISPLAY: native codec unavailable: "))
        .unwrap_or("MD-DISPLAY: native stage native_codec_incompatible");
    crate::logging::warn_with_fields(
        "daemon.browser_controller",
        "native video codec unavailable on this host; Room Browser video shows as stills until a kernel built for this host runs",
        serde_json::json!({ "reason": reason }),
    );
    true
}

/// How long `--display-native-codec-probe` waits for its codec load.
#[cfg(any(test, all(feature = "native-display", target_os = "linux")))]
pub(crate) const NATIVE_CODEC_PROBE_DEADLINE: Duration = Duration::from_secs(15);

/// `--display-native-codec-probe`'s status when its codec load did not end by its deadline (EX_TEMPFAIL).
#[cfg(any(test, all(feature = "native-display", target_os = "linux")))]
pub(crate) const NATIVE_CODEC_PROBE_TIMED_OUT: i32 = 75;

/// The kernel's one native codec probe: kernel start runs it in the background, and `--display-native-codec-probe`
/// (the browser host's codec setup and install-user.sh) runs it in the foreground. It loads the codec in `load` (this
/// kernel in `--display-native-codec-load`) with only the browser worker's share of `environment`, stops a load stuck
/// past `deadline` and answers with its exit status, stdout and stderr: 0 loaded, 1 refused (its own reason),
/// [`NATIVE_CODEC_PROBE_TIMED_OUT`] timed out.
#[cfg(any(test, all(feature = "native-display", target_os = "linux")))]
pub(crate) fn run_native_codec_probe(
    mut load: std::process::Command,
    environment: impl IntoIterator<Item = (std::ffi::OsString, std::ffi::OsString)>,
    deadline: Duration,
) -> (i32, Vec<u8>, Vec<u8>) {
    use crate::runtime::bounded_process::BoundedCommandExt as _;
    load.env_clear().stdin(Stdio::null());
    for (key, value) in environment {
        if super::BROWSER_HOST_ENVIRONMENT
            .iter()
            .any(|allowed| key == *allowed)
        {
            load.env(key, value);
        }
    }
    match load.output_with_deadline(deadline) {
        Ok(output) => (output.status.code().unwrap_or(1), output.stdout, output.stderr),
        Err(error) if error.kind() == std::io::ErrorKind::TimedOut => (
            NATIVE_CODEC_PROBE_TIMED_OUT,
            Vec::new(),
            format!(
                "MD-DISPLAY: native codec probe timed out: the codec library did not load within {} s\n",
                deadline.as_secs_f32()
            )
            .into_bytes(),
        ),
        Err(error) => (
            1,
            Vec::new(),
            format!("MD-DISPLAY: native codec probe could not run: {error}\n").into_bytes(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        codec_does_not_load, native_codec_unavailable, probe_in_background, run_native_codec_probe,
        NATIVE_CODEC_PROBE_TIMED_OUT,
    };
    use crate::runtime::browser_controller_process::{
        BrowserControllerProcessBackend as _, BrowserControllerProcessStdioBackend,
    };
    use std::time::Duration;

    // Row 497: a missing/mismatched bundled FFmpeg library or opt-in libx264 emits native_codec_incompatible;
    // OpenH264 absence emits native_codec_unavailable (installable on first use).
    #[test]
    fn only_a_codec_library_that_does_not_load_is_a_missing_codec() {
        for incompatible in [
            "MD-DISPLAY: native codec unavailable: missing bundled release library /opt/chariox/lib/chariox/display-codecs/libavutil.so.59 (cannot open shared object file); reinstall the complete Chariox release\nMD-DISPLAY: native stage native_codec_incompatible\n",
            "MD-DISPLAY: native codec unavailable: bundled release libraries /opt/chariox/libavcodec.so.61 (62.0.0) and /opt/chariox/libavutil.so.59 (60.0.0) do not match compiled ABI 61/59\nMD-DISPLAY: native stage native_codec_incompatible\n",
            "MD-DISPLAY: native codec unavailable: bundled release libraries /opt/chariox/libavcodec.so.61 and /opt/chariox/libavutil.so.59 are missing required FFmpeg symbols; reinstall the complete Chariox release\nMD-DISPLAY: native stage native_codec_incompatible\n",
            "MD-DISPLAY: native codec unavailable: refused non-release codec libraries /usr/lib/libavcodec.so.61 and /usr/lib/libavutil.so.59 (expected under /opt/chariox)\nMD-DISPLAY: native stage native_codec_incompatible\n",
            "MD-DISPLAY: native codec unavailable: opt-in libx264 requires libx264.so.164 (not found)\nMD-DISPLAY: native stage native_codec_incompatible\n",
        ] {
            assert!(
                codec_does_not_load(1, incompatible),
                "expected incompatible codec refusal to be detected: {incompatible}"
            );
        }
        // OpenH264 is installed on first use: its absence is not this diagnostic. Nor is a working codec, or a probe
        // that timed out or could not run.
        assert!(!codec_does_not_load(
            1,
            "MD-DISPLAY: native codec unavailable: missing OpenH264 ABI 8 library /opt/chariox/libopenh264.so.8 (not found)\nMD-DISPLAY: native stage native_codec_unavailable\n"
        ));
        assert!(!codec_does_not_load(0, ""));
        assert!(!codec_does_not_load(
            NATIVE_CODEC_PROBE_TIMED_OUT,
            "MD-DISPLAY: native codec probe timed out: the codec library did not load within 15 s\n"
        ));
        assert!(!codec_does_not_load(
            1,
            "MD-DISPLAY: native codec probe could not run: no such file\n"
        ));
    }

    // Row 497 review: the probe now runs once per kernel process in the background. A controller that started while it
    // ran reports nothing about the codec until the probe has answered, then names the missing codec in its health.
    #[cfg(unix)]
    #[test]
    fn a_controller_names_the_missing_codec_once_the_kernels_background_probe_finds_it() {
        crate::test_support::isolated_env_test!();
        let root = tempfile::tempdir().unwrap();
        let script = root.path().join("controller.sh");
        std::fs::write(&script, r#"set -eu
while IFS= read -r request; do
  id=${request#*:}; id=${id%%,*}
  case "$request" in
    *'"method":"health"'*)
      printf '{"id":%s,"ok":true,"result":{"state":"ready","process_id":%s,"diagnostic_code":null}}\n' "$id" "$$" ;;
    *'"method":"shutdown"'*)
      printf '{"id":%s,"ok":true,"result":{"state":"stopped","process_id":null,"diagnostic_code":null}}\n' "$id"; exit 0 ;;
  esac
done
"#).unwrap();
        let (answer, answered) = std::sync::mpsc::channel::<()>();
        let probe = probe_in_background(move || {
            answered.recv().unwrap();
            (1, Vec::new(), b"MD-DISPLAY: native codec unavailable: missing bundled release library /opt/chariox/libavutil.so.59\nMD-DISPLAY: native stage native_codec_incompatible\n".to_vec())
        })
        .expect("the probe thread starts");
        let mut backend = BrowserControllerProcessStdioBackend::new(
            "/bin/sh",
            vec![script.display().to_string()],
            Duration::from_secs(2),
        );
        backend
            .start()
            .expect("the controller starts while the probe runs");
        assert_eq!(
            backend.health().unwrap().diagnostic_code,
            None,
            "unknown until the probe answers"
        );
        assert!(!native_codec_unavailable());
        answer.send(()).unwrap();
        probe.join().unwrap();
        assert!(native_codec_unavailable());
        assert_eq!(
            backend.health().unwrap().diagnostic_code.as_deref(),
            Some("native_codec_unavailable")
        );
        backend.stop().unwrap();
    }

    // Row 497 review: a native library stuck while loading kept the controller's start (under the supervisor lock)
    // and install-user.sh waiting forever. The kernel's one codec probe stops its load at the deadline and answers
    // with its own timed-out status.
    #[cfg(unix)]
    #[test]
    fn the_codec_probe_stops_a_load_that_never_ends_and_says_it_timed_out() {
        let shell = |script: &str| {
            let mut load = std::process::Command::new("/bin/sh");
            load.args(["-c", script]);
            load
        };
        let (done, finished) = std::sync::mpsc::channel();
        let stuck = shell("exec sleep 30");
        std::thread::spawn(move || {
            let _ = done.send(run_native_codec_probe(
                stuck,
                Vec::new(),
                Duration::from_millis(300),
            ));
        });
        let (status, _, stderr) = finished
            .recv_timeout(Duration::from_secs(10))
            .expect("a codec load that never ends is stopped at the probe's deadline");
        assert_eq!(status, NATIVE_CODEC_PROBE_TIMED_OUT);
        assert!(String::from_utf8_lossy(&stderr).contains("native codec probe timed out"));

        // A load that answers is passed through as it is.
        let refusal = "MD-DISPLAY: native codec unavailable: missing bundled release library /opt/chariox/libavutil.so.59\nMD-DISPLAY: native stage native_codec_incompatible";
        let (status, _, stderr) = run_native_codec_probe(
            shell(&format!("printf '%s\\n' '{refusal}' >&2; exit 1")),
            Vec::new(),
            Duration::from_secs(10),
        );
        assert_eq!(
            (status, String::from_utf8_lossy(&stderr).trim()),
            (1, refusal)
        );
        let (status, stdout, _) = run_native_codec_probe(
            shell("echo 'MP-08/MP-10: native decoder libavcodec.so.62'"),
            Vec::new(),
            Duration::from_secs(10),
        );
        assert_eq!(
            (status, String::from_utf8_lossy(&stdout).trim()),
            (0, "MP-08/MP-10: native decoder libavcodec.so.62")
        );
    }

    // Row 497 review: the probe sees what the browser worker sees, whoever calls it: install-user.sh runs it with the
    // service's whole environment (kernel.env included), and a library path there never reaches the worker.
    #[cfg(unix)]
    #[test]
    fn the_codec_probe_loads_with_only_the_browser_workers_environment() {
        let mut load = std::process::Command::new("/bin/sh");
        load.args([
            "-c",
            "echo \"${LD_LIBRARY_PATH-none} ${CHARIOX_BROWSER_DISPLAY_SOFTWARE_ENCODER-none} ${LIBVA_DRIVERS_PATH-none}\"",
        ]);
        let environment = [
            ("LD_LIBRARY_PATH", "/opt/ffmpeg59/lib"),
            ("CHARIOX_BROWSER_DISPLAY_SOFTWARE_ENCODER", "libx264"),
            ("LIBVA_DRIVERS_PATH", "/usr/lib/x86_64-linux-gnu/dri"),
        ]
        .map(|(key, value)| {
            (
                std::ffi::OsString::from(key),
                std::ffi::OsString::from(value),
            )
        });
        let (status, stdout, _) =
            run_native_codec_probe(load, environment, Duration::from_secs(10));
        assert_eq!(
            (status, String::from_utf8_lossy(&stdout).trim()),
            (0, "none libx264 /usr/lib/x86_64-linux-gnu/dri")
        );
    }
}
