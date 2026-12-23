//! A Vault fill starts at once while a window shows the page: the window's wait for a change must not hold it back.
use super::*;
use crate::test_temp_dir::TestTempDir;

const VALUE: &str = "fixture-value-1552";

/// A quiet page: a viewer's `mirror_next` answers after 10 s, or when the controller is told to end the waits.
const CONTROLLER: &str = r##"set -eu
while IFS= read -r request; do
 id=${request#*:}; id=${id%%,*}
 case "$request" in
  *'"method":"health"'*) result='{"state":"ready","process_id":'$$',"diagnostic_code":null}' ;;
  *'"method":"host.end_waits"'*) printf 'x' >> "$1/ended"; result='{}' ;;
  *'"op":"mirror_next"'*)
   seen=$(cat "$1/ended" 2>/dev/null || true); printf 'x' >> "$1/waiting"
   ( n=0; while test "$(cat "$1/ended" 2>/dev/null || true)" = "$seen" && test "$n" -lt 1000; do sleep 0.01; n=$((n+1)); done
     printf '{"id":%s,"ok":true,"result":{"wire":2,"sequence":2,"encoding":"deflate","packet_bytes":0,"packet_base64":""}}\n' "$id" ) &
   continue ;;
  *'"op":"snapshot"'*) result=$(cat "$1/page.json") ;;
  *'"method":"host.secret"'*) printf 'x' >> "$1/filled"; result='{"inserted":true}' ;;
  *'"method":"shutdown"'*) printf '{"id":%s,"ok":true,"result":{"state":"stopped","process_id":null,"diagnostic_code":null}}\n' "$id"; exit 0 ;;
  *'"method":"host.browser"'*) result='{"generation":1,"tabs":[{"tab_id":"host-tab-fixture","document_id":"document"}]}' ;;
  *) result='{}' ;;
 esac
 printf '{"id":%s,"ok":true,"result":%s}\n' "$id" "$result"
done
"##;

fn page() -> Value {
    json!({"snapshot":{"browser_generation":1,"target_id":"target","document_id":"document","snapshot_revision":1,
        "accessibility_nodes":[{"node_ref":"backend:1","parent_ref":null,"child_refs":[],"role":"textbox","name":"Password",
            "description":"","value":"","ignored":false,"disabled":false,"focused":true}],
        "dom_documents":[{"document_index":0,"url":"http://127.0.0.1/","owner_node_ref":null}],
        "dom_nodes":[{"node_ref":"backend:1","parent_ref":null,"document_index":0,"node_type":1,"node_name":"INPUT","text":"",
            "attributes":{"type":"password"},"bounds":null}]}})
}

fn config(root: &std::path::Path) -> DaemonConfig {
    std::env::set_var("HOME", root.join("home"));
    std::env::set_var("CHARIOX_HOME", root.join("state"));
    let mut config = DaemonConfig::for_tests();
    let vault = root.join("vault/vault.enc");
    std::fs::create_dir_all(vault.parent().unwrap()).unwrap();
    config.user_config.credential_vault.backend =
        crate::config::CredentialVaultBackend::CharioxEncrypted;
    config.user_config.credential_vault.path = vault.display().to_string();
    crate::secret::create_chariox_encrypted_vault_for_test(&vault, "correct horse battery")
        .unwrap();
    crate::secret::unlock_chariox_encrypted_vault(
        &vault,
        "correct horse battery",
        crate::secret::VaultUnlockLease::TtlMinutes(30),
    )
    .unwrap();
    crate::credential::CharioxCredentialRegistry::user()
        .unwrap()
        .upsert(crate::config::UserCredentialConfig {
            id: "login".into(),
            description: None,
            source: crate::config::UserCredentialSourceConfig::Vault {
                key: "login".into(),
            },
            allowed_hosts: vec!["127.0.0.1".into()],
            allowed_uses: vec![crate::config::UserCredentialUse::Browser],
            injection: crate::config::UserCredentialInjectionConfig::Browser,
            metadata: None,
        })
        .unwrap();
    crate::secret::RuntimeSecretService::with_vault_config(
        vec![],
        &config.user_config.credential_vault,
    )
    .unwrap()
    .set_vault_secret("login", VALUE)
    .unwrap();
    config
}

fn waits(root: &std::path::Path) -> usize {
    std::fs::read(root.join("waiting")).map_or(0, |waits| waits.len())
}

/// A window's request for the next change, once it waits in the controller.
async fn window_waits(
    router: &CommandRouter,
    root: &std::path::Path,
) -> tokio::task::JoinHandle<Value> {
    let before = waits(root);
    let waiting = {
        let router = router.clone();
        tokio::spawn(async move {
            human(
                &router,
                serde_json::from_value(
                    json!({"op":"mirror_next","subscription_id":"window","generation":1,"after_sequence":1,"wait_ms":10_000}),
                )
                .unwrap(),
            )
            .await
        })
    };
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while waits(root) == before {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the window's request reaches the controller");
    waiting
}

#[test]
fn a_vault_fill_does_not_wait_for_the_window_that_shows_the_page() {
    let _environment = crate::env_lock::lock();
    run_test(|| {
        Box::pin(async {
            let temp = TestTempDir::new("fill-open-window");
            let root = temp.path().to_path_buf();
            let app = DaemonApp::bootstrap(config(&root)).unwrap();
            let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
            let script = root.join("controller.sh");
            std::fs::write(&script, CONTROLLER).unwrap();
            std::fs::write(root.join("page.json"), page().to_string()).unwrap();
            router.runtime_state().install_quiet_browser_fixture(
                crate::session::DEFAULT_LOCAL_USER_ID,
                &script,
                &root,
            );
            let fill = || {
                human(
                    &router,
                    KernelBrowserCommand::PasteSecret {
                        credential_id: "login".into(),
                        tab_id: "host-tab-fixture".into(),
                        generation: 1,
                    },
                )
            };
            for round in 1..=2 {
                let window = window_waits(&router, &root).await;
                let started = std::time::Instant::now();
                assert_eq!(fill().await["inserted"], true);
                assert!(
                    started.elapsed() < std::time::Duration::from_secs(3),
                    "fill {round} waited {:?} for the window",
                    started.elapsed()
                );
                assert_eq!(std::fs::read(root.join("filled")).unwrap().len(), round);
                let packet = tokio::time::timeout(std::time::Duration::from_secs(3), window)
                    .await
                    .expect("the window's request is answered, not dropped")
                    .unwrap();
                assert_eq!(packet["sequence"], 2);
            }
            // The window goes on waiting for the next change after a fill.
            let window = window_waits(&router, &root).await;
            tokio::time::sleep(std::time::Duration::from_millis(400)).await;
            assert!(!window.is_finished(), "a wait after the fill is not ended");
            window.abort();
            router.runtime_state().shutdown_cleanup().await.unwrap();
        })
    });
}
