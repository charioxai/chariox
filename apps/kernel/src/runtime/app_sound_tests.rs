use super::*;

const ME: &str = "me";
const APP: &str = "music";

fn song(name: &str) -> SoundItem {
    SoundItem {
        id: name.into(),
        title: name.into(),
        line: String::new(),
        source: SoundSource::Song {
            grant_id: "g".into(),
            path: format!("{name}.mp3"),
        },
    }
}

fn station(name: &str) -> SoundItem {
    SoundItem {
        source: SoundSource::Station {
            url: format!("https://{name}.example.test/live"),
        },
        ..song(name)
    }
}

fn list(items: Vec<SoundItem>) -> SoundList {
    SoundList {
        items,
        index: 0,
        position_ms: 0,
        volume: None,
    }
}

fn host(state: SoundState, position_ms: u64) -> HostSound {
    HostSound {
        state,
        reason: None,
        position_ms,
        duration_ms: Some(10_000),
        signal: 1,
    }
}

fn playing(sounds: &AppSounds, run: u64) {
    assert_eq!(
        sounds.told(ME, run, host(SoundState::Playing, 0)),
        Next::Watch
    );
}

fn at(sounds: &AppSounds) -> (String, String) {
    let status = sounds.status(ME, APP);
    (
        status["state"].as_str().unwrap().into(),
        status["item"]["id"].as_str().unwrap_or_default().into(),
    )
}

#[test]
fn songs_follow_each_other_and_one_that_cannot_play_is_left_out() {
    let sounds = AppSounds::default();
    let run = sounds
        .play(ME, APP, list(vec![song("a"), song("b"), song("c")]))
        .unwrap();
    playing(&sounds, run);
    assert_eq!(
        sounds.told(ME, run, host(SoundState::Ended, 0)),
        Next::Start
    );
    assert_eq!(at(&sounds), ("starting".into(), "b".into()));
    assert_eq!(
        sounds.told(ME, run, HostSound::failed("cannot_play")),
        Next::Start
    );
    playing(&sounds, run);
    assert_eq!(at(&sounds), ("playing".into(), "c".into()));
    assert_eq!(
        sounds.told(ME, run, host(SoundState::Ended, 0)),
        Next::Finished
    );
    assert_eq!(at(&sounds), ("ended".into(), "c".into()));
    // Play after the end begins the list again.
    let run = sounds.resume(ME, APP).unwrap().unwrap();
    assert_eq!(sounds.begin(ME, run).unwrap().item.id, "a");
    for _ in 0..2 {
        assert_eq!(
            sounds.told(ME, run, HostSound::failed("file_missing")),
            Next::Start
        );
    }
    assert_eq!(
        sounds.told(ME, run, HostSound::failed("file_missing")),
        Next::Finished
    );
    assert_eq!(sounds.status(ME, APP)["reason"], "file_missing");
}

#[test]
fn a_station_that_sounded_is_tried_again_and_a_silent_one_is_not() {
    let sounds = AppSounds::default();
    let run = sounds.play(ME, APP, list(vec![station("a")])).unwrap();
    assert_eq!(
        sounds.told(ME, run, HostSound::failed("no_answer")),
        Next::Finished
    );
    let run = sounds.resume(ME, APP).unwrap().unwrap();
    playing(&sounds, run);
    for wait in RETRIES {
        assert_eq!(
            sounds.told(ME, run, HostSound::failed("connection_lost")),
            Next::Retry(wait)
        );
        assert_eq!(at(&sounds).0, "waiting");
    }
    assert_eq!(
        sounds.told(ME, run, HostSound::failed("connection_lost")),
        Next::Finished
    );
    assert_eq!(at(&sounds).0, "failed");
}

#[test]
fn a_call_pauses_what_plays_and_only_that_goes_on_afterwards() {
    let sounds = AppSounds::default();
    let run = sounds.play(ME, APP, list(vec![song("a")])).unwrap();
    playing(&sounds, run);
    let pause = sounds.call(true).pause;
    assert!(
        matches!(&pause[..], [(user, later)] if user == ME && *later > run),
        "the pause is newer than the song: {pause:?}"
    );
    assert_eq!(sounds.call(true), CallChange::default(), "told once");
    assert_eq!(
        sounds.told(ME, run, host(SoundState::Paused, 5)),
        Next::Superseded
    );
    assert_eq!(sounds.status(ME, APP)["reason"], "in_call");
    let start = sounds.call(false).start;
    assert_eq!(start.len(), 1);
    playing(&sounds, start[0].1);

    // What the person paused stays paused, also when they do it during the call.
    sounds.call(true);
    assert_eq!(sounds.pause(ME, APP), Some(None));
    assert_eq!(sounds.call(false), CallChange::default());
    assert_eq!(at(&sounds).0, "paused");
    assert_eq!(sounds.status(ME, APP)["reason"], Value::Null);

    // Play during a call begins after it.
    sounds.call(true);
    assert_eq!(sounds.play(ME, APP, list(vec![song("b")])), None);
    assert_eq!(sounds.resume(ME, APP), Some(None));
    assert_eq!(sounds.step(ME, APP, Direction::Next), Some(None));
    assert_eq!(sounds.call(false).start.len(), 1);
    assert_eq!(at(&sounds), ("starting".into(), "b".into()));
}

