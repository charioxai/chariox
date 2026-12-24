//! What the machine does for a slice it is starting, read from the log its start script writes meanwhile.
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::log_output::{tail_file, MAX_LOG_BYTES};
use super::{local_docker_slice_action_log_path, LocalDockerSliceAction};
use crate::slice::{SliceRecord, SliceStartProgress, SliceStartStep, SliceStatus};

const MAX_ACTIVITY_CHARS: usize = 120;

pub(crate) fn slice_start_progress(
    record: &SliceRecord,
    root: &Path,
    now_ms: u64,
) -> Option<SliceStartProgress> {
    if record.status != SliceStatus::Starting {
        return None;
    }
    let started_ms = record.last_operation_at_ms.unwrap_or(now_ms);
    let (step, activity) = current_log(record, root, started_ms)
        .map(|log| read_step(&log))
        .unwrap_or((SliceStartStep::Starting, None));
    Some(SliceStartProgress {
        slice_id: record.id.clone(),
        step,
        running_ms: now_ms.saturating_sub(started_ms),
        activity,
    })
}

/// The log this start wrote last. A log older than the start belongs to an earlier one.
fn current_log(record: &SliceRecord, root: &Path, started_ms: u64) -> Option<String> {
    let started = UNIX_EPOCH + Duration::from_millis(started_ms);
    let path = [
        LocalDockerSliceAction::BuildImage,
        LocalDockerSliceAction::Provision,
    ]
    .into_iter()
    .filter_map(|action| {
        let path = local_docker_slice_action_log_path(root, record, action);
        let modified: SystemTime = path.metadata().ok()?.modified().ok()?;
        (modified >= started).then_some((modified, path))
    })
    .max_by_key(|(modified, _)| *modified)?
    .1;
    tail_file(&path, MAX_LOG_BYTES).ok().map(|(text, _)| text)
}

/// The script marks its own steps with `[slice-linux]`, a ready-made image with `[slice-linux] progress: …`;
/// the image builder numbers its lines `#74 580.5 …`.
fn read_step(log: &str) -> (SliceStartStep, Option<String>) {
    let mut building = false;
    for line in log.lines().rev().map(str::trim) {
        if let Some(own) = line.strip_prefix("[slice-linux] ") {
            if let Some(progress) = own.strip_prefix("progress: ") {
                return (SliceStartStep::LoadingImage, Some(activity(progress)));
            }
            building |= own.starts_with("building ");
            break;
        }
        let Some(work) = builder_line(line) else {
            continue;
        };
        building = true;
        if let Some(work) = work_of(work) {
            return (SliceStartStep::BuildingImage, Some(activity(&work)));
        }
    }
    if building {
        (SliceStartStep::BuildingImage, None)
    } else {
        (SliceStartStep::Starting, None)
    }
}

fn activity(text: &str) -> String {
    text.chars().take(MAX_ACTIVITY_CHARS).collect()
}

/// The text of a builder line, without its step number and seconds.
fn builder_line(line: &str) -> Option<&str> {
    let (number, rest) = line.strip_prefix('#')?.split_once(' ')?;
    number.parse::<u32>().ok()?;
    let rest = rest.trim_start();
    Some(match rest.split_once(' ') {
        Some((seconds, text)) if seconds.parse::<f64>().is_ok() => text.trim_start(),
        _ => rest,
    })
}

