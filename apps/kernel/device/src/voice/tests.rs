// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use flate2::write::GzEncoder;
use flate2::Compression;
use sha2::{Digest, Sha256};

use super::catalog::{FileSpec, RuntimeSpec, VoiceCatalog, VoiceSpec};
use super::download::{
    download_file, extract_tar_gz_safely, extract_tar_gz_with_limit, file_sha256,
};
use super::engine::{SynthesizedAudio, TtsEngine};
use super::pipewire::PipeWirePlayback;
use super::remote::{CloudVoiceServices, CLOUD_TTS_SAMPLE_RATE_HZ};
use super::spoken::{prepare_spoken_text, SpokenSummary, DEFAULT_MAX_SPOKEN_CHARS};
use super::*;
use crate::config::{CredentialVaultBackend, UserCredentialVaultConfig};
use crate::test_temp_dir::TestTempDir;

const OWNER: &str = "user-a";
const OTHER_OWNER: &str = "user-b";

struct ScriptedEngine {
    seen: Mutex<Vec<(String, String)>>,
    pcm: Vec<u8>,
    fail: bool,
    released: AtomicUsize,
}

impl TtsEngine for ScriptedEngine {
    fn synthesize(
        &self,
        dir: &Path,
        voice: &VoiceSpec,
        text: &str,
    ) -> Result<SynthesizedAudio, DaemonError> {
        assert!(
            voice.is_installed(dir),
            "engine should only run when voice model is installed"
        );
        self.seen
            .lock()
            .unwrap()
            .push((voice.id.clone(), text.to_string()));
        if self.fail {
            return Err(refuse("voice_synthesis_failed", "scripted failure", true));
        }
        Ok(SynthesizedAudio {
            pcm: self.pcm.clone(),
            sample_rate_hz: voice.sample_rate_hz,
        })
    }

    fn release(&self) {
        self.released.fetch_add(1, Ordering::SeqCst);
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn error_code(error: &DaemonError) -> &str {
    match error {
        DaemonError::RelayTransport { code, .. } => code.as_str(),
        other => panic!("unexpected error: {other}"),
    }
}

fn error_message(error: &DaemonError) -> String {
    match error {
        DaemonError::RelayTransport { message, .. } => message.clone(),
        other => panic!("unexpected error: {other}"),
    }
}

fn build_tar_gz(builder_fn: impl FnOnce(&mut tar::Builder<GzEncoder<Vec<u8>>>)) -> Vec<u8> {
    let encoder = GzEncoder::new(Vec::new(), Compression::default());
    let mut builder = tar::Builder::new(encoder);
    builder_fn(&mut builder);
    let encoder = builder.into_inner().unwrap();
    encoder.finish().unwrap()
}

fn build_valid_piper_tar_gz() -> Vec<u8> {
    build_tar_gz(|builder| {
        let mut dir_header = tar::Header::new_gnu();
        dir_header.set_entry_type(tar::EntryType::Directory);
        dir_header.set_size(0);
        dir_header.set_mode(0o755);
        dir_header.set_cksum();
        builder
            .append_data(&mut dir_header, "piper", std::io::empty())
            .unwrap();

        let bin_bytes = b"#!/bin/sh\necho fake-piper\n";
        let mut bin_header = tar::Header::new_gnu();
        bin_header.set_entry_type(tar::EntryType::Regular);
        bin_header.set_size(bin_bytes.len() as u64);
        bin_header.set_mode(0o4755); // setuid bit must be stripped on extraction
        bin_header.set_cksum();
        builder
            .append_data(&mut bin_header, "piper/piper", &bin_bytes[..])
            .unwrap();

        let lib_bytes = b"fake-onnxruntime-library";
        let mut lib_header = tar::Header::new_gnu();
        lib_header.set_entry_type(tar::EntryType::Regular);
        lib_header.set_size(lib_bytes.len() as u64);
        lib_header.set_mode(0o644);
        lib_header.set_cksum();
        builder
            .append_data(
                &mut lib_header,
                "piper/libonnxruntime.so.1.14.1",
                &lib_bytes[..],
            )
            .unwrap();

        let mut sym_header = tar::Header::new_gnu();
        sym_header.set_entry_type(tar::EntryType::Symlink);
        sym_header.set_size(0);
        sym_header.set_mode(0o777);
        sym_header.set_cksum();
        builder
            .append_link(
                &mut sym_header,
                "piper/libonnxruntime.so",
                "libonnxruntime.so.1.14.1",
            )
            .unwrap();
    })
}

/// Serves one static file over loopback HTTP, optionally honouring `Range` requests.
fn serve_bytes(
    body: Vec<u8>,
    honour_range: bool,
    requests: usize,
) -> (String, Arc<Mutex<Vec<Option<String>>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/artifact", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    std::thread::spawn(move || {
        for _ in 0..requests {
            let (mut stream, _) = listener.accept().unwrap();
            let mut head = Vec::new();
            let mut byte = [0_u8; 1];
            while !head.ends_with(b"\r\n\r\n") {
                stream.read_exact(&mut byte).unwrap();
                head.push(byte[0]);
            }
            let head_str = String::from_utf8_lossy(&head);
            let range = head_str.lines().find_map(|line| {
                line.to_ascii_lowercase()
                    .strip_prefix("range: bytes=")
                    .map(|value| value.trim_end_matches('-').to_string())
            });
            log.lock().unwrap().push(range.clone());
            let (status, start) = match (&range, honour_range) {
                (Some(start), true) => ("206 Partial Content", start.parse::<usize>().unwrap()),
                _ => ("200 OK", 0),
            };
            let payload = &body[start..];
            let _ = write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                payload.len()
            );
            let _ = stream.write_all(payload);
        }
    });
    (url, seen)
}

fn test_catalog(
    runtime_url: String,
    runtime_bytes: &[u8],
    model_url: String,
    model_bytes: &[u8],
    config_url: String,
    config_bytes: &[u8],
) -> VoiceCatalog {
    VoiceCatalog {
        runtime: Some(RuntimeSpec {
            id: "test-piper".to_string(),
            archive: FileSpec {
                file_name: "piper-test.tar.gz".to_string(),
                url: runtime_url,
                sha256: sha256_hex(runtime_bytes),
                size_bytes: runtime_bytes.len() as u64,
            },
            executable_relpath: "piper/piper".to_string(),
            library_relpath: "piper".to_string(),
        }),
        voices: vec![VoiceSpec {
            id: "en_US-test".to_string(),
            language: "en".to_string(),
            sample_rate_hz: 22_050,
            model: FileSpec {
                file_name: "en_US-test.onnx".to_string(),
                url: model_url,
                sha256: sha256_hex(model_bytes),
                size_bytes: model_bytes.len() as u64,
            },
            config: FileSpec {
                file_name: "en_US-test.onnx.json".to_string(),
                url: config_url,
                sha256: sha256_hex(config_bytes),
                size_bytes: config_bytes.len() as u64,
            },
        }],
    }
}

