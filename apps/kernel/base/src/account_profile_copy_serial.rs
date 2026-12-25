//! Serialize native file-login export and logout across equivalent local credential roots.
use super::*;
use std::sync::{MutexGuard, TryLockError, Weak};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CopyLogoutRole {
    Export,
    Logout,
}

#[derive(Clone)]
struct Binding {
    owner: String,
    provider: String,
    requested: String,
    selection: String,
    source: String,
    locator: ProviderAccountLocator,
}

struct Entry {
    owner: String,
    provider: String,
    locator: ProviderAccountLocator,
    gate: Weak<Mutex<()>>,
}

#[derive(Clone, Default)]
pub struct CopyLogoutSerial {
    entries: Arc<Mutex<Vec<Entry>>>,
    #[cfg(any(test, feature = "test-support"))]
    observer: Arc<Mutex<Option<TestObserver>>>,
}

pub struct CopyLogoutGate {
    binding: Binding,
    gate: Arc<Mutex<()>>,
    #[cfg(any(test, feature = "test-support"))]
    role: CopyLogoutRole,
    #[cfg(any(test, feature = "test-support"))]
    observer: Option<TestObserver>,
}

fn lock_error<T>(error: std::sync::PoisonError<T>) -> DaemonError {
    registry_error("serialize account copy and logout", error.to_string())
}

impl CopyLogoutGate {
    pub fn lock<'a>(
        &'a self,
        registry: &ProviderAccountProfileRegistry,
    ) -> Result<MutexGuard<'a, ()>, DaemonError> {
        let guard = match self.gate.try_lock() {
            Ok(guard) => {
                #[cfg(any(test, feature = "test-support"))]
                emit(&self.observer, self.role, CopyLogoutPhase::Acquired, false);
                guard
            }
            Err(TryLockError::WouldBlock) => {
                #[cfg(any(test, feature = "test-support"))]
                emit(&self.observer, self.role, CopyLogoutPhase::Contended, false);
                self.gate.lock().map_err(lock_error)?
            }
            Err(TryLockError::Poisoned(error)) => return Err(lock_error(error)),
        };
        let now = registry.copy_logout_binding(
            &self.binding.owner,
            &self.binding.provider,
            &self.binding.selection,
        )?;
        if now.requested != self.binding.requested
            || now.source != self.binding.source
            || !now.locator.same_credential_scope(&self.binding.locator)
        {
            return Err(registry_error(
                "serialize account copy and logout",
                "The selected account changed while waiting. Select it again and retry.",
            ));
        }
        Ok(guard)
    }
}

impl CopyLogoutSerial {
    fn gate_for(&self, binding: &Binding) -> Result<Arc<Mutex<()>>, DaemonError> {
        Ok({
            let mut entries = self.entries.lock().map_err(lock_error)?;
            entries.retain(|entry| entry.gate.strong_count() != 0);
            if let Some(gate) = entries
                .iter()
                .find(|entry| {
                    entry.owner == binding.owner
                        && entry.provider == binding.provider
                        && entry.locator.same_credential_scope(&binding.locator)
                })
                .and_then(|entry| entry.gate.upgrade())
            {
                gate
            } else {
                let gate = Arc::new(Mutex::new(()));
                entries.push(Entry {
                    owner: binding.owner.clone(),
                    provider: binding.provider.clone(),
                    locator: binding.locator.clone(),
                    gate: Arc::downgrade(&gate),
                });
                gate
            }
        })
    }
}

impl ProviderAccountProfileRegistry {
    fn copy_logout_binding(
        &self,
        owner: &str,
        provider: &str,
        requested: &str,
    ) -> Result<Binding, DaemonError> {
        let provider = normalize_provider(provider)?;
        let document = self.read_document()?;
        let selected = resolve_stored_profile(&document, owner, provider, requested)?;
        let source = account_copy::credential_source_in_document(
            &document,
            owner,
            provider,
            &selected.public.profile_id,
        )?;
        Ok(Binding {
            owner: owner.into(),
            provider: provider.into(),
            requested: selected.public.profile_id.clone(),
            selection: requested.into(),
            source: source.public.profile_id.clone(),
            locator: source.locator.clone(),
        })
    }

    pub fn copy_logout_gate(
        &self,
        owner: &str,
        provider: &str,
        requested: &str,
        _role: CopyLogoutRole,
    ) -> Result<Option<CopyLogoutGate>, DaemonError> {
        if native_login_relative_paths(normalize_provider(provider)?).is_none() {
            return Ok(None);
        }
        let binding = self.copy_logout_binding(owner, provider, requested)?;
        let gate = self.copy_logout_serial.gate_for(&binding)?;
        #[cfg(any(test, feature = "test-support"))]
        let observer = self
            .copy_logout_serial
            .observer
            .lock()
            .map_err(lock_error)?
            .clone()
            .filter(|observer| {
                observer.binding.owner == binding.owner
                    && observer.binding.provider == binding.provider
                    && observer
                        .binding
                        .locator
                        .same_credential_scope(&binding.locator)
            });
        Ok(Some(CopyLogoutGate {
            binding,
            gate,
            #[cfg(any(test, feature = "test-support"))]
            role: _role,
            #[cfg(any(test, feature = "test-support"))]
            observer,
        }))
    }
}

#[cfg(any(test, feature = "test-support"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CopyLogoutPhase {
    Acquired,
    Contended,
    ExportRead,
    LogoutChoice,
    SourceReadFailed,
}