#[test]
fn next_and_previous_step_through_songs_and_go_round_stations() {
    let sounds = AppSounds::default();
    let run = sounds
        .play(ME, APP, list(vec![song("a"), song("b")]))
        .unwrap();
    playing(&sounds, run);
    let run = sounds.step(ME, APP, Direction::Next).unwrap().unwrap();
    assert_eq!(at(&sounds), ("starting".into(), "b".into()));
    sounds.told(ME, run, host(SoundState::Playing, 8_000));
    sounds.step(ME, APP, Direction::Previous).unwrap();
    assert_eq!(at(&sounds).1, "b", "a song that ran begins again");
    assert_eq!(sounds.status(ME, APP)["positionMs"], 0);
    sounds.step(ME, APP, Direction::Previous).unwrap();
    assert_eq!(at(&sounds).1, "a");

    sounds.play(ME, APP, list(vec![station("x"), station("y")]));
    sounds.step(ME, APP, Direction::Previous).unwrap();
    assert_eq!(at(&sounds).1, "y");
    sounds.step(ME, APP, Direction::Next).unwrap();
    assert_eq!(at(&sounds).1, "x");
}

#[test]
fn an_older_task_and_another_app_change_nothing() {
    let sounds = AppSounds::default();
    let old = sounds.play(ME, APP, list(vec![song("a")])).unwrap();
    let run = sounds.play(ME, APP, list(vec![song("b")])).unwrap();
    assert_eq!(sounds.begin(ME, old), None);
    assert_eq!(
        sounds.told(ME, old, host(SoundState::Ended, 0)),
        Next::Superseded
    );
    playing(&sounds, run);
    assert_eq!(sounds.status(ME, "other")["state"], "stopped");
    assert_eq!(sounds.pause(ME, "other"), None);
    assert_eq!(sounds.stop(ME, "other"), None);
    assert_eq!(at(&sounds).0, "playing");
    assert_eq!(sounds.quiet(ME), None, "a newer sound runs");
    let paused = sounds.pause(ME, APP).unwrap().unwrap();
    assert!(paused > run);
    assert_eq!(sounds.quiet(ME), Some(("pause", paused)));
    let stopped = sounds.stop(ME, APP).unwrap();
    assert!(stopped > paused);
    assert!(matches!(sounds.quiet(ME), Some(("stop", run)) if run > stopped));
}

#[test]
fn a_station_that_breaks_off_at_once_each_time_is_given_up() {
    let sounds = AppSounds::default();
    let run = sounds.play(ME, APP, list(vec![station("a")])).unwrap();
    for wait in RETRIES {
        playing(&sounds, run);
        assert_eq!(
            sounds.told(ME, run, HostSound::failed("connection_lost")),
            Next::Retry(wait)
        );
    }
    playing(&sounds, run);
    // One that ran for a while gets all its tries again.
    let earlier = Instant::now().checked_sub(STEADY).unwrap();
    sounds.lock().sessions.get_mut(ME).unwrap().steady = Some(earlier);
    assert_eq!(
        sounds.told(ME, run, HostSound::failed("connection_lost")),
        Next::Retry(RETRIES[0])
    );
    for wait in &RETRIES[1..] {
        playing(&sounds, run);
        assert_eq!(
            sounds.told(ME, run, HostSound::failed("connection_lost")),
            Next::Retry(*wait)
        );
    }
    playing(&sounds, run);
    assert_eq!(
        sounds.told(ME, run, HostSound::failed("connection_lost")),
        Next::Finished
    );
    assert_eq!(at(&sounds).0, "failed");
}

#[test]
fn a_volume_set_while_the_song_is_on_its_way_is_sent_after_it() {
    let sounds = AppSounds::default();
    let run = sounds.play(ME, APP, list(vec![song("a")])).unwrap();
    let sent = sounds.begin(ME, run).unwrap().volume;
    assert_eq!(sounds.volume_since(ME, run, sent), None);
    assert_eq!(sounds.volume(ME, APP, 0.15), Some(Some(run)));
    assert_eq!(sounds.volume_since(ME, run, sent), Some(0.15));
    assert_eq!(sounds.volume_since(ME, run - 1, sent), None);
}

#[test]
fn an_answer_with_nothing_new_wakes_nobody() {
    let sounds = AppSounds::default();
    let run = sounds.play(ME, APP, list(vec![song("a")])).unwrap();
    playing(&sounds, run);
    let revision = sounds.revision();
    playing(&sounds, run);
    assert_eq!(sounds.revision(), revision);
    sounds.told(ME, run, host(SoundState::Playing, 6_000));
    assert!(sounds.revision() > revision, "it stands elsewhere now");
}

#[tokio::test]
async fn a_change_wakes_the_reader() {
    let sounds = AppSounds::default();
    let since = sounds.revision();
    let reader = tokio::spawn({
        let sounds = sounds.clone();
        async move { sounds.wait_change(since, Duration::from_secs(60)).await }
    });
    sounds.play(ME, APP, list(vec![song("a")]));
    tokio::time::timeout(Duration::from_secs(5), reader)
        .await
        .expect("woken")
        .unwrap();
}

#[test]
fn a_list_is_checked_before_it_plays() {
    let ok = list(vec![song("a"), station("b")]);
    assert_eq!(ok.check(), Ok(()));
    for wrong in [
        list(vec![]),
        SoundList {
            index: 2,
            ..ok.clone()
        },
        SoundList {
            volume: Some(1.5),
            ..ok.clone()
        },
        list(vec![SoundItem {
            title: " ".into(),
            ..song("a")
        }]),
        list(vec![SoundItem {
            source: SoundSource::Song {
                grant_id: "g".into(),
                path: "page.html".into(),
            },
            ..song("a")
        }]),
        list(vec![SoundItem {
            source: SoundSource::Station {
                url: "http://radio.example.test/".into(),
            },
            ..song("a")
        }]),
        list(vec![SoundItem {
            source: SoundSource::Station {
                url: "https://me:word@radio.example.test/".into(),
            },
            ..song("a")
        }]),
    ] {
        assert!(wrong.check().is_err(), "{wrong:?}");
    }
}