async fn settle_download(service: &Arc<VoiceService>) -> VoiceStatus {
    for _ in 0..300 {
        let status = service.status(OWNER, None);
        if !matches!(status.model, VoiceModelState::Downloading { .. })
            && !matches!(service.lock().download, Download::Running { .. })
        {
            return status;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("voice download did not settle");
}

fn setup_vault(dir: &Path, label: &str) -> UserCredentialVaultConfig {
    let vault = UserCredentialVaultConfig {
        backend: CredentialVaultBackend::CharioxEncrypted,
        service: format!("voice-test-{label}"),
        path: dir.join("vault.json").display().to_string(),
        ..Default::default()
    };
    std::fs::create_dir_all(dir).unwrap();
    crate::secret::create_chariox_encrypted_vault_for_test(
        Path::new(&vault.path),
        "synthetic-passphrase",
    )
    .unwrap();
    crate::secret::unlock_chariox_encrypted_vault(
        &vault.path,
        "synthetic-passphrase",
        crate::secret::VaultUnlockLease::KernelShutdown,
    )
    .unwrap();
    vault
}

fn store_key(vault: &UserCredentialVaultConfig, owner: &str, provider: VoiceProvider, value: &str) {
    crate::secret::RuntimeSecretService::with_vault_config(Vec::new(), vault)
        .unwrap()
        .set_vault_secret(&vault_key(owner, provider).unwrap(), value)
        .unwrap();
}

fn fake_cloud_server(
    status: u16,
    extra_headers: String,
    body: Vec<u8>,
) -> (String, std::thread::JoinHandle<Vec<u8>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/speech", listener.local_addr().unwrap());
    let handle = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut head = Vec::new();
        let mut byte = [0_u8; 1];
        while !head.ends_with(b"\r\n\r\n") {
            stream.read_exact(&mut byte).unwrap();
            head.push(byte[0]);
        }
        let content_len = String::from_utf8_lossy(&head)
            .lines()
            .find_map(|line| {
                line.to_ascii_lowercase()
                    .strip_prefix("content-length:")
                    .map(|val| val.trim().parse::<usize>().unwrap())
            })
            .unwrap_or(0);
        let mut req_body = vec![0_u8; content_len];
        stream.read_exact(&mut req_body).unwrap();
        write!(
            stream,
            "HTTP/1.1 {status} Test\r\n{extra_headers}Content-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .unwrap();
        stream.write_all(&body).unwrap();
        head.extend(req_body);
        head
    });
    (url, handle)
}

// ---------------------------------------------------------------------------
// 1. Spoken text preparation tests
// ---------------------------------------------------------------------------

#[test]
fn spoken_empty_and_whitespace_return_empty() {
    assert_eq!(
        prepare_spoken_text("", DEFAULT_MAX_SPOKEN_CHARS),
        SpokenSummary {
            text: String::new(),
            truncated: false,
        }
    );
    assert_eq!(
        prepare_spoken_text("   \n\t  \n", DEFAULT_MAX_SPOKEN_CHARS),
        SpokenSummary {
            text: String::new(),
            truncated: false,
        }
    );
}

#[test]
fn spoken_strips_code_diffs_ansi_logs_and_traces() {
    let raw = "\
\x1b[32m## Summary\x1b[0m

I updated `VoiceService` in `apps/kernel/src/voice/mod.rs` and ran `cargo test --workspace`.

```rust
fn secret_impl() {
    println!(\"hello\");
}
```

~~~sh
echo ignored
~~~

diff --git a/foo.rs b/foo.rs
--- a/foo.rs
+++ b/foo.rs
@@ -1,3 +1,4 @@
-old line
+new line

2026-12-04T16:56:31Z INFO kernel::voice starting synthesis
00000000: 48 65 6c 6c 6f 20 57 6f 72 6c 64
{\"level\":\"debug\",\"msg\":\"raw json log\"}
Traceback (most recent call last):
  File \"/tmp/app.py\", line 42, in main
    at handleRequest (server.ts:19:4)
  0: 0x55a12345 - std::panicking::begin_panic

| Col A | Col B |
| --- | --- |
| 1 | 2 |

> See [the voice docs](https://example.com/voice) or https://example.com/raw for **more** _details_ ![icon](https://example.com/a.png).

- First fix works
- Second fix passes
";
    let summary = prepare_spoken_text(raw, DEFAULT_MAX_SPOKEN_CHARS);
    assert!(!summary.truncated);
    assert!(summary.text.contains("Summary."));
    assert!(summary.text.contains("VoiceService"));
    assert!(!summary.text.contains("apps/kernel/src/voice/mod.rs"));
    assert!(!summary.text.contains("cargo test --workspace"));
    assert!(!summary.text.contains("secret_impl"));
    assert!(!summary.text.contains("echo ignored"));
    assert!(!summary.text.contains("diff --git"));
    assert!(!summary.text.contains("new line"));
    assert!(!summary.text.contains("\x1b["));
    assert!(!summary.text.contains("starting synthesis"));
    assert!(!summary.text.contains("48 65 6c"));
    assert!(!summary.text.contains("raw json log"));
    assert!(!summary.text.contains("Traceback"));
    assert!(!summary.text.contains("server.ts"));
    assert!(!summary.text.contains("Col A"));
    assert!(!summary.text.contains("https://"));
    assert!(!summary.text.contains("icon"));
    assert!(summary.text.contains("the voice docs"));
    assert!(summary.text.contains("more details"));
    assert!(summary.text.contains("First fix works. Second fix passes"));
}

#[test]
fn spoken_text_omits_code_only_replies_and_keeps_identifiers_and_times() {
    {
        // Code-only replies never invent words the agent did not write.
        let raw = "```rust\nfn main() { println!(\"hi\"); }\n```\n";
        let summary = prepare_spoken_text(raw, DEFAULT_MAX_SPOKEN_CHARS);
        assert_eq!(summary.text, "");
        assert!(!summary.truncated);
    }
    {
        // Spoken preserves underscores inside identifiers.
        let raw = "Selected `en_US` voice with _clean_ emphasis.";
        let summary = prepare_spoken_text(raw, DEFAULT_MAX_SPOKEN_CHARS);
        assert_eq!(summary.text, "Selected en_US voice with clean emphasis.");
    }
    {
        // Normal lines starting with "at " and containing times, parens, or slashes are kept,
        // while real stack trace frames are dropped.
        let raw = "at 7:45 and at 8:15.\nat 9:30 (conference room B)\nat 1/2 price\n    at handleRequest (server.ts:19:4)\n    at src/main.rs:42\n    at 0x7fff1234";
        let summary = prepare_spoken_text(raw, DEFAULT_MAX_SPOKEN_CHARS);
        assert!(summary.text.contains("at 7:45 and at 8:15."));
        assert!(summary.text.contains("at 9:30 (conference room B)"));
        assert!(summary.text.contains("at 1/2 price"));
        assert!(!summary.text.contains("handleRequest"));
        assert!(!summary.text.contains("main.rs"));
        assert!(!summary.text.contains("0x7fff1234"));
    }
}

#[test]
fn spoken_prose_omits_code_tables_and_rules_without_fabricating_fallback() {
    for raw in [
        "```rust\nfn main() { println!(\"hi\"); }\n```\n",
        "---",
        "| col | val |\n|---|---|\n| a | 1 |",
    ] {
        let summary = prepare_spoken_text(raw, DEFAULT_MAX_SPOKEN_CHARS);
        assert_eq!(summary.text, "", "chunk {raw:?} should produce empty prose");
        assert!(!summary.truncated);
    }
    let mixed = "Before the snippet.\n```python\ndef x():\n    return 1\n```\nAfter the snippet.";
    assert_eq!(
        prepare_spoken_text(mixed, DEFAULT_MAX_SPOKEN_CHARS).text,
        "Before the snippet. After the snippet."
    );
}

#[test]
fn spoken_truncates_cleanly_at_sentence_boundary_preserving_decimals() {
    let raw = "Version 3.14 built cleanly. All forty tests passed! Here is a very long trailing explanation that pushes past the spoken character budget so it must be omitted cleanly.";
    let summary = prepare_spoken_text(raw, 60);
    assert!(summary.truncated);
    assert_eq!(
        summary.text,
        "Version 3.14 built cleanly. All forty tests passed!"
    );
    assert!(summary.text.chars().count() <= 60);
}

// ---------------------------------------------------------------------------
// 2. Catalog tests
// ---------------------------------------------------------------------------

#[test]
fn catalog_pins_expected_targets_and_public_domain_voices() {
    for (os, arch, expected_size) in [
        ("linux", "x86_64", 26_460_462_u64),
        ("linux", "aarch64", 26_004_717_u64),
        ("macos", "aarch64", 19_146_957_u64),
        ("macos", "x86_64", 19_146_927_u64),
    ] {
        let runtime = RuntimeSpec::for_target(os, arch).expect("supported target");
        assert_eq!(runtime.archive.size_bytes, expected_size);
        assert_eq!(runtime.archive.sha256.len(), 64);
    }
    assert!(RuntimeSpec::for_target("windows", "x86_64").is_none());

    let catalog = VoiceCatalog::pinned();
    assert_eq!(
        catalog.resolve_voice(None, None).id,
        "en_US-ljspeech-medium"
    );
    assert_eq!(catalog.resolve_voice(None, None).sample_rate_hz, 22_050);
    assert_eq!(
        catalog.resolve_voice(None, Some("es")).id,
        "es_ES-carlfm-x_low"
    );
    assert_eq!(
        catalog.resolve_voice(None, Some("es")).sample_rate_hz,
        16_000
    );
    assert_eq!(
        catalog
            .resolve_voice(Some("es_ES-carlfm-x_low"), Some("en"))
            .id,
        "es_ES-carlfm-x_low"
    );
}

// ---------------------------------------------------------------------------
// 3. Download & safe tar extraction tests
// ---------------------------------------------------------------------------

#[test]
fn download_file_resumes_partial_and_rejects_sha256_mismatch() {
    let tmp = TestTempDir::new("voice-dl-resume");
    let body = b"0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ".to_vec();
    let (url, seen) = serve_bytes(body.clone(), true, 1);
    let spec = FileSpec {
        file_name: "voice.onnx".to_string(),
        url,
        sha256: sha256_hex(&body),
        size_bytes: body.len() as u64,
    };
    let dest = tmp.join("voices").join("voice.onnx");
    std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
    std::fs::write(spec.partial_path(dest.parent().unwrap()), &body[..16]).unwrap();

    let progress = AtomicU64::new(0);
    download_file(&spec, &dest, &progress, 100).unwrap();
    assert_eq!(*seen.lock().unwrap(), vec![Some("16".to_string())]);
    assert_eq!(std::fs::read(&dest).unwrap(), body);
    assert_eq!(progress.load(Ordering::Relaxed), 100 + body.len() as u64);
    assert!(!spec.partial_path(dest.parent().unwrap()).exists());
    assert_eq!(file_sha256(&dest).unwrap(), spec.sha256);

    // SHA-256 mismatch deletes `.part` and refuses install.
    let (bad_url, _) = serve_bytes(body.clone(), true, 1);
    let bad_spec = FileSpec {
        file_name: "bad.onnx".to_string(),
        url: bad_url,
        sha256: "0".repeat(64),
        size_bytes: body.len() as u64,
    };
    let bad_dest = tmp.join("voices").join("bad.onnx");
    let err = download_file(&bad_spec, &bad_dest, &AtomicU64::new(0), 0).unwrap_err();
    assert!(err.contains("checksum"));
    assert!(!bad_dest.exists());
    assert!(!bad_spec.partial_path(bad_dest.parent().unwrap()).exists());
}

#[test]
fn tar_extraction_allows_intra_root_symlink_and_strips_setuid() {
    let tmp = TestTempDir::new("voice-tar-ok");
    let archive_path = tmp.join("piper.tar.gz");
    std::fs::write(&archive_path, build_valid_piper_tar_gz()).unwrap();
    let target = tmp.join("runtime");

    extract_tar_gz_safely(&archive_path, &target, Some("abc123")).unwrap();

    assert!(target.join("piper/piper").is_file());
    assert_eq!(
        std::fs::read_to_string(target.join(".installed-sha256"))
            .unwrap()
            .trim(),
        "abc123"
    );
    let link_target = std::fs::read_link(target.join("piper/libonnxruntime.so")).unwrap();
    assert_eq!(link_target, Path::new("libonnxruntime.so.1.14.1"));
    assert_eq!(
        std::fs::read(target.join("piper/libonnxruntime.so")).unwrap(),
        b"fake-onnxruntime-library"
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(target.join("piper/piper"))
            .unwrap()
            .permissions()
            .mode()
            & 0o7777;
        assert_eq!(mode, 0o755);
    }
}

#[test]
fn tar_extraction_rejects_traversal_absolute_hardlink_escaping_symlink_fifo_and_size_limit() {
    let tmp = TestTempDir::new("voice-tar-reject");

    // 1. `..` path traversal
    let traversal = build_tar_gz(|builder| {
        let mut h = tar::Header::new_gnu();
        h.set_entry_type(tar::EntryType::Regular);
        h.set_size(4);
        h.set_mode(0o644);
        // Write raw header name bytes directly to bypass tar::Builder's own `..` guard.
        h.as_gnu_mut().unwrap().name[..11].copy_from_slice(b"../evil.txt");
        h.set_cksum();
        builder.append(&h, &b"evil"[..]).unwrap();
    });
    let p = tmp.join("traversal.tar.gz");
    std::fs::write(&p, traversal).unwrap();
    let err = extract_tar_gz_safely(&p, &tmp.join("out1"), None).unwrap_err();
    assert!(err.contains("traversal"), "unexpected error: {err}");
    assert!(!tmp.join("evil.txt").exists());

    // 2. Absolute path
    let abs = build_tar_gz(|builder| {
        let mut h = tar::Header::new_gnu();
        h.set_entry_type(tar::EntryType::Regular);
        h.set_size(4);
        h.set_mode(0o644);
        h.as_gnu_mut().unwrap().name[..12].copy_from_slice(b"/tmp/abs.txt");
        h.set_cksum();
        builder.append(&h, &b"evil"[..]).unwrap();
    });
    let p = tmp.join("abs.tar.gz");
    std::fs::write(&p, abs).unwrap();
    let err = extract_tar_gz_safely(&p, &tmp.join("out2"), None).unwrap_err();
    assert!(err.contains("absolute"), "unexpected error: {err}");

    // 3. Hardlink
    let hardlink = build_tar_gz(|builder| {
        let mut h = tar::Header::new_gnu();
        h.set_entry_type(tar::EntryType::Link);
        h.set_size(0);
        h.set_mode(0o644);
        h.set_cksum();
        builder
            .append_link(&mut h, "piper/link", "piper/target")
            .unwrap();
    });
    let p = tmp.join("hardlink.tar.gz");
    std::fs::write(&p, hardlink).unwrap();
    let err = extract_tar_gz_safely(&p, &tmp.join("out3"), None).unwrap_err();
    assert!(err.contains("hardlink"), "unexpected error: {err}");

    // 4. Symlink escaping target dir
    let bad_sym = build_tar_gz(|builder| {
        let mut h = tar::Header::new_gnu();
        h.set_entry_type(tar::EntryType::Symlink);
        h.set_size(0);
        h.set_mode(0o777);
        h.set_cksum();
        builder
            .append_link(&mut h, "piper/escape", "../../etc/passwd")
            .unwrap();
    });
    let p = tmp.join("bad_sym.tar.gz");
    std::fs::write(&p, bad_sym).unwrap();
    let err = extract_tar_gz_safely(&p, &tmp.join("out4"), None).unwrap_err();
    assert!(err.contains("escaping"), "unexpected error: {err}");

    // 5. FIFO entry
    let fifo = build_tar_gz(|builder| {
        let mut h = tar::Header::new_gnu();
        h.set_entry_type(tar::EntryType::Fifo);
        h.set_size(0);
        h.set_mode(0o644);
        h.set_cksum();
        builder
            .append_data(&mut h, "piper/pipe", std::io::empty())
            .unwrap();
    });
    let p = tmp.join("fifo.tar.gz");
    std::fs::write(&p, fifo).unwrap();
    let err = extract_tar_gz_safely(&p, &tmp.join("out5"), None).unwrap_err();
    assert!(err.contains("FIFO"), "unexpected error: {err}");

    // 6. Extracted byte limit exceeded
    let big = build_tar_gz(|builder| {
        let data = vec![b'A'; 4096];
        let mut h = tar::Header::new_gnu();
        h.set_entry_type(tar::EntryType::Regular);
        h.set_size(data.len() as u64);
        h.set_mode(0o644);
        h.set_cksum();
        builder
            .append_data(&mut h, "piper/blob", &data[..])
            .unwrap();
    });
    let p = tmp.join("big.tar.gz");
    std::fs::write(&p, big).unwrap();
    let err = extract_tar_gz_with_limit(&p, &tmp.join("out6"), None, 1024).unwrap_err();
    assert!(
        err.contains("maximum extracted size"),
        "unexpected error: {err}"
    );
    assert!(!tmp.join("out6").exists());
}

// ---------------------------------------------------------------------------
// 4. PipeWire helper tests
// ---------------------------------------------------------------------------

#[cfg(unix)]
#[test]
fn pipewire_playback_invokes_pw_play_with_raw_s16_args_and_stdin() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = TestTempDir::new("voice-pw-play");
    let captured_args = tmp.join("args.txt");
    let captured_pcm = tmp.join("stdin.pcm");
    let script = tmp.join("fake-pw-play");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo \"pw-play 1.0\"; exit 0; fi\nprintf '%s\\n' \"$@\" > \"{}\"\ncat > \"{}\"\n",
            captured_args.display(),
            captured_pcm.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

    let player = PipeWirePlayback::with_binary(script);
    assert!(player.is_available());

    let pcm = vec![0x12_u8, 0x34, 0x56, 0x78];
    player.play_pcm(&pcm, 22_050).unwrap();

    let args = std::fs::read_to_string(&captured_args).unwrap();
    assert_eq!(
        args.lines().collect::<Vec<_>>(),
        vec![
            "--raw",
            "--rate",
            "22050",
            "--channels",
            "1",
            "--format",
            "s16",
            "-"
        ]
    );
    assert_eq!(std::fs::read(&captured_pcm).unwrap(), pcm);

    let missing = PipeWirePlayback::with_binary(tmp.join("nonexistent-pw-play"));
    assert!(!missing.is_available());
}

// ---------------------------------------------------------------------------
// 5. VoiceService local + chunked audio + cancellation + settings tests
// ---------------------------------------------------------------------------

#[tokio::test]
async fn voice_service_downloads_synthesizes_chunks_and_enforces_owner_isolation() {
    let tmp = TestTempDir::new("voice-service-local");
    let tar_bytes = build_valid_piper_tar_gz();
    let model_bytes = b"synthetic-onnx-model-bytes".to_vec();
    let config_bytes = b"{\"audio\":{\"sample_rate\":22050}}".to_vec();

    let (runtime_url, _) = serve_bytes(tar_bytes.clone(), true, 1);
    let (model_url, _) = serve_bytes(model_bytes.clone(), true, 1);
    let (config_url, _) = serve_bytes(config_bytes.clone(), true, 1);

    let catalog = test_catalog(
        runtime_url,
        &tar_bytes,
        model_url,
        &model_bytes,
        config_url,
        &config_bytes,
    );
    let pcm_len = VOICE_MAX_CHUNK_BYTES + 1024;
    let fake_pcm: Vec<u8> = (0..pcm_len).map(|i| (i % 251) as u8).collect();
    let engine = Arc::new(ScriptedEngine {
        seen: Mutex::new(Vec::new()),
        pcm: fake_pcm.clone(),
        fail: false,
        released: AtomicUsize::new(0),
    });

    let service = VoiceService::with_parts(
        tmp.path().to_path_buf(),
        catalog,
        engine.clone(),
        CloudVoiceServices::default(),
    );

    let initial = service.status(OWNER, None);
    assert_eq!(initial.model, VoiceModelState::NotDownloaded);
    assert!(!initial.configured);

    // Speaking before download is refused cleanly.
    let err = service
        .speak_text(OWNER, "Hello world.", false, None)
        .await
        .unwrap_err();
    assert_eq!(error_code(&err), "voice_model_missing");

    // Download runtime + voice model.
    service.download_model(OWNER, None).unwrap();
    let settled = settle_download(&service).await;
    assert_eq!(settled.model, VoiceModelState::Ready);
    assert!(settled.configured);

    // Second download call is idempotent and stays Ready.
    let again = service.download_model(OWNER, None).unwrap();
    assert_eq!(again.model, VoiceModelState::Ready);

    // Synthesize Markdown input (stripped to spoken prose).
    let ready = service
        .speak_text(
            OWNER,
            "## Done\n\n```rust\nfn x(){}\n```\nAll tests passed.",
            false,
            None,
        )
        .await
        .unwrap();
    assert_eq!(ready.spoken_text, "Done. All tests passed.");
    assert_eq!(ready.sample_rate_hz, 22_050);
    assert_eq!(ready.total_bytes, fake_pcm.len() as u64);
    assert!(!ready.truncated);
    assert_eq!(
        engine.seen.lock().unwrap().as_slice(),
        &[(
            "en_US-test".to_string(),
            "Done. All tests passed.".to_string()
        )]
    );
    assert_eq!(engine.released.load(Ordering::SeqCst), 0);

    // Other owner cannot read OWNER's utterance.
    let err = service
        .read_audio_chunk(OTHER_OWNER, &ready.utterance_id, 0)
        .unwrap_err();
    assert_eq!(error_code(&err), "voice_utterance_unknown");

    // Read chunk 1 (128 KiB, eof = false) then chunk 2 (1024 bytes, eof = true).
    let c1 = service
        .read_audio_chunk(OWNER, &ready.utterance_id, 0)
        .unwrap();
    assert!(!c1.eof);
    let d1 = base64::engine::general_purpose::STANDARD
        .decode(&c1.pcm_base64)
        .unwrap();
    assert_eq!(d1.len(), VOICE_MAX_CHUNK_BYTES);

    let c2 = service
        .read_audio_chunk(OWNER, &ready.utterance_id, d1.len() as u64)
        .unwrap();
    assert!(c2.eof);
    let d2 = base64::engine::general_purpose::STANDARD
        .decode(&c2.pcm_base64)
        .unwrap();
    assert_eq!(d2.len(), 1024);

    let mut combined = d1;
    combined.extend_from_slice(&d2);
    assert_eq!(combined, fake_pcm);

    // Utterance is discarded after eof.
    let err = service
        .read_audio_chunk(OWNER, &ready.utterance_id, 0)
        .unwrap_err();
    assert_eq!(error_code(&err), "voice_utterance_unknown");

    // Cancel removes buffered utterance immediately.
    let u2 = service
        .speak_text(OWNER, "Cancel me.", true, None)
        .await
        .unwrap();
    assert_eq!(
        service.cancel_speak(OWNER, Some(&u2.utterance_id)),
        Some(u2.utterance_id.clone())
    );
    let err = service
        .read_audio_chunk(OWNER, &u2.utterance_id, 0)
        .unwrap_err();
    assert_eq!(error_code(&err), "voice_utterance_unknown");

    // Settings validation & persistence.
    let err = service
        .set_language(OWNER, Some("not-a-lang".into()), None)
        .unwrap_err();
    assert_eq!(error_code(&err), "voice_language_invalid");
    let err = service
        .set_voice(OWNER, Some("../escape".into()), None)
        .unwrap_err();
    assert_eq!(error_code(&err), "voice_invalid");

    let st = service
        .set_language(OWNER, Some("es".into()), None)
        .unwrap();
    assert_eq!(st.language.as_deref(), Some("es"));
    let st = service
        .set_voice(OWNER, Some("alloy".into()), None)
        .unwrap();
    assert_eq!(st.voice.as_deref(), Some("alloy"));

    let reloaded = VoiceService::new(tmp.path().to_path_buf());
    let st = reloaded.status(OWNER, None);
    assert_eq!(st.language.as_deref(), Some("es"));
    assert_eq!(st.voice.as_deref(), Some("alloy"));
}

// ---------------------------------------------------------------------------
// 6. Cloud voice Vault isolation, relock, redirects(0), and error scrubbing
// ---------------------------------------------------------------------------

#[tokio::test]
async fn cloud_voice_uses_vault_key_isolates_owners_and_refuses_relocked_vault() {
    for provider in [VoiceProvider::Openai, VoiceProvider::Elevenlabs] {
        let tmp = TestTempDir::new(&format!("voice-cloud-{provider:?}"));
        let pcm_body = vec![0x01_u8, 0x02, 0x03, 0x04, 0x05, 0x06];
        let (url, req_handle) = fake_cloud_server(
            200,
            "Content-Type: audio/pcm\r\n".to_string(),
            pcm_body.clone(),
        );
        let vault = setup_vault(tmp.path(), &format!("ok-{provider:?}"));

        let service = VoiceService::with_parts(
            tmp.path().to_path_buf(),
            VoiceCatalog::pinned(),
            Arc::new(ScriptedEngine {
                seen: Mutex::default(),
                pcm: Vec::new(),
                fail: true,
                released: AtomicUsize::new(0),
            }),
            CloudVoiceServices::for_test(url),
        );

        service.set_service(OWNER, provider, Some(&vault)).unwrap();
        assert_eq!(
            service.status(OWNER, Some(&vault)).key_state,
            VoiceKeyState::Missing
        );

        store_key(&vault, OWNER, provider, "synthetic-voice-api-key");
        assert_eq!(
            service.status(OWNER, Some(&vault)).key_state,
            VoiceKeyState::Saved
        );
        // Other owner has a different Vault handle and sees Missing.
        assert_eq!(
            service.status(OTHER_OWNER, Some(&vault)).key_state,
            VoiceKeyState::Missing
        );
        assert_ne!(vault_key(OWNER, provider), vault_key(OTHER_OWNER, provider));

        let ready = service
            .speak_text(OWNER, "Hello cloud voice.", false, Some(vault.clone()))
            .await
            .unwrap();
        assert_eq!(ready.sample_rate_hz, CLOUD_TTS_SAMPLE_RATE_HZ);
        assert_eq!(ready.total_bytes, pcm_body.len() as u64);

        let chunk = service
            .read_audio_chunk(OWNER, &ready.utterance_id, 0)
            .unwrap();
        assert!(chunk.eof);
        assert_eq!(
            base64::engine::general_purpose::STANDARD
                .decode(&chunk.pcm_base64)
                .unwrap(),
            pcm_body
        );

        let raw_req = String::from_utf8_lossy(&req_handle.join().unwrap()).to_string();
        if provider == VoiceProvider::Openai {
            assert!(raw_req.contains("Authorization: Bearer synthetic-voice-api-key\r\n"));
            assert!(raw_req.contains("\"model\":\"gpt-4o-mini-tts\""));
            assert!(raw_req.contains("\"response_format\":\"pcm\""));
        } else {
            assert!(raw_req.contains("xi-api-key: synthetic-voice-api-key\r\n"));
            assert!(raw_req.contains("\"model_id\":\"eleven_flash_v2_5\""));
        }

        // Key value never leaks into settings.json or serialized status.
        let saved = std::fs::read_to_string(tmp.join("settings.json")).unwrap();
        assert!(!saved.contains("synthetic-voice-api-key"));
        let status_json = serde_json::to_string(&service.status(OWNER, Some(&vault))).unwrap();
        assert!(!status_json.contains("synthetic-voice-api-key"));

        // Relocking the Vault immediately refuses speech without cache lag.
        crate::secret::lock_chariox_encrypted_vault(&vault.path).unwrap();
        assert_eq!(
            service.status(OWNER, Some(&vault)).key_state,
            VoiceKeyState::Locked
        );
        let err = service
            .speak_text(OWNER, "Should fail locked.", false, Some(vault.clone()))
            .await
            .unwrap_err();
        assert_eq!(error_code(&err), "voice_vault_locked");
    }
}

/// A chosen cloud voice at `url`. `own_voice`: the phone's own voice is downloaded.
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
async fn phone_with_a_cloud_voice(
    tmp: &TestTempDir,
    url: String,
    own_voice: bool,
) -> (
    Arc<VoiceService>,
    Arc<ScriptedEngine>,
    UserCredentialVaultConfig,
) {
    let files = [
        build_valid_piper_tar_gz(),
        b"model".to_vec(),
        b"{}".to_vec(),
    ];
    let [runtime, model, config] = files
        .each_ref()
        .map(|file| serve_bytes(file.clone(), true, 1).0);
    let engine = Arc::new(ScriptedEngine {
        seen: Mutex::default(),
        pcm: vec![1, 2, 3, 4],
        fail: false,
        released: AtomicUsize::new(0),
    });
    let service = VoiceService::with_parts(
        tmp.path().to_path_buf(),
        test_catalog(runtime, &files[0], model, &files[1], config, &files[2]),
        engine.clone(),
        CloudVoiceServices::for_test(url),
    );
    if own_voice {
        service.download_model(OWNER, None).unwrap();
        assert_eq!(
            settle_download(&service).await.model,
            VoiceModelState::Ready
        );
    }
    let vault = setup_vault(tmp.path(), "locked-phone");
    store_key(
        &vault,
        OWNER,
        VoiceProvider::Openai,
        "synthetic-voice-api-key",
    );
    service
        .set_service(OWNER, VoiceProvider::Openai, Some(&vault))
        .unwrap();
    (service, engine, vault)
}

/// Two sentences of an answer: the phone's own voice says both, soon, and the Room says why, once.
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
async fn own_voice_speaks(url: String, locked: bool, reason: &str) {
    use super::answer_voice::AnswerVoice;
    let tmp = TestTempDir::new("voice-locked-phone");
    let (service, engine, vault) = phone_with_a_cloud_voice(&tmp, url, true).await;
    if locked {
        crate::secret::lock_chariox_encrypted_vault(&vault.path).unwrap();
    }
    let started = Instant::now();
    let mut voice = AnswerVoice::default();
    for sentence in ["Milk is on your list.", "You have three things to do."] {
        let ready = voice
            .say(&service, OWNER, sentence, vault.clone())
            .await
            .unwrap();
        assert_eq!(ready.sample_rate_hz, 22_050, "the phone's own voice");
    }
    assert!(started.elapsed() < Duration::from_millis(2_800));
    assert_eq!(engine.seen.lock().unwrap().len(), 2);
    let (title, body) = voice.notice(&service).unwrap();
    assert_eq!(title, "The locked phone answered with its own voice");
    assert!(body.contains(reason), "{body}");
    assert_eq!(voice.notice(&service), None, "each reason is told once");
    // The person's choice stays.
    assert_eq!(service.selected_service(), VoiceProvider::Openai);
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[tokio::test]
async fn row_1409_the_locked_phone_speaks_with_its_own_voice_while_the_vault_is_locked() {
    let nobody = "http://127.0.0.1:1/speech".to_owned();
    own_voice_speaks(nobody, true, "The Vault is locked").await;
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[tokio::test]
async fn row_1409_the_locked_phone_speaks_with_its_own_voice_without_internet() {
    let nobody = "http://127.0.0.1:1/speech".to_owned();
    own_voice_speaks(nobody, false, "could not be reached").await;
    // Connected, but nothing comes back.
    let silent = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/speech", silent.local_addr().unwrap());
    own_voice_speaks(url, false, "took too long").await;
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[tokio::test]
async fn row_1409_the_locked_phone_speaks_with_its_own_voice_without_credit() {
    let refusal = br#"{"error":{"code":"insufficient_quota"}}"#.to_vec();
    let (url, _) = fake_cloud_server(429, String::new(), refusal);
    own_voice_speaks(url, false, "has no credit left").await;
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[tokio::test]
async fn row_1409_a_cloud_voice_that_works_says_the_answer_on_the_locked_phone() {
    use super::answer_voice::AnswerVoice;
    let tmp = TestTempDir::new("voice-locked-phone-cloud");
    let (base, _) = fake_cloud_server_multi(2, vec![1, 0, 2, 0]);
    let (service, engine, vault) = phone_with_a_cloud_voice(&tmp, base, true).await;
    let mut voice = AnswerVoice::default();
    for sentence in ["Milk is on your list.", "You have three things to do."] {
        let ready = voice
            .say(&service, OWNER, sentence, vault.clone())
            .await
            .unwrap();
        assert_eq!(ready.sample_rate_hz, CLOUD_TTS_SAMPLE_RATE_HZ);
    }
    assert!(engine.seen.lock().unwrap().is_empty());
    assert_eq!(voice.notice(&service), None);
}

/// Sends its first sound after `first` and the rest after `rest`.
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
fn slow_cloud_server(first: Duration, rest: Duration) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/speech", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let _ = chariox_kernel_base::test_support::http_fixture::read_http_request(&mut stream)
            .unwrap();
        std::thread::sleep(first);
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\n\x01\x00")
            .unwrap();
        let _ = stream.flush();
        std::thread::sleep(rest);
        let _ = stream.write_all(&[2, 0]);
        let _ = stream.flush();
        let _ = stream.shutdown(std::net::Shutdown::Write);
    });
    url
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[tokio::test]
async fn row_1409_a_slow_cloud_voice_is_heard_once_it_has_begun_or_when_no_other_can_speak() {
    use super::answer_voice::AnswerVoice;
    let ms = Duration::from_millis;
    let cases = [(ms(300), ms(2_200), true), (ms(2_500), ms(0), false)];
    let heard = cases.map(|(first, rest, own_voice)| async move {
        let tmp = TestTempDir::new("voice-locked-phone-slow");
        let url = slow_cloud_server(first, rest);
        let (service, engine, vault) = phone_with_a_cloud_voice(&tmp, url, own_voice).await;
        let mut voice = AnswerVoice::default();
        let ready = voice
            .say(&service, OWNER, "Milk is on your list.", vault)
            .await
            .unwrap();
        assert_eq!(ready.sample_rate_hz, CLOUD_TTS_SAMPLE_RATE_HZ);
        let pcm = ready.collect_all().await.unwrap();
        assert_eq!(pcm.len(), 4, "the whole sentence");
        assert!(engine.seen.lock().unwrap().is_empty());
        assert_eq!(voice.notice(&service), None);
    });
    let [begun, only] = heard;
    tokio::join!(begun, only);
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[tokio::test]
async fn row_1409_the_room_says_when_the_locked_phone_has_no_voice_at_all() {
    use super::answer_voice::AnswerVoice;
    let tmp = TestTempDir::new("voice-locked-phone-none");
    let nobody = "http://127.0.0.1:1/speech".to_owned();
    let (service, _, vault) = phone_with_a_cloud_voice(&tmp, nobody, false).await;
    let mut voice = AnswerVoice::default();
    let error = voice
        .say(&service, OWNER, "Milk is on your list.", vault)
        .await
        .unwrap_err();
    assert_eq!(error_code(&error), "voice_model_missing");
    let (title, body) = voice.notice(&service).unwrap();
    assert_eq!(title, "The locked phone could only show its answer");
    assert!(body.contains("could not be reached") && body.contains("Download it"));
}

#[tokio::test]
async fn cloud_voice_never_follows_redirects_and_scrubs_provider_errors() {
    // 1. Redirect refusal (`redirects(0)`): target server must never receive a request.
    let target_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    target_listener.set_nonblocking(true).unwrap();
    let target_addr = target_listener.local_addr().unwrap();
    let redirect_header = format!("Location: http://{target_addr}/steal\r\n");
    let (redirect_url, _req) = fake_cloud_server(302, redirect_header, b"moved".to_vec());
    let adapter = CloudVoiceServices::for_test(redirect_url);
    let err = adapter
        .synthesize(
            VoiceProvider::Openai,
            "synthetic-secret-key",
            "hello",
            None,
            || {},
        )
        .unwrap_err();
    assert_eq!(error_code(&err), "voice_synthesis_failed");
    assert!(!error_message(&err).contains("synthetic-secret-key"));
    assert!(
        matches!(target_listener.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock),
        "redirect target must never be contacted"
    );

    // 2. Typed errors never echo provider error bodies.
    for provider in [VoiceProvider::Openai, VoiceProvider::Elevenlabs] {
        for (status, body, expected_code) in [
            (
                401,
                r#"{"error":{"message":"synthetic-secret-echo"}}"#,
                "voice_bad_key",
            ),
            (
                403,
                r#"{"detail":{"status":"invalid_api_key","message":"synthetic-secret-echo"}}"#,
                "voice_bad_key",
            ),
            (
                402,
                r#"{"error":{"message":"synthetic-secret-echo"}}"#,
                "voice_quota",
            ),
            (
                429,
                r#"{"error":{"message":"synthetic-secret-echo"}}"#,
                "voice_quota",
            ),
            (
                401,
                r#"{"detail":{"status":"quota_exceeded","message":"synthetic-secret-echo"}}"#,
                "voice_quota",
            ),
            (
                503,
                r#"{"error":{"message":"synthetic-secret-echo"}}"#,
                "voice_network",
            ),
        ] {
            let (url, _handle) = fake_cloud_server(
                status,
                "Content-Type: application/json\r\n".to_string(),
                body.as_bytes().to_vec(),
            );
            let err = CloudVoiceServices::for_test(url)
                .synthesize(provider, "synthetic-secret-echo", "hello", None, || {})
                .unwrap_err();
            assert_eq!(error_code(&err), expected_code);
            assert!(
                !error_message(&err).contains("synthetic-secret-echo"),
                "provider body leaked in error message"
            );
        }
    }

    // 3. Invalid characters in key refused before any network dial.
    let err = CloudVoiceServices::for_test("http://127.0.0.1:1/unused".into())
        .synthesize(VoiceProvider::Openai, "bad\r\nheader", "hello", None, || {})
        .unwrap_err();
    assert_eq!(error_code(&err), "voice_bad_key");
}

fn fake_cloud_server_multi(
    requests: usize,
    body: Vec<u8>,
) -> (String, std::thread::JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}");
    let handle = std::thread::spawn(move || {
        let mut seen = Vec::with_capacity(requests);
        for _ in 0..requests {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut head = Vec::new();
            let mut byte = [0_u8; 1];
            while !head.ends_with(b"\r\n\r\n") {
                stream.read_exact(&mut byte).unwrap();
                head.push(byte[0]);
            }
            let content_len = String::from_utf8_lossy(&head)
                .lines()
                .find_map(|line| {
                    line.to_ascii_lowercase()
                        .strip_prefix("content-length:")
                        .map(|val| val.trim().parse::<usize>().unwrap())
                })
                .unwrap_or(0);
            let mut req_body = vec![0_u8; content_len];
            stream.read_exact(&mut req_body).unwrap();
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: audio/pcm\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .unwrap();
            stream.write_all(&body).unwrap();
            head.extend(req_body);
            seen.push(String::from_utf8_lossy(&head).into_owned());
        }
        seen
    });
    (base, handle)
}

fn install_mock_local_voice(dir: &Path, catalog: &VoiceCatalog) {
    let runtime = catalog.runtime.as_ref().expect("runtime spec");
    let exe = runtime.executable_path(dir);
    std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
    std::fs::write(&exe, b"fake-piper-binary").unwrap();
    std::fs::write(
        RuntimeSpec::installed_marker_path(dir),
        format!("{}\n", runtime.archive.sha256),
    )
    .unwrap();
    for voice in &catalog.voices {
        std::fs::write(
            voice.model_path(dir),
            vec![b'm'; voice.model.size_bytes as usize],
        )
        .unwrap();
        std::fs::write(
            voice.config_path(dir),
            vec![b'c'; voice.config.size_bytes as usize],
        )
        .unwrap();
    }
}

fn small_local_catalog() -> VoiceCatalog {
    test_catalog(
        "http://127.0.0.1:1/runtime.tar.gz".into(),
        b"synthetic-runtime",
        "http://127.0.0.1:1/model.onnx".into(),
        b"synthetic-model",
        "http://127.0.0.1:1/model.onnx.json".into(),
        b"{\"audio\":{\"sample_rate\":22050}}",
    )
}

struct BlockingEngine {
    calls: AtomicUsize,
    second_calls: AtomicUsize,
    started_tx: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
    release_rx: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
}

impl TtsEngine for BlockingEngine {
    fn synthesize(
        &self,
        _dir: &Path,
        voice: &VoiceSpec,
        text: &str,
    ) -> Result<SynthesizedAudio, DaemonError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if text == "second" {
            self.second_calls.fetch_add(1, Ordering::SeqCst);
        }
        if let Some(tx) = self.started_tx.lock().unwrap().take() {
            let _ = tx.send(());
        }
        if let Some(rx) = self.release_rx.lock().unwrap().take() {
            let _ = rx.recv_timeout(Duration::from_secs(5));
        }
        Ok(SynthesizedAudio {
            pcm: vec![0x01, 0x02, 0x03, 0x04],
            sample_rate_hz: voice.sample_rate_hz,
        })
    }

    fn release(&self) {}
}

#[tokio::test]
async fn voice_setting_is_scoped_per_provider_and_never_bleeds_across_switches() {
    let tmp = TestTempDir::new("voice-per-provider");
    let pcm_body = vec![0x10_u8, 0x20, 0x30, 0x40];
    let (base, req_handle) = fake_cloud_server_multi(4, pcm_body);
    let openai_url = format!("{base}/v1/audio/speech");
    let elevenlabs_url =
        format!("{base}/v1/text-to-speech/21m00Tcm4TlvDq8ikWAM/stream?output_format=pcm_24000");

    let vault = setup_vault(tmp.path(), "per-provider");
    store_key(&vault, OWNER, VoiceProvider::Openai, "synthetic-openai-key");
    store_key(
        &vault,
        OWNER,
        VoiceProvider::Elevenlabs,
        "synthetic-elevenlabs-key",
    );

    let service = VoiceService::with_parts(
        tmp.path().to_path_buf(),
        VoiceCatalog::pinned(),
        Arc::new(ScriptedEngine {
            seen: Mutex::default(),
            pcm: Vec::new(),
            fail: true,
            released: AtomicUsize::new(0),
        }),
        CloudVoiceServices::for_test_urls(openai_url, elevenlabs_url),
    );

    // 1. Set a Piper voice while Local is selected.
    let st = service
        .set_voice(OWNER, Some("es_ES-carlfm-x_low".into()), Some(&vault))
        .unwrap();
    assert_eq!(st.service, VoiceProvider::Local);
    assert_eq!(st.voice.as_deref(), Some("es_ES-carlfm-x_low"));

    // 2. Switch to OpenAI: Piper voice must NOT bleed into OpenAI status or request.
    let st = service
        .set_service(OWNER, VoiceProvider::Openai, Some(&vault))
        .unwrap();
    assert_eq!(st.voice, None);
    service
        .speak_text(OWNER, "Hello OpenAI default.", true, Some(vault.clone()))
        .await
        .unwrap();

    // 3. Set OpenAI voice and speak again.
    let st = service
        .set_voice(OWNER, Some("nova".into()), Some(&vault))
        .unwrap();
    assert_eq!(st.voice.as_deref(), Some("nova"));
    service
        .speak_text(OWNER, "Hello OpenAI nova.", true, Some(vault.clone()))
        .await
        .unwrap();

    // 4. Switch to ElevenLabs: OpenAI voice must NOT bleed into ElevenLabs URL.
    let st = service
        .set_service(OWNER, VoiceProvider::Elevenlabs, Some(&vault))
        .unwrap();
    assert_eq!(st.voice, None);
    service
        .speak_text(
            OWNER,
            "Hello ElevenLabs default.",
            true,
            Some(vault.clone()),
        )
        .await
        .unwrap();

    // 5. Set ElevenLabs voice and speak again.
    let st = service
        .set_voice(OWNER, Some("CustomVoice123".into()), Some(&vault))
        .unwrap();
    assert_eq!(st.voice.as_deref(), Some("CustomVoice123"));
    service
        .speak_text(OWNER, "Hello ElevenLabs custom.", true, Some(vault.clone()))
        .await
        .unwrap();

    let requests = req_handle.join().unwrap();
    assert_eq!(requests.len(), 4);
    assert!(
        requests[0].contains("\"voice\":\"alloy\""),
        "OpenAI should use default voice, got: {}",
        requests[0]
    );
    assert!(!requests[0].contains("es_ES-carlfm-x_low"));
    assert!(
        requests[1].contains("\"voice\":\"nova\""),
        "OpenAI should use its own override, got: {}",
        requests[1]
    );
    assert!(
        requests[2].starts_with(
            "POST /v1/text-to-speech/21m00Tcm4TlvDq8ikWAM/stream?output_format=pcm_24000 "
        ),
        "ElevenLabs should use default voice ID on /stream, got: {}",
        requests[2]
    );
    assert!(!requests[2].contains("/nova"));
    assert!(
        requests[3]
            .starts_with("POST /v1/text-to-speech/CustomVoice123/stream?output_format=pcm_24000 "),
        "ElevenLabs should use its own override on /stream, got: {}",
        requests[3]
    );
    assert!(
        super::remote::DEFAULT_ELEVENLABS_URL.contains("/stream?output_format=pcm_24000"),
        "default ElevenLabs endpoint must use /stream"
    );

    // 6. Switching back preserves each provider's override independently.
    let st = service
        .set_service(OWNER, VoiceProvider::Openai, Some(&vault))
        .unwrap();
    assert_eq!(st.voice.as_deref(), Some("nova"));
    let st = service
        .set_service(OWNER, VoiceProvider::Local, Some(&vault))
        .unwrap();
    assert_eq!(st.voice.as_deref(), Some("es_ES-carlfm-x_low"));

    // Clearing Local voice leaves OpenAI and ElevenLabs intact.
    let st = service.set_voice(OWNER, None, Some(&vault)).unwrap();
    assert_eq!(st.voice, None);
    assert_eq!(service.voice_for(OWNER, VoiceProvider::Local), None);
    assert_eq!(
        service.voice_for(OWNER, VoiceProvider::Openai).as_deref(),
        Some("nova")
    );
    assert_eq!(
        service
            .voice_for(OWNER, VoiceProvider::Elevenlabs)
            .as_deref(),
        Some("CustomVoice123")
    );
    let st = service
        .set_service(OWNER, VoiceProvider::Openai, Some(&vault))
        .unwrap();
    assert_eq!(st.voice.as_deref(), Some("nova"));
    let st = service
        .set_service(OWNER, VoiceProvider::Elevenlabs, Some(&vault))
        .unwrap();
    assert_eq!(st.voice.as_deref(), Some("CustomVoice123"));

    // Persisted per-provider overrides survive service reload.
    let reloaded = VoiceService::new(tmp.path().to_path_buf());
    assert_eq!(reloaded.voice_for(OWNER, VoiceProvider::Local), None);
    assert_eq!(
        reloaded.voice_for(OWNER, VoiceProvider::Openai).as_deref(),
        Some("nova")
    );
    assert_eq!(
        reloaded
            .voice_for(OWNER, VoiceProvider::Elevenlabs)
            .as_deref(),
        Some("CustomVoice123")
    );

    // Clearing the configured service refuses `set_voice` cleanly.
    service.clear_service(OWNER, Some(&vault)).unwrap();
    let err = service
        .set_voice(OWNER, Some("nova".into()), Some(&vault))
        .unwrap_err();
    assert_eq!(error_code(&err), "voice_not_configured");
}

#[tokio::test]
async fn queued_speak_cancelled_before_permit_never_invokes_engine() {
    let tmp = TestTempDir::new("voice-queued-cancel");
    let catalog = small_local_catalog();
    install_mock_local_voice(tmp.path(), &catalog);

    let (started_tx, started_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let engine = Arc::new(BlockingEngine {
        calls: AtomicUsize::new(0),
        second_calls: AtomicUsize::new(0),
        started_tx: Mutex::new(Some(started_tx)),
        release_rx: Mutex::new(Some(release_rx)),
    });

    let service = VoiceService::with_parts(
        tmp.path().to_path_buf(),
        catalog,
        engine.clone(),
        CloudVoiceServices::default(),
    );

    let svc1 = service.clone();
    let task1 =
        tokio::spawn(async move { svc1.speak_text(OTHER_OWNER, "first", true, None).await });
    started_rx.await.unwrap();

    let svc2 = service.clone();
    let task2 = tokio::spawn(async move { svc2.speak_text(OWNER, "second", true, None).await });
    tokio::time::sleep(Duration::from_millis(20)).await;

    // Cancel OWNER while task2 is queued behind task1 on `self.synthesizing`.
    service.cancel_speak(OWNER, None);
    release_tx.send(()).unwrap();

    task1
        .await
        .unwrap()
        .expect("first synthesis should succeed");
    let err = task2.await.unwrap().unwrap_err();
    assert_eq!(error_code(&err), "voice_cancelled");
    assert_eq!(engine.calls.load(Ordering::SeqCst), 1);
    assert_eq!(engine.second_calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn queued_speak_aborts_when_service_changes_while_waiting() {
    for clear_instead_of_switch in [false, true] {
        let tmp = TestTempDir::new(if clear_instead_of_switch {
            "voice-queued-service-clear"
        } else {
            "voice-queued-service-change"
        });
        let catalog = small_local_catalog();
        install_mock_local_voice(tmp.path(), &catalog);

        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let engine = Arc::new(BlockingEngine {
            calls: AtomicUsize::new(0),
            second_calls: AtomicUsize::new(0),
            started_tx: Mutex::new(Some(started_tx)),
            release_rx: Mutex::new(Some(release_rx)),
        });

        let service = VoiceService::with_parts(
            tmp.path().to_path_buf(),
            catalog,
            engine.clone(),
            CloudVoiceServices::default(),
        );

        let svc1 = service.clone();
        let task1 =
            tokio::spawn(async move { svc1.speak_text(OTHER_OWNER, "first", true, None).await });
        started_rx.await.unwrap();

        let svc2 = service.clone();
        let task2 = tokio::spawn(async move { svc2.speak_text(OWNER, "second", true, None).await });
        tokio::time::sleep(Duration::from_millis(20)).await;

        // Change or clear service while task2 is queued on `self.synthesizing`.
        if clear_instead_of_switch {
            service.clear_service(OWNER, None).unwrap();
        } else {
            service
                .set_service(OWNER, VoiceProvider::Openai, None)
                .unwrap();
        }
        release_tx.send(()).unwrap();

        task1
            .await
            .unwrap()
            .expect("first synthesis should succeed");
        let err = task2.await.unwrap().unwrap_err();
        assert_eq!(error_code(&err), "voice_service_changed");
        assert_eq!(engine.calls.load(Ordering::SeqCst), 1);
        assert_eq!(engine.second_calls.load(Ordering::SeqCst), 0);
    }
}

#[tokio::test]
async fn raw_speak_text_rejects_oversized_input_without_invoking_engine() {
    let tmp = TestTempDir::new("voice-raw-cap");
    let catalog = small_local_catalog();
    install_mock_local_voice(tmp.path(), &catalog);

    let engine = Arc::new(ScriptedEngine {
        seen: Mutex::new(Vec::new()),
        pcm: vec![0x01, 0x02, 0x03, 0x04],
        fail: false,
        released: AtomicUsize::new(0),
    });
    let service = VoiceService::with_parts(
        tmp.path().to_path_buf(),
        catalog,
        engine.clone(),
        CloudVoiceServices::default(),
    );

    let too_long = "a".repeat(MAX_RAW_SPEAK_CHARS + 1);
    let err = service
        .speak_text(OWNER, &too_long, true, None)
        .await
        .unwrap_err();
    assert_eq!(error_code(&err), "voice_text_too_long");
    assert!(
        engine.seen.lock().unwrap().is_empty(),
        "oversized raw input must be rejected before synthesis"
    );

    let at_limit = "a".repeat(MAX_RAW_SPEAK_CHARS);
    let ready = service
        .speak_text(OWNER, &at_limit, true, None)
        .await
        .unwrap();
    assert_eq!(ready.spoken_text.chars().count(), MAX_RAW_SPEAK_CHARS);
    assert_eq!(engine.seen.lock().unwrap().len(), 1);
}

#[test]
fn runtime_is_installed_requires_matching_sha256_marker() {
    let tmp = TestTempDir::new("voice-runtime-marker");
    let catalog = small_local_catalog();
    let runtime = catalog.runtime.as_ref().unwrap();

    assert!(!runtime.is_installed(tmp.path()));

    let exe = runtime.executable_path(tmp.path());
    std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
    std::fs::write(&exe, b"fake-piper").unwrap();
    assert!(
        !runtime.is_installed(tmp.path()),
        "runtime without .installed-sha256 marker must not be treated as installed"
    );

    std::fs::write(
        RuntimeSpec::installed_marker_path(tmp.path()),
        "wrong-sha\n",
    )
    .unwrap();
    assert!(!runtime.is_installed(tmp.path()));

    std::fs::write(
        RuntimeSpec::installed_marker_path(tmp.path()),
        format!("{}\n", runtime.archive.sha256),
    )
    .unwrap();
    assert!(runtime.is_installed(tmp.path()));
}

// ---------------------------------------------------------------------------
// 7. Live Piper -> Whisper round-trip test (#[ignore])
// ---------------------------------------------------------------------------

fn linear_resample_pcm16_to_16khz(pcm: &[u8], from_hz: u32) -> Vec<u8> {
    let samples: Vec<f32> = pcm
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| f32::from(i16::from_le_bytes(*pair)))
        .collect();
    if samples.is_empty() || from_hz == 16_000 {
        return pcm.to_vec();
    }
    let ratio = f64::from(from_hz) / 16_000.0;
    let out_len = ((samples.len() as f64) / ratio).floor() as usize;
    let mut out = Vec::with_capacity(out_len * 2);
    for i in 0..out_len {
        let src = (i as f64) * ratio;
        let idx = src.floor() as usize;
        let frac = (src - idx as f64) as f32;
        let s0 = samples[idx.min(samples.len() - 1)];
        let s1 = samples[(idx + 1).min(samples.len() - 1)];
        let interp = (s0 + (s1 - s0) * frac).round().clamp(-32768.0, 32767.0) as i16;
        out.extend_from_slice(&interp.to_le_bytes());
    }
    out
}

fn pcm16_rms(pcm: &[u8]) -> f64 {
    let count = pcm.len() / 2;
    if count == 0 {
        return 0.0;
    }
    let sum_sq: f64 = pcm
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| {
            let sample = f64::from(i16::from_le_bytes(*pair)) / 32768.0;
            sample * sample
        })
        .sum();
    (sum_sq / count as f64).sqrt()
}

fn resolve_live_cache_root(
    voice_cache_env: Option<PathBuf>,
    chariox_home_env: Option<PathBuf>,
    home_env: Option<PathBuf>,
) -> Option<PathBuf> {
    if let Some(dir) = voice_cache_env.filter(|path| !path.as_os_str().is_empty()) {
        return Some(dir);
    }
    if let Some(chariox_home) = chariox_home_env.filter(|path| !path.as_os_str().is_empty()) {
        return Some(chariox_home.join("live-cache"));
    }
    home_env
        .filter(|path| !path.as_os_str().is_empty())
        .map(|home| home.join(".chariox/dev/voice/live-cache"))
}

fn live_cache_dirs() -> (Option<TestTempDir>, PathBuf, PathBuf) {
    let resolved = resolve_live_cache_root(
        std::env::var_os("CHARIOX_VOICE_LIVE_CACHE").map(PathBuf::from),
        std::env::var_os("CHARIOX_HOME").map(PathBuf::from),
        std::env::var_os("HOME").map(PathBuf::from),
    );
    match resolved {
        Some(root) => (None, root.join("voice"), root.join("dictation")),
        None => {
            let tmp = TestTempDir::new("voice-live-cache");
            let voice = tmp.join("voice");
            let dictation = tmp.join("dictation");
            (Some(tmp), voice, dictation)
        }
    }
}

#[test]
fn live_cache_root_resolves_env_precedence_and_falls_back_to_none() {
    assert_eq!(
        resolve_live_cache_root(
            Some(PathBuf::from("/custom/voice-cache")),
            Some(PathBuf::from("/custom/chariox")),
            Some(PathBuf::from("/home/alice")),
        ),
        Some(PathBuf::from("/custom/voice-cache"))
    );
    assert_eq!(
        resolve_live_cache_root(
            Some(PathBuf::new()),
            Some(PathBuf::from("/custom/chariox")),
            Some(PathBuf::from("/home/alice")),
        ),
        Some(PathBuf::from("/custom/chariox/live-cache"))
    );
    assert_eq!(
        resolve_live_cache_root(None, None, Some(PathBuf::from("/home/alice"))),
        Some(PathBuf::from("/home/alice/.chariox/dev/voice/live-cache"))
    );
    assert_eq!(
        resolve_live_cache_root(None, Some(PathBuf::new()), Some(PathBuf::new())),
        None
    );
}

#[ignore]
#[tokio::test]
async fn live_piper_to_whisper_roundtrip() {
    let (_temp_guard, voice_dir, dictation_dir) = live_cache_dirs();
    std::fs::create_dir_all(&voice_dir).unwrap();
    std::fs::create_dir_all(&dictation_dir).unwrap();

    // 1. Download (or reuse) Piper runtime + en_US-ljspeech-medium.
    let voice = VoiceService::new(voice_dir);
    voice.download_model(OWNER, None).unwrap();
    let voice_status = {
        let mut final_status = None;
        for _ in 0..6000 {
            let status = voice.status(OWNER, None);
            if matches!(
                status.model,
                VoiceModelState::Ready | VoiceModelState::Failed { .. }
            ) {
                final_status = Some(status);
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        final_status.expect("Piper download did not finish in time")
    };
    assert_eq!(
        voice_status.model,
        VoiceModelState::Ready,
        "Piper download failed: {:?}",
        voice_status.model
    );

    // 2. Synthesize target sentence and read all chunks.
    let sentence = "The build finished with zero errors.";
    let synth_started = Instant::now();
    let ready = voice
        .speak_text(OWNER, sentence, false, None)
        .await
        .expect("Piper synthesis succeeded");
    let synth_elapsed = synth_started.elapsed();
    assert_eq!(ready.sample_rate_hz, 22_050);

    let mut raw_pcm = Vec::with_capacity(ready.total_bytes as usize);
    let mut offset = 0_u64;
    loop {
        let chunk = voice
            .read_audio_chunk(OWNER, &ready.utterance_id, offset)
            .unwrap();
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(&chunk.pcm_base64)
            .unwrap();
        offset += bytes.len() as u64;
        raw_pcm.extend_from_slice(&bytes);
        if chunk.eof {
            break;
        }
    }
    assert_eq!(raw_pcm.len() as u64, ready.total_bytes);

    let rms = pcm16_rms(&raw_pcm);
    assert!(
        rms > 0.01,
        "synthesized audio is unexpectedly quiet: rms={rms}"
    );

    // 3. Resample 22,050 Hz -> 16,000 Hz mono s16le PCM.
    let pcm_16k = linear_resample_pcm16_to_16khz(&raw_pcm, ready.sample_rate_hz);

    // 4. Download (or reuse) Whisper model and transcribe back.
    let dictation = crate::dictation::DictationService::new(dictation_dir);
    dictation
        .handle(OWNER, crate::local::DictationCommand::DownloadModel)
        .await
        .unwrap();
    loop {
        let res = dictation
            .handle(OWNER, crate::local::DictationCommand::Status)
            .await
            .unwrap();
        if let crate::local::DictationResult::Status { status } = res {
            match status.model {
                crate::local::DictationModelState::Ready => break,
                crate::local::DictationModelState::Failed { reason } => {
                    panic!("Whisper download failed: {reason}");
                }
                _ => tokio::time::sleep(Duration::from_millis(200)).await,
            }
        }
    }

    // Pad with 0.25s silence on each end so Whisper hears clean boundaries.
    let pad = vec![0_u8; 16_000 * 2 / 4];
    let mut padded = Vec::with_capacity(pad.len() * 2 + pcm_16k.len());
    padded.extend_from_slice(&pad);
    padded.extend_from_slice(&pcm_16k);
    padded.extend_from_slice(&pad);

    let upload_id = "voice-roundtrip";
    let mut upload_offset = 0_u64;
    for chunk in padded.chunks(128 * 1024) {
        dictation
            .handle(
                OWNER,
                crate::local::DictationCommand::AppendAudio {
                    upload_id: upload_id.to_string(),
                    offset: upload_offset,
                    pcm_base64: base64::engine::general_purpose::STANDARD.encode(chunk),
                },
            )
            .await
            .unwrap();
        upload_offset += chunk.len() as u64;
    }

    let result = dictation
        .handle(
            OWNER,
            crate::local::DictationCommand::Transcribe {
                upload_id: upload_id.to_string(),
                context: None,
            },
        )
        .await
        .unwrap();
    let transcript = match result {
        crate::local::DictationResult::Transcript { text, .. } => text,
        other => panic!("unexpected dictation result: {other:?}"),
    };

    println!(
        "LIVE PIPER->WHISPER ROUNDTRIP: synth_ms={} pcm_bytes={} rms={:.4} transcript={:?}",
        synth_elapsed.as_millis(),
        raw_pcm.len(),
        rms,
        transcript
    );

    let normalized: String = transcript
        .to_ascii_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || c.is_whitespace())
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    assert!(
        (normalized.contains("build") || normalized.contains("built"))
            && normalized.contains("finished")
            && normalized.contains("zero")
            && normalized.contains("error"),
        "expected transcript matching {sentence:?}, got {transcript:?} (normalized: {normalized:?})"
    );
}

/// Row 1965: the first call on a live voice is told once, also after a restart, and for each owner separately.
#[test]
fn row_1965_the_first_use_of_a_live_voice_is_remembered_for_each_owner() {
    let tmp = TestTempDir::new("voice-live-used");
    let service = VoiceService::new(tmp.path().to_path_buf());
    assert!(!service.live_voice_was_used(OWNER));
    assert!(service
        .note_live_voice_used(OWNER, "OpenAI live voice")
        .unwrap());
    assert!(!service
        .note_live_voice_used(OWNER, "OpenAI live voice")
        .unwrap());

    let reloaded = VoiceService::new(tmp.path().to_path_buf());
    assert!(reloaded.live_voice_was_used(OWNER));
    assert!(!reloaded
        .note_live_voice_used(OWNER, "OpenAI live voice")
        .unwrap());
    assert!(!reloaded.live_voice_was_used("another-owner"));
}

/// Row 1248 (small speaker commit): CloudVoiceServices reuses one HTTP keep-alive connection to OpenAI
/// across consecutive sentences instead of opening a fresh TCP/TLS connection per sentence.
#[test]
fn cloud_tts_reuses_http_connection_across_consecutive_sentences() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let accepts = Arc::new(AtomicUsize::new(0));
    let requests = Arc::new(AtomicUsize::new(0));
    let accepts_bg = accepts.clone();
    let requests_bg = requests.clone();

    let server = std::thread::spawn(move || {
        let pcm = vec![0x11u8; 64];
        let header = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nConnection: keep-alive\r\nContent-Length: {}\r\n\r\n",
            pcm.len()
        );
        listener.set_nonblocking(false).unwrap();
        while requests_bg.load(Ordering::SeqCst) < 2 {
            let (mut stream, _) = listener.accept().unwrap();
            accepts_bg.fetch_add(1, Ordering::SeqCst);
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            loop {
                let mut buf = Vec::new();
                let mut byte = [0u8; 1];
                let mut header_end = None;
                while stream.read(&mut byte).unwrap_or(0) == 1 {
                    buf.push(byte[0]);
                    if buf.ends_with(b"\r\n\r\n") {
                        header_end = Some(buf.len());
                        break;
                    }
                }
                let Some(end) = header_end else {
                    break;
                };
                let head_str = String::from_utf8_lossy(&buf[..end]);
                let content_len: usize = head_str
                    .lines()
                    .find_map(|line| {
                        let (name, val) = line.split_once(':')?;
                        name.eq_ignore_ascii_case("content-length")
                            .then(|| val.trim().parse().ok())
                            .flatten()
                    })
                    .unwrap_or(0);
                let mut body = vec![0u8; content_len];
                if content_len > 0 && stream.read_exact(&mut body).is_err() {
                    break;
                }
                stream.write_all(header.as_bytes()).unwrap();
                stream.write_all(&pcm).unwrap();
                stream.flush().unwrap();
                if requests_bg.fetch_add(1, Ordering::SeqCst) + 1 >= 2 {
                    break;
                }
            }
        }
    });

    let services = CloudVoiceServices::for_test(format!("http://{addr}/v1/audio/speech"));
    let first = services
        .synthesize(
            VoiceProvider::Openai,
            "sk-test-key",
            "First sentence.",
            None,
            || {},
        )
        .expect("first sentence succeeds");
    assert_eq!(first.pcm.len(), 64);
    let second = services
        .synthesize(
            VoiceProvider::Openai,
            "sk-test-key",
            "Second sentence.",
            None,
            || {},
        )
        .expect("second sentence succeeds");
    assert_eq!(second.pcm.len(), 64);

    server.join().unwrap();
    assert_eq!(requests.load(Ordering::SeqCst), 2);
    assert_eq!(
        accepts.load(Ordering::SeqCst),
        1,
        "consecutive OpenAI TTS sentences must reuse one HTTP keep-alive connection"
    );
}

/// Helper: starts a watched local read-aloud conversation on `VoiceService` and returns the service,
/// engine, conversations registry, and watch handle (kept alive so the quiet flush fires).
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
async fn watched_read_aloud(
    tmp: &TestTempDir,
) -> (
    Arc<VoiceService>,
    Arc<ScriptedEngine>,
    Arc<crate::voice::conversation::VoiceConversations>,
    crate::voice::conversation::ConversationWatch,
) {
    use crate::local::VoiceConversationTarget;
    use crate::voice::conversation::{NewReadAloud, VoiceConversations};
    let nobody = "http://127.0.0.1:1/speech".to_owned();
    let (service, engine, _) = phone_with_a_cloud_voice(tmp, nobody, true).await;
    service
        .set_service(OWNER, VoiceProvider::Local, None)
        .unwrap();
    let device = Arc::new(crate::device::DeviceServices::new(
        crate::device::DeviceEnvironment::without_buses(tmp.path()),
    ));
    let conversations = VoiceConversations::new(
        crate::voice_capabilities::DuplexSessionManager::new(),
        device,
    );
    let started = conversations
        .start_read_aloud(NewReadAloud {
            owner_id: OWNER.to_owned(),
            from_device_screen: false,
            target: VoiceConversationTarget {
                session_id: "room".to_owned(),
                agent_id: "agent".to_owned(),
            },
            agent_name: "Sol".to_owned(),
            voice: service.clone(),
            vault: None,
            vault_open: None,
        })
        .await
        .unwrap();
    let listening = conversations
        .watch(OWNER, &started.conversation_id)
        .unwrap();
    (service, engine, conversations, listening)
}

/// Row 2158: with the speaker on, a reply read aloud keeps times after a colon and skips lone code.
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[tokio::test]
async fn row_2158_a_reply_read_aloud_keeps_the_time_after_a_colon() {
    let tmp = TestTempDir::new("voice-read-aloud-2158");
    let (service, engine, conversations, _listening) = watched_read_aloud(&tmp).await;
    let reply = "Your next meetings are: at 9:30 and at 14:00. The command is: \
                 `chariox trains --from here --to there --today`. Shall I wake you?";
    service
        .replies()
        .publish("room", "agent", None, reply.as_bytes(), false);
    let said = || -> Vec<String> {
        let seen = engine.seen.lock().unwrap();
        seen.iter().map(|(_, text)| text.clone()).collect()
    };
    let started = Instant::now();
    while said().last().is_none_or(|last| last != "Shall I wake you?") {
        assert!(started.elapsed() < Duration::from_secs(6), "{:?}", said());
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        said(),
        [
            "Your next meetings are:",
            "at 9:30 and at 14:00.",
            "The command is:",
            "Shall I wake you?",
        ]
    );
    assert_eq!(
        conversations.list(OWNER).len(),
        1,
        "code alone does not end the reading"
    );
}

/// Row 2165: with the speaker on, a fenced code block with an empty line and colon is skipped and
/// the sentence after it is read aloud.
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[tokio::test]
async fn row_2165_a_reply_read_aloud_skips_code_block_with_blank_line_and_colon() {
    let tmp = TestTempDir::new("voice-read-aloud-2165");
    let (service, engine, _conversations, _listening) = watched_read_aloud(&tmp).await;
    let reply = "Run this:\n```sh\ncd app\n\ncargo build: release\n```\nThen tell me what you see.";
    service
        .replies()
        .publish("room", "agent", None, reply.as_bytes(), false);
    let said = || -> Vec<String> {
        let seen = engine.seen.lock().unwrap();
        seen.iter().map(|(_, text)| text.clone()).collect()
    };
    let started = Instant::now();
    while said()
        .last()
        .is_none_or(|last| last != "Then tell me what you see.")
    {
        assert!(started.elapsed() < Duration::from_secs(6), "{:?}", said());
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(said(), ["Run this:", "Then tell me what you see."]);
}

/// Row 2176: a reply that begins with code and pauses past READ_ALOUD_QUIET inside the block does
/// not announce "Done. I updated the code." before the words after the block arrive.
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[tokio::test]
async fn row_2176_a_reply_read_aloud_pausing_inside_leading_code_does_not_announce_only_code() {
    let tmp = TestTempDir::new("voice-read-aloud-2176");
    let (service, engine, _conversations, _listening) = watched_read_aloud(&tmp).await;
    let said = || -> Vec<String> {
        let seen = engine.seen.lock().unwrap();
        seen.iter().map(|(_, text)| text.clone()).collect()
    };
    service
        .replies()
        .publish("room", "agent", Some("a"), b"```sh\ncd app\n", false);
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(
        said(),
        Vec::<String>::new(),
        "pause inside an open leading code block must not announce only code"
    );
    service.replies().publish(
        "room",
        "agent",
        Some("a"),
        b"cargo build\n```\nNow run the tests.",
        false,
    );
    let started = Instant::now();
    while said()
        .last()
        .is_none_or(|last| last != "Now run the tests.")
    {
        assert!(started.elapsed() < Duration::from_secs(6), "{:?}", said());
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(said(), ["Now run the tests."]);
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
fn read_full_http_request(stream: &mut std::net::TcpStream) -> bool {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        if stream.read_exact(&mut byte).is_err() {
            return false;
        }
        head.push(byte[0]);
    }
    let content_len = String::from_utf8_lossy(&head)
        .lines()
        .find_map(|line| {
            let (k, v) = line.split_once(':')?;
            k.eq_ignore_ascii_case("content-length")
                .then(|| v.trim().parse::<usize>().ok())
                .flatten()
        })
        .unwrap_or(0);
    let mut body = vec![0u8; content_len];
    if content_len > 0 && stream.read_exact(&mut body).is_err() {
        return false;
    }
    true
}

/// Row 3205 step 3: a cloud answer must become playable once ~200 ms of PCM arrives,
/// well before a multi-chunk sentence download finishes, and deliver every byte in order.
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[tokio::test]
async fn row_3205_cloud_answer_becomes_playable_before_sentence_download_finishes() {
    use super::answer_voice::{
        AnswerPcmSink, AnswerVoice, PlayOutcome, PlayoutClock, PLAYOUT_PREBUFFER,
    };

    struct RecordingSink {
        writes: Vec<(Instant, Vec<u8>)>,
    }
    impl AnswerPcmSink for RecordingSink {
        fn write_pcm<'a>(
            &'a mut self,
            pcm: &'a [u8],
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = std::io::Result<()>> + Send + 'a>>
        {
            self.writes.push((Instant::now(), pcm.to_vec()));
            Box::pin(async { Ok(()) })
        }
    }

    let tmp = TestTempDir::new("voice-row3205-stream-ttfa");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1/audio/speech", listener.local_addr().unwrap());
    let mut expected_pcm = Vec::with_capacity(12 * 4_800);
    for idx in 0..12u8 {
        expected_pcm.extend(std::iter::repeat_n(idx.wrapping_add(1), 4_800));
    }
    let server = std::thread::spawn(move || {
        let Ok((mut stream, _)) = listener.accept() else {
            return;
        };
        if !read_full_http_request(&mut stream) {
            return;
        }
        std::thread::sleep(Duration::from_millis(80));
        let headers = b"HTTP/1.1 200 OK\r\nContent-Type: audio/pcm\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
        if stream.write_all(headers).is_err() {
            return;
        }
        let _ = stream.flush();
        // 12 x 4800 B (1.2 s of 24 kHz mono s16le) paced every 80 ms (~960 ms total download).
        for idx in 0..12u8 {
            let payload = vec![idx.wrapping_add(1); 4_800];
            let hdr = format!("{:x}\r\n", payload.len());
            if stream.write_all(hdr.as_bytes()).is_err()
                || stream.write_all(&payload).is_err()
                || stream.write_all(b"\r\n").is_err()
                || stream.flush().is_err()
            {
                return;
            }
            if idx + 1 < 12 {
                std::thread::sleep(Duration::from_millis(80));
            }
        }
        let _ = stream.write_all(b"0\r\n\r\n");
        let _ = stream.flush();
    });

    let (service, engine, vault) = phone_with_a_cloud_voice(&tmp, url, true).await;
    let mut voice = AnswerVoice::default();
    let started = Instant::now();
    let mut ready = voice
        .say(&service, OWNER, "Your answer starts right away.", vault)
        .await
        .unwrap();
    let elapsed = started.elapsed();
    let min_prebuffer =
        (CLOUD_TTS_SAMPLE_RATE_HZ as usize * 2 * PLAYOUT_PREBUFFER.as_millis() as usize) / 1_000;
    assert_eq!(ready.sample_rate_hz, CLOUD_TTS_SAMPLE_RATE_HZ);
    assert!(
        ready.buffered_bytes() >= min_prebuffer,
        "expected >= {min_prebuffer} B (~0.2 s) in hand before playout, got {}",
        ready.buffered_bytes()
    );
    assert!(
        elapsed < Duration::from_millis(550),
        "expected playable audio once ~200 ms arrived (< 550 ms), waited {elapsed:?} for full sentence"
    );

    let mut sink = RecordingSink { writes: Vec::new() };
    let mut clock = PlayoutClock::default();
    let mut first_write_at = None;
    let outcome = ready
        .play_into(
            &mut sink,
            &mut clock,
            || {
                first_write_at.get_or_insert(started.elapsed());
            },
            || {},
        )
        .await
        .unwrap();
    assert_eq!(outcome, PlayOutcome::Finished);
    assert!(
        first_write_at.unwrap() < Duration::from_millis(550),
        "first speaker write must happen before full sentence download: {:?}",
        first_write_at
    );
    let played: Vec<u8> = sink
        .writes
        .into_iter()
        .flat_map(|(_, bytes)| bytes)
        .collect();
    assert_eq!(played, expected_pcm, "no bytes lost, reordered, or altered");
    assert!(engine.seen.lock().unwrap().is_empty());
    let _ = server.join();
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
fn sine_pcm_24khz(samples: usize, amplitude: f64) -> Vec<u8> {
    let mut out = Vec::with_capacity(samples * 2);
    for i in 0..samples {
        let t = i as f64 / f64::from(CLOUD_TTS_SAMPLE_RATE_HZ);
        let v = (amplitude * (2.0 * std::f64::consts::PI * 440.0 * t).sin()).round() as i16;
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

/// Row 3205 step 3: a brief network stall within the ~0.2 s cushion produces neither gap nor click,
/// delivering bit-exact PCM on cadence.
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[tokio::test]
async fn row_3205_playout_absorbs_short_network_stall_without_gap_or_click() {
    use super::answer_voice::{AnswerPcmSink, AnswerVoice, PlayOutcome, PlayoutClock};

    struct TimedSink {
        writes: Vec<(Instant, Vec<u8>)>,
    }
    impl AnswerPcmSink for TimedSink {
        fn write_pcm<'a>(
            &'a mut self,
            pcm: &'a [u8],
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = std::io::Result<()>> + Send + 'a>>
        {
            self.writes.push((Instant::now(), pcm.to_vec()));
            Box::pin(async { Ok(()) })
        }
    }

    let tmp = TestTempDir::new("voice-row3205-short-stall");
    // 600 ms of 440 Hz sine wave at 24 kHz (28_800 B).
    let pcm = sine_pcm_24khz(14_400, 18_000.0);
    let server_pcm = pcm.clone();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1/audio/speech", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let Ok((mut stream, _)) = listener.accept() else {
            return;
        };
        if !read_full_http_request(&mut stream) {
            return;
        }
        let headers = b"HTTP/1.1 200 OK\r\nContent-Type: audio/pcm\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
        let _ = stream.write_all(headers);
        // First 240 ms (11_520 B) immediately, then a 130 ms network stall, then remaining 360 ms.
        let (first, rest) = server_pcm.split_at(11_520);
        let _ = stream.write_all(format!("{:x}\r\n", first.len()).as_bytes());
        let _ = stream.write_all(first);
        let _ = stream.write_all(b"\r\n");
        let _ = stream.flush();
        std::thread::sleep(Duration::from_millis(130));
        let _ = stream.write_all(format!("{:x}\r\n", rest.len()).as_bytes());
        let _ = stream.write_all(rest);
        let _ = stream.write_all(b"\r\n0\r\n\r\n");
        let _ = stream.flush();
    });

    let (service, _, vault) = phone_with_a_cloud_voice(&tmp, url, true).await;
    let mut voice = AnswerVoice::default();
    let mut stream = voice
        .say(&service, OWNER, "Testing short stall resilience.", vault)
        .await
        .unwrap();
    let mut sink = TimedSink { writes: Vec::new() };
    let mut clock = PlayoutClock::default();
    let outcome = stream
        .play_into(&mut sink, &mut clock, || {}, || {})
        .await
        .unwrap();
    assert_eq!(outcome, PlayOutcome::Finished);

    // Every write must arrive before previously handed audio finishes playing (zero player underrun).
    let t0 = sink.writes[0].0;
    let mut handed_bytes = sink.writes[0].1.len();
    for (ts, bytes) in &sink.writes[1..] {
        let elapsed_ms = ts.saturating_duration_since(t0).as_secs_f64() * 1_000.0;
        let played_ms = (handed_bytes as f64 / 48_000.0) * 1_000.0;
        assert!(
            played_ms + 5.0 >= elapsed_ms,
            "short 130 ms network stall must be absorbed by 0.2 s player cushion without underrun (handed {played_ms:.1} ms before t={elapsed_ms:.1} ms)"
        );
        handed_bytes += bytes.len();
    }
    let played: Vec<u8> = sink
        .writes
        .into_iter()
        .flat_map(|(_, bytes)| bytes)
        .collect();
    assert_eq!(
        played, pcm,
        "absorbed stall must keep waveform bit-exact (no fade, no click, no drop)"
    );
    let _ = server.join();
}

/// Row 3205 step 3: a long network stall (> 0.2 s) fades smoothly to zero before pausing and
/// fades smoothly back from zero on resume so there is no audible click.
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[tokio::test]
async fn row_3205_playout_long_network_stall_fades_without_click() {
    use super::answer_voice::{AnswerPcmSink, AnswerVoice, PlayOutcome, PlayoutClock};

    struct TimedSink {
        writes: Vec<(Instant, Vec<u8>)>,
    }
    impl AnswerPcmSink for TimedSink {
        fn write_pcm<'a>(
            &'a mut self,
            pcm: &'a [u8],
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = std::io::Result<()>> + Send + 'a>>
        {
            self.writes.push((Instant::now(), pcm.to_vec()));
            Box::pin(async { Ok(()) })
        }
    }

    let tmp = TestTempDir::new("voice-row3205-long-stall");
    // Constant +16_000 amplitude makes any un-faded drop/jump immediately show a 16_000 step click.
    let constant_sample = 16_000_i16.to_le_bytes();
    let first_half: Vec<u8> = (0..4_800).flat_map(|_| constant_sample).collect(); // 200 ms (9_600 B)
    let second_half: Vec<u8> = (0..4_800).flat_map(|_| constant_sample).collect(); // 200 ms (9_600 B)
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1/audio/speech", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let Ok((mut stream, _)) = listener.accept() else {
            return;
        };
        if !read_full_http_request(&mut stream) {
            return;
        }
        let headers = b"HTTP/1.1 200 OK\r\nContent-Type: audio/pcm\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
        let _ = stream.write_all(headers);
        let _ = stream.write_all(format!("{:x}\r\n", first_half.len()).as_bytes());
        let _ = stream.write_all(&first_half);
        let _ = stream.write_all(b"\r\n");
        let _ = stream.flush();
        std::thread::sleep(Duration::from_millis(450));
        let _ = stream.write_all(format!("{:x}\r\n", second_half.len()).as_bytes());
        let _ = stream.write_all(&second_half);
        let _ = stream.write_all(b"\r\n0\r\n\r\n");
        let _ = stream.flush();
    });

    let (service, _, vault) = phone_with_a_cloud_voice(&tmp, url, true).await;
    let mut voice = AnswerVoice::default();
    let mut stream = voice
        .say(&service, OWNER, "Testing long stall fade.", vault)
        .await
        .unwrap();
    let mut sink = TimedSink { writes: Vec::new() };
    let mut clock = PlayoutClock::default();
    let outcome = stream
        .play_into(&mut sink, &mut clock, || {}, || {})
        .await
        .unwrap();
    assert_eq!(outcome, PlayOutcome::Finished);

    // Find the stall gap between writes (> 200 ms).
    let gap_idx = sink
        .writes
        .windows(2)
        .position(|pair| {
            pair[1].0.saturating_duration_since(pair[0].0) > Duration::from_millis(200)
        })
        .expect("expected a long stall gap in writes");
    let before_samples: Vec<i16> = sink.writes[gap_idx]
        .1
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| i16::from_le_bytes(*b))
        .collect();
    let after_samples: Vec<i16> = sink.writes[gap_idx + 1]
        .1
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| i16::from_le_bytes(*b))
        .collect();

    assert_eq!(
        *before_samples.last().unwrap(),
        0,
        "frame before stall must fade smoothly to zero"
    );
    let max_step_before = before_samples
        .windows(2)
        .map(|w| (i32::from(w[1]) - i32::from(w[0])).abs())
        .max()
        .unwrap_or(0);
    assert!(
        max_step_before < 400,
        "fade-out step must be smooth (< 400), got {max_step_before}"
    );
    assert!(
        after_samples[0].abs() < 400,
        "resumed frame must fade in from near zero, got {}",
        after_samples[0]
    );
    let max_step_after = after_samples
        .windows(2)
        .map(|w| (i32::from(w[1]) - i32::from(w[0])).abs())
        .max()
        .unwrap_or(0);
    assert!(
        max_step_after < 400,
        "fade-in step must be smooth (< 400), got {max_step_after}"
    );
    let _ = server.join();
}

