//! Row 1280: a test site signs its kernels in under its own identity, so the site's kernels and a
//! person's kernel have different owners. A provider login reaches a test kernel from another
//! kernel of the same site and never from the person's. Every login here is made up.
use super::*;
use crate::account_profile::{ProviderAccountAuthState, ProviderAccountProfileRegistry};
#[allow(unused_imports)]
use crate::app::DaemonAppUpperExt as _;

const LOGIN: &str = "sk-ant-oat01-SYNTHETIC-TEST-SITE-NEVER-PUBLISH";
const SITE_REALM: &str = "copy-realm";

struct Kernel {
    config: DaemonConfig,
    router: Arc<CommandRouter>,
    profiles: ProviderAccountProfileRegistry,
    stop: watch::Sender<bool>,
    connector: tokio::task::JoinHandle<()>,
}

impl Kernel {
    /// Starts the kernel with an open Vault and, when `label` is given, a made-up Claude login.
    async fn start(config: DaemonConfig, label: Option<&str>) -> (Self, String) {
        let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config.clone()).unwrap()));
        let state = app.lock().await.relay_client_state();
        let profiles = app.lock().await.provider_account_profile_registry().clone();
        crate::secret::unlock_chariox_encrypted_vault(
            Path::new(&config.user_config.credential_vault.path),
            "fixture-pass",
            crate::secret::VaultUnlockLease::KernelShutdown,
        )
        .unwrap();
        let profile = label.map_or_else(String::new, |label| {
            let id = profiles
                .create_managed("local", "claude", label)
                .unwrap()
                .profile_id;
            crate::provider::store_provider_account_credential(
                &config, "local", "claude", &id, LOGIN, false,
            )
            .unwrap();
            let signed_in = ProviderAccountAuthState::Authenticated;
            profiles
                .update_observation("local", "claude", &id, signed_in, None, None, None, None)
                .unwrap();
            id
        });
        let router = Arc::new(CommandRouter::with_interactive_capacity_from_app(app, 16));
        let (stop, stopped) = watch::channel(false);
        let connector = tokio::spawn(run_daemon_relay_connector_with_router_and_static_relay(
            router.clone(),
            state,
            stopped,
            config.relay_url.clone().unwrap(),
            config.relay_token.clone().unwrap(),
        ));
        let kernel = Self {
            config,
            router,
            profiles,
            stop,
            connector,
        };
        (kernel, profile)
    }

    fn key(&self) -> String {
        crate::runtime::terminal_pairings::public_key_thumbprint(&self.config.relay_public_key)
    }

    async fn offers(&self) -> Vec<serde_json::Value> {
        let answer = source_request(
            &self.router,
            serde_json::json!({"ListProviderAccountCopyOffers":{}}),
        )
        .await
        .unwrap();
        assert!(!answer.to_string().contains(LOGIN));
        let answer = &answer["ProviderAccountCopyOffers"];
        assert!(answer["unavailable_peers"]
            .as_array()
            .is_none_or(Vec::is_empty));
        answer["offers"].as_array().unwrap().clone()
    }

    async fn copy_from(
        &self,
        source: &Kernel,
        profile: &str,
    ) -> Result<serde_json::Value, DaemonError> {
        source_request(
            &self.router,
            serde_json::json!({"CopyProviderAccountFromKernel":{
                "provider":"claude", "account_profile":profile,
                "operation_id":format!("from-{}", source.config.daemon_id),
                "source_kernel_id":source.config.daemon_id,
                "source_key_thumbprint":source.key(), "replace":false
            }}),
        )
        .await
    }

    fn logins(&self) -> Vec<String> {
        let profiles = self.profiles.list("local", Some("claude")).unwrap();
        profiles
            .into_iter()
            .filter(|profile| profile.auth_state == ProviderAccountAuthState::Authenticated)
            .map(|profile| profile.profile_id)
            .collect()
    }

    async fn stop(self) {
        let _ = self.stop.send(true);
        tokio::time::timeout(Duration::from_secs(5), self.connector)
            .await
            .unwrap()
            .unwrap();
        let vault = PathBuf::from(&self.config.user_config.credential_vault.path);
        crate::secret::lock_chariox_encrypted_vault(&vault).unwrap();
    }
}

