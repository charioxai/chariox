// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Reading the handover document the previous program left. Every terminal,
//! agent turn and job in it is read on its own: one that cannot be read ends
//! as after a restart, with its reason in the log, and the rest is handed on.

use std::collections::BTreeSet;
use std::path::PathBuf;

use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::runtime::owned_process_signals::ProcessWitness;
use crate::runtime::process_resources::UnreadableReleased;

use super::{Handover, HANDOVER_FORMAT, PREVIOUS_HANDOVER_FORMAT};

/// What the document held that this program could not read, and what it
/// left running: the processes, witnesses, cgroups and descriptors the part names.
pub struct Unreadable {
    part: &'static str,
    name: String,
    reason: String,
    pids: Vec<u32>,
    fds: Vec<i32>,
    witnesses: Vec<ProcessWitness>,
    cgroups: Vec<PathBuf>,
    released: Vec<UnreadableReleased>,
}

impl Unreadable {
    fn from_salvaged(part: &'static str, reason: String, salvaged: Salvaged) -> Self {
        Self {
            part,
            name: salvaged.name,
            reason,
            pids: salvaged.pids,
            fds: salvaged.fds,
            witnesses: salvaged.witnesses,
            cgroups: salvaged.cgroups,
            released: salvaged.released,
        }
    }

    fn note(part: &'static str, name: String, reason: String) -> Self {
        Self::from_salvaged(
            part,
            reason,
            Salvaged {
                name,
                ..Salvaged::default()
            },
        )
    }
}

pub struct ReadHandover {
    pub handover: Handover,
    pub unreadable: Vec<Unreadable>,
}

/// The document as this program reads it. Only a document that is not JSON or
/// is of a format neither this release nor the previous one writes fails as a
/// whole.
pub fn read_handover(body: &[u8]) -> Result<ReadHandover, String> {
    let mut document: Value = serde_json::from_slice(body).map_err(|e| e.to_string())?;
    let format = document
        .get("format")
        .and_then(Value::as_u64)
        .ok_or("a handover without a format")?;
    if format != u64::from(HANDOVER_FORMAT) && format != u64::from(PREVIOUS_HANDOVER_FORMAT) {
        return Err(format!("a handover of format {format}"));
    }
    let mut unreadable = Vec::new();
    let user_domain = match document
        .as_object_mut()
        .and_then(|fields| fields.remove("user_domain"))
    {
        Some(value) => match serde_json::from_value(value) {
            Ok(access) => access,
            Err(error) => {
                // Without its grants the owner's agents list fewer tools: the safe side.
                unreadable.push(Unreadable::note(
                    "user_domain",
                    String::new(),
                    error.to_string(),
                ));
                Default::default()
            }
        },
        None => Default::default(),
    };
    let terminals = parts(&mut document, "terminals", &mut unreadable, terminal_part);
    let providers = parts(&mut document, "providers", &mut unreadable, provider_part);
    let attachments = parts(
        &mut document,
        "attachments",
        &mut unreadable,
        attachment_part,
    );
    let released_jobs = parts(
        &mut document,
        "released_jobs",
        &mut unreadable,
        released_job_part,
    );
    let watched = parts(&mut document, "watched", &mut unreadable, watched_part);
    let local_jobs = parts(&mut document, "local_jobs", &mut unreadable, local_job_part);
    let waiting_tool_calls = parts(
        &mut document,
        "waiting_tool_calls",
        &mut unreadable,
        waiting_tool_call_part,
    );
    let admission = parts(&mut document, "admission", &mut unreadable, no_part);
    let agent_covered = covers(&mut document, &mut unreadable);
    let leases = parts(&mut document, "leases", &mut unreadable, lease_part);
    let retiring = parts(&mut document, "retiring", &mut unreadable, provider_part);
    let pending_ends = parts(
        &mut document,
        "pending_ends",
        &mut unreadable,
        pending_end_part,
    );
    // What is left is the document's own: descriptors and listeners.
    let mut handover: Handover = serde_json::from_value(document).map_err(|e| e.to_string())?;
    handover.user_domain = user_domain;
    handover.terminals = terminals;
    handover.providers = providers;
    handover.attachments = attachments;
    handover.released_jobs = released_jobs;
    handover.watched = watched;
    handover.local_jobs = local_jobs;
    handover.waiting_tool_calls = waiting_tool_calls;
    handover.admission = admission;
    handover.agent_covered = agent_covered;
    handover.leases = leases;
    handover.retiring = retiring;
    handover.pending_ends = pending_ends;
    Ok(ReadHandover {
        handover,
        unreadable,
    })
}

/// What an unreadable part left running, salvaged from its raw JSON.
#[derive(Default)]
struct Salvaged {
    name: String,
    pids: Vec<u32>,
    fds: Vec<i32>,
    witnesses: Vec<ProcessWitness>,
    cgroups: Vec<PathBuf>,
    released: Vec<UnreadableReleased>,
}

/// Names what an unreadable part left running.
type Salvage = fn(&Value) -> Salvaged;

/// The parts of one list, each read on its own.
fn parts<T: DeserializeOwned>(
    document: &mut Value,
    list: &'static str,
    unreadable: &mut Vec<Unreadable>,
    salvage: Salvage,
) -> Vec<T> {
    let raw = document
        .as_object_mut()
        .and_then(|fields| fields.insert(list.to_string(), Value::Array(Vec::new())));
    let Some(Value::Array(raw)) = raw else {
        return Vec::new();
    };
    raw.into_iter()
        .filter_map(|part| match serde_json::from_value::<T>(part.clone()) {
            Ok(read) => Some(read),
            Err(error) => {
                unreadable.push(Unreadable::from_salvaged(
                    list,
                    error.to_string(),
                    salvage(&part),
                ));
                None
            }
        })
        .collect()
}