/// Row 3205 step 3: if cloud breaks mid-sentence after playout began (after 0.3 s, in the middle,
/// or in the last 200 ms), playout fades cleanly to zero and the local voice replays that sentence
/// from its beginning so no words are ever lost, then continues with sentence 2.
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[tokio::test]
async fn row_3205_mid_sentence_cloud_break_replays_sentence_on_local_voice_without_loss() {
    use super::answer_voice::{AnswerAudioOutput, AnswerPcmSink, AnswerVoice, PlayoutClock};

    struct RateRecordingSink {
        rate: u32,
        bytes: Vec<u8>,
    }
    impl AnswerPcmSink for RateRecordingSink {
        fn write_pcm<'a>(
            &'a mut self,
            pcm: &'a [u8],
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = std::io::Result<()>> + Send + 'a>>
        {
            self.bytes.extend_from_slice(pcm);
            Box::pin(async { Ok(()) })
        }
    }

    struct MultiRateOutput {
        active: Option<RateRecordingSink>,
        finished: Vec<(u32, Vec<u8>)>,
    }
    impl MultiRateOutput {
        fn new() -> Self {
            Self {
                active: None,
                finished: Vec::new(),
            }
        }
        fn into_segments(mut self) -> Vec<(u32, Vec<u8>)> {
            if let Some(sink) = self.active.take() {
                self.finished.push((sink.rate, sink.bytes));
            }
            self.finished
        }
    }
    impl AnswerAudioOutput for MultiRateOutput {
        type Sink = RateRecordingSink;

        fn sink_for_rate<'a>(
            &'a mut self,
            rate: u32,
        ) -> super::answer_voice::AnswerSinkFuture<'a, Self::Sink> {
            Box::pin(async move {
                let changed = self.active.as_ref().is_none_or(|sink| sink.rate != rate);
                if changed {
                    if let Some(prev) = self.active.take() {
                        self.finished.push((prev.rate, prev.bytes));
                    }
                    self.active = Some(RateRecordingSink {
                        rate,
                        bytes: Vec::new(),
                    });
                }
                Ok((self.active.as_mut().expect("active sink"), changed))
            })
        }
    }

    // 1.4 s sentence (67_200 B @ 24 kHz mono s16le):
    // - break after 0.3 s (14_400 B)
    // - break in the middle at 0.7 s (33_600 B)
    // - break in the last 200 ms at 1.25 s (60_000 B, missing final 150 ms) both fast & realtime
    for (label, send_bytes, chunk_delay_ms) in [
        ("after_300ms", 14_400usize, 30u64),
        ("middle_700ms", 33_600usize, 30u64),
        ("last_200ms_fast_1250ms", 60_000usize, 30u64),
        ("last_200ms_realtime_1250ms", 60_000usize, 95u64),
    ] {
        let tmp = TestTempDir::new(&format!("voice-row3205-break-{label}"));
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1/audio/speech", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            if !read_full_http_request(&mut stream) {
                return;
            }
            // Chunked stream that drops TCP before the terminating `0\r\n\r\n`.
            let headers = b"HTTP/1.1 200 OK\r\nContent-Type: audio/pcm\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
            if stream.write_all(headers).is_err() {
                return;
            }
            let sample = 12_000_i16.to_le_bytes();
            let mut sent = 0usize;
            while sent < send_bytes {
                let chunk_len = (send_bytes - sent).min(4_800);
                let chunk: Vec<u8> = (0..(chunk_len / 2)).flat_map(|_| sample).collect();
                let hdr = format!("{:x}\r\n", chunk.len());
                if stream.write_all(hdr.as_bytes()).is_err()
                    || stream.write_all(&chunk).is_err()
                    || stream.write_all(b"\r\n").is_err()
                    || stream.flush().is_err()
                {
                    return;
                }
                sent += chunk_len;
                if sent < send_bytes {
                    std::thread::sleep(Duration::from_millis(chunk_delay_ms));
                }
            }
            // Drop TCP abruptly without `0\r\n\r\n` to simulate a mid-sentence network break.
        });

        let (service, engine, vault) = phone_with_a_cloud_voice(&tmp, url, true).await;
        let mut voice = AnswerVoice::default();
        let mut output = MultiRateOutput::new();
        let mut clock = PlayoutClock::default();

        let interrupted = voice
            .speak_sentence(
                &service,
                OWNER,
                "First sentence.",
                vault.clone(),
                None,
                &mut output,
                &mut clock,
                || {},
                |_| {},
            )
            .await
            .unwrap();
        assert!(
            interrupted,
            "{label}: expected cloud interruption to trigger local replay"
        );

        // Sentence 2 also continues seamlessly on the local voice.
        let interrupted2 = voice
            .speak_sentence(
                &service,
                OWNER,
                "Second sentence.",
                vault,
                None,
                &mut output,
                &mut clock,
                || {},
                |_| {},
            )
            .await
            .unwrap();
        assert!(!interrupted2);

        let segments = output.into_segments();
        assert_eq!(
            segments.len(),
            2,
            "{label}: expected cloud 24 kHz segment followed by local 22.05 kHz segment"
        );
        assert_eq!(segments[0].0, CLOUD_TTS_SAMPLE_RATE_HZ);
        let cloud_tail = i16::from_le_bytes([
            segments[0].1[segments[0].1.len() - 2],
            segments[0].1[segments[0].1.len() - 1],
        ]);
        assert_eq!(
            cloud_tail, 0,
            "{label}: broken cloud stream must fade cleanly to zero before local takeover"
        );
        assert_eq!(segments[1].0, 22_050);
        // Both sentence 1 (replayed from start) and sentence 2 must be spoken by local Piper.
        let seen: Vec<String> = engine
            .seen
            .lock()
            .unwrap()
            .iter()
            .map(|(_, text)| text.clone())
            .collect();
        assert_eq!(
            seen,
            vec!["First sentence.", "Second sentence."],
            "{label}: local voice must replay broken sentence 1 from its start and then say sentence 2"
        );
        let _ = server.join();
    }
}