#[cfg(any(test, feature = "test-support"))]
#[derive(Clone)]
struct TestObserver {
    binding: Binding,
    pause: CopyLogoutPhase,
    events: tokio::sync::mpsc::UnboundedSender<CopyLogoutEvent>,
}

#[cfg(any(test, feature = "test-support"))]
pub struct CopyLogoutSourceReadFailure {
    pub owner: String,
    pub provider: String,
    pub requested: String,
    pub source: String,
    pub operation: Option<&'static str>,
    pub message: Option<String>,
}

#[cfg(any(test, feature = "test-support"))]
pub struct CopyLogoutEvent {
    pub role: CopyLogoutRole,
    pub phase: CopyLogoutPhase,
    pub release: Option<std::sync::mpsc::Sender<()>>,
    pub source_read_failure: Option<CopyLogoutSourceReadFailure>,
}

#[cfg(any(test, feature = "test-support"))]
fn emit(
    observer: &Option<TestObserver>,
    role: CopyLogoutRole,
    phase: CopyLogoutPhase,
    pause: bool,
) {
    let Some(observer) = observer else {
        return;
    };
    let (release, resume) = std::sync::mpsc::channel();
    let paused = pause && observer.pause == phase;
    let event = CopyLogoutEvent {
        role,
        phase,
        release: paused.then_some(release),
        source_read_failure: None,
    };
    if observer.events.send(event).is_ok() && paused {
        // Dropping the test receiver/event releases the waiter on assertion failure too.
        let _ = resume.recv();
    }
}

#[cfg(any(test, feature = "test-support"))]
impl ProviderAccountProfileRegistry {
    pub fn observe_copy_logout_for_test(
        &self,
        owner: &str,
        provider: &str,
        profile_id: &str,
        pause: CopyLogoutPhase,
    ) -> Result<tokio::sync::mpsc::UnboundedReceiver<CopyLogoutEvent>, DaemonError> {
        let binding = self.copy_logout_binding(owner, provider, profile_id)?;
        let (events, receiver) = tokio::sync::mpsc::unbounded_channel();
        *self
            .copy_logout_serial
            .observer
            .lock()
            .map_err(lock_error)? = Some(TestObserver {
            binding,
            pause,
            events,
        });
        Ok(receiver)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn equivalent_codex_roots_share_one_gate_without_merging_owner_or_literal_claude_scope() {
        let root = crate::test_support::TestWorktree::new("copy-logout-gate-scope");
        let home = root.path().join("codex");
        let alias = root.path().join("codex-alias");
        let other = root.path().join("other");
        std::fs::create_dir(&home).unwrap();
        std::fs::create_dir(&other).unwrap();
        std::os::unix::fs::symlink(&home, &alias).unwrap();
        let binding = |owner: &str, profile: &str, path: PathBuf| Binding {
            owner: owner.into(),
            provider: "codex".into(),
            requested: profile.into(),
            selection: profile.into(),
            source: profile.into(),
            locator: ProviderAccountLocator::Codex { codex_home: path },
        };
        let serial = CopyLogoutSerial::default();
        let first = serial
            .gate_for(&binding("owner", "one", home.clone()))
            .unwrap();
        let equivalent = serial.gate_for(&binding("owner", "two", alias)).unwrap();
        let distinct = serial.gate_for(&binding("owner", "three", other)).unwrap();
        let foreign = serial
            .gate_for(&binding("other-owner", "one", home.clone()))
            .unwrap();
        assert!(
            Arc::ptr_eq(&first, &equivalent),
            "same credential scope must share the actual gate despite profile IDs/root spellings"
        );
        let held = first.lock().unwrap();
        assert!(matches!(
            equivalent.try_lock(),
            Err(TryLockError::WouldBlock)
        ));
        assert!(distinct.try_lock().is_ok());
        assert!(foreign.try_lock().is_ok());
        drop(held);
        assert!(equivalent.try_lock().is_ok());
        let ambient = ProviderAccountLocator::Claude {
            claude_config_dir: home.clone(),
            ambient_default: Some(true),
        };
        let explicit = ProviderAccountLocator::Claude {
            claude_config_dir: home,
            ambient_default: None,
        };
        assert!(
            !ambient.same_credential_scope(&explicit),
            "existing literal Claude scope stays distinct"
        );
    }
}

#[cfg(any(test, feature = "test-support"))]
impl CopyLogoutGate {
    pub fn phase_for_test(&self, phase: CopyLogoutPhase) {
        emit(&self.observer, self.role, phase, true);
    }
}

#[cfg(any(test, feature = "test-support"))]
impl CopyLogoutGate {
    pub fn source_read_failure_for_test(&self, error: &DaemonError) {
        let Some(observer) = &self.observer else {
            return;
        };
        let (operation, message) = match error {
            DaemonError::LocalTransport { operation, message } => {
                (Some(*operation), Some(message.clone()))
            }
            _ => (None, None),
        };
        // This is the original materialization error, before the unchanged public mapping.
        // The pinned synthetic fixture observes metadata/cause, never file contents.
        let _ = observer.events.send(CopyLogoutEvent {
            role: self.role,
            phase: CopyLogoutPhase::SourceReadFailed,
            release: None,
            source_read_failure: Some(CopyLogoutSourceReadFailure {
                owner: self.binding.owner.clone(),
                provider: self.binding.provider.clone(),
                requested: self.binding.requested.clone(),
                source: self.binding.source.clone(),
                operation,
                message,
            }),
        });
    }
}