/// The covers of the owner's agents' background commands, each read on its own: a cover that
/// cannot be read leaves its command without the agent's access, the safe side, and nothing else
/// of the handover. A covered command is no child of the kernel's, so it names nothing to end.
fn covers(document: &mut Value, unreadable: &mut Vec<Unreadable>) -> super::AgentCovered {
    let mut unread = |name: &str, reason: String| {
        unreadable.push(Unreadable::note("agent_covered", name.to_string(), reason))
    };
    let runs = match document
        .as_object_mut()
        .and_then(|fields| fields.remove("agent_covered"))
    {
        None => return super::AgentCovered::new(),
        Some(Value::Object(runs)) => runs,
        Some(other) => {
            unread("", format!("covers that are no map: {other}"));
            return super::AgentCovered::new();
        }
    };
    runs.into_iter()
        .filter_map(|(run_id, processes)| {
            let Value::Array(processes) = processes else {
                unread(&run_id, format!("covers that are no list: {processes}"));
                return None;
            };
            let processes: Vec<_> = processes
                .into_iter()
                .filter_map(|process| {
                    serde_json::from_value(process)
                        .map_err(|error| unread(&run_id, error.to_string()))
                        .ok()
                })
                .collect();
            (!processes.is_empty()).then_some((run_id, processes))
        })
        .collect()
}

fn text<'a>(value: &'a Value, path: &[&str]) -> Option<&'a str> {
    path.iter()
        .try_fold(value, |value, key| value.get(key))?
        .as_str()
}

fn number(value: &Value, path: &[&str]) -> Option<i64> {
    path.iter()
        .try_fold(value, |value, key| value.get(key))?
        .as_i64()
}

fn no_part(_: &Value) -> Salvaged {
    Salvaged::default()
}

fn lease_part(part: &Value) -> Salvaged {
    Salvaged {
        name: text(part, &["leased_agent", "id"])
            .unwrap_or_default()
            .to_string(),
        ..Salvaged::default()
    }
}

fn terminal_part(part: &Value) -> Salvaged {
    Salvaged {
        name: text(part, &["terminal_id"]).unwrap_or_default().to_string(),
        pids: number(part, &["pty", "pid"])
            .into_iter()
            .map(|n| n as u32)
            .collect(),
        fds: number(part, &["pty", "master_fd"])
            .into_iter()
            .map(|n| n as i32)
            .collect(),
        cgroups: text(part, &["pty", "cgroup"])
            .map(PathBuf::from)
            .into_iter()
            .collect(),
        ..Salvaged::default()
    }
}

fn provider_part(part: &Value) -> Salvaged {
    let name = format!(
        "run {} of agent {} in session {}",
        text(part, &["run_id"]).unwrap_or("?"),
        text(part, &["agent_id"]).unwrap_or("?"),
        text(part, &["session_id"]).unwrap_or("?"),
    );
    let (pid, fds, cgroup) = if let Some(claude) = part.pointer("/process/claude") {
        (
            number(claude, &["pid"]),
            ["stdin", "stdout", "stderr"]
                .iter()
                .filter_map(|key| number(claude, &[key]))
                .collect::<Vec<_>>(),
            text(claude, &["cgroup"]).map(PathBuf::from),
        )
    } else if let Some(codex) = part.pointer("/process/codex") {
        (
            number(codex, &["pty", "pid"]),
            [
                number(codex, &["pty", "master_fd"]),
                number(codex, &["turn", "connection"]),
            ]
            .into_iter()
            .flatten()
            .collect(),
            text(codex, &["pty", "cgroup"]).map(PathBuf::from),
        )
    } else if let Some(antigravity) = part.pointer("/process/antigravity") {
        (
            number(antigravity, &["pid"]),
            ["stdin", "stdout", "stderr"]
                .iter()
                .filter_map(|key| number(antigravity, &[key]))
                .collect::<Vec<_>>(),
            None,
        )
    } else if let Some(opencode) = part.pointer("/process/opencode") {
        (
            number(opencode, &["pty", "pid"]),
            number(opencode, &["pty", "master_fd"])
                .into_iter()
                .collect(),
            text(opencode, &["pty", "cgroup"]).map(PathBuf::from),
        )
    } else {
        (None, Vec::new(), None)
    };
    Salvaged {
        name,
        pids: pid.into_iter().map(|n| n as u32).collect(),
        fds: fds.into_iter().map(|n| n as i32).collect(),
        cgroups: cgroup.into_iter().collect(),
        ..Salvaged::default()
    }
}

fn attachment_part(part: &Value) -> Salvaged {
    Salvaged {
        name: text(part, &["id"]).unwrap_or_default().to_string(),
        ..Salvaged::default()
    }
}

fn watched_part(part: &Value) -> Salvaged {
    let fds = part
        .get("fds")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_i64)
        .map(|n| n as i32)
        .collect();
    Salvaged {
        name: text(part, &["wake"]).unwrap_or_default().to_string(),
        pids: number(part, &["pid"])
            .into_iter()
            .map(|n| n as u32)
            .collect(),
        fds,
        cgroups: text(part, &["cgroup"])
            .map(PathBuf::from)
            .into_iter()
            .collect(),
        ..Salvaged::default()
    }
}