/// Row 3205 step 3: dropping playout mid-buffer (Power press) stops writing immediately without
/// draining the ~0.2 s kept in hand, and frees the cloud slot for a second question.
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[tokio::test]
async fn row_3205_power_stop_mid_buffer_stops_immediately_and_allows_second_question() {
    use super::answer_voice::{AnswerPcmSink, AnswerVoice, PlayoutClock};

    struct StopAfterFirstSink {
        writes: Arc<Mutex<Vec<usize>>>,
        first_written: Option<tokio::sync::oneshot::Sender<()>>,
    }
    impl AnswerPcmSink for StopAfterFirstSink {
        fn write_pcm<'a>(
            &'a mut self,
            pcm: &'a [u8],
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = std::io::Result<()>> + Send + 'a>>
        {
            self.writes.lock().unwrap().push(pcm.len());
            if let Some(tx) = self.first_written.take() {
                let _ = tx.send(());
            }
            Box::pin(async { Ok(()) })
        }
    }

    let tmp = TestTempDir::new("voice-row3205-power-stop");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1/audio/speech", listener.local_addr().unwrap());
    let _server = std::thread::spawn(move || {
        for incoming in listener.incoming().take(2) {
            let Ok(mut stream) = incoming else { break };
            std::thread::spawn(move || {
                if !read_full_http_request(&mut stream) {
                    return;
                }
                let headers = b"HTTP/1.1 200 OK\r\nContent-Type: audio/pcm\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
                if stream.write_all(headers).is_err() {
                    return;
                }
                for _ in 0..10 {
                    let payload = vec![0x42u8; 4_800];
                    if stream
                        .write_all(format!("{:x}\r\n", payload.len()).as_bytes())
                        .is_err()
                        || stream.write_all(&payload).is_err()
                        || stream.write_all(b"\r\n").is_err()
                        || stream.flush().is_err()
                    {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(60));
                }
                let _ = stream.write_all(b"0\r\n\r\n");
            });
        }
    });

    let (service, _, vault) = phone_with_a_cloud_voice(&tmp, url, true).await;
    let mut voice1 = AnswerVoice::default();
    let mut stream1 = voice1
        .say(&service, OWNER, "Long first answer.", vault.clone())
        .await
        .unwrap();
    assert!(stream1.buffered_bytes() >= 9_600);

    let writes = Arc::new(Mutex::new(Vec::new()));
    let (first_tx, first_rx) = tokio::sync::oneshot::channel();
    let mut sink = StopAfterFirstSink {
        writes: Arc::clone(&writes),
        first_written: Some(first_tx),
    };
    let mut clock = PlayoutClock::default();

    // Simulate Power press cancelling the speak future as soon as the first frame is written.
    tokio::select! {
        biased;
        _ = first_rx => {}
        _ = stream1.play_into(&mut sink, &mut clock, || {}, || {}) => {
            panic!("play_into should have been cancelled mid-buffer");
        }
    }
    drop(stream1);
    tokio::time::sleep(Duration::from_millis(80)).await;
    let total_written: usize = writes.lock().unwrap().iter().sum();
    assert!(
        total_written <= 11_520,
        "Power stop must stop immediately without writing the rest of the 1.0 s stream; wrote {total_written} B"
    );

    // Second question starts cleanly right after cancellation.
    let mut voice2 = AnswerVoice::default();
    let started = Instant::now();
    let stream2 = voice2
        .say(&service, OWNER, "Second question answer.", vault)
        .await
        .unwrap();
    assert_eq!(stream2.sample_rate_hz, CLOUD_TTS_SAMPLE_RATE_HZ);
    assert!(started.elapsed() < Duration::from_millis(500));
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[tokio::test]
async fn row_3205_prefetch_waits_for_first_sentence_and_expected_rate_matches_service() {
    use super::answer_voice::AnswerVoice;
    use super::remote::loopback_tts_endpoint;

    assert_eq!(
        loopback_tts_endpoint("http://127.0.0.1:18765/v1/audio/speech"),
        Some("http://127.0.0.1:18765/v1/audio/speech".to_owned())
    );
    assert_eq!(
        loopback_tts_endpoint("https://api.openai.com/v1/audio/speech"),
        None
    );
    assert_eq!(
        loopback_tts_endpoint("http://127.0.0.1@evil.example/speech"),
        None
    );

    let tmp = TestTempDir::new("voice-row3205-prefetch-rate");
    let (url, _) = fake_cloud_server_multi(2, vec![1, 0, 2, 0]);
    let (service, _, vault) = phone_with_a_cloud_voice(&tmp, url, true).await;
    assert_eq!(
        service.expected_sample_rate_hz(OWNER),
        Some(CLOUD_TTS_SAMPLE_RATE_HZ)
    );

    let mut voice = AnswerVoice::default();
    // Never prefetch before sentence 1 has begun (nothing extra sent to any service).
    assert!(voice
        .prefetch_cloud(&service, OWNER, "Second sentence.", vault.clone())
        .is_none());

    let s1 = voice
        .say(&service, OWNER, "First sentence.", vault.clone())
        .await
        .unwrap();
    assert_eq!(s1.sample_rate_hz, CLOUD_TTS_SAMPLE_RATE_HZ);

    // Once sentence 1 has begun on cloud, sentence 2 can be prefetched and consumed.
    let prefetched = voice
        .prefetch_cloud(&service, OWNER, "Second sentence.", vault.clone())
        .expect("cloud prefetch allowed after first sentence began");
    let s2 = voice
        .say_prefetched(&service, OWNER, "Second sentence.", vault, Some(prefetched))
        .await
        .unwrap();
    assert_eq!(s2.sample_rate_hz, CLOUD_TTS_SAMPLE_RATE_HZ);

    service
        .set_service(OWNER, VoiceProvider::Local, None)
        .unwrap();
    assert_eq!(service.expected_sample_rate_hz(OWNER), Some(22_050));
}

/// Row 3205 step 3 (STOP 1): local voice must hand the whole sentence straight to the speaker
/// (just like `main`, filling the ~64 KiB pipe buffer) instead of pacing 20 ms frames to the
/// very end, so Piper starts synthesizing sentence N+1 while sentence N is still heard.
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[tokio::test]
async fn row_3205_local_voice_hands_sentence_whole_without_pacing_delay() {
    use super::answer_voice::{AnswerPcmSink, AnswerVoice, PlayOutcome, PlayoutClock};

    struct FastSink {
        bytes: Vec<u8>,
    }
    impl AnswerPcmSink for FastSink {
        fn write_pcm<'a>(
            &'a mut self,
            pcm: &'a [u8],
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = std::io::Result<()>> + Send + 'a>>
        {
            self.bytes.extend_from_slice(pcm);
            Box::pin(async { Ok(()) })
        }
    }

    let tmp = TestTempDir::new("voice-row3205-local-whole");
    let catalog = small_local_catalog();
    install_mock_local_voice(tmp.path(), &catalog);
    // 600 ms of 22,050 Hz mono s16le (26_460 B < 64 KiB Linux pipe capacity).
    let pcm = vec![0x22_u8; 26_460];
    let engine = Arc::new(ScriptedEngine {
        seen: Mutex::new(Vec::new()),
        pcm: pcm.clone(),
        fail: false,
        released: AtomicUsize::new(0),
    });
    let service = VoiceService::with_parts(
        tmp.path().to_path_buf(),
        catalog,
        engine,
        CloudVoiceServices::default(),
    );
    let vault = setup_vault(tmp.path(), "local-whole");
    let mut voice = AnswerVoice::default();
    let mut stream = voice
        .say(&service, OWNER, "Local sentence one.", vault)
        .await
        .unwrap();
    assert_eq!(stream.sample_rate_hz, 22_050);

    let mut sink = FastSink { bytes: Vec::new() };
    let mut clock = PlayoutClock::default();
    let started = Instant::now();
    let outcome = stream
        .play_into(&mut sink, &mut clock, || {}, || {})
        .await
        .unwrap();
    let elapsed = started.elapsed();
    assert_eq!(outcome, PlayOutcome::Finished);
    assert_eq!(sink.bytes, pcm);
    assert!(
        elapsed < Duration::from_millis(120),
        "local sentence must be handed whole to the speaker pipe without 20 ms pacing; took {elapsed:?}"
    );
}

/// Row 3205 step 3 (STOP 2): cloud playout must push ~0.2 s lead into the player (not just 40 ms)
/// so a busy 1-core kernel delayed by 100-200 ms causes zero underrun/hole in the player.
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[tokio::test]
async fn row_3205_cloud_playout_pushes_prebuffer_lead_to_player() {
    use super::answer_voice::{AnswerPcmSink, AnswerVoice, PlayOutcome, PlayoutClock};

    struct StallInjectingSink {
        writes: Vec<(Instant, usize)>,
        stalled: bool,
        stall_after_bytes: usize,
        stall_duration: Duration,
        total_bytes: usize,
    }
    impl AnswerPcmSink for StallInjectingSink {
        fn write_pcm<'a>(
            &'a mut self,
            pcm: &'a [u8],
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = std::io::Result<()>> + Send + 'a>>
        {
            let now = Instant::now();
            self.writes.push((now, pcm.len()));
            self.total_bytes += pcm.len();
            let do_stall = !self.stalled && self.total_bytes >= self.stall_after_bytes;
            if do_stall {
                self.stalled = true;
            }
            let wait = if do_stall {
                self.stall_duration
            } else {
                Duration::ZERO
            };
            Box::pin(async move {
                if !wait.is_zero() {
                    tokio::time::sleep(wait).await;
                }
                Ok(())
            })
        }
    }

    let tmp = TestTempDir::new("voice-row3205-player-lead");
    // 900 ms of 24 kHz mono s16le (43_200 B), sent quickly so the buffer fills to full lead.
    let pcm = sine_pcm_24khz(21_600, 14_000.0);
    let (url, _) = fake_cloud_server_multi(1, pcm.clone());
    let (service, _, vault) = phone_with_a_cloud_voice(&tmp, url, true).await;
    let mut voice = AnswerVoice::default();
    let mut stream = voice
        .say(&service, OWNER, "Testing player-side cushion.", vault)
        .await
        .unwrap();

    // Inject a 200 ms kernel stall right after steady-state lead is established.
    let mut sink = StallInjectingSink {
        writes: Vec::new(),
        stalled: false,
        stall_after_bytes: 12_000,
        stall_duration: Duration::from_millis(200),
        total_bytes: 0,
    };
    let mut clock = PlayoutClock::default();
    let outcome = stream
        .play_into(&mut sink, &mut clock, || {}, || {})
        .await
        .unwrap();
    assert_eq!(outcome, PlayOutcome::Finished);
    assert!(
        sink.stalled,
        "test must actually exercise the 200 ms kernel stall"
    );

    // Initial write must push ~0.2 s (>= 9_120 B = 190 ms) into the player, not 40 ms (1_920 B).
    let first_write_bytes = sink.writes[0].1;
    assert!(
        first_write_bytes >= 9_120,
        "expected >= 9_120 B (~190 ms) pushed to player on start, got {first_write_bytes} B"
    );

    // Simulate a 24 kHz (48_000 B/s) player draining continuously from writes[0].0:
    // every subsequent write must arrive BEFORE previously handed audio finishes playing.
    let t0 = sink.writes[0].0;
    let mut handed_bytes = sink.writes[0].1;
    for &(ts, len) in &sink.writes[1..] {
        let elapsed_ms = ts.saturating_duration_since(t0).as_secs_f64() * 1_000.0;
        let played_ms = (handed_bytes as f64 / 48_000.0) * 1_000.0;
        assert!(
            played_ms + 5.0 >= elapsed_ms,
            "player ran dry during 200 ms kernel stall: handed {played_ms:.1} ms before t={elapsed_ms:.1} ms"
        );
        handed_bytes += len;
    }
    assert_eq!(handed_bytes, pcm.len());
}

/// Row 3205 step 3 (STOP 3): on a slow cloud line (< 48 KB/s), after the FIRST stall inside a
/// sentence, playout must collect the ENTIRE rest of that sentence and resume cleanly once,
/// without chopping into repeated 0.2 s stalls and without switching to local voice for slowness.
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[tokio::test]
async fn row_3205_slow_cloud_line_stalls_once_then_collects_rest_without_switching_to_local() {
    use super::answer_voice::{AnswerAudioOutput, AnswerPcmSink, AnswerVoice, PlayoutClock};

    struct TimedRateSink {
        rate: u32,
        writes: Vec<(Instant, Vec<u8>)>,
    }
    impl AnswerPcmSink for TimedRateSink {
        fn write_pcm<'a>(
            &'a mut self,
            pcm: &'a [u8],
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = std::io::Result<()>> + Send + 'a>>
        {
            self.writes.push((Instant::now(), pcm.to_vec()));
            Box::pin(async { Ok(()) })
        }
    }

    struct TimedOutput {
        active: Option<TimedRateSink>,
    }
    impl AnswerAudioOutput for TimedOutput {
        type Sink = TimedRateSink;

        fn sink_for_rate<'a>(
            &'a mut self,
            rate: u32,
        ) -> super::answer_voice::AnswerSinkFuture<'a, Self::Sink> {
            Box::pin(async move {
                let changed = self.active.as_ref().is_none_or(|sink| sink.rate != rate);
                if changed {
                    self.active = Some(TimedRateSink {
                        rate,
                        writes: Vec::new(),
                    });
                }
                Ok((self.active.as_mut().unwrap(), changed))
            })
        }
    }

    let tmp = TestTempDir::new("voice-row3205-slow-line");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1/audio/speech", listener.local_addr().unwrap());
    let sample = 10_000_i16.to_le_bytes();
    let initial_bytes = 9_600usize; // 200 ms
    let slow_chunks = 16usize;
    let slow_chunk_bytes = 2_400usize; // 50 ms audio every 110 ms => ~21.8 KB/s (< 48 KB/s)
    let server = std::thread::spawn(move || {
        let Ok((mut stream, _)) = listener.accept() else {
            return;
        };
        if !read_full_http_request(&mut stream) {
            return;
        }
        let headers = b"HTTP/1.1 200 OK\r\nContent-Type: audio/pcm\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
        if stream.write_all(headers).is_err() {
            return;
        }
        let first: Vec<u8> = (0..(initial_bytes / 2)).flat_map(|_| sample).collect();
        let _ = stream.write_all(format!("{:x}\r\n", first.len()).as_bytes());
        let _ = stream.write_all(&first);
        let _ = stream.write_all(b"\r\n");
        let _ = stream.flush();
        // Force a clear first stall (> 250 ms), then trickle the rest at ~21.8 KB/s.
        std::thread::sleep(Duration::from_millis(300));
        let chunk: Vec<u8> = (0..(slow_chunk_bytes / 2)).flat_map(|_| sample).collect();
        for idx in 0..slow_chunks {
            let hdr = format!("{:x}\r\n", chunk.len());
            if stream.write_all(hdr.as_bytes()).is_err()
                || stream.write_all(&chunk).is_err()
                || stream.write_all(b"\r\n").is_err()
                || stream.flush().is_err()
            {
                return;
            }
            if idx + 1 < slow_chunks {
                std::thread::sleep(Duration::from_millis(110));
            }
        }
        let _ = stream.write_all(b"0\r\n\r\n");
        let _ = stream.flush();
    });

    let (service, engine, vault) = phone_with_a_cloud_voice(&tmp, url, true).await;
    let mut voice = AnswerVoice::default();
    let mut output = TimedOutput { active: None };
    let mut clock = PlayoutClock::default();

    let interrupted = voice
        .speak_sentence(
            &service,
            OWNER,
            "Slow cloud sentence should wait once and finish cleanly.",
            vault,
            None,
            &mut output,
            &mut clock,
            || {},
            |_| {},
        )
        .await
        .unwrap();
    assert!(
        !interrupted,
        "slow line that keeps sending bytes must not switch to local voice"
    );
    assert!(
        engine.seen.lock().unwrap().is_empty(),
        "local voice must not speak when slow cloud finishes the sentence"
    );

    let sink = output.active.expect("cloud sink active");
    assert_eq!(sink.rate, CLOUD_TTS_SAMPLE_RATE_HZ);
    // Count how many times the player actually ran dry (underrun > 50 ms).
    let mut underruns = 0usize;
    let mut played_until =
        sink.writes[0].0 + Duration::from_secs_f64(sink.writes[0].1.len() as f64 / 48_000.0);
    for (ts, bytes) in &sink.writes[1..] {
        if *ts > played_until + Duration::from_millis(50) {
            underruns += 1;
            played_until = *ts + Duration::from_secs_f64(bytes.len() as f64 / 48_000.0);
        } else {
            played_until += Duration::from_secs_f64(bytes.len() as f64 / 48_000.0);
        }
    }
    assert_eq!(
        underruns, 1,
        "slow cloud sentence must stall at most once and then collect the whole rest to EOF; saw {underruns} underruns"
    );
    let _ = server.join();
}

