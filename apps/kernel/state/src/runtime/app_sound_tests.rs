// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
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

/// This machine's own speaker.
fn here() -> Place {
    Place {
        person: ME.into(),
        screen: None,
    }
}

fn on(screen: &str) -> Place {
    Place {
        screen: Some(screen.into()),
        ..here()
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

/// The host's word that brings the next song, under its own count.
fn next_song(sounds: &AppSounds, run: u64, told: HostSound) -> u64 {
    match sounds.told(ME, run, told) {
        Next::Start(next) if next > run => next,
        other => panic!("the next song: {other:?}"),
    }
}

#[test]
fn songs_follow_each_other_and_one_that_cannot_play_is_left_out() {
    let sounds = AppSounds::default();
    let run = sounds
        .play(ME, APP, here(), list(vec![song("a"), song("b"), song("c")]))
        .unwrap();
    playing(&sounds, run);
    let run = next_song(&sounds, run, host(SoundState::Ended, 0));
    assert_eq!(at(&sounds), ("starting".into(), "b".into()));
    let run = next_song(&sounds, run, HostSound::failed("cannot_play"));
    playing(&sounds, run);
    assert_eq!(at(&sounds), ("playing".into(), "c".into()));
    assert_eq!(
        sounds.told(ME, run, host(SoundState::Ended, 0)),
        Next::Finished
    );
    assert_eq!(at(&sounds), ("ended".into(), "c".into()));
    // Play after the end begins the list again.
    let mut run = sounds.resume(ME, APP, here()).unwrap().unwrap();
    assert_eq!(sounds.begin(ME, run).unwrap().item.id, "a");
    for _ in 0..2 {
        run = next_song(&sounds, run, HostSound::failed("file_missing"));
    }
    assert_eq!(
        sounds.told(ME, run, HostSound::failed("file_missing")),
        Next::Finished
    );
    assert_eq!(sounds.status(ME, APP)["reason"], "file_missing");
    assert_eq!(
        sounds.quiet(ME),
        Some(("stop", run)),
        "nothing to hold for later"
    );
}

#[test]
fn a_song_moved_after_its_end_goes_on_there_and_play_in_a_call_begins_the_list_again() {
    let sounds = AppSounds::default();
    let run = sounds
        .play(ME, APP, here(), list(vec![song("a"), song("b")]))
        .unwrap();
    playing(&sounds, run);
    let run = next_song(&sounds, run, host(SoundState::Ended, 0));
    playing(&sounds, run);
    sounds.told(ME, run, host(SoundState::Ended, 0));
    assert_eq!(sounds.seek(ME, APP, 4_000), Some(Ok(None)));
    assert_eq!(at(&sounds), ("paused".into(), "b".into()));
    let run = sounds.resume(ME, APP, here()).unwrap().unwrap();
    let begin = sounds.begin(ME, run).unwrap();
    assert_eq!((begin.item.id.as_str(), begin.position_ms), ("b", 4_000));

    playing(&sounds, run);
    sounds.told(ME, run, host(SoundState::Ended, 0));
    sounds.call(true);
    assert_eq!(sounds.resume(ME, APP, here()), Some(None));
    assert_eq!(at(&sounds), ("paused".into(), "a".into()));
    assert_eq!(sounds.call(false).start.len(), 1);
    assert_eq!(at(&sounds), ("starting".into(), "a".into()));
}

#[test]
fn what_was_meant_for_one_song_does_not_reach_the_next() {
    let sounds = AppSounds::default();
    let run = sounds
        .play(ME, APP, here(), list(vec![song("a"), song("b")]))
        .unwrap();
    playing(&sounds, run);
    assert_eq!(sounds.seek(ME, APP, 3_000), Some(Ok(Some(run))));
    assert!(sounds.seeks(ME, run, 3_000));
    sounds.seek(ME, APP, 5_000);
    assert!(!sounds.seeks(ME, run, 3_000), "a later move counts");
    sounds.volume(ME, APP, 0.2);
    assert_eq!(sounds.volume_of(ME, run), Some(0.2));
    let next = next_song(&sounds, run, host(SoundState::Ended, 0));
    assert!(!sounds.seeks(ME, run, 5_000));
    assert!(!sounds.seeks(ME, next, 5_000));
    assert_eq!(sounds.volume_of(ME, run), None);
    assert_eq!(sounds.volume_of(ME, next), Some(0.2));
}

#[test]
fn a_station_that_sounded_is_tried_again_and_a_silent_one_is_not() {
    let sounds = AppSounds::default();
    let run = sounds
        .play(ME, APP, here(), list(vec![station("a")]))
        .unwrap();
    assert_eq!(
        sounds.told(ME, run, HostSound::failed("no_answer")),
        Next::Finished
    );
    let run = sounds.resume(ME, APP, here()).unwrap().unwrap();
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
    let run = sounds.play(ME, APP, here(), list(vec![song("a")])).unwrap();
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
    assert_eq!(sounds.play(ME, APP, here(), list(vec![song("b")])), None);
    assert_eq!(sounds.resume(ME, APP, here()), Some(None));
    assert_eq!(sounds.step(ME, APP, here(), Direction::Next), Some(None));
    assert_eq!(sounds.call(false).start.len(), 1);
    assert_eq!(at(&sounds), ("starting".into(), "b".into()));
}

#[test]
fn next_and_previous_step_through_songs_and_go_round_stations() {
    let sounds = AppSounds::default();
    let run = sounds
        .play(ME, APP, here(), list(vec![song("a"), song("b")]))
        .unwrap();
    playing(&sounds, run);
    let run = sounds
        .step(ME, APP, here(), Direction::Next)
        .unwrap()
        .unwrap();
    assert_eq!(at(&sounds), ("starting".into(), "b".into()));
    sounds.told(ME, run, host(SoundState::Playing, 8_000));
    sounds.step(ME, APP, here(), Direction::Previous).unwrap();
    assert_eq!(at(&sounds).1, "b", "a song that ran begins again");
    assert_eq!(sounds.status(ME, APP)["positionMs"], 0);
    sounds.step(ME, APP, here(), Direction::Previous).unwrap();
    assert_eq!(at(&sounds).1, "a");

    sounds.play(ME, APP, here(), list(vec![station("x"), station("y")]));
    sounds.step(ME, APP, here(), Direction::Previous).unwrap();
    assert_eq!(at(&sounds).1, "y");
    sounds.step(ME, APP, here(), Direction::Next).unwrap();
    assert_eq!(at(&sounds).1, "x");
}

#[test]
fn an_older_task_and_another_app_change_nothing() {
    let sounds = AppSounds::default();
    let old = sounds.play(ME, APP, here(), list(vec![song("a")])).unwrap();
    let run = sounds.play(ME, APP, here(), list(vec![song("b")])).unwrap();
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
    let run = sounds
        .play(ME, APP, here(), list(vec![station("a")]))
        .unwrap();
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
    let run = sounds.play(ME, APP, here(), list(vec![song("a")])).unwrap();
    let sent = sounds.begin(ME, run).unwrap().volume;
    assert_eq!(sounds.volume_since(ME, run, sent), None);
    assert_eq!(sounds.volume(ME, APP, 0.15), Some(Some(run)));
    assert_eq!(sounds.volume_since(ME, run, sent), Some(0.15));
    assert_eq!(sounds.volume_since(ME, run - 1, sent), None);
}

#[test]
fn an_answer_with_nothing_new_wakes_nobody() {
    let sounds = AppSounds::default();
    let run = sounds.play(ME, APP, here(), list(vec![song("a")])).unwrap();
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
    sounds.play(ME, APP, here(), list(vec![song("a")]));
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

#[test]
fn a_sound_is_heard_on_the_screen_it_was_pressed_on_and_moves_with_the_next_press() {
    let sounds = AppSounds::default();
    let laptop = sounds.listens(on("laptop"), None);
    let tablet = sounds.listens(on("tablet"), None);
    let run = sounds
        .play(ME, APP, on("laptop"), list(vec![song("a")]))
        .unwrap();
    assert!(sounds.begin(ME, run).unwrap().listener);
    assert_eq!(sounds.hears(laptop), None, "nothing sounds yet");
    playing(&sounds, run);
    assert_eq!(sounds.hears(laptop).as_deref(), Some(ME));
    assert_eq!(sounds.hears(tablet), None);

    // A second window of the laptop: one of the two plays, and the other takes over when it closes.
    let second = sounds.listens(on("laptop"), None);
    assert_eq!(
        (sounds.hears(laptop), sounds.hears(second).as_deref()),
        (None, Some(ME))
    );
    sounds.leaves(second);
    assert_eq!(sounds.hears(laptop).as_deref(), Some(ME));
    assert_eq!(sounds.gone(second), [], "the laptop still listens");

    assert_eq!(sounds.resume(ME, APP, on("laptop")), Some(None));
    let run = sounds.resume(ME, APP, here()).unwrap().unwrap();
    assert!(!sounds.begin(ME, run).unwrap().listener);
    playing(&sounds, run);
    assert_eq!(sounds.hears(laptop), None);
    assert_eq!(sounds.gone(laptop), [], "the machine plays on");
}

#[test]
fn a_screen_that_closed_pauses_its_sound_and_one_that_is_not_open_gets_none() {
    let sounds = AppSounds::default();
    let first = sounds.listens(on("laptop"), None);
    let run = sounds
        .play(ME, APP, on("laptop"), list(vec![song("a"), song("b")]))
        .unwrap();
    playing(&sounds, run);

    // It loads again: the song goes on, also with the next one.
    sounds.leaves(first);
    let run = next_song(&sounds, run, host(SoundState::Ended, 0));
    assert!(sounds.begin(ME, run).is_some());
    playing(&sounds, run);
    let again = sounds.listens(on("laptop"), None);
    assert_eq!(sounds.gone(first), []);
    assert_eq!(sounds.hears(again).as_deref(), Some(ME));

    // It is closed for good.
    sounds.leaves(again);
    let paused = sounds.gone(again);
    assert!(matches!(&paused[..], [(user, later)] if user == ME && *later > run));
    let status = sounds.status(ME, APP);
    assert_eq!(
        (status["state"].as_str(), status["reason"].as_str()),
        (Some("paused"), Some("no_screen"))
    );
    let run = sounds.resume(ME, APP, on("laptop")).unwrap().unwrap();
    assert_eq!(sounds.begin(ME, run), None);
    assert_eq!(sounds.status(ME, APP)["reason"], "no_screen");
}

#[test]
fn the_press_that_starts_a_sound_says_where_not_the_pages_that_only_wait() {
    let sounds = AppSounds::default();
    let asks = |operation: &str| json!({ "kind": "human", "id": ME, "operation_id": operation });
    sounds.listens(on("laptop"), None);
    sounds.used(here());
    let press = sounds.pressed("press", on("laptop"));
    sounds.asked_by(&[asks("a page that waits")]);
    assert_eq!(sounds.place(ME), here());
    sounds.asked_by(&[asks("press"), asks("a page that waits")]);
    assert_eq!(sounds.place(ME), on("laptop"));
    drop(press);
    sounds.used(here());
    sounds.asked_by(&[asks("press")]);
    assert_eq!(sounds.place(ME), here(), "an answered press counts no more");
    assert_eq!(
        sounds.place("someone else").screen,
        None,
        "nobody pressed: this machine"
    );
}

#[test]
fn a_client_that_cannot_play_does_not_take_the_sound() {
    let sounds = AppSounds::default();
    sounds.used(on("terminal"));
    assert_eq!(sounds.place(ME), here());
    let laptop = sounds.listens(on("laptop"), None);
    sounds.used(on("laptop"));
    sounds.used(on("terminal"));
    assert_eq!(sounds.place(ME), on("laptop"), "where it was before");
    sounds.leaves(laptop);
    sounds.used(on("laptop"));
    assert_eq!(sounds.place(ME), on("laptop"), "it only loads again");
}

#[test]
fn a_screen_closed_for_good_is_not_asked_for_again() {
    let sounds = AppSounds::default();
    let laptop = sounds.listens(on("laptop"), None);
    let tablet = sounds.listens(on("tablet"), None);
    sounds.listens(
        Place {
            person: "someone else".into(),
            ..on("their screen")
        },
        None,
    );
    sounds.used(on("laptop"));
    let run = sounds
        .play(ME, APP, sounds.place(ME), list(vec![song("a")]))
        .unwrap();
    playing(&sounds, run);
    sounds.leaves(laptop);
    sounds.gone(laptop);
    assert_eq!(sounds.status(ME, APP)["reason"], "no_screen");

    // Play from a browser that cannot play, or from an agent: it is heard where it can be heard.
    sounds.used(on("a browser without sound"));
    assert_eq!(sounds.place(ME), on("tablet"), "the screen still open");
    sounds.leaves(tablet);
    sounds.gone(tablet);
    assert_eq!(sounds.place(ME), here(), "no screen is left: this machine");
    let run = sounds.resume(ME, APP, sounds.place(ME)).unwrap().unwrap();
    assert!(!sounds.begin(ME, run).unwrap().listener);

    sounds.listens(on("laptop"), None);
    assert_eq!(sounds.place(ME), on("laptop"), "it is open again");
}

#[test]
fn a_screen_that_only_opens_takes_no_sound_from_where_it_is() {
    let sounds = AppSounds::default();
    let laptop = sounds.listens(on("laptop"), None);
    let tablet = sounds.listens(on("tablet"), None);
    sounds.used(on("laptop"));
    sounds.leaves(laptop);
    sounds.gone(laptop);
    let songs = list(vec![song("a"), song("b"), song("c")]);
    let run = sounds.play(ME, APP, sounds.place(ME), songs).unwrap();
    playing(&sounds, run);
    assert_eq!(sounds.hears(tablet).as_deref(), Some(ME));

    // The phone only opens, then the agent says Next, Pause and Play.
    let phone = sounds.listens(on("phone"), None);
    assert_eq!(sounds.place(ME), on("tablet"), "nobody used the phone");
    let run = sounds
        .step(ME, APP, sounds.place(ME), Direction::Next)
        .unwrap()
        .unwrap();
    playing(&sounds, run);
    assert_eq!(sounds.hears(tablet).as_deref(), Some(ME));
    assert_eq!(sounds.hears(phone), None);
    assert_eq!(sounds.resume(ME, APP, sounds.place(ME)), Some(None));
    sounds.pause(ME, APP);
    assert_eq!(sounds.place(ME), on("tablet"), "a pause moves nothing");

    // The tablet loads again: it keeps its place, and only when it stays away the phone is asked.
    let run = sounds.resume(ME, APP, sounds.place(ME)).unwrap().unwrap();
    playing(&sounds, run);
    sounds.leaves(tablet);
    assert_eq!(sounds.place(ME), on("tablet"), "it only loads again");
    sounds.gone(tablet);
    assert_eq!(sounds.place(ME), on("phone"));

    // On this machine's own speaker it stays, too, until the person uses another screen.
    sounds.leaves(phone);
    sounds.gone(phone);
    let run = sounds.resume(ME, APP, sounds.place(ME)).unwrap().unwrap();
    playing(&sounds, run);
    sounds.listens(on("phone"), None);
    assert_eq!(sounds.place(ME), here(), "nobody used the phone");
    sounds.used(on("phone"));
    assert_eq!(sounds.place(ME), on("phone"));
}

#[test]
fn a_locked_screen_shows_what_plays_there_and_a_pause_for_a_while() {
    let sounds = AppSounds::default();
    let later = |wait: Duration| {
        let there = sounds.on_lock_screen(&here(), Instant::now() + wait);
        there.map(|shown| shown.playing)
    };
    let shown = || later(Duration::ZERO);
    assert_eq!(shown(), None);
    let run = sounds.play(ME, APP, here(), list(vec![song("a")])).unwrap();
    playing(&sounds, run);
    assert_eq!(shown(), Some(true));
    assert_eq!(sounds.on_lock_screen(&on("laptop"), Instant::now()), None);
    assert_eq!(later(OFFERED_ON_LOCK_SCREEN), Some(true));
    let changes_in = |wait: Duration| sounds.lock_screen_changes_in(Instant::now() + wait);
    assert_eq!(changes_in(Duration::ZERO), None, "nothing runs out");

    sounds.call(true);
    assert_eq!(shown(), None, "the call has the screen");
    sounds.call(false);
    assert_eq!(shown(), Some(true));

    sounds.pause(ME, APP);
    assert_eq!(shown(), Some(false));
    assert!(changes_in(Duration::ZERO).unwrap() <= OFFERED_ON_LOCK_SCREEN);
    assert_eq!(later(OFFERED_ON_LOCK_SCREEN), None, "not for ever");
    assert_eq!(changes_in(OFFERED_ON_LOCK_SCREEN), None);

    sounds.resume(ME, APP, on("laptop"));
    assert_eq!(shown(), None, "it is heard elsewhere now");
}

#[test]
fn a_locked_screen_says_that_a_sound_failed_and_offers_play() {
    let sounds = AppSounds::default();
    let shown = |wait: Duration| {
        let there = sounds.on_lock_screen(&here(), Instant::now() + wait);
        there.map(|shown| (shown.playing, shown.line))
    };
    let run = sounds
        .play(ME, APP, here(), list(vec![station("a")]))
        .unwrap();
    playing(&sounds, run);
    let usual = shown(Duration::ZERO).unwrap().1;
    for wait in RETRIES {
        let lost = sounds.told(ME, run, HostSound::failed("connection_lost"));
        assert_eq!(lost, Next::Retry(wait));
        assert_eq!(shown(Duration::ZERO), Some((true, usual.clone())));
    }
    sounds.told(ME, run, HostSound::failed("connection_lost"));
    let failed = Some((false, "Stopped: no connection".to_owned()));
    assert_eq!(shown(Duration::ZERO), failed, "it does not just vanish");
    let left = sounds.lock_screen_changes_in(Instant::now()).unwrap();
    assert!(left <= OFFERED_ON_LOCK_SCREEN);
    assert_eq!(shown(OFFERED_ON_LOCK_SCREEN), None, "not for ever");

    let run = sounds.resume(ME, APP, here()).unwrap().unwrap();
    playing(&sounds, run);
    assert_eq!(shown(Duration::ZERO), Some((true, usual)));
}

#[test]
fn row_2121_a_reloaded_tab_with_a_new_connection_id_keeps_its_sound_past_grace() {
    let sounds = AppSounds::default();
    let first = sounds.listens(on("cloud-1"), Some("tab-a".into()));
    let other_tab = sounds.listens(on("cloud-other"), Some("tab-b".into()));
    sounds.used(on("cloud-1"));
    let run = sounds
        .play(ME, APP, sounds.place(ME), list(vec![song("a"), song("b")]))
        .unwrap();
    playing(&sounds, run);
    assert_eq!(sounds.hears(first).as_deref(), Some(ME));
    assert_eq!(sounds.hears(other_tab), None);

    // Reload: old socket closes first, then new Cloud key connects with the same tab id.
    sounds.leaves(first);
    let second = sounds.listens(on("cloud-2"), Some("tab-a".into()));
    assert_eq!(sounds.gone(first), [], "reloaded tab must not pause");
    assert_eq!(sounds.status(ME, APP)["state"], "playing");
    assert_eq!(sounds.hears(second).as_deref(), Some(ME));
    assert_eq!(sounds.hears(other_tab), None);
    assert_eq!(sounds.place(ME), on("cloud-2"));

    // Duplicated tab sending the same tab id while tab-a is still open must NOT steal playback,
    // move last-used place, or pause tab-a when the duplicate closes.
    let duplicate = sounds.listens(on("cloud-dup"), Some("tab-a".into()));
    assert_eq!(
        sounds.hears(duplicate),
        None,
        "duplicate tab must not steal open playback"
    );
    assert_eq!(
        sounds.hears(second).as_deref(),
        Some(ME),
        "original open tab keeps playback"
    );
    assert_eq!(
        sounds.place(ME),
        on("cloud-2"),
        "duplicate tab must not overwrite last-used place"
    );
    sounds.leaves(duplicate);
    assert_eq!(
        sounds.gone(duplicate),
        [],
        "closing duplicate tab must not pause original tab"
    );
    assert_eq!(sounds.status(ME, APP)["state"], "playing");
    assert_eq!(sounds.hears(second).as_deref(), Some(ME));

    // Reloading tab-a genuinely after the duplicate closed still transfers cleanly to tab-a's reload.
    sounds.leaves(second);
    let third = sounds.listens(on("cloud-3"), Some("tab-a".into()));
    assert_eq!(sounds.gone(second), []);
    assert_eq!(sounds.hears(third).as_deref(), Some(ME));
    assert_eq!(sounds.place(ME), on("cloud-3"));

    // Reloading tab-a where the replacement watch arrives BEFORE the old relay feed finishes closing:
    // does not steal while third is still open, then hands playback over as soon as third closes.
    let fourth = sounds.listens(on("cloud-4"), Some("tab-a".into()));
    assert_eq!(
        sounds.hears(fourth),
        None,
        "replacement waits until old feed closes"
    );
    assert_eq!(sounds.hears(third).as_deref(), Some(ME));
    assert_eq!(sounds.place(ME), on("cloud-3"));
    sounds.leaves(third);
    assert_eq!(
        sounds.hears(fourth).as_deref(),
        Some(ME),
        "closing old feed transfers playback to waiting reload"
    );
    assert_eq!(sounds.place(ME), on("cloud-4"));
    assert_eq!(
        sounds.gone(third),
        [],
        "old feed grace timer must not pause the replacement page"
    );
    assert_eq!(sounds.status(ME, APP)["state"], "playing");

    // Another person with the same tab id cannot move ME's sound.
    let stranger = sounds.listens(
        Place {
            person: "someone-else".into(),
            screen: Some("stranger-screen".into()),
        },
        Some("tab-a".into()),
    );
    assert_eq!(sounds.hears(stranger), None);
    assert_eq!(sounds.hears(fourth).as_deref(), Some(ME));

    // Reloading a different idle tab does not steal the sound from tab-a.
    sounds.leaves(other_tab);
    let other_reloaded = sounds.listens(on("cloud-other-2"), Some("tab-b".into()));
    assert_eq!(sounds.gone(other_tab), []);
    assert_eq!(sounds.hears(other_reloaded), None);
    assert_eq!(sounds.hears(fourth).as_deref(), Some(ME));
    assert_eq!(sounds.place(ME), on("cloud-4"));

    // Closing tab-a for good still pauses after grace.
    sounds.leaves(fourth);
    let paused = sounds.gone(fourth);
    assert!(matches!(&paused[..], [(user, later)] if user == ME && *later > run));
    assert_eq!(sounds.status(ME, APP)["state"], "paused");
    assert_eq!(sounds.status(ME, APP)["reason"], "no_screen");
}

fn song_from(folder: &str, name: &str) -> SoundItem {
    SoundItem {
        source: SoundSource::Song {
            grant_id: folder.into(),
            path: format!("{name}.mp3"),
        },
        ..song(name)
    }
}

#[test]
fn row_2098_revoking_another_folder_keeps_playing_other_folder_and_prunes_revoked_items() {
    let sounds = AppSounds::default();
    let run = sounds
        .play(
            ME,
            APP,
            here(),
            SoundList {
                items: vec![
                    song_from("folder-a", "a1"),
                    song_from("folder-b", "b1"),
                    song_from("folder-a", "a2"),
                    song_from("folder-b", "b2"),
                ],
                index: 1,
                position_ms: 0,
                volume: None,
            },
        )
        .unwrap();
    playing(&sounds, run);
    let rev = sounds.revision();

    // Taking folder-a back must NOT stop b1 (from folder-b); it removes a1 and a2 and shifts index 1 -> 0.
    assert_eq!(sounds.drop_folder(ME, APP, "folder-a"), None);
    assert!(sounds.revision() > rev);
    let status = sounds.status(ME, APP);
    assert_eq!(status["state"], "playing");
    assert_eq!(status["item"]["id"], "b1");
    assert_eq!(status["index"], 0);
    assert_eq!(status["count"], 2);

    // Revoking an unrelated folder changes nothing.
    let rev2 = sounds.revision();
    assert_eq!(sounds.drop_folder(ME, APP, "folder-c"), None);
    assert_eq!(sounds.revision(), rev2);

    // Ending b1 advances directly to b2 (skipping removed a2), then ends cleanly.
    let next = next_song(&sounds, run, host(SoundState::Ended, 0));
    playing(&sounds, next);
    assert_eq!(at(&sounds), ("playing".into(), "b2".into()));
    assert_eq!(
        sounds.told(ME, next, host(SoundState::Ended, 0)),
        Next::Finished
    );
    assert_eq!(at(&sounds), ("ended".into(), "b2".into()));
}

#[test]
fn row_2098_revoking_folder_keeps_station_in_mixed_list_playing() {
    let sounds = AppSounds::default();
    let run = sounds
        .play(
            ME,
            APP,
            here(),
            SoundList {
                items: vec![song_from("folder-a", "a1"), station("radio")],
                index: 1,
                position_ms: 0,
                volume: None,
            },
        )
        .unwrap();
    playing(&sounds, run);

    assert_eq!(sounds.drop_folder(ME, APP, "folder-a"), None);
    let status = sounds.status(ME, APP);
    assert_eq!(status["state"], "playing");
    assert_eq!(status["item"]["id"], "radio");
    assert_eq!(status["item"]["kind"], "station");
    assert_eq!(status["index"], 0);
    assert_eq!(status["count"], 1);
}

#[test]
fn row_2098_revoking_current_song_folder_stops_playback_whether_playing_or_paused() {
    let sounds = AppSounds::default();
    let run = sounds
        .play(
            ME,
            APP,
            here(),
            list(vec![
                song_from("folder-a", "a1"),
                song_from("folder-b", "b1"),
            ]),
        )
        .unwrap();
    playing(&sounds, run);

    // Another app's folder revocation does not touch this session.
    assert_eq!(sounds.drop_folder(ME, "other", "folder-a"), None);
    assert_eq!(at(&sounds), ("playing".into(), "a1".into()));

    // Revoking folder-a while playing a1 stops the session immediately.
    let stopped = sounds.drop_folder(ME, APP, "folder-a").unwrap();
    assert!(stopped > run);
    assert_eq!(sounds.status(ME, APP)["state"], "stopped");

    // Also stops when the current song from folder-a is paused.
    let run2 = sounds
        .play(
            ME,
            APP,
            here(),
            list(vec![
                song_from("folder-a", "a1"),
                song_from("folder-b", "b1"),
            ]),
        )
        .unwrap();
    playing(&sounds, run2);
    let paused = sounds.pause(ME, APP).unwrap().unwrap();
    let stopped2 = sounds.drop_folder(ME, APP, "folder-a").unwrap();
    assert!(stopped2 > paused);
    assert_eq!(sounds.status(ME, APP)["state"], "stopped");
}
