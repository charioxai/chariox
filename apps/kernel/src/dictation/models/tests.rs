// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 1974: a phone has a small speech model, and offers a better one with everything it needs.
use super::super::tests::{code, scratch, serve, settle, sha256_hex, ScriptedEngine, OWNER};
use super::super::DictationService;
use super::*;
use crate::dictation::catalog::ModelSpec;
use crate::dictation::languages::{LanguageChoice, RecognitionLanguages};
use crate::dictation::parakeet;
use crate::local::DictationBetterModel;
use crate::local::DictationModelState;
use crate::local::{DictationCommand, DictationResult, DictationStatus};
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

const SMALL: &[u8] = b"the small model";
const BETTER: &[u8] = b"the better model, which is a good deal longer than the small one";

fn part(name: &str, url: String, body: &[u8]) -> ModelSpec {
    ModelSpec {
        id: name.into(),
        file_name: name.into(),
        url,
        sha256: sha256_hex(body),
        size_bytes: body.len() as u64,
    }
}

/// A package as pip has them, with one Python file in it.
fn wheel(dir: &Path, module: &str, content: &str) -> &'static [u8] {
    let file = dir.join(format!("{module}.zip"));
    let made = Command::new("/usr/bin/python3")
        .args(["-I", "-c", "import sys,zipfile; zipfile.ZipFile(sys.argv[1],'w').writestr(sys.argv[2]+'/__init__.py',sys.argv[3])"])
        .arg(&file)
        .args([module, content])
        .status()
        .unwrap();
    assert!(made.success());
    let bytes = std::fs::read(&file).unwrap();
    std::fs::remove_file(file).unwrap();
    bytes.leak()
}

const WORKS: &str = "class OfflineRecognizer:\n    from_transducer = None\n";

struct Phone {
    dir: PathBuf,
    service: Arc<DictationService>,
    small: Arc<ScriptedEngine>,
    better: Arc<ScriptedEngine>,
    ranges: Arc<Mutex<Vec<Option<String>>>>,
}

/// A phone with the small model. `library`: what the speech library's main file says.
fn phone(name: &str, library: &str) -> Phone {
    let dir = scratch(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("small.bin"), SMALL).unwrap();
    let numpy = wheel(&dir, "numpy", "");
    let sherpa = wheel(&dir, "sherpa_onnx", library);
    let wheels = [("numpy.whl", numpy), ("sherpa.whl", sherpa)]
        .map(|(name, body)| part(name, serve(body, true, 3).0, body));
    let (url, ranges) = serve(BETTER, true, 3);
    let (service, small, better) = start(&dir, part("better.bin", url, BETTER), wheels.into());
    Phone {
        dir,
        service,
        small,
        better,
        ranges,
    }
}

fn start(
    dir: &Path,
    spec: ModelSpec,
    wheels: Vec<ModelSpec>,
) -> (
    Arc<DictationService>,
    Arc<ScriptedEngine>,
    Arc<ScriptedEngine>,
) {
    let [small, better] = ["heard by the small one", "heard by the better one"]
        .map(|text| Arc::new(ScriptedEngine::saying(text)));
    let service = DictationService::with_models(
        dir.to_path_buf(),
        part("small.bin", "http://127.0.0.1:9/small".into(), SMALL),
        small.clone(),
        Some(Better::with_parts(
            spec,
            better.clone(),
            library_in(dir),
            wheels,
        )),
    );
    (service, small, better)
}

impl Phone {
    async fn ask(&self, command: DictationCommand) -> Result<DictationStatus, String> {
        match self.service.handle(OWNER, command).await {
            Ok(DictationResult::Status { status }) => Ok(status),
            Ok(_) => panic!("not a status"),
            Err(error) => Err(code(error)),
        }
    }

    async fn download(&self) -> DictationStatus {
        self.ask(DictationCommand::DownloadBetterModel { mobile_data: false })
            .await
            .unwrap();
        self.settled().await
    }

