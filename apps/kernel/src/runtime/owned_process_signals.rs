//! Signals require a retained PID/start witness, including every group member.
#[cfg(all(test, target_os = "linux"))]
#[path = "owned_process_signals_pinned_tests.rs"]
mod pinned_tests;
#[cfg(target_os = "macos")]
use crate::runtime::bounded_process::BoundedCommandExt as _;
use std::{collections::BTreeMap, io, process::Child};

#[derive(Clone, Debug)]
struct ProcessIdentity {
    pid: u32,
    parent: u32,
    group: u32,
    session: u32,
    start: String,
    /// A zombie: gone, though its PID and birth stay until it is reaped.
    exited: bool,
}

pub(crate) struct OwnedProcessSignals {
    root: u32,
    exclusive_session: Option<u32>,
    owned: BTreeMap<u32, String>,
    claim: Claim,
    /// Set once retirement has stopped anything: from then on no member is handed off.
    retiring: bool,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct ProcessWitness {
    root: u32,
    exclusive_session: Option<u32>,
    owned: BTreeMap<u32, String>,
    marker: Option<Vec<u8>>,
}

impl ProcessWitness {
    /// A child launched by a successful setsid, known only by its birth.
    #[cfg(target_os = "linux")]
    pub(crate) fn session_leader(pid: u32, start: String) -> Self {
        Self {
            root: pid,
            exclusive_session: Some(pid),
            owned: BTreeMap::from([(pid, start)]),
            marker: None,
        }
    }

    pub(crate) fn pid(&self) -> u32 {
        self.root
    }

    pub(crate) fn into_signals(self) -> OwnedProcessSignals {
        OwnedProcessSignals {
            root: self.root,
            exclusive_session: self.exclusive_session,
            owned: self.owned,
            claim: Claim {
                marker: self.marker,
                unmarked: Default::default(),
            },
            retiring: false,
        }
    }
}

/// The launch claim the spawner put in the root's environment (`CLAIM_VARIABLE`). Every
/// descendant inherits it, so a job that left the tree (its own session, its parent gone)
/// before anything looked at the tree is still found and ended. The spawner passes it in:
/// the root may already be gone, and its environment then proves nothing.
#[derive(Default)]
struct Claim {
    marker: Option<Vec<u8>>,
    /// Processes already read without the marker, by the birth they had then.
    unmarked: std::collections::BTreeSet<(u32, String)>,
}

impl OwnedProcessSignals {
    pub(crate) fn witness(&self) -> ProcessWitness {
        ProcessWitness {
            root: self.root,
            exclusive_session: self.exclusive_session,
            owned: self.owned.clone(),
            marker: self.claim.marker.clone(),
        }
    }

    pub(crate) fn for_child(child: &Child) -> io::Result<Self> {
        Self::capture(child, false, None)
    }

    /// Only for a child launched with a successful setsid pre_exec hook.
    /// Retain that launch witness even after macOS clears the exited leader's session flag.
    pub(crate) fn for_session_child(child: &Child) -> io::Result<Self> {
        Self::capture(child, true, None)
    }

    /// `for_session_child` for a child launched with `claim` in `CLAIM_VARIABLE`.
    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn for_claimed_session_child(child: &Child, claim: &str) -> io::Result<Self> {
        Self::capture(child, true, Some(claim))
    }

    /// A process this kernel did not just spawn (an orphan found by scanning).
    /// Its identity is only as good as the moment of this snapshot.
    pub(crate) fn for_pid(pid: u32) -> io::Result<Self> {
        Self::capture_pid(pid, false, None)
    }

    /// The retained PTY child reserves this PID until its manager reaps it.
    pub(crate) fn for_pty_child(child: &dyn portable_pty::Child) -> io::Result<Self> {
        let pid = child
            .process_id()
            .ok_or_else(|| io::Error::other("PTY child PID unavailable"))?;
        Self::capture_pid(pid, false, None)
    }

    pub(crate) fn has_running_owned_processes(&self) -> io::Result<bool> {
        #[cfg(target_os = "linux")]
        return self.all_exited().map(|exited| !exited);
        #[cfg(not(target_os = "linux"))]
        Ok(snapshot()?.iter().any(|row| {
            !row.exited
                && self
                    .owned
                    .get(&row.pid)
                    .is_some_and(|start| !start.is_empty() && row.start == *start)
        }))
    }

    fn capture(
        child: &Child,
        launched_exclusive_session: bool,
        claim: Option<&str>,
    ) -> io::Result<Self> {
        Self::capture_pid(child.id(), launched_exclusive_session, claim)
    }

    /// The caller launched this async child with a successful setsid hook and `claim` in
    /// `CLAIM_VARIABLE`.
    pub(crate) fn for_claimed_tokio_session_child(
        child: &tokio::process::Child,
        claim: &str,
    ) -> io::Result<Self> {
        Self::capture_pid(
            child
                .id()
                .ok_or_else(|| io::Error::other("child already reaped"))?,
            true,
            Some(claim),
        )
    }

    fn capture_pid(
        pid: u32,
        launched_exclusive_session: bool,
        claim: Option<&str>,
    ) -> io::Result<Self> {
        if claim.is_some_and(str::is_empty) {
            return Err(io::Error::other("the launch claim is missing"));
        }
        let rows = snapshot()?;
        if pid <= 1 || pid > i32::MAX as u32 {
            return Err(io::Error::other("invalid child PID"));
        }
        let identity = rows
            .iter()
            .find(|row| row.pid == pid)
            .ok_or_else(|| io::Error::other("child start identity unavailable"))?;
        if identity.start.is_empty() {
            return Err(io::Error::other("child birth witness unavailable"));
        }
        if launched_exclusive_session && identity.group != pid {
            return Err(io::Error::other(
                "child no longer has its launched process group",
            ));
        }
        let mut guard = Self {
            root: pid,
            exclusive_session: (launched_exclusive_session || identity.session == pid)
                .then_some(pid),
            owned: BTreeMap::from([(pid, identity.start.clone())]),
            claim: Claim {
                marker: claim.map(|claim| format!("{CLAIM_VARIABLE}={claim}").into_bytes()),
                unmarked: Default::default(),
            },
            retiring: false,
        };
        guard.refresh_from(&rows);
        Ok(guard)
    }

    fn matches(&self, row: &ProcessIdentity) -> bool {
        self.owned.get(&row.pid) == Some(&row.start)
    }

    fn refresh_from(&mut self, rows: &[ProcessIdentity]) {
        loop {
            self.refresh_related(rows);
            if !self.refresh_claimed(rows) {
                break;
            }
        }
    }

    /// Adds the processes that carry the launch claim; true when one was new.
    fn refresh_claimed(&mut self, rows: &[ProcessIdentity]) -> bool {
        let Some(marker) = self.claim.marker.clone() else {
            return false;
        };
        let mut added = false;
        for row in rows {
            let key = (row.pid, row.start.clone());
            if row.pid <= 1
                || row.start.is_empty()
                || self.owned.contains_key(&row.pid)
                || self.claim.unmarked.contains(&key)
            {
                continue;
            }
            match read_environment(row.pid) {
                Ok(Some(bytes)) if bytes.split(|byte| *byte == 0).any(|entry| entry == marker) => {
                    self.owned.insert(row.pid, row.start.clone());
                    added = true;
                }
                Ok(_) => {
                    self.claim.unmarked.insert(key);
                }
                // A process that cannot be read now is asked again next time.
                Err(_) => {}
            }
        }
        added
    }

    fn refresh_related(&mut self, rows: &[ProcessIdentity]) {
        loop {
            let added: Vec<_> = rows
                .iter()
                .filter(|row| {
                    row.pid > 1
                        && !row.start.is_empty()
                        && !self.owned.contains_key(&row.pid)
                        && (rows
                            .iter()
                            .any(|parent| parent.pid == row.parent && self.matches(parent))
                            || rows.iter().any(|root| {
                                root.pid == self.root
                                    && self.exclusive_session == Some(row.session)
                                    && row.session != 0
                                    && self.matches(root)
                            }))
                })
                .map(|row| (row.pid, row.start.clone()))
                .collect();
            if added.is_empty() {
                break;
            }
            self.owned.extend(added);
        }
    }

    pub(crate) fn refresh(&mut self) -> io::Result<()> {
        self.refresh_from(&snapshot()?);
        Ok(())
    }

    /// After the resource domain transfers detached jobs to their agent, the
    /// old provider must no longer signal those jobs through its saved witnesses.
    pub(crate) fn release_detached_jobs(&mut self) -> io::Result<()> {
        self.release_detached_from(&snapshot()?)
    }

    fn release_detached_from(&mut self, rows: &[ProcessIdentity]) -> io::Result<()> {
        // A member retirement may have stopped stays its to end, even if it is orphaned since.
        if self.retiring {
            return Ok(());
        }
        if self.claim.marker.is_some() {
            return Err(io::Error::other(
                "a claimed process tree cannot release its launch claim",
            ));
        }
        self.refresh_from(rows);
        let mut retained = std::collections::BTreeSet::from([self.root]);
        for (pid, start) in &self.owned {
            let readable = rows
                .iter()
                .find(|row| row.pid == *pid && !row.start.is_empty() && row.start == *start);
            if readable.is_none_or(|row| {
                row.group <= 1
                    || row.session <= 1
                    || row.parent == 0
                    || self.exclusive_session == Some(row.session)
                    || (row.parent > 1
                        && !rows
                            .iter()
                            .any(|parent| parent.pid == row.parent && !parent.start.is_empty()))
            }) {
                // Missing or unreadable metadata never authorizes dropping a witness.
                retained.insert(*pid);
            }
        }
        loop {
            let added: Vec<_> = rows
                .iter()
                .filter(|row| {
                    self.matches(row)
                        && retained.contains(&row.parent)
                        && !retained.contains(&row.pid)
                })
                .map(|row| row.pid)
                .collect();
            if added.is_empty() {
                break;
            }
            retained.extend(added);
        }
        self.owned.retain(|pid, _| retained.contains(pid));
        Ok(())
    }