/// An enrolled kernel of `owner`; the credential is how Cloud knows whose it is.
fn enrolled(root: &Path, name: &str, owner: &str, realm: &str, api_url: &str) -> DaemonConfig {
    let mut config = config(root, name);
    let enrollment = config.cloud_relay.as_mut().unwrap();
    enrollment.api_url = api_url.into();
    enrollment.user_id = owner.into();
    enrollment.realm_id = realm.into();
    enrollment.kernel_credential = Some(format!("enrollment-{name}"));
    config
}

/// Cloud's directory: each caller sees the kernels of its own owner and no others.
async fn serve_directory(
    listener: tokio::net::TcpListener,
    kernels: Vec<DaemonConfig>,
    mut stopped: watch::Receiver<bool>,
) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    loop {
        let mut socket = tokio::select! {
            _ = stopped.changed() => return,
            accepted = listener.accept() => accepted.unwrap().0,
        };
        let mut buffer = [0u8; 8192];
        let read = socket.read(&mut buffer).await.unwrap();
        let request = String::from_utf8_lossy(&buffer[..read]).to_ascii_lowercase();
        let enrollment = |kernel: &DaemonConfig| kernel.cloud_relay.clone().unwrap();
        let caller = kernels.iter().map(enrollment).find(|profile| {
            let credential = profile.kernel_credential.as_deref().unwrap();
            request.contains(&format!("x-chariox-kernel-credential: {credential}\r\n"))
        });
        let caller = caller.expect("the directory is asked with a known enrollment");
        let peers: Vec<_> = kernels
            .iter()
            .filter(|kernel| enrollment(kernel).user_id == caller.user_id)
            .map(|kernel| {
                serde_json::json!({"targetId":kernel.daemon_id, "peer":{
                    "relayRealmId":enrollment(kernel).realm_id,
                    "machineId":kernel.host_machine_id, "kernelId":kernel.daemon_id,
                    "relayPublicKey":kernel.relay_public_key,
                    "keyThumbprint":enrollment(kernel).kernel_public_key_thumbprint
                }})
            })
            .collect();
        let body = serde_json::json!({ "peers": peers }).to_string();
        let reply = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        socket.write_all(reply.as_bytes()).await.unwrap();
    }
}

/// The relay knows the kernel, with its login marked as copyable when it has one.
async fn wait_until_published(
    registry: &Arc<RwLock<chariox_relay::server::RelayRegistry>>,
    kernel: &Kernel,
    with_login: bool,
) {
    let realm = &kernel.config.cloud_relay.as_ref().unwrap().realm_id;
    for _ in 0..400 {
        let published = registry
            .read()
            .await
            .daemon_in_realm(realm, &kernel.config.daemon_id)
            .is_some_and(|registration| {
                !with_login || registration.provider_accounts.iter().any(|a| a.copyable)
            });
        if published {
            return;
        }
        sleep(Duration::from_millis(25)).await;
    }
    panic!("{} was not published", kernel.config.daemon_id);
}

