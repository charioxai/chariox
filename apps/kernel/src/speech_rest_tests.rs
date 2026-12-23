use super::*;
use std::sync::{Arc, Mutex};

const TALKS: Machine = Machine {
    talks_while_locked: true,
    loads_slowly: true,
    in_use: false,
    memory_short: false,
    battery_low: false,
    hottest_celsius: Some(48.0),
};

/// How long an unused model stays when the machine is `before`, and `after` from this second on.
async fn stays(before: Machine, second: u64, after: Machine) -> u64 {
    let machine = Arc::new(Mutex::new(before));
    let rest = ModelRest::default();
    let seen = Arc::clone(&machine);
    rest.follow(move || seen.lock().unwrap().rest());
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(second)).await;
        *machine.lock().unwrap() = after;
    });
    let started = Instant::now();
    assert!(rest.is_over(|| true).await);
    started.elapsed().as_secs()
}

/// Whether an unused model is still there after a day.
async fn is_kept(machine: Machine) -> bool {
    let day = Duration::from_secs(24 * 60 * 60);
    tokio::time::timeout(day, stays(machine, 0, machine))
        .await
        .is_err()
}

#[tokio::test(start_paused = true)]
async fn row_1409_only_the_recogniser_stays_for_who_talks_to_the_locked_phone() {
    assert!(is_kept(TALKS).await);
    let quicker = Machine {
        loads_slowly: false,
        ..TALKS
    };
    assert_eq!(stays(quicker, 0, quicker).await, 300);
    let off = Machine {
        talks_while_locked: false,
        ..TALKS
    };
    assert_eq!(stays(off, 0, off).await, 300);
    // Turned off later: gone with the next look.
    assert!(stays(TALKS, 600, off).await <= 605);
    // A service nobody has told a rule.
    let started = Instant::now();
    assert!(ModelRest::default().is_over(|| true).await);
    assert_eq!(started.elapsed().as_secs(), 300);
}

#[tokio::test(start_paused = true)]
async fn row_1409_models_go_when_memory_or_battery_is_short_or_the_phone_is_hot() {
    let short = Machine {
        memory_short: true,
        ..TALKS
    };
    let low = Machine {
        battery_low: true,
        ..TALKS
    };
    let hot = Machine {
        hottest_celsius: Some(75.5),
        ..TALKS
    };
    for reason in [short, low, hot] {
        assert!(stays(TALKS, 600, reason).await <= 605, "{reason:?}");
        assert_eq!(stays(reason, 0, reason).await, 10, "{reason:?}");
        // Not while somebody talks; right after it.
        let talking = Machine {
            in_use: true,
            ..reason
        };
        let stayed = stays(talking, 60, reason).await;
        assert!((60..=65).contains(&stayed), "{reason:?}: {stayed}");
    }
    let warm = Machine {
        hottest_celsius: Some(75.0),
        ..TALKS
    };
    assert!(is_kept(warm).await);
}

#[tokio::test(start_paused = true)]
async fn row_1409_a_model_that_is_used_again_stays() {
    let rest = ModelRest::default();
    rest.follow(|| TALKS.rest());
    let started = Instant::now();
    let unused = || started.elapsed() < Duration::from_secs(100);
    assert!(!rest.is_over(unused).await);
}

#[test]
fn row_1409_memory_is_short_below_an_eighth() {
    let text =
        |available| format!("MemTotal: 8000000 kB\nMemFree: 1 kB\nMemAvailable: {available} kB\n");
    assert!(is_short(&text(999_999)));
    assert!(!is_short(&text(1_000_000)));
    assert!(!is_short("nothing"));
}

/// What a phone does that is locked and unlocked at these seconds, a load taking 17 s: "load" and "stop", with the second.
async fn done(turns: &[(u64, bool)], rest: impl Fn(u64) -> Rest) -> Vec<(&'static str, u64)> {
    let (lock, locked) = tokio::sync::watch::channel(false);
    let started = Instant::now();
    let seen = Mutex::new(Vec::new());
    let note = |what| {
        let at = started.elapsed().as_secs();
        seen.lock().unwrap().push((what, at));
    };
    let phone = load_while_locked(
        locked,
        || rest(started.elapsed().as_secs()),
        || async {
            note("load");
            tokio::time::sleep(Duration::from_secs(17)).await;
        },
        || note("stop"),
    );
    let person = async {
        for &(second, locks) in turns {
            tokio::time::sleep_until(started + Duration::from_secs(second)).await;
            lock.send_replace(locks);
        }
        tokio::time::sleep(Duration::from_secs(1000)).await;
    };
    tokio::select! {
        () = phone => panic!("it goes on as long as the machine runs"),
        () = person => {}
    }
    seen.into_inner().unwrap()
}

#[tokio::test(start_paused = true)]
async fn row_1409_the_recogniser_loads_only_while_nobody_uses_the_phone() {
    let ready = |_| Rest::Kept;
    // Once for each lock.
    let twice = [(10, true), (500, false), (600, true)];
    assert_eq!(done(&twice, ready).await, [("load", 15), ("load", 605)]);
    // Unlocked again at once, and while it loads.
    assert_eq!(
        done(&[(10, true), (12, false)], ready).await,
        [("stop", 12)]
    );
    let early = [(10, true), (20, false)];
    assert_eq!(done(&early, ready).await, [("load", 15), ("stop", 20)]);
}

#[tokio::test(start_paused = true)]
async fn row_1409_a_warm_phone_loads_the_recogniser_once_it_is_cooler() {
    let cooler_at_100 = |second| {
        if second < 100 {
            Rest::AtOnce
        } else {
            Rest::Kept
        }
    };
    assert_eq!(done(&[(10, true)], cooler_at_100).await, [("load", 105)]);
    assert_eq!(done(&[(10, true)], |_| Rest::InUse).await, []);
    assert_eq!(done(&[(10, true)], |_| Rest::Soon).await, []);
}

#[test]
fn row_1409_a_question_loads_its_words_first_and_nothing_more_after_the_unlock() {
    // The phone is unlocked while the load with this number runs.
    let loads = |unlocked_during: usize| {
        let done = Mutex::new(Vec::new());
        let load = |name| done.lock().unwrap().push(name);
        load_in_order(
            || done.lock().unwrap().len() < unlocked_during,
            || load("recogniser"),
            || load("voice check"),
            || load("speaking voice"),
        );
        done.into_inner().unwrap()
    };
    assert_eq!(loads(9), ["recogniser", "voice check", "speaking voice"]);
    assert_eq!(loads(1), ["recogniser"]);
    assert!(loads(0).is_empty());
}