fn released_job_part(part: &Value) -> Salvaged {
    let entry = UnreadableReleased::from_value(part);
    Salvaged {
        name: entry.name().to_string(),
        pids: entry.pids(),
        released: vec![entry],
        ..Salvaged::default()
    }
}

fn pending_end_part(part: &Value) -> Salvaged {
    let leader = number(part, &["leader"]).map(|pid| pid as u32);
    Salvaged {
        pids: leader.into_iter().collect(),
        ..Salvaged::default()
    }
}

fn local_job_part(part: &Value) -> Salvaged {
    // A running command owns a ProcessWitness (birth identities + launch claim),
    // optional cgroup, and its state/log/output descriptors. Salvaging the full
    // witness ensures detached descendants and background children whose root
    // already exited still end when the job entry is rejected.
    let streams = part.pointer("/exec/streams");
    let running = streams.and_then(|streams| streams.pointer("/child/Running"));
    let witness = running
        .and_then(|running| running.get("witness"))
        .cloned()
        .and_then(|value| serde_json::from_value::<ProcessWitness>(value).ok());
    let command = witness.as_ref().map(ProcessWitness::pid).or_else(|| {
        running
            .and_then(|running| running.pointer("/witness/root"))
            .and_then(Value::as_u64)
            .map(|pid| pid as u32)
    });
    Salvaged {
        name: text(part, &["job"]).unwrap_or_default().to_string(),
        pids: command.into_iter().collect(),
        fds: [
            number(part, &["state_fd"]),
            number(part, &["log_fd"]),
            streams.and_then(|streams| number(streams, &["stdout"])),
            streams.and_then(|streams| number(streams, &["stderr"])),
        ]
        .into_iter()
        .flatten()
        .map(|n| n as i32)
        .collect(),
        witnesses: witness.into_iter().collect(),
        cgroups: running
            .and_then(|running| text(running, &["cgroup"]))
            .map(PathBuf::from)
            .into_iter()
            .collect(),
        released: Vec::new(),
    }
}

fn waiting_tool_call_part(part: &Value) -> Salvaged {
    Salvaged {
        name: text(part, &["interaction_id"])
            .unwrap_or_default()
            .to_string(),
        pids: Vec::new(),
        fds: number(part, &["socket_fd"])
            .into_iter()
            .map(|n| n as i32)
            .collect(),
        witnesses: Vec::new(),
        cgroups: Vec::new(),
        released: Vec::new(),
    }
}

/// What a document that was refused as a whole still names, as far as it can be parsed at
/// all: every terminal, agent turn, released workload, watched process, job and secret
/// descriptor it holds ends as after a restart.
pub fn salvage_document(body: &[u8]) -> Vec<Unreadable> {
    let Ok(document) = serde_json::from_slice::<Value>(body) else {
        return Vec::new();
    };
    const REASON: &str = "the handover document was refused as a whole";
    let lists: [(&'static str, Salvage); 8] = [
        ("terminals", terminal_part),
        ("providers", provider_part),
        ("retiring", provider_part),
        ("released_jobs", released_job_part),
        ("watched", watched_part),
        ("local_jobs", local_job_part),
        ("pending_ends", pending_end_part),
        ("waiting_tool_calls", waiting_tool_call_part),
    ];
    let mut unreadable = Vec::new();
    for (list, salvage) in lists {
        for part in document
            .get(list)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            unreadable.push(Unreadable::from_salvaged(
                list,
                REASON.to_string(),
                salvage(part),
            ));
        }
    }
    // Credentials, Vault unlock, and local UI session descriptors were inherited
    // without FD_CLOEXEC; closing them keeps a refused document from leaking
    // secrets to future children.
    for key in ["credentials_fd", "vault_fd", "local_ui_sessions_fd"] {
        if let Some(fd) = number(&document, &[key]) {
            unreadable.push(Unreadable::from_salvaged(
                key,
                REASON.to_string(),
                Salvaged {
                    fds: vec![fd as i32],
                    ..Salvaged::default()
                },
            ));
        }
    }
    unreadable
}