async fn check_test_site(person_realm: &'static str) {
    let _relay = relay_client_test_guard().await;
    let _home = RelayTestHome::new();
    let root = PathBuf::from(std::env::var_os("CHARIOX_HOME").unwrap());
    let _restore = Environment(
        ["HOME", "CHARIOX_CLAUDE_BIN", "CHARIOX_LOG_DIR"]
            .map(|name| (name, std::env::var_os(name)))
            .into(),
    );
    let claude = root.join("claude");
    std::fs::write(
        &claude,
        r#"#!/bin/sh
if [ "$1" = --version ]; then echo 2.2.0; exit 0; fi
printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"num_turns":1,"usage":{"output_tokens":7},"result":"OK"}'
"#,
    )
    .unwrap();
    std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::env::set_var("HOME", root.join("native-home"));
    std::env::set_var("CHARIOX_LOG_DIR", root.join("logs"));
    std::env::set_var("CHARIOX_CLAUDE_BIN", &claude);

    let cloud = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api_url = format!("http://{}", cloud.local_addr().unwrap());
    let mut kernels = [
        enrolled(&root, "site-source", "test-site", SITE_REALM, &api_url),
        enrolled(&root, "site-receiver", "test-site", SITE_REALM, &api_url),
        enrolled(&root, "person", "person", person_realm, &api_url),
    ];
    let claims = kernels.iter().map(|kernel| {
        let enrollment = kernel.cloud_relay.as_ref().unwrap();
        let mut claims = claim(kernel);
        claims.user_id = Some(enrollment.user_id.clone());
        claims.realm_id = enrollment.realm_id.clone();
        (kernel.relay_token.clone().unwrap(), claims)
    });
    let relay = RelayServer::with_auth_verifier(
        RelayConfig {
            host: "127.0.0.1".into(),
            port: 0,
            shared_token: None,
        },
        RelayAuthVerifier::ScopedToken(ScopedTokenVerifier::new(claims.collect(), None)),
    );
    let listener = relay.bind_listener().await.unwrap();
    let relay_url = format!("ws://{}", listener.local_addr().unwrap());
    let registry = relay.registry();
    let (stop_relay, stopped_relay) = oneshot::channel();
    let relay_task = tokio::spawn(async move {
        let stopped = async {
            let _ = stopped_relay.await;
        };
        relay.run_listener_until(listener, stopped).await.unwrap();
    });
    let (stop_cloud, stopped_cloud) = watch::channel(false);
    let cloud_task = tokio::spawn(serve_directory(cloud, kernels.to_vec(), stopped_cloud));
    for kernel in &mut kernels {
        kernel.relay_url = Some(relay_url.clone());
    }

    let [source, receiver, person] = kernels;
    let (source, site_login) = Kernel::start(source, Some("Test site")).await;
    let (receiver, _) = Kernel::start(receiver, None).await;
    let (person, person_login) = Kernel::start(person, Some("Person")).await;
    wait_until_published(&registry, &source, true).await;
    wait_until_published(&registry, &receiver, false).await;
    wait_until_published(&registry, &person, true).await;

    // The test kernel is offered its own site's login and nothing of the person's.
    let offers = receiver.offers().await;
    assert_eq!(offers.len(), 1, "{offers:?}");
    assert_eq!(offers[0]["source_kernel_id"], source.config.daemon_id);
    assert_eq!(offers[0]["account_profile"], site_login);
    // Asking for the person's login by its exact name, or sending it from there, changes nothing.
    assert_code(
        receiver.copy_from(&person, &person_login).await,
        "provider_account_copy_profile",
        LOGIN,
    );
    assert_code(
        source_request(
            &person.router,
            serde_json::json!({"CopyProviderAccountToKernel":{
                "provider":"claude", "account_profile":person_login, "operation_id":"to-test-site",
                "target_kernel_id":receiver.config.daemon_id,
                "target_key_thumbprint":receiver.key(), "replace":false
            }}),
        )
        .await,
        "provider_account_copy_unauthorized",
        LOGIN,
    );
    assert!(receiver.logins().is_empty(), "{:?}", receiver.logins());

    // The same site's login arrives and is usable there.
    let copied = receiver.copy_from(&source, &site_login).await.unwrap();
    assert!(!copied.to_string().contains(LOGIN));
    let installed = copied["ProviderAccountCopied"]["receipt"]["account_profile"]
        .as_str()
        .unwrap();
    assert_eq!(receiver.logins(), [installed]);
    assert!(crate::provider::resolve_provider_account_credentials(
        &receiver.config,
        "local",
        "claude",
        installed
    )
    .is_ok());

    // The person in turn sees only the login on their own kernel.
    let seen = person.offers().await;
    assert!(
        seen.iter()
            .all(|offer| offer["source_kernel_id"] == person.config.daemon_id),
        "{seen:?}"
    );
    assert_eq!(person.logins(), [person_login]);

    for kernel in [source, receiver, person] {
        kernel.stop().await;
    }
    let _ = stop_cloud.send(true);
    cloud_task.await.unwrap();
    let _ = stop_relay.send(());
    relay_task.await.unwrap();
}

#[test]
fn row1280_account_copy_stays_within_a_test_site_in_another_realm() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("row1280-other-realm", || check_test_site("person-realm"));
}

/// Ownership alone separates the two here: the person's kernel is in the site's relay realm.
#[test]
fn row1280_account_copy_stays_within_a_test_site_in_the_same_realm() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("row1280-same-realm", || check_test_site(SITE_REALM));
}