    fn group_with(
        &mut self,
        rows: &[ProcessIdentity],
        send: impl FnOnce(i32, Signal) -> io::Result<()>,
    ) -> io::Result<bool> {
        self.refresh_from(rows);
        let members: Vec<_> = rows.iter().filter(|row| row.group == self.root).collect();
        if members.is_empty() {
            return Ok(false);
        }
        if self.root <= 1
            || self.root > i32::MAX as u32
            || members.iter().any(|row| !self.matches(row))
        {
            return Err(io::Error::other("unowned or reused process group member"));
        }
        send(-(self.root as i32), Signal::Kill)?;
        Ok(true)
    }

    /// Kills each process group holding one of `members`, when every process in
    /// it is owned: a member the deadline sweep could not pin still ends, in its
    /// leader's group, a terminal's foreground job or a session of its own.
    /// True when a group was signalled.
    #[cfg(target_os = "linux")]
    fn kill_groups_of(
        &mut self,
        members: &std::collections::BTreeSet<u32>,
        rows: &[ProcessIdentity],
    ) -> bool {
        self.refresh_from(rows);
        let groups: std::collections::BTreeSet<u32> = rows
            .iter()
            .filter(|row| members.contains(&row.pid) && self.matches(row))
            .map(|row| row.group)
            .collect();
        let mut killed = false;
        for group in groups {
            if group <= 1
                || group > i32::MAX as u32
                || rows
                    .iter()
                    .any(|row| row.group == group && !self.matches(row))
            {
                continue;
            }
            killed |= send_signal(-(group as i32), Signal::Kill).is_ok();
        }
        killed
    }

    pub(crate) fn kill_group(&mut self) -> io::Result<bool> {
        self.group_with(&snapshot()?, send_signal)
    }

    pub(crate) fn kill_owned_processes(&mut self) -> io::Result<()> {
        self.kill_owned_with(snapshot, send_process_signal)
    }

    #[cfg(unix)]
    pub(crate) fn signal_owned_processes(&mut self, signal: i32) -> io::Result<()> {
        let rows = snapshot()?;
        self.refresh_from(&rows);
        for pid in self.parents_first(&rows) {
            if let Some(row) = snapshot()?
                .iter()
                .find(|row| row.pid == pid && self.matches(row))
            {
                send_process_signal_with(row, signal)?;
            }
        }
        Ok(())
    }

    /// Freezes the whole tree before ending any member: a waiting parent whose child is killed
    /// first would otherwise resume and run its next command before its own signal arrives.
    /// Frozen parents cannot resume, so descendants end first and the root, whose exit a caller
    /// waits for, ends last.
    fn kill_owned_with(
        &mut self,
        mut inspect: impl FnMut() -> io::Result<Vec<ProcessIdentity>>,
        mut send: impl FnMut(&ProcessIdentity, Signal) -> io::Result<()>,
    ) -> io::Result<()> {
        let mut stopped = std::collections::BTreeSet::new();
        loop {
            let rows = inspect()?;
            self.refresh_from(&rows);
            // A member forked before its parent froze appears in the next snapshot.
            let pending: Vec<_> = self
                .parents_first(&rows)
                .into_iter()
                .filter(|pid| !stopped.contains(pid))
                .collect();
            if pending.is_empty() {
                break;
            }
            for pid in pending {
                self.signal_current(pid, Signal::Stop, &mut inspect, &mut send)?;
                stopped.insert(pid);
            }
        }
        let rows = inspect()?;
        for pid in self.parents_first(&rows).into_iter().rev() {
            self.signal_current(pid, Signal::Kill, &mut inspect, &mut send)?;
        }
        Ok(())
    }

    /// One attempt to end a retiring provider's tree that never waits: callers hold the
    /// kernel's app lock and poll again. Ok(true): every member has exited (a zombie has).
    /// Ok(false): not yet; every witness stays, and members already frozen stay frozen.
    pub(crate) fn retire_owned_processes(&mut self) -> io::Result<bool> {
        Ok(
            self.retire_with(snapshot, send_process_signal, member_settled)?
                && !self.has_running_owned_processes()?,
        )
    }

    /// Teardown with nobody to poll again: keeps retiring through recoverable errors until the
    /// tree has ended or `deadline` passes, then ends what is left of the retained tree
    /// without the stop confirmation.
    pub(crate) fn end_for_teardown(&mut self, deadline: std::time::Instant) {
        if retry_until(|| self.retire_owned_processes(), deadline) {
            return;
        }
        let unresolved = self.end_retained_with(member_state, send_process_signal);
        if !unresolved.is_empty() {
            // They carry this kernel's owner marker: the next kernel's dead-kernel sweep ends them.
            crate::logging::warn_with_fields(
                "daemon.provider",
                "retiring provider processes left for the dead-kernel leftovers sweep",
                serde_json::json!({ "root": self.root, "pids": unresolved }),
            );
        }
    }

    /// The teardown deadline fallback, from the retained identities alone: each member is read
    /// by its own birth, and only one confirmed stopped is killed. A member still running gets
    /// SIGSTOP and, like one that cannot be read or signalled, is returned unresolved.
    fn end_retained_with(
        &self,
        mut state: impl FnMut(u32, &str) -> io::Result<Option<bool>>,
        mut send: impl FnMut(&ProcessIdentity, Signal) -> io::Result<()>,
    ) -> Vec<u32> {
        let mut unresolved = Vec::new();
        for (pid, start) in &self.owned {
            let row = ProcessIdentity {
                pid: *pid,
                parent: 0,
                group: 0,
                session: 0,
                start: start.clone(),
                exited: false,
            };
            let ended = match state(*pid, start) {
                Ok(None) => true,
                Ok(Some(true)) => send(&row, Signal::Kill).is_ok(),
                Ok(Some(false)) => {
                    let _ = send(&row, Signal::Stop);
                    false
                }
                Err(_) => false,
            };
            if !ended {
                unresolved.push(*pid);
            }
        }
        unresolved
    }