    async fn settled(&self) -> DictationStatus {
        for _ in 0..1000 {
            if !self.service.better_model_is_downloading() {
                return settle(&self.service).await;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the download did not end");
    }

    async fn hears(&self) -> String {
        self.service
            .recognize_caller(
                &tokio::runtime::Handle::current(),
                vec![0.5; 16_000],
                crate::dictation::languages::RecognitionLanguages::Auto,
            )
            .await
            .unwrap()
            .text
    }
}

fn better(status: &DictationStatus) -> &DictationBetterModel {
    status.better.as_ref().expect("the better model is offered")
}

#[tokio::test]
async fn row_1974_a_phone_offers_the_better_model_with_everything_it_needs() {
    let phone = phone("better-offer", WORKS);
    let status = phone.ask(DictationCommand::Status).await.unwrap();
    assert_eq!(status.model_id, "small.bin");
    assert_eq!(status.model, DictationModelState::Ready);
    let offer = better(&status);
    assert_eq!(offer.model, DictationModelState::NotDownloaded);
    assert!(!offer.in_use && offer.small_model_ready);
    // The library is a part of the size the person is told.
    assert!(offer.size_bytes > BETTER.len() as u64);
    assert_eq!(offer.free_bytes_needed, 1_972_000_000);
    assert!(
        phone.ranges.lock().unwrap().is_empty(),
        "nothing is fetched unasked"
    );
    // A computer with one model offers nothing.
    let plain = DictationService::with_parts(
        phone.dir.clone(),
        part("small.bin", String::new(), SMALL),
        phone.small.clone(),
    );
    assert!(plain.status(OWNER).better.is_none());
    let refused = plain
        .handle(
            OWNER,
            DictationCommand::DownloadBetterModel { mobile_data: true },
        )
        .await
        .unwrap_err();
    assert_eq!(code(refused), "dictation_no_better_model");
}

#[tokio::test]
async fn row_1974_the_small_model_works_until_the_better_one_is_complete_and_is_the_way_back() {
    let phone = phone("better-switch", WORKS);
    assert_eq!(phone.hears().await, "heard by the small one");
    // The model without its library is not complete.
    std::fs::write(phone.dir.join("better.bin"), BETTER).unwrap();
    assert_eq!(phone.hears().await, "heard by the small one");
    std::fs::remove_file(phone.dir.join("better.bin")).unwrap();

    let status = phone.download().await;
    assert_eq!(better(&status).model, DictationModelState::Ready);
    assert!(better(&status).in_use);
    assert_eq!(status.model_id, "better.bin");
    assert_eq!(phone.hears().await, "heard by the better one");
    let left: Vec<_> = std::fs::read_dir(&phone.dir)
        .unwrap()
        .map(|file| file.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.contains(".part") || name.contains(".new") || name.contains(".whl"))
        .collect();
    assert!(left.is_empty(), "{left:?}");

    let status = phone
        .ask(DictationCommand::UseBetterModel { on: false })
        .await
        .unwrap();
    assert!(!better(&status).in_use);
    assert_eq!(phone.hears().await, "heard by the small one");
    // The choice outlives a restart, and nothing is fetched again to go back.
    let spec = part("better.bin", String::new(), BETTER);
    let wheels = vec![part("numpy.whl", String::new(), b"")];
    let (again, ..) = start(&phone.dir, spec, wheels);
    assert_eq!(again.status(OWNER).model_id, "small.bin");
    let status = phone
        .ask(DictationCommand::UseBetterModel { on: true })
        .await
        .unwrap();
    assert!(better(&status).in_use);

    // Without the small one there is no way back to it, and the better one goes on.
    std::fs::remove_file(phone.dir.join("small.bin")).unwrap();
    let refused = phone
        .ask(DictationCommand::UseBetterModel { on: false })
        .await;
    assert_eq!(refused.unwrap_err(), "dictation_model_missing");
    assert_eq!(phone.hears().await, "heard by the better one");
}

#[tokio::test]
async fn row_1974_the_model_that_is_not_used_gives_its_memory_back() {
    let phone = phone("better-memory", WORKS);
    phone.download().await;
    let released = |engine: &ScriptedEngine| engine.released.load(Ordering::SeqCst);
    for _ in 0..200 {
        if released(&phone.small) > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!((released(&phone.small), released(&phone.better)), (1, 0));
}

#[tokio::test]
async fn row_1974_a_stopped_download_says_why_and_goes_on_where_it_was() {
    let phone = phone("better-stop", WORKS);
    let half = BETTER.len() / 2;
    std::fs::write(phone.dir.join("better.bin.part"), &BETTER[..half]).unwrap();
    let begun = phone.service.better.as_ref().unwrap();
    // Stopped before the first byte: the same check stands before each piece.
    let received = begun.begin(&phone.dir, || None).unwrap().unwrap();
    phone.service.stop_better_download("left Wi-Fi");
    begun.fetch(&phone.dir, &received, || panic!("it is not complete"));
    let status = phone.ask(DictationCommand::Status).await.unwrap();
    let reason = "left Wi-Fi".to_owned();
    assert_eq!(
        better(&status).model,
        DictationModelState::Failed { reason }
    );
    assert_eq!(phone.hears().await, "heard by the small one");

    let status = phone.download().await;
    assert!(better(&status).in_use);
    assert_eq!(*phone.ranges.lock().unwrap(), [Some(half.to_string())]);
}

#[tokio::test]
async fn row_1974_a_library_that_does_not_work_here_leaves_the_small_model_in_use() {
    let phone = phone(
        "better-broken",
        "raise ImportError('built for another machine')",
    );
    let status = phone.download().await;
    let DictationModelState::Failed { reason } = &better(&status).model else {
        panic!("{status:?}");
    };
    assert!(
        reason.contains("The small speech model stays in use"),
        "{reason}"
    );
    assert!(!library_in(&phone.dir).exists());
    assert_eq!(phone.hears().await, "heard by the small one");
}

#[tokio::test]
async fn row_1974_a_full_phone_is_told_how_much_space_is_missing() {
    let phone = phone("better-space", WORKS);
    let offer = phone.service.better.as_ref().unwrap();
    let refused = offer.begin(&phone.dir, || Some(1_971_999_999)).unwrap_err();
    assert!(refused.contains("needs 2.0 GB of free space"), "{refused}");
    assert!(!offer.is_downloading());
    assert!(offer
        .begin(&phone.dir, || Some(1_972_000_000))
        .unwrap()
        .is_some());
}

#[tokio::test]
async fn row_1974_what_an_ended_unpacking_left_takes_no_space_from_the_next_try() {
    let phone = phone("better-left", WORKS);
    let left = phone.dir.join(format!("{}.new", parakeet::ID));
    std::fs::create_dir_all(&left).unwrap();
    std::fs::write(left.join("encoder.int8.onnx"), "half").unwrap();
    let free = || {
        Some(if left.exists() {
            1_500_000_000
        } else {
            1_972_000_000
        })
    };
    let offer = phone.service.better.as_ref().unwrap();
    assert!(offer.begin(&phone.dir, free).unwrap().is_some());
}

#[tokio::test]
async fn row_1974_a_language_the_better_model_does_not_know_keeps_the_small_one() {
    let phone = phone("better-language", WORKS);
    phone
        .ask(DictationCommand::SetLanguages {
            languages: vec!["ja".into()],
            auto_detect: false,
        })
        .await
        .unwrap();
    let refused = phone
        .ask(DictationCommand::DownloadBetterModel { mobile_data: true })
        .await;
    assert_eq!(refused.unwrap_err(), "dictation_language_invalid");
    assert!(!phone.service.better_model_is_downloading());
}

#[test]
fn row_1974_the_owners_agent_may_fetch_and_change_the_model() {
    let open = |command| crate::local::DictationRequest { command }.open_to_agents();
    assert!(open(DictationCommand::DownloadBetterModel {
        mobile_data: false
    }));
    assert!(open(DictationCommand::UseBetterModel { on: false }));
}

#[tokio::test]
async fn row_1974_what_a_stopped_download_left_is_not_asked_for_again() {
    let phone = phone("better-rest", WORKS);
    let offer = phone.service.better.as_ref().unwrap();
    let left = |name: &str, bytes: u64| {
        let file = std::fs::File::create(phone.dir.join(name)).unwrap();
        file.set_len(bytes).unwrap();
    };
    left("better.bin.part", 40);
    left("numpy.whl.part", 10);
    let status = phone.ask(DictationCommand::Status).await.unwrap();
    assert_eq!(better(&status).free_bytes_needed, 1_971_999_950);
    assert!(offer.begin(&phone.dir, || Some(1_971_999_949)).is_err());
    // One that is too long is thrown away and saves nothing.
    left("better.bin.part", 4000);
    assert!(offer.begin(&phone.dir, || Some(1_971_999_989)).is_err());
    left("better.bin.part", 40);
    let begun = offer.begin(&phone.dir, || Some(1_971_999_950)).unwrap();
    assert!(begun.is_some());
}

#[tokio::test]
async fn row_1974_the_size_of_a_running_download_does_not_change() {
    let phone = phone("better-total", WORKS);
    let offer = phone.service.better.as_ref().unwrap();
    offer.begin(&phone.dir, || None).unwrap().unwrap();
    // The library is complete and in place, the model still comes.
    std::fs::create_dir(library_in(&phone.dir)).unwrap();
    let status = phone.ask(DictationCommand::Status).await.unwrap();
    assert_eq!(
        better(&status).model,
        DictationModelState::Downloading {
            received_bytes: 0,
            total_bytes: better(&status).size_bytes,
        }
    );
}

#[tokio::test]
async fn row_1974_a_language_chosen_during_the_download_keeps_the_small_model() {
    let phone = phone("better-meanwhile", WORKS);
    let service = phone.service.clone();
    // As the download begins, but it goes on only below.
    service.keep_choice(true).unwrap();
    let offer = service.better.as_ref().unwrap();
    let received = offer.begin(&phone.dir, || None).unwrap().unwrap();
    let choose = |language: &str| DictationCommand::SetLanguages {
        languages: vec![language.into()],
        auto_detect: false,
    };
    phone.ask(choose("ja")).await.unwrap();
    std::thread::scope(|threads| {
        threads.spawn(|| offer.fetch(&phone.dir, &received, || service.let_better_work()));
    });
    let status = phone.ask(DictationCommand::Status).await.unwrap();
    assert_eq!(better(&status).model, DictationModelState::Ready);
    assert!(!better(&status).in_use);
    assert_eq!(phone.hears().await, "heard by the small one");
    let use_it = || phone.ask(DictationCommand::UseBetterModel { on: true });
    assert_eq!(use_it().await.unwrap_err(), "dictation_language_invalid");
    phone.ask(choose("es")).await.unwrap();
    assert!(better(&use_it().await.unwrap()).in_use);
}

#[tokio::test]
async fn row_1974_a_choice_that_cannot_be_saved_leaves_no_download_behind() {
    let phone = phone("better-unsaved", WORKS);
    std::fs::create_dir_all(phone.dir.join("settings.json/in-the-way")).unwrap();
    let refused = phone
        .ask(DictationCommand::DownloadBetterModel { mobile_data: true })
        .await;
    assert_eq!(refused.unwrap_err(), "dictation_settings_failed");
    assert!(!phone.service.better_model_is_downloading());
}

#[test]
fn row_2446_better_knows_matches_better_for_when_owner_chose_none() {
    let choice = |code: &str| LanguageChoice {
        languages: vec![code.into()],
        auto_detect: false,
    };
    let auto_with_hint = LanguageChoice {
        languages: vec!["ja".into()],
        auto_detect: true,
    };
    // Unset owner resolves to Auto (same question in better_for and better_knows),
    // so a non-Parakeet host locale hint never blocks Parakeet activation after download.
    let empty: std::collections::HashMap<String, LanguageChoice> = Default::default();
    assert!(better_knows(&empty));
    assert!(better_knows_languages(&RecognitionLanguages::of(None)).is_ok());

    let auto_chosen = [(OWNER.to_string(), auto_with_hint)].into();
    assert!(better_knows(&auto_chosen));
    assert!(better_knows_languages(&RecognitionLanguages::of(auto_chosen.get(OWNER))).is_ok());

    let chosen = [(OWNER.to_string(), choice("en"))].into();
    assert!(better_knows(&chosen));
    assert!(better_knows_languages(&RecognitionLanguages::of(chosen.get(OWNER))).is_ok());

    let another = [
        (OWNER.to_string(), choice("en")),
        ("bob".to_string(), choice("ja")),
    ]
    .into();
    assert!(!better_knows(&another), "bob explicitly chose ja");
    assert!(better_knows_languages(&RecognitionLanguages::of(another.get("bob"))).is_err());
}

#[test]
fn row_2435_parakeet_files_pin_the_immutable_huggingface_commit_and_14_december_sums() {
    const COMMIT: &str = "47ae16ffe8296c615b38407145d645adf5f9e8c0";
    const EXPECTED: [(&str, &str, u64); 4] = [
        (
            "encoder.int8.onnx",
            "269c3819b33395c9a85b68afa6378d76cb52ccb2f38cb9e657285c23e0a1ebe8",
            653_312_901,
        ),
        (
            "decoder.int8.onnx",
            "0222a86147299d4dee90edf95b6d13827edb42ad8b7c9cf0b2582f030937c0b5",
            11_845_274,
        ),
        (
            "joiner.int8.onnx",
            "cbd02f3696e9944970111fb439d9c3fd365a80374565f13f2b9c7007d253fc98",
            6_355_277,
        ),
        (
            "tokens.txt",
            "d58544679ea4bc6ac563d1f545eb7d474bd6cfa467f0a6e2c1dc1c7d37e3c35d",
            93_939,
        ),
    ];
    let files = ModelSpec::parakeet_files();
    assert_eq!(files.len(), EXPECTED.len());
    for (spec, (name, sha256, size_bytes)) in files.iter().zip(EXPECTED) {
        assert_eq!(spec.file_name, name);
        assert_eq!(spec.sha256, sha256);
        assert_eq!(spec.size_bytes, size_bytes);
        assert!(
            spec.url.starts_with(&format!(
                "https://huggingface.co/csukuangfj/sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8/resolve/{COMMIT}/"
            )),
            "expected immutable commit URL, got {}",
            spec.url
        );
        assert!(!spec.url.contains("/releases/download/"));
        assert!(!spec.url.ends_with(".tar.bz2"));
    }
    assert_eq!(ModelSpec::parakeet().size_bytes, 671_607_391);
}

#[tokio::test]
async fn row_2435_interrupted_parakeet_download_leaves_nothing_half_installed_and_resumes() {
    let dir = scratch("parakeet-multi-resume");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("small.bin"), SMALL).unwrap();
    let library = library_in(&dir);
    std::fs::create_dir_all(&library).unwrap();

    const ENC: &[u8] = b"mock encoder weights";
    const DEC: &[u8] = b"mock decoder weights, long enough to split cleanly";
    const JOIN: &[u8] = b"mock joiner";
    const TOK: &[u8] = b"a 0\nb 1\n";

    let (enc_url, enc_ranges) = serve(ENC, true, 2);
    let (dec_url, dec_ranges) = serve(DEC, true, 2);
    let (join_url, _) = serve(JOIN, true, 2);
    let (tok_url, _) = serve(TOK, true, 2);

    let files = vec![
        part("encoder.int8.onnx", enc_url, ENC),
        part("decoder.int8.onnx", dec_url, DEC),
        part("joiner.int8.onnx", join_url, JOIN),
        part("tokens.txt", tok_url, TOK),
    ];
    let total: u64 = files.iter().map(|f| f.size_bytes).sum();
    let summary = ModelSpec {
        id: parakeet::ID.into(),
        file_name: parakeet::ID.into(),
        url: String::new(),
        sha256: String::new(),
        size_bytes: total,
    };
    let [small, better_engine] = ["heard by the small one", "heard by the better one"]
        .map(|text| Arc::new(ScriptedEngine::saying(text)));
    let service = DictationService::with_models(
        dir.clone(),
        part("small.bin", "http://127.0.0.1:9/small".into(), SMALL),
        small.clone(),
        Some(Better::with_files(
            summary,
            files,
            better_engine.clone(),
            library,
            Vec::new(),
        )),
    );
    let phone = Phone {
        dir: dir.clone(),
        service,
        small,
        better: better_engine,
        ranges: dec_ranges.clone(),
    };

    // Simulate an interruption after file 1 completed and file 2 wrote half its bytes.
    std::fs::write(dir.join("encoder.int8.onnx.part"), ENC).unwrap();
    let dec_half = DEC.len() / 2;
    std::fs::write(dir.join("decoder.int8.onnx.part"), &DEC[..dec_half]).unwrap();
    let offer = phone.service.better.as_ref().unwrap();
    let received = offer.begin(&dir, || None).unwrap().unwrap();
    phone.service.stop_better_download("left Wi-Fi");
    offer.fetch(&dir, &received, || {
        panic!("interrupted download must not complete")
    });

    // Nothing half-installed: neither the final model directory nor a staging directory exists.
    assert!(!dir.join(parakeet::ID).exists());
    assert!(!dir.join(format!("{}.new", parakeet::ID)).exists());
    assert_eq!(phone.hears().await, "heard by the small one");

    // Resuming skips the already-complete encoder file and resumes the decoder from its byte offset.
    let status = phone.download().await;
    assert_eq!(better(&status).model, DictationModelState::Ready);
    assert!(better(&status).in_use);
    assert_eq!(phone.hears().await, "heard by the better one");
    assert!(
        enc_ranges.lock().unwrap().is_empty(),
        "already-complete file should not be requested again"
    );
    assert_eq!(*dec_ranges.lock().unwrap(), [Some(dec_half.to_string())]);
    for (name, body) in [
        ("encoder.int8.onnx", ENC),
        ("decoder.int8.onnx", DEC),
        ("joiner.int8.onnx", JOIN),
        ("tokens.txt", TOK),
    ] {
        assert_eq!(
            std::fs::read(dir.join(parakeet::ID).join(name)).unwrap(),
            body
        );
    }
    let left: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.contains(".part") || name.contains(".new"))
        .collect();
    assert!(left.is_empty(), "unexpected leftover files: {left:?}");
}

#[tokio::test]
async fn row_3142_auto_better_download_resumes_after_break_and_respects_explicit_small_choice() {
    // 1. Fresh phone with an interrupted download (`small_model=true` without
    //    `small_model_explicit=true`, plus partial file): automatic arrival resumes from `.part`,
    //    keeps small model working until done, and switches over once complete.
    let resume_phone = phone("better-auto-resume", WORKS);
    let half = BETTER.len() / 2;
    std::fs::write(resume_phone.dir.join("better.bin.part"), &BETTER[..half]).unwrap();
    resume_phone.service.keep_choice(true).unwrap();
    assert_eq!(resume_phone.hears().await, "heard by the small one");

    assert!(
        resume_phone.service.try_start_auto_better_download(),
        "interrupted download (small_model=true without small_model_explicit) must auto-resume"
    );
    let status = resume_phone.settled().await;
    assert_eq!(better(&status).model, DictationModelState::Ready);
    assert!(better(&status).in_use);
    assert_eq!(
        *resume_phone.ranges.lock().unwrap(),
        [Some(half.to_string())]
    );
    assert_eq!(resume_phone.hears().await, "heard by the better one");

    // 2. Explicit `UseBetterModel { on: false }` marks `small_model_explicit=true`: even if
    //    better files are absent later, automatic arrival does NOT start.
    let explicit_phone = phone("better-auto-explicit-small", WORKS);
    std::fs::write(explicit_phone.dir.join("better.bin"), BETTER).unwrap();
    std::fs::create_dir_all(library_in(&explicit_phone.dir)).unwrap();
    explicit_phone
        .ask(DictationCommand::UseBetterModel { on: false })
        .await
        .unwrap();
    std::fs::remove_file(explicit_phone.dir.join("better.bin")).unwrap();
    assert!(
        !explicit_phone.service.try_start_auto_better_download(),
        "explicit small_model choice must never be overridden by automatic arrival"
    );
    assert!(!explicit_phone.service.better_model_is_downloading());
}