/// What a builder line says to a person: the piece it works on, or which step has begun. Commands
/// and the words of programs that run inside the build say nothing, or sound like a fault.
fn work_of(text: &str) -> Option<String> {
    if [
        "Compiling ",
        "Downloading ",
        "Downloaded ",
        "Collecting ",
        "Installing ",
        "Unpacking ",
        "Setting up ",
    ]
    .iter()
    .any(|work| text.starts_with(work))
    {
        return Some(text.to_owned());
    }
    // `[rust-builder 5/32] RUN …`, or `[5/32] RUN …` for a build of one stage
    let heading = text.strip_prefix('[')?.split_once(']')?.0;
    let (step, steps) = heading.rsplit(' ').next()?.split_once('/')?;
    let (step, steps) = (step.parse::<u32>().ok()?, steps.parse::<u32>().ok()?);
    Some(format!("Step {step} of {steps}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::slice::SliceStore;
    use crate::test_support::TestTempDir;

    const BUILDING: &str = "[slice-linux] building chariox-slice-linux:0.1.0\n#74 [kernel 5/9] RUN cargo build\n#74 580.5    Compiling chrono v0.4.45\n#75 sha256:0a1b 10MB / 20MB\n#76 DONE 0.1s\n";

    fn building(activity: Option<&str>) -> (SliceStartStep, Option<String>) {
        (SliceStartStep::BuildingImage, activity.map(str::to_owned))
    }

    #[test]
    fn a_start_log_names_the_step_and_the_work_of_an_image_build() {
        assert_eq!(
            read_step(BUILDING),
            building(Some("Compiling chrono v0.4.45"))
        );
        assert_eq!(
            read_step("[slice-linux] building chariox-slice-linux:0.1.0\n"),
            building(None)
        );
        assert_eq!(
            read_step(&format!("{BUILDING}[slice-linux] creating container qa\n")),
            (SliceStartStep::Starting, None)
        );
        assert_eq!(
            read_step(
                "[slice-linux] progress: Verifying the runtime image 40 MB of 1500 MB (2%)\n"
            ),
            (
                SliceStartStep::LoadingImage,
                Some("Verifying the runtime image 40 MB of 1500 MB (2%)".to_string())
            )
        );
        assert_eq!(read_step(""), (SliceStartStep::Starting, None));
    }

    #[test]
    fn a_build_never_shows_commands_or_the_words_of_programs_inside_it() {
        let step = "#66 [stage-6 11/97] RUN --mount=type=bind python -m unittest\n";
        assert_eq!(read_step(step), building(Some("Step 11 of 97")));
        assert_eq!(
            read_step(&format!(
                "{step}#66 8.794 Selkies exited; restarted\n#66 8.8 ResourceWarning: Enable\n"
            )),
            building(Some("Step 11 of 97"))
        );
        assert_eq!(
            read_step("#1 [internal] load build definition\n"),
            building(None)
        );
        assert_eq!(
            read_step("#5 [2/9] COPY . .\n"),
            building(Some("Step 2 of 9"))
        );
    }

    #[test]
    fn progress_covers_a_running_start_and_ignores_the_log_of_an_earlier_one() {
        let store = SliceStore::default();
        let mut slice = store
            .create(
                "kernel-1",
                "machine-1",
                crate::slice::tests::create_input("dev"),
            )
            .expect("slice should create");
        let temp = TestTempDir::new("slice-start-progress");
        let path = local_docker_slice_action_log_path(
            temp.path(),
            &slice,
            LocalDockerSliceAction::BuildImage,
        );
        std::fs::create_dir_all(path.parent().expect("log directory")).expect("log directory");
        std::fs::write(&path, BUILDING).expect("build log");
        let now_ms = crate::session::unix_epoch_ms();

        assert_eq!(slice_start_progress(&slice, temp.path(), now_ms), None);

        slice.status = SliceStatus::Starting;
        slice.last_operation_at_ms = Some(now_ms - 60_000);
        assert_eq!(
            slice_start_progress(&slice, temp.path(), now_ms),
            Some(SliceStartProgress {
                slice_id: slice.id.clone(),
                step: SliceStartStep::BuildingImage,
                running_ms: 60_000,
                activity: Some("Compiling chrono v0.4.45".to_string()),
            })
        );

        slice.last_operation_at_ms = Some(now_ms + 60_000);
        let next = slice_start_progress(&slice, temp.path(), now_ms + 61_000).expect("progress");
        assert_eq!((next.step, next.activity), (SliceStartStep::Starting, None));
    }
}