    /// Freezes every member, then kills nothing until each is confirmed stopped or gone by its
    /// birth and a following read admits no new member: a stopped tree cannot fork, so no child
    /// is missed. Stops just sent are read back once; Ok(false) when that read still finds a
    /// member running, and nothing was killed.
    fn retire_with(
        &mut self,
        mut inspect: impl FnMut() -> io::Result<Vec<ProcessIdentity>>,
        mut send: impl FnMut(&ProcessIdentity, Signal) -> io::Result<()>,
        mut settled: impl FnMut(&ProcessIdentity) -> io::Result<bool>,
    ) -> io::Result<bool> {
        self.retiring = true;
        let mut stopped_now = false;
        let mut confirmed = None;
        // A frozen tree only shrinks, so the reads are few.
        for _ in 0..8 {
            let rows = inspect()?;
            self.refresh_from(&rows);
            let members = self.parents_first(&rows);
            let mut all_settled = true;
            for row in members
                .iter()
                .filter_map(|pid| rows.iter().find(|row| row.pid == *pid))
            {
                if !settled(row)? {
                    all_settled = false;
                    send(row, Signal::Stop)?;
                }
            }
            if !all_settled {
                if stopped_now {
                    return Ok(false);
                }
                stopped_now = true;
                confirmed = None;
            } else if confirmed.as_ref() == Some(&members) {
                for pid in members.into_iter().rev() {
                    self.signal_current(pid, Signal::Kill, &mut inspect, &mut send)?;
                }
                return Ok(true);
            } else {
                confirmed = Some(members);
            }
        }
        Ok(false)
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn all_exited(&self) -> io::Result<bool> {
        for (pid, start) in &self.owned {
            let row = witnessed_row(*pid)?;
            if !witnessed_exit(start, row)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn pin_owned_processes_into(
        &mut self,
        handles: &mut OwnedProcessHandles,
    ) -> io::Result<()> {
        let rows = snapshot()?;
        self.refresh_from(&rows);
        for row in &rows {
            if row.start.is_empty()
                && self.owned.contains_key(&row.pid)
                && !handles.0.contains_key(&row.pid)
            {
                return Err(io::Error::other(
                    "owned process identity is unreadable before pinning",
                ));
            }
            if !self.matches(row) || handles.0.contains_key(&row.pid) {
                continue;
            }
            if let Some(handle) = pin_process(row)? {
                // Publish each verified handle immediately. A subsequent pin
                // failure must retain both old and newly acquired ownership.
                handles.0.insert(row.pid, std::sync::Arc::new(handle));
            }
        }
        for (pid, start) in &self.owned {
            if !handles.0.contains_key(pid) && !witnessed_exit(start, witnessed_row(*pid)?)? {
                return Err(io::Error::other("live owned process could not be pinned"));
            }
        }
        Ok(())
    }

    /// Owned members still alive, every parent before its descendants.
    fn parents_first(&self, rows: &[ProcessIdentity]) -> Vec<u32> {
        let alive: BTreeMap<u32, u32> = rows
            .iter()
            .filter(|row| self.matches(row))
            .map(|row| (row.pid, row.parent))
            .collect();
        let depth = |mut pid: u32| {
            let mut depth = 0;
            while let Some(parent) = alive.get(&pid).copied().filter(|p| alive.contains_key(p)) {
                if depth > alive.len() {
                    break;
                }
                depth += 1;
                pid = parent;
            }
            depth
        };
        let mut order: Vec<_> = alive.keys().map(|pid| (depth(*pid), *pid)).collect();
        order.sort_unstable();
        order.into_iter().map(|(_, pid)| pid).collect()
    }

    /// Carries the verified birth to the signal seam, where Linux pins it before sending.
    fn signal_current(
        &self,
        pid: u32,
        signal: Signal,
        inspect: &mut impl FnMut() -> io::Result<Vec<ProcessIdentity>>,
        send: &mut impl FnMut(&ProcessIdentity, Signal) -> io::Result<()>,
    ) -> io::Result<()> {
        if let Some(row) = inspect()?
            .iter()
            .find(|row| row.pid == pid && self.matches(row))
        {
            send(row, signal)?;
        }
        Ok(())
    }

    /// The launched leader's PID and birth, for a record that outlives this kernel.
    pub(crate) fn root_birth(&self) -> (u32, String) {
        (
            self.root,
            self.owned.get(&self.root).cloned().unwrap_or_default(),
        )
    }

    /// Ends what remains of a tree an earlier kernel launched in its own session with `claim`
    /// in its environment. Ok(true): nothing of it is left. Ok(false): its members were just
    /// signalled; ask again. An error means some member could not be inspected, so it may live.
    pub(crate) fn end_claimed_tree(claim: &str, leader: Option<(u32, &str)>) -> io::Result<bool> {
        Self::end_claimed_tree_with(
            claim,
            leader,
            snapshot,
            read_environment,
            send_process_signal,
        )
    }

    fn end_claimed_tree_with(
        claim: &str,
        leader: Option<(u32, &str)>,
        mut inspect: impl FnMut() -> io::Result<Vec<ProcessIdentity>>,
        environment: impl Fn(u32) -> io::Result<Option<Vec<u8>>>,
        send: impl FnMut(&ProcessIdentity, Signal) -> io::Result<()>,
    ) -> io::Result<bool> {
        if claim.is_empty() {
            return Err(io::Error::other("the launch claim is missing"));
        }
        let marker = format!("{CLAIM_VARIABLE}={claim}").into_bytes();
        let rows = inspect()?;
        // The saved leader is a witness of its own: the same PID with the same birth is the
        // script's session leader, so its tree is known without reading any environment.
        let live_leader = leader
            .filter(|(pid, birth)| *pid > 1 && !birth.is_empty())
            .and_then(|(pid, birth)| rows.iter().find(|row| row.pid == pid && row.start == birth));
        let mut owned = BTreeMap::new();
        for row in rows.iter().filter(|row| row.pid > 1) {
            if live_leader.is_some_and(|leader| leader.pid == row.pid) {
                owned.insert(row.pid, row.start.clone());
                continue;
            }
            let named_by_launch = leader.is_some_and(|(pid, birth)| {
                (row.pid == pid && row.start == birth) || (row.session == pid && pid > 1)
            });
            let marked = match environment(row.pid)? {
                Some(bytes) => bytes.split(|byte| *byte == 0).any(|entry| entry == marker),
                // The leader's session is ended through the leader below.
                None if named_by_launch && live_leader.is_none() => {
                    return Err(io::Error::other("an earlier Setup process is unreadable"))
                }
                None => false,
            };
            if !marked {
                continue;
            }
            if row.start.is_empty() {
                return Err(io::Error::other("an earlier Setup process has no birth"));
            }
            owned.insert(row.pid, row.start.clone());
        }
        let Some(root) = live_leader
            .map(|leader| leader.pid)
            .or_else(|| owned.keys().next().copied())
        else {
            return Ok(true);
        };
        let mut guard = Self {
            root,
            exclusive_session: live_leader
                .filter(|leader| leader.session == leader.pid)
                .map(|leader| leader.pid),
            owned,
            claim: Claim::default(),
            retiring: false,
        };
        guard.kill_owned_with(inspect, send)?;
        Ok(false)
    }

    pub(crate) fn kill_child(&mut self) -> io::Result<bool> {
        let rows = snapshot()?;
        let Some(row) = rows.iter().find(|row| row.pid == self.root) else {
            return Ok(false);
        };
        if !self.matches(row) {
            return Err(io::Error::other("child PID was reused"));
        }
        send_process_signal(row, Signal::Kill)?;
        Ok(true)
    }
}

/// Verified handles, shared with the stop deadline's record without a new descriptor.
#[cfg(target_os = "linux")]
#[derive(Clone, Default)]
pub(crate) struct OwnedProcessHandles(BTreeMap<u32, std::sync::Arc<std::os::fd::OwnedFd>>);

/// The deadline sweep's hold on one recorded provider session. It keeps no
/// descriptor of its own: the kernel may be short of them when the deadline
/// comes, so each member is pinned only to send it one signal.
#[cfg(target_os = "linux")]
struct SweptSession {
    signals: OwnedProcessSignals,
    /// Handles the session's owner already holds; they need no new descriptor.
    held: OwnedProcessHandles,
    frozen: std::collections::BTreeSet<u32>,
    unpinned: std::collections::BTreeSet<u32>,
}

/// Ends what each witness still owns, for the stop's deadline exit; it does not
/// wait or reap. One host-wide census per round serves every witness. Each
/// member found is frozen through its held handle or one pinned by its
/// witnessed birth, and every frozen member is then killed the same way. A
/// frozen member cannot fork, so a round finds new members only where one
/// forked before it froze; discovery ends with the first round that finds none.
/// A member that could not be pinned (no descriptor left) still ends with its
/// process group, whichever group that is, when the whole group is owned.
/// Returns how many witnesses still had a live process.
#[cfg(target_os = "linux")]
pub(crate) fn end_witnessed(owners: Vec<(ProcessWitness, OwnedProcessHandles)>) -> usize {
    use std::os::fd::AsRawFd;
    // The deadline exit has nothing left to try when a signal is refused.
    let send = |handle: std::os::fd::RawFd, signal| {
        let _ = send_handle_signal(handle, signal);
    };
    let mut sessions: Vec<_> = owners
        .into_iter()
        .map(|(witness, held)| SweptSession {
            signals: witness.into_signals(),
            held,
            frozen: Default::default(),
            unpinned: Default::default(),
        })
        .collect();
    for session in &mut sessions {
        for (pid, handle) in &session.held.0 {
            if !handle_exited(handle) {
                send(handle.as_raw_fd(), libc::SIGSTOP);
                session.frozen.insert(*pid);
            }
        }
    }
    // An unreadable census ends discovery; what is frozen by then is still killed.
    while let Ok(rows) = snapshot() {
        let mut found = false;
        for session in &mut sessions {
            session.signals.refresh_from(&rows);
            // Parents first: a frozen parent forks no further member.
            for pid in session.signals.parents_first(&rows) {
                if session.frozen.contains(&pid) {
                    continue;
                }
                match pin_birth(pid, &session.signals.owned[&pid]) {
                    Ok(Some(handle)) => {
                        send(handle.as_raw_fd(), libc::SIGSTOP);
                        session.frozen.insert(pid);
                        session.unpinned.remove(&pid);
                        found = true;
                    }
                    Ok(None) => {}
                    Err(_) => {
                        session.unpinned.insert(pid);
                    }
                }
            }
        }
        if !found {
            break;
        }
    }
    for session in &mut sessions {
        for pid in &session.frozen {
            if let Some(handle) = session.held.0.get(pid) {
                send(handle.as_raw_fd(), libc::SIGKILL);
                continue;
            }
            match pin_birth(*pid, &session.signals.owned[pid]) {
                Ok(Some(handle)) => send(handle.as_raw_fd(), libc::SIGKILL),
                Ok(None) => {}
                Err(_) => {
                    session.unpinned.insert(*pid);
                }
            }
        }
    }
    let mut rows = None;
    let mut ended = 0;
    for mut session in sessions {
        let mut live = !session.frozen.is_empty();
        if !session.unpinned.is_empty() {
            let rows = rows.get_or_insert_with(|| snapshot().unwrap_or_default());
            live |= session.signals.kill_groups_of(&session.unpinned, rows);
        }
        ended += usize::from(live);
    }
    ended
}

#[cfg(target_os = "linux")]
impl OwnedProcessHandles {
    pub(crate) fn signal(&self, signal: i32) -> io::Result<()> {
        use std::os::fd::AsRawFd;
        for (pid, handle) in &self.0 {
            if *pid <= 1 {
                return Err(io::Error::other("reserved child signal target"));
            }
            send_handle_signal(handle.as_raw_fd(), signal)?;
        }
        Ok(())
    }

    pub(crate) fn all_exited(&self) -> bool {
        self.0.values().all(|handle| handle_exited(handle))
    }
}

#[cfg(target_os = "linux")]
fn handle_exited(handle: &std::os::fd::OwnedFd) -> bool {
    use std::os::fd::AsRawFd;
    let mut fd = libc::pollfd {
        fd: handle.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    unsafe { libc::poll(&mut fd, 1, 0) == 1 }
}

#[cfg(target_os = "linux")]
fn pin_process(row: &ProcessIdentity) -> io::Result<Option<std::os::fd::OwnedFd>> {
    pin_birth(row.pid, &row.start)
}

#[cfg(target_os = "linux")]
fn pin_birth(pid: u32, start: &str) -> io::Result<Option<std::os::fd::OwnedFd>> {
    use std::os::fd::FromRawFd;
    if pid <= 1 || pid > i32::MAX as u32 || start.is_empty() {
        return Err(io::Error::other("invalid process birth witness"));
    }
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
    if fd < 0 {
        let error = io::Error::last_os_error();
        return if error.raw_os_error() == Some(libc::ESRCH) {
            Ok(None)
        } else {
            Err(error)
        };
    }
    let handle = unsafe { std::os::fd::OwnedFd::from_raw_fd(fd as i32) };
    // Match the birth after opening. The verified handle keeps this target
    // stable if it exits and its numeric PID is reused before signal delivery.
    if witnessed_exit(start, witnessed_row(pid)?)? {
        return Ok(None);
    }
    Ok(Some(handle))
}

#[cfg(target_os = "linux")]
fn send_handle_signal(fd: std::os::fd::RawFd, signal: i32) -> io::Result<()> {
    let result = unsafe {
        libc::syscall(
            libc::SYS_pidfd_send_signal,
            fd,
            signal,
            std::ptr::null::<libc::siginfo_t>(),
            0,
        )
    };
    if result >= 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() == Some(libc::ESRCH) {
        Ok(())
    } else {
        Err(error)
    }
}

fn send_process_signal(row: &ProcessIdentity, signal: Signal) -> io::Result<()> {
    #[cfg(unix)]
    {
        send_process_signal_with(
            row,
            match signal {
                Signal::Stop => libc::SIGSTOP,
                Signal::Kill => libc::SIGKILL,
            },
        )
    }
    #[cfg(not(unix))]
    {
        send_signal(row.pid as i32, signal)
    }
}

#[cfg(unix)]
fn send_process_signal_with(row: &ProcessIdentity, signal: i32) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        if let Some(handle) = pin_process(row)? {
            send_handle_signal(handle.as_raw_fd(), signal)?;
        }
        Ok(())
    }
    #[cfg(not(target_os = "linux"))]
    {
        send_signal_with(row.pid as i32, signal)
    }
}

/// Names the run or command a process belongs to; every descendant inherits it.
pub(crate) const CLAIM_VARIABLE: &str = "CHARIOX_SETUP_CLAIM";

/// Ok(None): the process cannot be read (another user's or hidden), so it proves nothing.
#[cfg(target_os = "linux")]
fn read_environment(pid: u32) -> io::Result<Option<Vec<u8>>> {
    match std::fs::read(format!("/proc/{pid}/environ")) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if matches!(error.raw_os_error(), Some(libc::ENOENT | libc::ESRCH)) => {
            Ok(Some(Vec::new()))
        }
        Err(error) if matches!(error.raw_os_error(), Some(libc::EACCES | libc::EPERM)) => Ok(None),
        Err(error) => Err(error),
    }
}
/// The environment comes from the process arguments the kernel keeps; another user's process
/// reads as unreadable and a process that is gone as empty, like the Linux file.
#[cfg(target_os = "macos")]
fn read_environment(pid: u32) -> io::Result<Option<Vec<u8>>> {
    let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid as libc::c_int];
    let mut size: libc::size_t = 0;
    let mut buffer = Vec::new();
    // The first call reports the size, the second fills the buffer.
    for fill in [false, true] {
        let target = if fill {
            buffer.resize(size, 0u8);
            buffer.as_mut_ptr().cast()
        } else {
            std::ptr::null_mut()
        };
        let result = unsafe {
            libc::sysctl(
                mib.as_mut_ptr(),
                mib.len() as libc::c_uint,
                target,
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        if result != 0 {
            return procargs2_failure(io::Error::last_os_error(), || process_exists(pid));
        }
    }
    buffer.truncate(size);
    procargs2_environment(&buffer).map(Some)
}
/// Signal 0 delivers nothing: it only reports whether the process still exists.
#[cfg(target_os = "macos")]
fn process_exists(pid: u32) -> bool {
    let Ok(pid) = i32::try_from(pid) else {
        return true;
    };
    if pid <= 1 {
        return true;
    }
    // SAFETY: signal 0 is never delivered; `pid` is a real process id (above 1).
    let delivered = unsafe { libc::kill(pid, 0) } == 0;
    delivered || io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
}
/// What a failed `KERN_PROCARGS2` read says about the process. macOS answers EINVAL both for a
/// process that has just exited and for one it will not describe, so EINVAL means gone only when
/// the process no longer exists; a zombie still exists and stays unreadable.
#[cfg(any(target_os = "macos", test))]
fn procargs2_failure(
    error: io::Error,
    process_exists: impl FnOnce() -> bool,
) -> io::Result<Option<Vec<u8>>> {
    match error.raw_os_error() {
        Some(libc::ESRCH) => Ok(Some(Vec::new())),
        Some(libc::EINVAL) if !process_exists() => Ok(Some(Vec::new())),
        Some(libc::EPERM | libc::EACCES | libc::EINVAL) => Ok(None),
        _ => Err(error),
    }
}
/// No environment is readable here: only the launch witnesses can show the tree is gone.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn read_environment(_: u32) -> io::Result<Option<Vec<u8>>> {
    Ok(None)
}

/// The environment of a `KERN_PROCARGS2` buffer, as NUL-ended entries like `/proc/<pid>/environ`.
/// The buffer is the argument count (a native `i32`), the executable path, NUL padding, that
/// many arguments, then the environment strings. A last entry cut short by the kernel's size
/// limit is dropped; a buffer that ends before the environment starts is an error.
#[cfg(any(target_os = "macos", test))]
fn procargs2_environment(buffer: &[u8]) -> io::Result<Vec<u8>> {
    let malformed = || io::Error::other("the process arguments are not readable");
    let (count, rest) = buffer.split_first_chunk::<4>().ok_or_else(malformed)?;
    let count = usize::try_from(i32::from_ne_bytes(*count)).map_err(|_| malformed())?;
    // The executable path, then the padding that follows it.
    let path_end = rest
        .iter()
        .position(|byte| *byte == 0)
        .ok_or_else(malformed)?;
    let mut rest = &rest[path_end..];
    while let [0, tail @ ..] = rest {
        rest = tail;
    }
    for _ in 0..count {
        let end = rest
            .iter()
            .position(|byte| *byte == 0)
            .ok_or_else(malformed)?;
        rest = &rest[end + 1..];
    }
    let mut environment = Vec::new();
    for entry in rest.split_inclusive(|byte| *byte == 0) {
        match entry {
            [0] => break,
            [.., 0] => environment.extend_from_slice(entry),
            _ => break,
        }
    }
    Ok(environment)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Signal {
    Stop,
    Kill,
}

#[cfg(unix)]
fn send_signal(pid: i32, signal: Signal) -> io::Result<()> {
    let signal = match signal {
        Signal::Stop => libc::SIGSTOP,
        Signal::Kill => libc::SIGKILL,
    };
    send_signal_with(pid, signal)
}

#[cfg(unix)]
fn send_signal_with(pid: i32, signal: i32) -> io::Result<()> {
    // MP-11: reject system-wide targets even if a future caller loses its witness.
    if pid == i32::MIN || (-1..=1).contains(&pid) {
        return Err(io::Error::other("invalid process signal target"));
    }
    // Identity and complete group membership are checked immediately before this sole seam.
    if matches!(pid, -1..=1) {
        return Err(io::Error::other("reserved signal target"));
    }
    if unsafe { libc::kill(pid, signal) } == 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() == Some(libc::ESRCH) {
        Ok(())
    } else {
        Err(error)
    }
}
#[cfg(not(unix))]
fn send_signal(_: i32, _: Signal) -> io::Result<()> {
    Err(io::Error::other("owned signals unsupported"))
}

#[cfg(all(test, target_os = "linux"))]
thread_local! {
    static CENSUSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How many host-wide process censuses this thread has taken.
#[cfg(all(test, target_os = "linux"))]
pub(crate) fn censuses_on_this_thread() -> usize {
    CENSUSES.with(std::cell::Cell::get)
}

#[cfg(target_os = "linux")]
fn snapshot() -> io::Result<Vec<ProcessIdentity>> {
    #[cfg(test)]
    CENSUSES.with(|count| count.set(count.get() + 1));
    let mut rows = Vec::new();
    for entry in std::fs::read_dir("/proc")? {
        let entry = entry?;
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        if let Some(row) = linux_row(pid, std::fs::read(entry.path().join("stat")))? {
            rows.push(row);
        }
    }
    Ok(rows)
}

#[cfg(target_os = "linux")]
fn linux_row(pid: u32, stat: io::Result<Vec<u8>>) -> io::Result<Option<ProcessIdentity>> {
    let bytes = match stat {
        Ok(bytes) => bytes,
        Err(error) if matches!(error.raw_os_error(), Some(libc::ENOENT | libc::ESRCH)) => {
            return Ok(None)
        }
        // hidepid or another user's process: its group and session stay
        // visible, its start identity does not, so it is never ours.
        Err(error) if matches!(error.raw_os_error(), Some(libc::EACCES | libc::EPERM)) => {
            return Ok(unreadable_row(pid))
        }
        Err(error) => return Err(error),
    };
    // The process name is arbitrary bytes; the numbers follow its last ')'.
    let Some(end) = bytes.iter().rposition(|byte| *byte == b')') else {
        return Err(io::Error::other("invalid process identity"));
    };
    let tail = std::str::from_utf8(&bytes[end + 1..]).map_err(io::Error::other)?;
    let fields: Vec<_> = tail.split_whitespace().collect();
    if fields.len() < 20 {
        return Err(io::Error::other("short process identity"));
    }
    // A row whose ids are not numbers (a process that is exiting, or one in another PID
    // namespace) is not one of ours, like a row that has vanished: it must not fail the
    // snapshot of every process on the host.
    let (Ok(parent), Ok(group), Ok(session)) =
        (fields[1].parse(), fields[2].parse(), fields[3].parse())
    else {
        return Ok(None);
    };
    Ok(Some(ProcessIdentity {
        pid,
        parent,
        group,
        session,
        start: fields[19].into(),
        exited: matches!(fields[0], "Z" | "X"),
    }))
}

#[cfg(target_os = "linux")]
fn witnessed_row(pid: u32) -> io::Result<Option<ProcessIdentity>> {
    match std::fs::read(format!("/proc/{pid}/stat")) {
        Ok(bytes) => linux_row(pid, Ok(bytes)),
        Err(error) if matches!(error.raw_os_error(), Some(libc::ENOENT | libc::ESRCH)) => Ok(None),
        Err(error) => Err(error),
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn linux_start(pid: u32) -> io::Result<Option<String>> {
    let Some(row) = witnessed_row(pid)? else {
        return Ok(None);
    };
    if row.start.is_empty() {
        return Err(io::Error::other("process start identity unavailable"));
    }
    Ok((!row.exited).then_some(row.start))
}

#[cfg(target_os = "linux")]
pub(crate) fn linux_ancestors() -> io::Result<std::collections::BTreeSet<u32>> {
    let mut ancestors = std::collections::BTreeSet::new();
    let mut pid = std::process::id();
    while pid > 1 && ancestors.insert(pid) {
        let Some(row) = witnessed_row(pid)? else {
            break;
        };
        pid = row.parent;
    }
    Ok(ancestors)
}

/// Repeats `attempt` until it reports done or `deadline` passes; an error is retried too.
fn retry_until(
    mut attempt: impl FnMut() -> io::Result<bool>,
    deadline: std::time::Instant,
) -> bool {
    loop {
        if matches!(attempt(), Ok(true)) {
            return true;
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// Whether every thread of `pid` is stopped or gone, so it cannot fork any more. A process
/// that already exited counts as stopped.
#[cfg(target_os = "linux")]
fn tasks_stopped(pid: u32) -> io::Result<bool> {
    let tasks = match std::fs::read_dir(format!("/proc/{pid}/task")) {
        Ok(tasks) => tasks,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(true),
        Err(error) => return Err(error),
    };
    for task in tasks {
        let stat = match std::fs::read(task?.path().join("stat")) {
            Ok(stat) => stat,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        let state = stat
            .iter()
            .rposition(|byte| *byte == b')')
            .and_then(|end| stat.get(end + 2));
        if !matches!(state, Some(b'T' | b't' | b'Z' | b'X')) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Whether the member `row` read is stopped or gone, by its birth: a stopped member cannot
/// fork, and a gone one never will.
fn member_settled(row: &ProcessIdentity) -> io::Result<bool> {
    Ok(member_state(row.pid, &row.start)?.unwrap_or(true))
}

/// A retained member read by its own birth, without a full inventory: None when it is gone
/// (exited, a zombie, or its PID reused), else whether every thread has stopped.
#[cfg(target_os = "linux")]
fn member_state(pid: u32, start: &str) -> io::Result<Option<bool>> {
    if witnessed_exit(start, witnessed_row(pid)?)? {
        return Ok(None);
    }
    let stopped = tasks_stopped(pid)?;
    // The PID may have been reused while its threads were read.
    if witnessed_exit(start, witnessed_row(pid)?)? {
        return Ok(None);
    }
    Ok(Some(stopped))
}

#[cfg(target_os = "macos")]
fn member_state(pid: u32, start: &str) -> io::Result<Option<bool>> {
    // Public Darwin proc.h process states.
    const SSTOP: u32 = 4;
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of_val(&info) as i32;
    // arg=1 includes zombie metadata.
    let read = unsafe {
        libc::proc_pidinfo(
            pid as i32,
            libc::PROC_PIDTBSDINFO,
            1,
            (&mut info as *mut libc::proc_bsdinfo).cast(),
            size,
        )
    };
    if read != size {
        let error = io::Error::last_os_error();
        if read == 0 && error.raw_os_error() == Some(libc::ESRCH) {
            return Ok(None);
        }
        return Err(io::Error::other("member state unavailable"));
    }
    if format!("{}:{}", info.pbi_start_tvsec, info.pbi_start_tvusec) != start
        || info.pbi_status == SZOMB
    {
        return Ok(None);
    }
    Ok(Some(info.pbi_status == SSTOP))
}

/// Public Darwin proc.h zombie state.
#[cfg(target_os = "macos")]
const SZOMB: u32 = 5;

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn member_state(_: u32, _: &str) -> io::Result<Option<bool>> {
    Err(io::Error::other("owned process inspection unsupported"))
}

/// A stopped process pinned to its recorded birth. Each orphan must carry its
/// own launch witness, because a descendant can belong to another kernel.
#[cfg(target_os = "linux")]
pub(crate) struct FrozenLinuxProcess {
    pid: u32,
    start: String,
    handle: std::os::fd::OwnedFd,
}

#[cfg(target_os = "linux")]
impl FrozenLinuxProcess {
    pub(crate) fn stop(pid: u32, start: &str) -> io::Result<Option<Self>> {
        use std::os::fd::AsRawFd as _;
        let Some(row) = witnessed_row(pid)? else {
            return Ok(None);
        };
        if row.start != start || row.exited {
            return Ok(None);
        }
        let Some(handle) = pin_process(&row)? else {
            return Ok(None);
        };
        send_handle_signal(handle.as_raw_fd(), libc::SIGSTOP)?;
        Ok(Some(Self {
            pid,
            start: start.to_owned(),
            handle,
        }))
    }

    pub(crate) fn is_quiescent(&self, namespace: &std::path::Path) -> io::Result<bool> {
        if witnessed_exit(&self.start, witnessed_row(self.pid)?)? {
            return Ok(true);
        }
        let root = std::path::PathBuf::from(format!("/proc/{}", self.pid));
        let result = (|| {
            if std::fs::read_link(root.join("ns/pid"))? != namespace {
                return Err(io::Error::other("stopped process changed PID namespace"));
            }
            tasks_stopped(self.pid)
        })();
        // A process can exit while the namespace and threads are being read.
        if witnessed_exit(&self.start, witnessed_row(self.pid)?)? {
            return Ok(true);
        }
        result
    }

    pub(crate) fn kill(self) -> io::Result<()> {
        use std::os::fd::AsRawFd as _;
        let fd = self.handle.as_raw_fd();
        send_handle_signal(fd, libc::SIGKILL)?;
        // A pending SIGKILL prevents the stopped task running user code.
        send_handle_signal(fd, libc::SIGCONT)
    }
}

#[cfg(target_os = "linux")]
fn witnessed_exit(start: &str, row: Option<ProcessIdentity>) -> io::Result<bool> {
    match row {
        None => Ok(true),
        Some(row) if row.start.is_empty() => {
            Err(io::Error::other("owned process identity is unreadable"))
        }
        Some(row) => Ok(row.start != start || row.exited),
    }
}

#[cfg(target_os = "linux")]
fn unreadable_row(pid: u32) -> Option<ProcessIdentity> {
    let id = i32::try_from(pid).ok()?;
    let (group, session) = unsafe { (libc::getpgid(id), libc::getsid(id)) };
    (group > 0 && session > 0).then(|| ProcessIdentity {
        pid,
        parent: 0,
        group: group as u32,
        session: session as u32,
        start: String::new(),
        exited: false,
    })
}
#[cfg(target_os = "macos")]
fn snapshot() -> io::Result<Vec<ProcessIdentity>> {
    let result = crate::process_spawn::command("/bin/ps")
        .args(["-axo", "pid=,ppid=,pgid="])
        .env("LC_ALL", "C")
        .bounded_output()?;
    if !result.status.success() {
        return Err(io::Error::other("process metadata unavailable"));
    }
    let mut rows = Vec::new();
    for line in String::from_utf8(result.stdout)
        .map_err(io::Error::other)?
        .lines()
    {
        let fields: Vec<_> = line.split_whitespace().collect();
        if fields.len() != 3 {
            return Err(io::Error::other("invalid process metadata"));
        }
        let parse = |field: &str| {
            field
                .parse::<u32>()
                .map_err(|_| io::Error::other("invalid process ID"))
        };
        let pid = parse(fields[0])?;
        if pid == 0 || pid > i32::MAX as u32 {
            continue;
        }
        let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
        let size = std::mem::size_of_val(&info) as i32;
        // arg=1 includes zombie metadata: an unreaped leader still pins its PID/birth.
        let read = unsafe {
            libc::proc_pidinfo(
                pid as i32,
                libc::PROC_PIDTBSDINFO,
                1,
                (&mut info as *mut libc::proc_bsdinfo).cast(),
                size,
            )
        };
        if read != size {
            let error = io::Error::last_os_error();
            if read == 0 && error.raw_os_error() == Some(libc::ESRCH) {
                continue;
            }
            if read == 0 && error.raw_os_error() == Some(libc::EPERM) {
                // Preserve visible foreign group membership for rejection, never admission.
                rows.push(ProcessIdentity {
                    pid,
                    parent: parse(fields[1])?,
                    group: parse(fields[2])?,
                    session: 0,
                    start: String::new(),
                    exited: false,
                });
                continue;
            }
            return Err(io::Error::other("incomplete native process metadata"));
        }
        if info.pbi_pid != pid || info.pbi_start_tvsec == 0 {
            return Err(io::Error::other("invalid native process birth"));
        }
        let session = macos_session_id(pid, info.pbi_flags, |pid| {
            let session = unsafe { libc::getsid(pid as i32) };
            if session >= 0 {
                return Ok(session as u32);
            }
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(libc::ESRCH) {
                Ok(0)
            } else {
                Err(error)
            }
        })?;
        rows.push(ProcessIdentity {
            pid,
            parent: info.pbi_ppid,
            group: info.pbi_pgid,
            session,
            start: format!("{}:{}", info.pbi_start_tvsec, info.pbi_start_tvusec),
            exited: info.pbi_status == SZOMB,
        });
    }
    Ok(rows)
}

#[cfg(any(target_os = "macos", test))]
fn macos_session_id(
    pid: u32,
    flags: u32,
    session_of: impl Fn(u32) -> io::Result<u32>,
) -> io::Result<u32> {
    // Public Darwin proc_info.h PROC_FLAG_SLEADER. Exited leaders lose this flag;
    // their exclusive-session launch witness is retained separately by the guard.
    const PROC_FLAG_SLEADER: u32 = 0x20;
    if flags & PROC_FLAG_SLEADER != 0 {
        Ok(pid)
    } else {
        session_of(pid)
    }
}
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn snapshot() -> io::Result<Vec<ProcessIdentity>> {
    Err(io::Error::other("owned process inspection unsupported"))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn row(pid: u32, parent: u32, group: u32, start: &str) -> ProcessIdentity {
        ProcessIdentity {
            pid,
            parent,
            group,
            session: 0,
            start: start.into(),
            exited: false,
        }
    }
    #[test]
    fn releasing_detached_jobs_retains_the_provider_tree_and_session() {
        let mut rows = vec![
            row(42, 1, 42, "root"),
            row(43, 42, 43, "attached-tool"),
            row(44, 1, 44, "detached-job"),
            row(45, 44, 44, "detached-child"),
            row(46, 1, 46, "same-session"),
        ];
        for entry in &mut rows {
            entry.session = entry.group;
        }
        rows[4].session = 42;
        let mut signals = OwnedProcessSignals {
            root: 42,
            exclusive_session: Some(42),
            owned: rows
                .iter()
                .map(|row| (row.pid, row.start.clone()))
                .collect(),
            claim: Claim::default(),
            retiring: false,
        };
        signals.release_detached_from(&rows).unwrap();
        assert_eq!(
            signals.owned.keys().copied().collect::<Vec<_>>(),
            [42, 43, 46]
        );
        signals.refresh_from(&rows);
        assert_eq!(
            signals.owned.keys().copied().collect::<Vec<_>>(),
            [42, 43, 46],
            "the next cleanup must not recapture transferred jobs"
        );
    }

    fn tree(rows: &[ProcessIdentity]) -> OwnedProcessSignals {
        OwnedProcessSignals {
            root: 42,
            exclusive_session: None,
            owned: rows
                .iter()
                .map(|row| (row.pid, row.start.clone()))
                .collect(),
            claim: Claim::default(),
            retiring: false,
        }
    }

    #[test]
    fn a_child_published_while_its_parent_stops_is_frozen_and_ended_too() {
        let rows = vec![row(42, 1, 42, "root"), row(43, 42, 42, "tool")];
        let mut signals = tree(&rows);
        // The tool's SIGSTOP is queued while it finishes a fork: the child shows only once the
        // tool has actually stopped.
        let checks = std::cell::RefCell::new(BTreeMap::<u32, u32>::new());
        let mut sent = Vec::new();
        let mut attempts = Vec::new();
        for _ in 0..3 {
            let ended = signals
                .retire_with(
                    || {
                        let mut current = rows.clone();
                        if checks.borrow().get(&43).is_some_and(|n| *n >= 3) {
                            current.push(row(44, 43, 42, "forked"));
                        }
                        Ok(current)
                    },
                    |row, signal| {
                        sent.push((row.pid, signal));
                        Ok(())
                    },
                    |row| {
                        let mut checks = checks.borrow_mut();
                        let n = checks.entry(row.pid).or_default();
                        *n += 1;
                        Ok(match row.pid {
                            43 => *n > 2,
                            44 => *n > 1,
                            _ => true,
                        })
                    },
                )
                .unwrap();
            attempts.push(ended);
            if ended {
                break;
            }
        }
        // The tool is read back once after its stop, still running: pending, nothing killed.
        assert_eq!(attempts, [false, true]);
        use Signal::{Kill, Stop};
        assert_eq!(
            sent,
            [
                (43, Stop),
                (43, Stop),
                (44, Stop),
                (44, Kill),
                (43, Kill),
                (42, Kill)
            ]
        );
    }

    #[test]
    fn a_member_never_seen_stopped_keeps_retirement_pending_and_a_late_child_is_ended() {
        let rows = vec![row(42, 1, 42, "root"), row(43, 42, 42, "tool")];
        let mut signals = tree(&rows);
        let mut sent = Vec::new();
        let reads = std::cell::Cell::new(0);
        let ended = signals
            .retire_with(
                || {
                    reads.set(reads.get() + 1);
                    Ok(rows.clone())
                },
                |row, signal| {
                    sent.push((row.pid, signal));
                    Ok(())
                },
                |row| Ok(row.pid != 43),
            )
            .unwrap();
        assert!(!ended);
        // One attempt freezes and reads back once; it never waits for the member.
        assert_eq!(reads.get(), 2);
        assert!(sent.iter().all(|(_, signal)| *signal == Signal::Stop));
        assert_eq!(signals.owned.keys().copied().collect::<Vec<_>>(), [42, 43]);
        // The tool finished a fork after that attempt; the next one freezes the
        // child before anything is killed.
        let mut later = rows.clone();
        later.push(row(44, 43, 42, "late"));
        let checks = std::cell::Cell::new(0);
        sent.clear();
        let ended = signals
            .retire_with(
                || Ok(later.clone()),
                |row, signal| {
                    sent.push((row.pid, signal));
                    Ok(())
                },
                |row| {
                    checks.set(checks.get() + 1);
                    Ok(row.pid != 44 || checks.get() > 3)
                },
            )
            .unwrap();
        assert!(ended);
        use Signal::{Kill, Stop};
        assert_eq!(sent, [(44, Stop), (44, Kill), (43, Kill), (42, Kill)]);
    }

    #[test]
    fn a_stopped_command_orphaned_after_a_failed_read_stays_retirements_to_end() {
        // The tool shell 43 runs a command 44 in its own session.
        let mut rows = vec![
            row(42, 1, 42, "root"),
            row(43, 42, 42, "tool"),
            row(44, 43, 44, "command"),
        ];
        rows[0].session = 42;
        rows[1].session = 42;
        rows[2].session = 44;
        let mut signals = tree(&rows);
        signals.exclusive_session = Some(42);
        signals.release_detached_from(&rows).unwrap();
        assert_eq!(
            signals.owned.len(),
            3,
            "an attached command is not detached"
        );
        let reads = std::cell::Cell::new(0);
        let mut sent = Vec::new();
        let failed = signals.retire_with(
            || {
                reads.set(reads.get() + 1);
                if reads.get() > 1 {
                    return Err(io::Error::other("process table unreadable"));
                }
                Ok(rows.clone())
            },
            |row, signal| {
                sent.push((row.pid, signal));
                Ok(())
            },
            |row| Ok(row.pid != 44),
        );
        assert!(failed.is_err());
        assert_eq!(sent, [(44, Signal::Stop)]);
        // The tool exits and its stopped command is reparented before the retry.
        let orphaned = vec![rows[0].clone(), row(44, 1, 44, "command")];
        signals.release_detached_from(&orphaned).unwrap();
        assert!(signals.owned.contains_key(&44));
        sent.clear();
        assert!(signals
            .retire_with(
                || Ok(orphaned.clone()),
                |row, signal| {
                    sent.push((row.pid, signal));
                    Ok(())
                },
                |_| Ok(true),
            )
            .unwrap());
        assert_eq!(sent, [(44, Signal::Kill), (42, Signal::Kill)]);
    }

    #[test]
    fn teardown_retries_an_attempt_that_failed_after_its_stop_and_its_deadline_ends_only_stopped_members(
    ) {
        let rows = vec![row(42, 1, 42, "root"), row(43, 42, 42, "tool")];
        let mut signals = tree(&rows);
        let mut sent = Vec::new();
        let mut attempts = 0;
        let ended = retry_until(
            || {
                attempts += 1;
                let mut reads = 0;
                signals.retire_with(
                    || {
                        reads += 1;
                        if attempts == 1 && reads > 1 {
                            return Err(io::Error::other("process table unreadable"));
                        }
                        Ok(rows.clone())
                    },
                    |row, signal| {
                        sent.push((row.pid, signal));
                        Ok(())
                    },
                    |row| Ok(row.pid != 43 || attempts > 1),
                )
            },
            std::time::Instant::now() + std::time::Duration::from_secs(60),
        );
        assert!(ended);
        assert_eq!(attempts, 2);
        use Signal::{Kill, Stop};
        assert_eq!(sent, [(43, Stop), (43, Kill), (42, Kill)]);
        let mut failing = 0;
        assert!(!retry_until(
            || {
                failing += 1;
                Err(io::Error::other("process table unreadable"))
            },
            std::time::Instant::now() + std::time::Duration::from_millis(20),
        ));
        assert!(failing > 1, "a failed teardown attempt is retried");
        // At the deadline only retained identities are used: the stopped member is killed, the
        // one still running is stopped and left, as is one that cannot be read.
        let mut signals = tree(&rows);
        signals.owned.insert(44, "gone".into());
        signals.owned.insert(45, "unreadable".into());
        let mut sent = Vec::new();
        let unresolved = signals.end_retained_with(
            |pid, _| match pid {
                42 => Ok(Some(true)),
                43 => Ok(Some(false)),
                44 => Ok(None),
                _ => Err(io::Error::other("process unreadable")),
            },
            |row, signal| {
                sent.push((row.pid, signal));
                Ok(())
            },
        );
        assert_eq!(sent, [(42, Kill), (43, Stop)]);
        assert_eq!(unresolved, [43, 45]);
    }

    #[test]
    fn releasing_detached_jobs_preserves_unknown_and_reused_birth_witnesses() {
        let mut rows = vec![
            row(42, 1, 42, "root"),
            row(43, 1, 43, ""),
            row(44, 43, 44, "unknown-parent-child"),
            row(46, 1, 46, "new-birth"),
            row(47, 46, 47, "reused-parent-child"),
            row(48, 999, 48, "missing-parent"),
            row(49, 1, 49, "detached-job"),
            row(50, 1, 50, ""),
            row(51, 0, 51, "unknown-parent-namespace"),
        ];
        for entry in &mut rows {
            entry.session = entry.group;
        }
        let mut signals = OwnedProcessSignals {
            root: 42,
            exclusive_session: Some(42),
            owned: rows
                .iter()
                .map(|row| (row.pid, row.start.clone()))
                .collect(),
            claim: Claim::default(),
            retiring: false,
        };
        signals.owned.insert(43, "unreadable-birth".into());
        signals.owned.insert(45, "missing-row".into());
        signals.owned.insert(46, "old-birth".into());
        signals.release_detached_from(&rows).unwrap();
        assert_eq!(
            signals.owned.keys().copied().collect::<Vec<_>>(),
            [42, 43, 44, 45, 46, 47, 48, 50, 51]
        );
        assert_eq!(signals.owned[&43], "unreadable-birth");
        assert_eq!(signals.owned[&46], "old-birth");
    }

    #[test]
    fn releasing_detached_jobs_never_discards_a_launch_claim() {
        let mut signals = OwnedProcessSignals {
            root: 42,
            exclusive_session: Some(42),
            owned: BTreeMap::from([(42, "root".into()), (43, "detached".into())]),
            claim: Claim {
                marker: Some(b"claim".to_vec()),
                ..Default::default()
            },
            retiring: false,
        };
        let before = signals.owned.clone();
        assert!(signals.release_detached_from(&[]).is_err());
        assert_eq!(signals.owned, before);
        assert_eq!(signals.claim.marker.as_deref(), Some(b"claim".as_slice()));
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn witnessed_exit_distinguishes_zombies_reuse_and_unknown_identity() {
        assert!(!witnessed_exit("birth", Some(row(42, 1, 42, "birth"))).unwrap());
        let mut zombie = row(42, 1, 42, "birth");
        zombie.exited = true;
        assert!(witnessed_exit("birth", Some(zombie)).unwrap());
        assert!(witnessed_exit("birth", Some(row(42, 1, 42, "new-birth"))).unwrap());
        assert!(witnessed_exit("birth", None).unwrap());
        assert!(witnessed_exit("birth", Some(row(42, 1, 42, ""))).is_err());
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn repeated_pins_retain_the_same_process_handles() {
        use std::os::fd::AsRawFd;
        let mut child = crate::process_spawn::command("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let mut owner = OwnedProcessSignals::for_child(&child).unwrap();
        let mut handles = OwnedProcessHandles::default();
        owner.pin_owned_processes_into(&mut handles).unwrap();
        let before: Vec<_> = handles
            .0
            .iter()
            .map(|(pid, handle)| (*pid, handle.as_raw_fd()))
            .collect();
        let repinned = owner.pin_owned_processes_into(&mut handles);
        let after: Vec<_> = handles
            .0
            .iter()
            .map(|(pid, handle)| (*pid, handle.as_raw_fd()))
            .collect();
        crate::runtime::child_shutdown::stop(&mut child, "repin_fixture").unwrap();
        assert!(repinned.is_ok());
        assert!(!before.is_empty());
        assert_eq!(before, after);
    }

    /// A process can only rename itself, so a shell does it and then waits.
    #[cfg(target_os = "linux")]
    fn spawn_shell_named_invalidly() -> std::process::Child {
        use std::process::Stdio;
        let child = std::process::Command::new("sh")
            .args([
                "-c",
                r#"printf '\377\376' > /proc/$$/comm; read line; true"#,
            ])
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let stat = format!("/proc/{}/stat", child.id());
        while !std::fs::read(&stat).unwrap().contains(&0xff) {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        child
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn a_foreign_process_with_a_non_utf8_name_does_not_block_a_witness() {
        let mut foreign = spawn_shell_named_invalidly();
        let mut own = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let witness = OwnedProcessSignals::for_child(&own);
        let seen = snapshot();
        let _ = foreign.kill();
        let _ = foreign.wait();
        let _ = own.kill();
        let _ = own.wait();
        assert!(witness.is_ok(), "witness failed: {:?}", witness.err());
        assert!(seen.unwrap().iter().any(|row| row.pid == foreign.id()));
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn a_row_with_non_numeric_ids_is_skipped_not_an_error() {
        let stat =
            |ids: &str| format!("77 (x) S {ids} 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 5000 0").into_bytes();
        assert!(linux_row(77, Ok(stat("1 1 1"))).unwrap().is_some());
        for ids in ["1 -1 1", "1 1 -1", "-1 1 1"] {
            assert!(
                linux_row(77, Ok(stat(ids))).unwrap().is_none(),
                "a row with ids `{ids}` failed the snapshot"
            );
        }
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn an_unreadable_process_still_counts_as_a_group_member_but_is_never_owned() {
        let denied = || Err(io::Error::from_raw_os_error(libc::EACCES));
        let own = std::process::id();
        let hidden = linux_row(own, denied())
            .unwrap()
            .expect("row for a live process");
        assert!(hidden.start.is_empty());
        assert_eq!(hidden.group, unsafe { libc::getpgrp() } as u32);
        let mut guard = OwnedProcessSignals {
            claim: Claim::default(),
            retiring: false,
            root: hidden.group,
            exclusive_session: None,
            owned: BTreeMap::from([(hidden.group, "root".into())]),
        };
        let leader = row(hidden.group, 1, hidden.group, "root");
        assert!(guard
            .group_with(&[leader, hidden], |_, _| panic!(
                "unreadable member signalled"
            ))
            .is_err());
    }

    #[test]
    fn mp11_review_macos_session_witness_admits_fast_reparented_child() {
        assert_eq!(
            macos_session_id(41, 0x20, |_| panic!("leader does not need live getsid")).unwrap(),
            41
        );
        let mut leader = row(41, 10, 41, "precise-leader-birth");
        leader.session = macos_session_id(41, 0, |_| Ok(0)).unwrap(); // zombie getsid = ESRCH
        let mut orphan = row(42, 1, 41, "precise-child-birth");
        orphan.session = macos_session_id(42, 0, |_| Ok(41)).unwrap();
        let rows = [leader, orphan];
        let mut guard = OwnedProcessSignals {
            claim: Claim::default(),
            retiring: false,
            root: 41,
            exclusive_session: Some(41), // retained setsid launch witness
            owned: BTreeMap::from([(41, rows[0].start.clone())]),
        };
        assert!(guard
            .group_with(&rows, |pid, _| {
                assert_eq!(pid, -41);
                Ok(())
            })
            .unwrap());
        let mut foreign = row(43, 1, 41, "foreign-birth");
        foreign.session = 99;
        assert!(guard
            .group_with(&[rows[0].clone(), foreign], |_, _| panic!(
                "foreign session signalled"
            ))
            .is_err());
        let mut lost = OwnedProcessSignals {
            claim: Claim::default(),
            retiring: false,
            root: 41,
            exclusive_session: Some(41),
            owned: BTreeMap::from([(41, rows[0].start.clone())]),
        };
        assert!(lost
            .group_with(&rows[1..], |_, _| panic!(
                "missing leader witness signalled"
            ))
            .is_err());
        let mut replacement = rows[0].clone();
        replacement.start = "replacement-leader".into();
        assert!(lost
            .group_with(&[replacement, rows[1].clone()], |_, _| panic!(
                "reused leader admitted children"
            ))
            .is_err());
    }

    #[test]
    fn mp11_review_failed_group_cleanup_signals_only_current_owned_births() {
        let mut guard = OwnedProcessSignals {
            claim: Claim::default(),
            retiring: false,
            root: 41,
            exclusive_session: None,
            owned: BTreeMap::from([
                (41, "root".into()),
                (43, "child".into()),
                (44, "original".into()),
            ]),
        };
        let rows = vec![
            row(41, 1, 41, "root"),
            row(42, 1, 41, "foreign"),
            row(43, 1, 41, "child"),
            row(44, 1, 41, "reused"),
        ];
        assert!(guard
            .group_with(&rows, |_, _| panic!("mixed group signalled"))
            .is_err());
        let mut signalled = Vec::new();
        guard
            .kill_owned_with(
                || Ok(rows.clone()),
                |pid, signal| {
                    signalled.push((pid.pid as i32, signal));
                    Ok(())
                },
            )
            .unwrap();
        use Signal::{Kill, Stop};
        assert_eq!(signalled, [(41, Stop), (43, Stop), (43, Kill), (41, Kill)]);
    }

    #[test]
    fn an_earlier_kernels_claimed_tree_is_frozen_then_ended_and_unreadable_members_keep_it_alive() {
        let mut leader = row(41, 1, 41, "leader");
        leader.session = 41;
        let mut child = row(42, 41, 41, "child");
        child.session = 41;
        let mut reused = row(43, 1, 43, "reused");
        reused.session = 43;
        let rows = vec![leader, child, reused];
        let environment = |pid: u32| {
            Ok(Some(match pid {
                41 | 42 => b"PATH=/bin\0CHARIOX_SETUP_CLAIM=abc\0".to_vec(),
                _ => b"CHARIOX_SETUP_CLAIM=abcd\0".to_vec(),
            }))
        };
        let mut sent = Vec::new();
        let ended = OwnedProcessSignals::end_claimed_tree_with(
            "abc",
            Some((41, "leader")),
            || Ok(rows.clone()),
            environment,
            |pid, signal| {
                sent.push((pid.pid as i32, signal));
                Ok(())
            },
        )
        .unwrap();
        use Signal::{Kill, Stop};
        assert!(!ended);
        assert_eq!(sent, [(41, Stop), (42, Stop), (42, Kill), (41, Kill)]);
        // Nothing carries the claim and the saved leader birth names another process.
        assert!(OwnedProcessSignals::end_claimed_tree_with(
            "abc",
            Some((43, "earlier")),
            || Ok(vec![rows[2].clone()]),
            environment,
            |_, _| panic!("a reused PID was signalled"),
        )
        .unwrap());
        // With the leader gone, a member of its session that cannot be read may still be the script.
        assert!(OwnedProcessSignals::end_claimed_tree_with(
            "abc",
            Some((41, "leader")),
            || Ok(vec![rows[1].clone(), rows[2].clone()]),
            |pid| Ok((pid != 42).then(Vec::new)),
            |_, _| panic!("an unproven tree was signalled"),
        )
        .is_err());
    }

    /// The platform shows no environment (an unreadable process), so only the saved leader
    /// names the tree; the orphan stays alive until the signals reach it.
    #[test]
    fn a_leader_with_its_saved_birth_ends_its_session_without_any_environment() {
        use std::{cell::RefCell, collections::BTreeSet};
        let mut leader = row(41, 1, 41, "leader");
        leader.session = 41;
        let mut child = row(42, 41, 41, "child");
        child.session = 41;
        // Detached from the leader's parent chain, still in its session.
        let mut stray = row(44, 1, 44, "stray");
        stray.session = 41;
        let mut other = row(45, 1, 45, "other");
        other.session = 45;
        let alive = RefCell::new(vec![leader, child, stray, other]);
        let sent = RefCell::new(Vec::new());
        let unreadable = |_: u32| Ok(None);
        let end = |leader_birth: &str| {
            OwnedProcessSignals::end_claimed_tree_with(
                "abc",
                Some((41, leader_birth)),
                || Ok(alive.borrow().clone()),
                unreadable,
                |pid, signal| {
                    sent.borrow_mut().push((pid.pid as i32, signal));
                    if signal == Signal::Kill {
                        alive.borrow_mut().retain(|row| row.pid != pid.pid);
                    }
                    Ok(())
                },
            )
        };
        // A reused PID: another birth is never signalled.
        assert!(end("earlier")
            .unwrap_err()
            .to_string()
            .contains("unreadable"));
        assert!(sent.borrow().is_empty());
        assert_eq!(alive.borrow().len(), 4);
        // The saved birth: the whole session is frozen, then ended, parents first.
        assert!(!end("leader").unwrap());
        use Signal::{Kill, Stop};
        let sent = sent.borrow().clone();
        assert_eq!(sent.iter().filter(|(_, signal)| *signal == Stop).count(), 3);
        assert_eq!(
            sent.iter()
                .filter(|(_, signal)| *signal == Kill)
                .map(|(pid, _)| *pid)
                .collect::<BTreeSet<_>>(),
            BTreeSet::from([41, 42, 44])
        );
        assert!(sent[..3].iter().all(|(_, signal)| *signal == Stop));
        assert!(sent.iter().all(|(pid, _)| *pid != 45));
        // Asked again, nothing of it is left.
        assert!(end("leader").unwrap());
    }

    #[test]
    fn procargs2_failure_reads_a_vanished_process_as_gone() {
        let gone = || false;
        let errno = |code| io::Error::from_raw_os_error(code);
        assert_eq!(
            procargs2_failure(errno(libc::ESRCH), || unreachable!()).unwrap(),
            Some(Vec::new())
        );
        // EINVAL with no process behind it is a process that vanished.
        assert_eq!(
            procargs2_failure(errno(libc::EINVAL), gone).unwrap(),
            Some(Vec::new())
        );
        // EINVAL for a process that still exists proves nothing.
        assert_eq!(
            procargs2_failure(errno(libc::EINVAL), || true).unwrap(),
            None
        );
        for code in [libc::EPERM, libc::EACCES] {
            assert_eq!(
                procargs2_failure(errno(code), || unreachable!()).unwrap(),
                None
            );
        }
        assert!(procargs2_failure(errno(libc::EIO), || unreachable!()).is_err());
    }

    #[test]
    fn procargs2_environment_reads_the_entries_after_the_arguments() {
        let buffer = |count: i32, body: &[u8]| {
            let mut bytes = count.to_ne_bytes().to_vec();
            bytes.extend_from_slice(body);
            bytes
        };
        let body = b"/bin/sh\0\0\0\0sh\0-c\0A=1\0CHARIOX_SETUP_CLAIM=abc\0\0\0";
        assert_eq!(
            procargs2_environment(&buffer(2, body)).unwrap(),
            b"A=1\0CHARIOX_SETUP_CLAIM=abc\0"
        );
        // No environment at all.
        assert!(procargs2_environment(&buffer(1, b"/bin/sh\0\0sh\0"))
            .unwrap()
            .is_empty());
        // The kernel's size limit cut the last entry: it is dropped, never half-read.
        assert_eq!(
            procargs2_environment(&buffer(1, b"/bin/sh\0\0sh\0A=1\0CHARIOX_SETUP_CL")).unwrap(),
            b"A=1\0"
        );
        // Bytes that are not UTF-8 stay as they are.
        assert_eq!(
            procargs2_environment(&buffer(1, b"/bin/sh\0\0sh\0K=\xff\xfe\0")).unwrap(),
            b"K=\xff\xfe\0"
        );
        // More arguments announced than present, a buffer cut inside the path or the count, a negative count.
        assert!(procargs2_environment(&buffer(5, b"/bin/sh\0\0sh\0A=1\0")).is_err());
        assert!(procargs2_environment(&buffer(1, b"/bin/sh")).is_err());
        assert!(procargs2_environment(&[1, 0]).is_err());
        assert!(procargs2_environment(&buffer(-1, b"/bin/sh\0\0sh\0")).is_err());
        assert!(procargs2_environment(&buffer(i32::MAX, b"/bin/sh\0\0sh\0")).is_err());
        // A very large environment is read whole.
        let mut large = b"/bin/sh\0\0sh\0".to_vec();
        for index in 0..20_000 {
            large.extend_from_slice(format!("V{index}=x\0").as_bytes());
        }
        let read = procargs2_environment(&buffer(1, &large)).unwrap();
        assert_eq!(read.iter().filter(|byte| **byte == 0).count(), 20_000);
    }

    #[test]
    fn mp11_signal_guard_rejects_reserved_and_overflowed_groups_before_io() {
        for root in [0, 1, u32::MAX] {
            let rows = [row(root, 9, root, "birth")];
            let mut guard = OwnedProcessSignals {
                claim: Claim::default(),
                retiring: false,
                root,
                exclusive_session: None,
                owned: BTreeMap::from([(root, "birth".into())]),
            };
            assert!(guard
                .group_with(&rows, |_, _| panic!("invalid group signalled"))
                .is_err());
        }
    }

    #[test]
    fn mp11_cleanup_retains_detached_descendants_after_a_group_signal() {
        let rows = vec![
            row(41, 9, 41, "root"),
            row(45, 41, 45, "detached"),
            row(99, 1, 99, "foreign"),
        ];
        let mut guard = OwnedProcessSignals {
            claim: Claim::default(),
            retiring: false,
            root: 41,
            exclusive_session: None,
            owned: BTreeMap::from([(41, "root".into())]),
        };
        let mut sent = Vec::new();
        guard
            .group_with(&rows, |pid, signal| {
                sent.push((pid, signal));
                Ok(())
            })
            .unwrap();
        guard
            .kill_owned_with(
                || Ok(rows.clone()),
                |pid, signal| {
                    sent.push((pid.pid as i32, signal));
                    Ok(())
                },
            )
            .unwrap();
        use Signal::{Kill, Stop};
        assert_eq!(
            sent,
            [(-41, Kill), (41, Stop), (45, Stop), (45, Kill), (41, Kill)]
        );
    }

    #[test]
    fn mp11_signal_guard_refuses_reused_and_foreign_members() {
        let mut guard = OwnedProcessSignals {
            claim: Claim::default(),
            retiring: false,
            root: 41,
            exclusive_session: None,
            owned: BTreeMap::from([(41, "original".into())]),
        };
        let mut sends = 0;
        assert!(guard
            .group_with(&[row(41, 1, 41, "reused")], |_, _| {
                sends += 1;
                Ok(())
            })
            .is_err());
        assert!(guard
            .group_with(
                &[row(41, 1, 41, "original"), row(42, 1, 41, "foreign")],
                |_, _| {
                    sends += 1;
                    Ok(())
                }
            )
            .is_err());
        assert_eq!(sends, 0);
        assert!(guard
            .group_with(
                &[row(41, 1, 41, "original"), row(43, 41, 41, "child")],
                |pid, _| {
                    assert_eq!(pid, -41);
                    sends += 1;
                    Ok(())
                }
            )
            .unwrap());
        assert_eq!(sends, 1);
        // Once reparented, only the recorded child birth is authorized.
        assert!(guard
            .group_with(&[row(43, 1, 41, "child")], |_, _| Ok(()))
            .unwrap());
        assert!(guard
            .group_with(&[row(43, 1, 41, "replacement")], |_, _| panic!(
                "reused child signalled"
            ))
            .is_err());
    }
}

#[cfg(all(test, unix))]
#[test]
fn mp11_signal_seam_rejects_system_wide_targets_without_signalling() {
    for pid in [i32::MIN, -1, 0, 1] {
        assert_eq!(
            send_signal(pid, Signal::Kill).unwrap_err().to_string(),
            "invalid process signal target"
        );
    }
}