/// Logs each part that could not be read and ends what it left running, so
/// that terminal, agent or job starts again as after a restart. Only children
/// or identity-verified workloads of this program are ended, and only
/// descriptors no readable part names are closed.
pub fn end_unreadable(unreadable: Vec<Unreadable>, named: &[i32]) {
    let mut closed = BTreeSet::new();
    for part in unreadable {
        super::note_for_log(
            true,
            "a handed-over part could not be read; it ends as after a restart and the rest continues",
            serde_json::json!({
                "part": part.part,
                "name": part.name,
                "reason": part.reason,
                "processes": part.pids,
            }),
        );
        for cgroup in part.cgroups {
            crate::runtime::process_resources::discard_handed_over_cgroup(&cgroup);
        }
        for witness in part.witnesses {
            super::end_witness(witness);
        }
        for released in part.released {
            released.discard();
        }
        for pid in part.pids {
            super::end_own_child(pid);
        }
        for fd in part.fds {
            if fd > 2 && !named.contains(&fd) && closed.insert(fd) {
                // SAFETY: the previous program left this descriptor open for this part alone.
                unsafe { libc::close(fd) };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// The documents the previous release's kernel wrote in a real hot reload with a Claude
    /// turn and a Codex turn running (`apps/kernel/tests/fixtures/hot_reload/README.md`).
    fn previous_release_documents() -> Vec<(String, Vec<u8>)> {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../tests/fixtures/hot_reload");
        let mut documents: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|file| file.path().extension().is_some_and(|ext| ext == "json"))
            .map(|file| {
                (
                    file.file_name().to_string_lossy().into_owned(),
                    std::fs::read(file.path()).unwrap(),
                )
            })
            .collect();
        documents.sort();
        assert!(
            !documents.is_empty(),
            "no previous release's handover in {dir:?}"
        );
        documents
    }

    fn dead(pid: u32) -> bool {
        // SAFETY: signal 0 only reports whether the process exists.
        unsafe { libc::kill(pid as libc::pid_t, 0) != 0 }
    }

    fn command_that_waits() -> std::process::Child {
        std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .unwrap()
    }

    #[test]
    fn a_local_job_that_cannot_be_read_names_its_running_command_and_pipes() {
        let part = serde_json::json!({
            "job": "job-1",
            "exec": { "streams": {
                "child": { "Running": { "witness": { "root": 4242, "owned": {} } } },
                "stdout": 31, "stderr": 32 } },
            "state_fd": 29, "log_fd": 30,
        });
        let salvaged = local_job_part(&part);
        assert_eq!(salvaged.name, "job-1");
        assert_eq!(salvaged.pids, vec![4242]);
        assert_eq!(salvaged.fds, vec![29, 30, 31, 32]);
    }

    #[test]
    fn a_corrupt_local_job_ends_its_running_command() {
        let mut child = command_that_waits();
        let pid = child.id();
        let (body, mut document) = {
            let (_, body) = previous_release_documents().remove(0);
            let document = json(&body);
            (body, document)
        };
        drop(body);
        // The job's wake is damaged; its command and pipes are intact.
        document["local_jobs"] = serde_json::json!([{
            "job": "job-corrupt",
            "exec": { "streams": { "child": { "Running": { "witness": { "root": pid, "owned": {} } } } } },
            "state_fd": -1, "log_fd": -1,
        }]);
        let read = read_handover(&serde_json::to_vec(&document).unwrap()).unwrap();
        assert_eq!(read.unreadable.len(), 1);
        end_unreadable(read.unreadable, &[]);
        assert!(
            dead(pid),
            "the command of a rejected local job kept running"
        );
        let _ = child.try_wait();
    }

    #[test]
    fn a_document_refused_as_a_whole_still_ends_what_it_left_running() {
        let mut terminal = command_that_waits();
        let mut job = command_that_waits();
        let document = serde_json::json!({
            "format": 999_999,
            "terminals": [{ "terminal_id": "t", "pty": { "pid": terminal.id(), "master_fd": -1 } }],
            "local_jobs": [{
                "job": "j",
                "exec": { "streams": { "child": { "Running": { "witness": { "root": job.id(), "owned": {} } } } } },
                "state_fd": -1, "log_fd": -1,
            }],
        });
        let body = serde_json::to_vec(&document).unwrap();
        assert!(
            read_handover(&body).is_err(),
            "the document is refused as a whole"
        );
        end_unreadable(salvage_document(&body), &[]);
        assert!(
            dead(terminal.id()),
            "a terminal of a refused document kept running"
        );
        assert!(dead(job.id()), "a job of a refused document kept running");
        let _ = (terminal.try_wait(), job.try_wait());
    }

    /// A probe descriptor backed by its own temporary file whose `(st_dev, st_ino)`
    /// stays pinned by `_pin` for the probe's lifetime. Checking `fstat(fd)` against
    /// that `(st_dev, st_ino)` inspects this process's descriptor table directly, so
    /// neither another thread reusing the closed integer fd nor a concurrent `fork()`
    /// before `exec()` in a sibling test can cause a false positive or double-close.
    struct FdProbe {
        fd: i32,
        dev: libc::dev_t,
        ino: libc::ino_t,
        _pin: std::fs::File,
        _file: crate::test_temp_dir::TestTempFile,
    }

    impl FdProbe {
        fn new() -> Self {
            use std::os::fd::{AsRawFd as _, IntoRawFd as _};
            let temp = crate::test_temp_dir::TestTempFile::new("hr-fd-probe", "probe");
            let pin = std::fs::File::create(&temp).expect("create fd probe file");
            let probe = std::fs::File::open(&temp).expect("open fd probe file");
            let (dev, ino) = stat_fd(pin.as_raw_fd()).expect("fstat fd probe pin");
            assert_eq!(
                stat_fd(probe.as_raw_fd()),
                Some((dev, ino)),
                "probe and pin must share the same inode"
            );
            Self {
                fd: probe.into_raw_fd(),
                dev,
                ino,
                _pin: pin,
                _file: temp,
            }
        }

        fn fd(&self) -> i32 {
            self.fd
        }

        fn is_open(&self) -> bool {
            stat_fd(self.fd) == Some((self.dev, self.ino))
        }
    }

    impl Drop for FdProbe {
        fn drop(&mut self) {
            if self.is_open() {
                // SAFETY: `self.fd` still refers to our uniquely pinned inode in this
                // process, so no other thread owns or has reused this descriptor number.
                unsafe { libc::close(self.fd) };
            }
        }
    }

    fn stat_fd(fd: i32) -> Option<(libc::dev_t, libc::ino_t)> {
        let mut st = std::mem::MaybeUninit::<libc::stat>::uninit();
        // SAFETY: `fstat` only reads descriptor metadata into `st`.
        if unsafe { libc::fstat(fd, st.as_mut_ptr()) } == 0 {
            // SAFETY: `fstat` returned 0, so `st` is initialized.
            let st = unsafe { st.assume_init() };
            Some((st.st_dev, st.st_ino))
        } else {
            None
        }
    }

    fn wait_dead(pid: u32) -> bool {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while std::time::Instant::now() < deadline {
            if dead(pid) {
                return true;
            }
            #[cfg(target_os = "linux")]
            if std::fs::read_to_string(format!("/proc/{pid}/stat"))
                .is_ok_and(|stat| stat.contains(") Z "))
            {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        dead(pid)
    }

    struct CleanupPid(u32);
    impl Drop for CleanupPid {
        fn drop(&mut self) {
            if self.0 > 1 && !dead(self.0) {
                unsafe { libc::kill(self.0 as libc::pid_t, libc::SIGKILL) };
            }
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_corrupt_local_job_ends_its_detached_descendant_and_closes_its_pipes() {
        use std::io::{BufRead as _, BufReader};
        use std::os::unix::process::CommandExt as _;
        let claim = format!("hr-reject-{}", std::process::id());
        let mut cmd = std::process::Command::new("/bin/sh");
        cmd.args([
            "-c",
            "(setsid sleep 60 </dev/null >/dev/null 2>&1 & echo $!); exec sleep 60",
        ])
        .env(
            crate::runtime::owned_process_signals::CLAIM_VARIABLE,
            &claim,
        )
        .stdout(std::process::Stdio::piped());
        // SAFETY: setsid is async-signal-safe between fork and exec.
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = cmd.spawn().unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let detached: u32 = line.trim().parse().unwrap();
        let _guard_detached = CleanupPid(detached);
        let _guard_root = CleanupPid(child.id());
        let witness =
            crate::runtime::owned_process_signals::OwnedProcessSignals::for_claimed_session_child(
                &child, &claim,
            )
            .unwrap()
            .witness();

        let state = FdProbe::new();
        let log = FdProbe::new();
        let stdout = FdProbe::new();
        let stderr = FdProbe::new();

        let (_, body) = previous_release_documents().remove(0);
        let mut document = json(&body);
        document["local_jobs"] = serde_json::json!([{
            "job": "job-corrupt-detached",
            "exec": {
                "streams": {
                    "child": { "Running": { "witness": serde_json::to_value(&witness).unwrap(), "domain": "u" } },
                    "stdout": stdout.fd(),
                    "stderr": stderr.fd(),
                }
            },
            "state_fd": state.fd(),
            "log_fd": log.fd(),
        }]);

        let read = read_handover(&serde_json::to_vec(&document).unwrap()).unwrap();
        assert_eq!(read.unreadable.len(), 1);
        end_unreadable(read.unreadable, &[]);

        assert!(
            wait_dead(detached),
            "detached descendant of a rejected local job kept running"
        );
        assert!(
            wait_dead(child.id()),
            "root command of a rejected local job kept running"
        );
        for (name, probe) in [
            ("state_fd", &state),
            ("log_fd", &log),
            ("stdout_fd", &stdout),
            ("stderr_fd", &stderr),
        ] {
            assert!(
                !probe.is_open(),
                "descriptor {name} ({}) stayed open after rejection",
                probe.fd()
            );
        }
        let _ = child.try_wait();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_corrupt_local_job_whose_root_already_exited_still_ends_its_background_child() {
        use std::io::{BufRead as _, BufReader, Write as _};
        use std::os::unix::process::CommandExt as _;
        let claim = format!("hr-zombie-{}", std::process::id());
        let mut cmd = std::process::Command::new("/bin/sh");
        cmd.args([
            "-c",
            "sleep 60 </dev/null >/dev/null 2>&1 & echo $!; read go",
        ])
        .env(
            crate::runtime::owned_process_signals::CLAIM_VARIABLE,
            &claim,
        )
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped());
        // SAFETY: setsid is async-signal-safe between fork and exec.
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = cmd.spawn().unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let bg: u32 = line.trim().parse().unwrap();
        let _guard_bg = CleanupPid(bg);
        let _guard_root = CleanupPid(child.id());
        let witness =
            crate::runtime::owned_process_signals::OwnedProcessSignals::for_claimed_session_child(
                &child, &claim,
            )
            .unwrap()
            .witness();

        // Let the root shell exit into a zombie while its background child keeps running.
        child.stdin.take().unwrap().write_all(b"go\n").unwrap();
        assert!(wait_dead(child.id()), "root shell did not exit");

        let (_, body) = previous_release_documents().remove(0);
        let mut document = json(&body);
        document["local_jobs"] = serde_json::json!([{
            "job": "job-corrupt-zombie",
            "exec": {
                "streams": {
                    "child": { "Running": { "witness": serde_json::to_value(&witness).unwrap(), "domain": "u" } }
                }
            },
            "state_fd": -1,
            "log_fd": -1,
        }]);

        let read = read_handover(&serde_json::to_vec(&document).unwrap()).unwrap();
        assert_eq!(read.unreadable.len(), 1);
        end_unreadable(read.unreadable, &[]);

        assert!(
            wait_dead(bg),
            "background child of a rejected local job whose root exited kept running"
        );
        let _ = child.try_wait();
    }

    #[test]
    fn a_document_refused_as_a_whole_closes_credentials_and_vault_fds_and_ends_released_jobs() {
        let credentials = FdProbe::new();
        let vault = FdProbe::new();
        let listener = FdProbe::new();
        let local_ui_sessions = FdProbe::new();
        let mut released = command_that_waits();
        let _guard = CleanupPid(released.id());
        let identity = crate::runtime::kernel_access::process::inspect(released.id())
            .unwrap()
            .0;

        let document = serde_json::json!({
            "format": 999_999,
            "credentials_fd": credentials.fd(),
            "vault_fd": vault.fd(),
            "listeners": { "local": listener.fd() },
            "local_ui_sessions_fd": local_ui_sessions.fd(),
            "released_jobs": [{
                "unit": "released-unit",
                "tree": {
                    "root": released.id(),
                    "processes": [{ "process_id": "p1", "identity": identity }],
                },
            }],
        });
        let body = serde_json::to_vec(&document).unwrap();
        assert!(read_handover(&body).is_err());

        end_unreadable(salvage_document(&body), &[listener.fd()]);

        assert!(
            !credentials.is_open(),
            "credentials_fd stayed open after whole-document fallback"
        );
        assert!(
            !vault.is_open(),
            "vault_fd stayed open after whole-document fallback"
        );
        assert!(
            !local_ui_sessions.is_open(),
            "local_ui_sessions_fd stayed open after whole-document fallback"
        );
        assert!(listener.is_open(), "inherited listener fd must remain open");
        assert!(
            wait_dead(released.id()),
            "released_jobs workload stayed running after whole-document fallback"
        );
        let _ = released.try_wait();
    }

    #[test]
    fn a_document_refused_as_a_whole_closes_fds_under_concurrent_fd_churn() {
        use std::sync::{
            atomic::{AtomicBool, Ordering},
            Arc,
        };
        struct ChurnGuard {
            stop: Arc<AtomicBool>,
            threads: Vec<std::thread::JoinHandle<()>>,
        }
        impl Drop for ChurnGuard {
            fn drop(&mut self) {
                self.stop.store(true, Ordering::Relaxed);
                for thread in self.threads.drain(..) {
                    let _ = thread.join();
                }
            }
        }
        let stop = Arc::new(AtomicBool::new(false));
        let mut threads = Vec::new();
        for _ in 0..4 {
            let stop = Arc::clone(&stop);
            threads.push(std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    if let Ok(file) = std::fs::File::open("/dev/null") {
                        std::thread::yield_now();
                        drop(file);
                    }
                }
            }));
        }
        {
            let stop = Arc::clone(&stop);
            threads.push(std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    let _ = std::process::Command::new("true").status();
                }
            }));
        }
        let _churn = ChurnGuard { stop, threads };
        for _ in 0..50 {
            let credentials = FdProbe::new();
            let vault = FdProbe::new();
            let listener = FdProbe::new();
            let document = serde_json::json!({
                "format": 999_999,
                "credentials_fd": credentials.fd(),
                "vault_fd": vault.fd(),
                "listeners": { "local": listener.fd() },
            });
            let body = serde_json::to_vec(&document).unwrap();
            assert!(read_handover(&body).is_err());

            end_unreadable(salvage_document(&body), &[listener.fd()]);

            assert!(
                !credentials.is_open(),
                "credentials_fd stayed open after whole-document fallback"
            );
            assert!(
                !vault.is_open(),
                "vault_fd stayed open after whole-document fallback"
            );
            assert!(listener.is_open(), "inherited listener fd must remain open");
        }
    }

    #[test]
    fn an_unreadable_released_job_entry_ends_its_processes() {
        let mut released = command_that_waits();
        let _guard = CleanupPid(released.id());
        let identity = crate::runtime::kernel_access::process::inspect(released.id())
            .unwrap()
            .0;
        let (_, body) = previous_release_documents().remove(0);
        let mut document = json(&body);
        let providers = document["providers"].as_array().unwrap().len();
        // Missing `listing` and `submissions`: ReleasedJobs deserialization fails, tree is intact.
        document["released_jobs"] = serde_json::json!([{
            "unit": "corrupt-released",
            "tree": {
                "root": released.id(),
                "processes": [{ "process_id": "p1", "identity": identity }],
            },
        }]);

        let read = read_handover(&serde_json::to_vec(&document).unwrap()).unwrap();
        assert_eq!(read.handover.providers.len(), providers);
        assert_eq!(read.unreadable.len(), 1);
        end_unreadable(read.unreadable, &[]);

        assert!(
            wait_dead(released.id()),
            "an unreadable released_jobs entry kept its process running"
        );
        let _ = released.try_wait();
    }

    fn json(body: &[u8]) -> Value {
        serde_json::from_slice(body).unwrap()
    }

    fn adapters(handover: &Handover) -> Vec<&'static str> {
        handover
            .providers
            .iter()
            .map(|p| p.process.adapter_key())
            .collect()
    }

    #[test]
    fn the_format_numbers_follow_the_rule() {
        const {
            assert!(PREVIOUS_HANDOVER_FORMAT <= HANDOVER_FORMAT);
            assert!(
                HANDOVER_FORMAT <= PREVIOUS_HANDOVER_FORMAT + 1,
                "a release reads its own handover format and the one before it"
            );
        }
    }

    /// The guard: a field added to a handover shape without a serde default, or a shape
    /// change without a `HANDOVER_FORMAT` bump, fails here, because the document the previous
    /// release wrote no longer reads.
    #[test]
    fn the_previous_releases_handover_is_read_whole() {
        for (name, body) in previous_release_documents() {
            let document = json(&body);
            let format = document["format"].as_u64().unwrap() as u32;
            assert!(
                format == HANDOVER_FORMAT || format == PREVIOUS_HANDOVER_FORMAT,
                "{name} has format {format}: keep only the previous release's documents"
            );
            let read = read_handover(&body).unwrap_or_else(|error| panic!("{name}: {error}"));
            if let Some(part) = read.unreadable.first() {
                panic!(
                    "{name}: {} {} cannot be read: {}",
                    part.part, part.name, part.reason
                );
            }
            assert_eq!(
                read.handover.providers.len(),
                document["providers"].as_array().unwrap().len()
            );
            assert_eq!(
                read.handover.terminals.len(),
                document["terminals"].as_array().unwrap().len()
            );
            let adapters = adapters(&read.handover);
            assert!(
                adapters.contains(&"claude") && adapters.contains(&"codex"),
                "{name} must hold a running Claude turn and a running Codex turn: {adapters:?}"
            );
        }
    }

    /// L12 wrote turns without what L12.1 added: a hot reload from L12 reads them.
    #[test]
    fn a_handover_written_before_the_added_fields_is_read_whole() {
        for (name, body) in previous_release_documents() {
            let mut document = json(&body);
            for part in document["providers"].as_array_mut().unwrap() {
                if let Some(turn) = part.pointer_mut("/process/codex/turn") {
                    let turn = turn.as_object_mut().unwrap();
                    turn.remove("usage_tracker");
                    turn.remove("selected_model");
                }
                if let Some(turn) = part.pointer_mut("/process/claude/turn") {
                    let turn = turn.as_object_mut().unwrap();
                    turn.remove("own_turn");
                    turn.remove("background_notification_pending");
                }
            }
            let read = read_handover(&serde_json::to_vec(&document).unwrap())
                .unwrap_or_else(|error| panic!("{name}: {error}"));
            assert!(read.unreadable.is_empty(), "{name}");
            assert_eq!(
                read.handover.providers.len(),
                document["providers"].as_array().unwrap().len()
            );
        }
    }

    /// One agent's part that cannot be read costs that agent its turn and nothing else.
    #[test]
    fn a_part_that_cannot_be_read_costs_only_its_own_agent() {
        let (_, body) = previous_release_documents().remove(0);
        for damaged in ["codex", "claude"] {
            let mut document = json(&body);
            let providers = document["providers"].as_array_mut().unwrap();
            let total = providers.len();
            let part = providers
                .iter_mut()
                .find(|part| part["process"].get(damaged).is_some())
                .unwrap();
            let run_id = part["run_id"].as_str().unwrap().to_string();
            // A field of the wrong kind, as a release that wrote the part differently leaves.
            match damaged {
                "codex" => part["process"]["codex"]["turn"]["next_request_id"] = "x".into(),
                _ => part["process"]["claude"]["turn"]["next_turn_number"] = "x".into(),
            }
            let read = read_handover(&serde_json::to_vec(&document).unwrap()).unwrap();
            assert_eq!(read.handover.providers.len(), total - 1, "{damaged}");
            assert!(read
                .handover
                .providers
                .iter()
                .all(|provider| provider.run_id != run_id));
            assert_eq!(read.unreadable.len(), 1, "{damaged}");
            let lost = &read.unreadable[0];
            assert_eq!(lost.part, "providers");
            assert!(lost.name.contains(&run_id), "{}", lost.name);
            assert!(!lost.reason.is_empty());
            // What the lost part left running is named, so it can be ended.
            assert_eq!(lost.pids.len(), 1, "{damaged}");
            assert!(!lost.fds.is_empty(), "{damaged}");
        }
    }

    #[test]
    fn unreadable_terminal_and_codex_parts_salvage_pty_cgroups() {
        let terminal_cgroup = PathBuf::from("/sys/fs/cgroup/chariox-1/unit-t/process-t");
        let terminal = serde_json::json!({
            "terminal_id": "term-corrupt",
            "pty": {
                "pid": 1001,
                "master_fd": 21,
                "cgroup": terminal_cgroup,
            },
        });
        let salvaged_terminal = terminal_part(&terminal);
        assert_eq!(salvaged_terminal.name, "term-corrupt");
        assert_eq!(salvaged_terminal.pids, vec![1001]);
        assert_eq!(salvaged_terminal.fds, vec![21]);
        assert_eq!(salvaged_terminal.cgroups, vec![terminal_cgroup.clone()]);

        let (_, body) = previous_release_documents().remove(0);
        let mut document = json(&body);
        let codex_part = document["providers"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|part| part["process"].get("codex").is_some())
            .unwrap();
        let codex_cgroup = PathBuf::from(
            codex_part
                .pointer("/process/codex/pty/cgroup")
                .and_then(Value::as_str)
                .expect("fixture codex entry carries pty.cgroup"),
        );
        codex_part["process"]["codex"]["turn"]["next_request_id"] = "corrupt".into();

        let read = read_handover(&serde_json::to_vec(&document).unwrap()).unwrap();
        assert_eq!(read.unreadable.len(), 1);
        assert_eq!(read.unreadable[0].cgroups, vec![codex_cgroup.clone()]);

        document["format"] = 999_999.into();
        document["terminals"] = serde_json::json!([terminal]);
        let salvaged_all = salvage_document(&serde_json::to_vec(&document).unwrap());
        let salvaged_cgroups: Vec<PathBuf> = salvaged_all
            .into_iter()
            .flat_map(|entry| entry.cgroups)
            .collect();
        assert!(
            salvaged_cgroups.contains(&terminal_cgroup),
            "whole-document salvage omitted terminal pty.cgroup: {salvaged_cgroups:?}"
        );
        assert!(
            salvaged_cgroups.contains(&codex_cgroup),
            "whole-document salvage omitted codex pty.cgroup: {salvaged_cgroups:?}"
        );
    }

    #[test]
    fn a_damaged_attachment_or_shared_part_does_not_drop_the_agents() {
        let (_, body) = previous_release_documents().remove(0);
        let mut document = json(&body);
        let total = document["providers"].as_array().unwrap().len();
        document["attachments"] = serde_json::json!([
            {"id": "broken"},
            {"id": "a1", "session_id": "s", "client_id": "c",
             "capability_level": "FullTerminal", "owner_user_id": "u"},
        ]);
        document["user_domain"] = serde_json::json!("not an access record");
        let read = read_handover(&serde_json::to_vec(&document).unwrap()).unwrap();
        assert_eq!(read.handover.providers.len(), total);
        assert_eq!(read.handover.attachments.len(), 1);
        let lost: Vec<_> = read.unreadable.iter().map(|part| part.part).collect();
        assert_eq!(lost, ["user_domain", "attachments"]);
    }

    #[test]
    fn a_handover_of_another_format_or_no_document_is_refused_whole() {
        let (_, body) = previous_release_documents().remove(0);
        let mut document = json(&body);
        document["format"] = (HANDOVER_FORMAT + 1).into();
        assert!(read_handover(&serde_json::to_vec(&document).unwrap()).is_err());
        assert!(read_handover(b"not json").is_err());
    }

    /// Row 776: a hot reload carries the covers of the runs the next program adopts, for the
    /// commands still running: an ended command, or a run not handed over, is left out.
    #[test]
    fn a_hot_reload_keeps_the_covers_of_adopted_runs_whose_commands_run() {
        use crate::runtime::kernel_access::process::inspect;
        use std::collections::BTreeMap;
        let mut running = command_that_waits();
        let mut ended = command_that_waits();
        let live = inspect(running.id()).unwrap().0;
        let gone = inspect(ended.id()).unwrap().0;
        ended.kill().unwrap();
        ended.wait().unwrap();
        let (_, body) = previous_release_documents().remove(0);
        let mut document = json(&body);
        let adopted = document["providers"][0]["run_id"]
            .as_str()
            .unwrap()
            .to_string();
        let prepared = super::super::PreparedForTests::new();
        super::super::hand_over_agent_covered(BTreeMap::from([
            (adopted.clone(), vec![live.clone(), gone]),
            ("a-run-not-handed-over".to_string(), vec![live.clone()]),
        ]));
        document["agent_covered"] = serde_json::to_value(
            &super::super::lock(&super::super::PREPARED)
                .as_ref()
                .unwrap()
                .handover
                .agent_covered,
        )
        .unwrap();
        drop(prepared);
        let mut read = read_handover(&serde_json::to_vec(&document).unwrap()).unwrap();
        super::super::receive_agent_covered(&mut read.handover);
        let restored = crate::app::ProviderProcessTrackingStore::received()
            .snapshot()
            .agent_covered;
        let _ = running.kill();
        let _ = running.wait();
        assert_eq!(restored, BTreeMap::from([(adopted, vec![live])]));
    }

    /// Row 776: a cover the next program cannot read is left out on its own; the agent turns,
    /// terminals and jobs of the handover, and the run's other covers, are still taken over.
    #[test]
    fn an_unreadable_cover_leaves_the_rest_of_the_handover_readable() {
        let (_, body) = previous_release_documents().remove(0);
        let mut document = json(&body);
        let providers = document["providers"].as_array().unwrap().len();
        let run_id = document["providers"][0]["run_id"]
            .as_str()
            .unwrap()
            .to_string();
        let readable = crate::runtime::kernel_access::process::inspect(std::process::id())
            .unwrap()
            .0;
        document["agent_covered"] = serde_json::json!({
            run_id.clone(): [{"pid": "not a pid"}, serde_json::to_value(&readable).unwrap()],
        });

        let read = read_handover(&serde_json::to_vec(&document).unwrap())
            .expect("an unreadable cover fails the whole handover");

        assert_eq!(read.handover.providers.len(), providers);
        assert_eq!(
            read.handover.agent_covered,
            std::collections::BTreeMap::from([(run_id.clone(), vec![readable])])
        );
        assert!(read
            .unreadable
            .iter()
            .any(|part| part.part == "agent_covered" && part.name == run_id));
    }

    #[test]
    fn unreadable_antigravity_and_opencode_provider_parts_salvage_pids_fds_and_cgroup() {
        let antigravity = serde_json::json!({
            "run_id": "run-ag-corrupt",
            "agent_id": "agent-ag",
            "session_id": "sess-1",
            "process": {
                "antigravity": {
                    "pid": 4101,
                    "stdin": 41,
                    "stdout": 42,
                    "stderr": 43,
                }
            }
        });
        let salvaged_ag = provider_part(&antigravity);
        assert!(salvaged_ag.name.contains("run-ag-corrupt"));
        assert_eq!(salvaged_ag.pids, vec![4101]);
        assert_eq!(salvaged_ag.fds, vec![41, 42, 43]);
        assert!(salvaged_ag.cgroups.is_empty());

        let oc_cgroup = PathBuf::from("/sys/fs/cgroup/chariox-1/unit-oc/process-oc");
        let opencode = serde_json::json!({
            "run_id": "run-oc-corrupt",
            "agent_id": "agent-oc",
            "session_id": "sess-1",
            "process": {
                "opencode": {
                    "pty": {
                        "pid": 5202,
                        "master_fd": 52,
                        "cgroup": oc_cgroup,
                    }
                }
            }
        });
        let salvaged_oc = provider_part(&opencode);
        assert!(salvaged_oc.name.contains("run-oc-corrupt"));
        assert_eq!(salvaged_oc.pids, vec![5202]);
        assert_eq!(salvaged_oc.fds, vec![52]);
        assert_eq!(salvaged_oc.cgroups, vec![oc_cgroup]);
    }
}