/// Row 3205 step 3 (Small 1 & Small 2):
/// 1) A break already known before the first write (e.g. a prefetched stream that broke while
///    sentence 1 played) switches directly to local without writing any cloud audio first.
/// 2) `own_voice_told` is cleared only when a cloud sentence finishes (`PlayOutcome::Finished`),
///    so a line that always breaks mid-sentence does not repeat the same notice on every answer.
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[tokio::test]
async fn row_3205_known_break_before_first_write_and_notice_dedup_on_repeat_breaks() {
    use super::answer_voice::{AnswerAudioOutput, AnswerPcmSink, AnswerVoice, PlayoutClock};

    struct SegSink {
        rate: u32,
        bytes: Vec<u8>,
    }
    impl AnswerPcmSink for SegSink {
        fn write_pcm<'a>(
            &'a mut self,
            pcm: &'a [u8],
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = std::io::Result<()>> + Send + 'a>>
        {
            self.bytes.extend_from_slice(pcm);
            Box::pin(async { Ok(()) })
        }
    }
    struct SegOutput {
        active: Option<SegSink>,
        finished: Vec<(u32, Vec<u8>)>,
    }
    impl SegOutput {
        fn new() -> Self {
            Self {
                active: None,
                finished: Vec::new(),
            }
        }
        fn into_segments(mut self) -> Vec<(u32, Vec<u8>)> {
            if let Some(s) = self.active.take() {
                self.finished.push((s.rate, s.bytes));
            }
            self.finished
        }
    }
    impl AnswerAudioOutput for SegOutput {
        type Sink = SegSink;
        fn sink_for_rate<'a>(
            &'a mut self,
            rate: u32,
        ) -> super::answer_voice::AnswerSinkFuture<'a, Self::Sink> {
            Box::pin(async move {
                let changed = self.active.as_ref().is_none_or(|s| s.rate != rate);
                if changed {
                    if let Some(prev) = self.active.take() {
                        self.finished.push((prev.rate, prev.bytes));
                    }
                    self.active = Some(SegSink {
                        rate,
                        bytes: Vec::new(),
                    });
                }
                Ok((self.active.as_mut().unwrap(), changed))
            })
        }
    }

    // Server serves 4 requests:
    // req 0: complete 200 ms sentence (so answer 1 begins and can prefetch req 1)
    // req 1: sends 200 ms then drops TCP immediately (prefetched break known before first write)
    // req 2: sends 300 ms across 2 chunks then drops TCP (answer 2 breaks mid-sentence too)
    // req 3: complete 200 ms sentence (answer 3 succeeds -> clears `own_voice_told`)
    // req 4: sends 300 ms then drops TCP (answer 4 breaks -> notice emitted again)
    let tmp = TestTempDir::new("voice-row3205-small12");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1/audio/speech", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let pcm_200 = vec![0x33_u8; 9_600];
        let pcm_100 = vec![0x33_u8; 4_800];
        for idx in 0..5usize {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            if !read_full_http_request(&mut stream) {
                return;
            }
            let headers = b"HTTP/1.1 200 OK\r\nContent-Type: audio/pcm\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
            let _ = stream.write_all(headers);
            let _ = stream.write_all(format!("{:x}\r\n", pcm_200.len()).as_bytes());
            let _ = stream.write_all(&pcm_200);
            let _ = stream.write_all(b"\r\n");
            let _ = stream.flush();
            match idx {
                0 | 3 => {
                    let _ = stream.write_all(b"0\r\n\r\n");
                    let _ = stream.flush();
                }
                1 => {
                    // Drop immediately after 200 ms without terminating chunk.
                }
                _ => {
                    std::thread::sleep(Duration::from_millis(40));
                    let _ = stream.write_all(format!("{:x}\r\n", pcm_100.len()).as_bytes());
                    let _ = stream.write_all(&pcm_100);
                    let _ = stream.write_all(b"\r\n");
                    let _ = stream.flush();
                    // Drop without `0\r\n\r\n`.
                }
            }
        }
    });

    let (service, _, vault) = phone_with_a_cloud_voice(&tmp, url, true).await;

    // Answer 1: sentence 1 succeeds, sentence 2 is prefetched and breaks BEFORE play_into starts.
    let mut voice1 = AnswerVoice::default();
    let mut out1 = SegOutput::new();
    let mut clock1 = PlayoutClock::default();
    assert!(!voice1
        .speak_sentence(
            &service,
            OWNER,
            "Sentence one ok.",
            vault.clone(),
            None,
            &mut out1,
            &mut clock1,
            || {},
            |_| {},
        )
        .await
        .unwrap());
    let prefetched = voice1
        .prefetch_cloud(&service, OWNER, "Sentence two prebroken.", vault.clone())
        .expect("prefetch allowed after sentence 1");
    // Give the server time to send 200 ms and drop TCP before speak_sentence runs.
    tokio::time::sleep(Duration::from_millis(80)).await;
    let mut out1_s2 = SegOutput::new();
    let mut clock1_s2 = PlayoutClock::default();
    assert!(voice1
        .speak_sentence(
            &service,
            OWNER,
            "Sentence two prebroken.",
            vault.clone(),
            Some(prefetched),
            &mut out1_s2,
            &mut clock1_s2,
            || {},
            |_| {},
        )
        .await
        .unwrap());
    let segs_s2 = out1_s2.into_segments();
    assert!(
        segs_s2
            .iter()
            .all(|(rate, bytes)| *rate != CLOUD_TTS_SAMPLE_RATE_HZ || bytes.is_empty()),
        "break already known before first write must write 0 bytes of cloud audio, got {segs_s2:?}"
    );
    assert!(
        voice1.notice(&service).is_some(),
        "first failure must emit notice"
    );

    // Answer 2: cloud starts then breaks mid-sentence again -> notice MUST NOT repeat!
    let mut voice2 = AnswerVoice::default();
    let mut out2 = SegOutput::new();
    let mut clock2 = PlayoutClock::default();
    assert!(voice2
        .speak_sentence(
            &service,
            OWNER,
            "Answer two breaks.",
            vault.clone(),
            None,
            &mut out2,
            &mut clock2,
            || {},
            |_| {},
        )
        .await
        .unwrap());
    assert_eq!(
        voice2.notice(&service),
        None,
        "repeated mid-sentence cloud break must not repeat the same notice"
    );

    // Answer 3: cloud succeeds cleanly -> clears `own_voice_told`.
    let mut voice3 = AnswerVoice::default();
    let mut out3 = SegOutput::new();
    let mut clock3 = PlayoutClock::default();
    assert!(!voice3
        .speak_sentence(
            &service,
            OWNER,
            "Answer three ok.",
            vault.clone(),
            None,
            &mut out3,
            &mut clock3,
            || {},
            |_| {},
        )
        .await
        .unwrap());
    assert_eq!(voice3.notice(&service), None);

    // Answer 4: cloud breaks again after a clean success -> notice is shown again once.
    let mut voice4 = AnswerVoice::default();
    let mut out4 = SegOutput::new();
    let mut clock4 = PlayoutClock::default();
    assert!(voice4
        .speak_sentence(
            &service,
            OWNER,
            "Answer four breaks.",
            vault,
            None,
            &mut out4,
            &mut clock4,
            || {},
            |_| {},
        )
        .await
        .unwrap());
    assert!(
        voice4.notice(&service).is_some(),
        "after a completed cloud sentence, a later failure must emit notice again"
    );
    let _ = server.join();
}

/// Row 3205 step 3: a trickling cloud stream that keeps sending tiny chunks past
/// `LATER_SOUND` (8 s) in total during `collect_rest_of_sentence` must NOT wait up to 60 s; the
/// single 8 s cap fires at ~8 s and hands off to the local voice without losing the sentence.
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[tokio::test]
async fn row_3205_trickling_cloud_stream_past_8s_total_switches_to_local_at_8s() {
    use super::answer_voice::{AnswerAudioOutput, AnswerPcmSink, AnswerVoice, PlayoutClock};

    struct SimpleSink {
        rate: u32,
        bytes: Vec<u8>,
    }
    impl AnswerPcmSink for SimpleSink {
        fn write_pcm<'a>(
            &'a mut self,
            pcm: &'a [u8],
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = std::io::Result<()>> + Send + 'a>>
        {
            self.bytes.extend_from_slice(pcm);
            Box::pin(async { Ok(()) })
        }
    }
    struct SimpleOutput {
        active: Option<SimpleSink>,
        finished: Vec<(u32, Vec<u8>)>,
    }
    impl AnswerAudioOutput for SimpleOutput {
        type Sink = SimpleSink;
        fn sink_for_rate<'a>(
            &'a mut self,
            rate: u32,
        ) -> super::answer_voice::AnswerSinkFuture<'a, Self::Sink> {
            Box::pin(async move {
                let changed = self.active.as_ref().is_none_or(|s| s.rate != rate);
                if changed {
                    if let Some(prev) = self.active.take() {
                        self.finished.push((prev.rate, prev.bytes));
                    }
                    self.active = Some(SimpleSink {
                        rate,
                        bytes: Vec::new(),
                    });
                }
                Ok((self.active.as_mut().unwrap(), changed))
            })
        }
    }

    let tmp = TestTempDir::new("voice-row3205-trickle-8s");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1/audio/speech", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let Ok((mut stream, _)) = listener.accept() else {
            return;
        };
        if !read_full_http_request(&mut stream) {
            return;
        }
        let headers = b"HTTP/1.1 200 OK\r\nContent-Type: audio/pcm\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
        if stream.write_all(headers).is_err() {
            return;
        }
        // Send 200 ms immediately so playout begins, pause 300 ms to enter collect_rest_of_sentence,
        // then trickle 480 B every 250 ms for 11 s (> 8 s total cap, never idle > 250 ms).
        let first = vec![0x22_u8; 9_600];
        let _ = stream.write_all(format!("{:x}\r\n", first.len()).as_bytes());
        let _ = stream.write_all(&first);
        let _ = stream.write_all(b"\r\n");
        let _ = stream.flush();
        std::thread::sleep(Duration::from_millis(300));
        let trickle = vec![0x22_u8; 480];
        for _ in 0..44usize {
            let hdr = format!("{:x}\r\n", trickle.len());
            if stream.write_all(hdr.as_bytes()).is_err()
                || stream.write_all(&trickle).is_err()
                || stream.write_all(b"\r\n").is_err()
                || stream.flush().is_err()
            {
                return;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        let _ = stream.write_all(b"0\r\n\r\n");
        let _ = stream.flush();
    });

    let (service, engine, vault) = phone_with_a_cloud_voice(&tmp, url, true).await;
    let mut voice = AnswerVoice::default();
    let mut output = SimpleOutput {
        active: None,
        finished: Vec::new(),
    };
    let mut clock = PlayoutClock::default();

    let started = Instant::now();
    let interrupted = voice
        .speak_sentence(
            &service,
            OWNER,
            "Trickling sentence past eight seconds.",
            vault,
            None,
            &mut output,
            &mut clock,
            || {},
            |_| {},
        )
        .await
        .unwrap();
    let elapsed = started.elapsed();
    assert!(
        interrupted,
        "trickling cloud stream past 8 s total must hand off to local voice; elapsed={elapsed:?}"
    );
    assert!(
        elapsed >= Duration::from_millis(7_800) && elapsed < Duration::from_millis(9_800),
        "single 8 s cap must fire around 8 s (not 11+ s); elapsed={elapsed:?}"
    );
    let seen: Vec<String> = engine
        .seen
        .lock()
        .unwrap()
        .iter()
        .map(|(_, text)| text.clone())
        .collect();
    assert_eq!(seen, vec!["Trickling sentence past eight seconds."]);
    let _ = server.join();
}
