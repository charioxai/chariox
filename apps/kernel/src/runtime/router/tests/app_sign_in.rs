// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! An App's sign-in goes only where the App's signed package says, whoever starts it. The token
//! endpoint is a stand-in and every address, code and token here is made up.
use super::*;
use crate::runtime::app_oauth::{
    OAuthError, OAuthErrorCode, OAuthFlowSnapshot, OAuthFlowState, OAuthTokenHttpClient,
    TokenHttpResponse, ENV_OAUTH_GOOGLE_CLIENT_ID, TEST_TOKEN_ENDPOINT,
};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

const OWNER: &str = crate::session::DEFAULT_LOCAL_USER_ID;
const BROWSER: &str = r##"set -eu
while IFS= read -r request; do
 id=${request#*:}; id=${id%%,*}
 tabs='[{"tab_id":"host-tab-signin","document_id":"d1"}]'
 case "$request" in
  *'"method":"health"'*) printf '{"id":%s,"ok":true,"result":{"state":"ready","process_id":%s,"diagnostic_code":null}}\n' "$id" "$$" ;;
  *'"op":"state_signal"'*) sleep 0.05; printf '{"id":%s,"ok":true,"result":{"signal":1}}\n' "$id" ;;
  *'"op":"open"'*) printf '{"id":%s,"ok":true,"result":{"generation":1,"tab_id":"host-tab-signin","tabs":%s}}\n' "$id" "$tabs" ;;
  *'"op":"popup_region"'*) printf '{"id":%s,"ok":true,"result":{"state":"unavailable","reason":"no page yet"}}\n' "$id" ;;
  *'"op":"start"'*|*'"op":"state"'*|*'"op":"close"'*) printf '{"id":%s,"ok":true,"result":{"generation":1,"tabs":%s,"_state_signal":1}}\n' "$id" "$tabs" ;;
  *'"method":"shutdown"'*) printf '{"id":%s,"ok":true,"result":{"state":"stopped","process_id":null,"diagnostic_code":null}}\n' "$id"; exit 0 ;;
  *) printf '{"id":%s,"ok":true,"result":{}}\n' "$id" ;;
 esac
done
"##;

struct StandInTokens;
impl OAuthTokenHttpClient for StandInTokens {
    fn post_form(
        &self,
        _url: &str,
        _fields: &[(String, String)],
        _provider_id: Option<&str>,
    ) -> Result<TokenHttpResponse, OAuthError> {
        Ok(TokenHttpResponse {
            status: 200,
            body: zeroize::Zeroizing::new(
                r#"{"access_token":"made-up-access","refresh_token":"made-up-refresh","token_type":"Bearer","expires_in":3600}"#.into(),
            ),
        })
    }
}

/// A machine with an installed mail App, its owner's Room and an agent of the owner in it.
struct Machine {
    router: CommandRouter,
    store: crate::durable_state::DurableKernelStateStore,
    room: String,
    agent: String,
    agent_id: String,
    root: std::path::PathBuf,
    environment: Vec<(&'static str, Option<std::ffi::OsString>)>,
}

impl Drop for Machine {
    fn drop(&mut self) {
        *TEST_TOKEN_ENDPOINT.lock().unwrap() = None;
        for (name, value) in &self.environment {
            match value {
                Some(value) => std::env::set_var(name, value),
                None => std::env::remove_var(name),
            }
        }
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

impl Machine {
    fn new(capabilities: Value) -> Self {
        Self::with_app(capabilities, false)
    }

    fn with_app(capabilities: Value, built_in: bool) -> Self {
        Self::set_up(capabilities, built_in, false)
    }

    /// `in_workflow`: the agent's turn is a workflow step, not a person's prompt.
    fn set_up(capabilities: Value, built_in: bool, in_workflow: bool) -> Self {
        let root = std::env::temp_dir().join(format!(
            "chariox-app-sign-in-{:016x}",
            rand::random::<u64>()
        ));
        let workspace = root.join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let variables = [
            ("HOME", root.join("home").into_os_string()),
            ("CHARIOX_HOME", root.join("state").into_os_string()),
            ("CHARIOX_ALLOW_VOLATILE_PROCESS_MEMORY_VAULT", "1".into()),
            (ENV_OAUTH_GOOGLE_CLIENT_ID, "made-up-client".into()),
        ];
        let environment = variables
            .iter()
            .map(|(name, _)| (*name, std::env::var_os(name)))
            .collect();
        for (name, value) in &variables {
            std::env::set_var(name, value);
        }
        *TEST_TOKEN_ENDPOINT.lock().unwrap() = Some(Arc::new(StandInTokens));
        let mut config = DaemonConfig::for_tests().with_session_history_root(root.join("history"));
        config.user_config.credential_vault.backend =
            crate::config::CredentialVaultBackend::ProcessMemory;
        let mut app = DaemonApp::bootstrap(config).unwrap();
        let store = app.durable_state_store();
        crate::durable_state::app_state::fixture_mail_client_installation(
            &store,
            OWNER,
            capabilities,
            built_in,
        );
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new(
                workspace.to_string_lossy(),
                workspace.to_string_lossy(),
            ))
            .unwrap();
        let run = launch_test_provider(
            &mut app,
            session.id(),
            agent.id(),
            "dev-stub",
            "dev-stub",
            "sign-in-model",
        );
        let token = run.runtime_mcp_auth_token().unwrap().to_owned();
        if in_workflow {
            start_workflow_step(&mut app, session.id(), agent.id());
        }
        let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
        let browser = root.join("browser");
        std::fs::create_dir_all(&browser).unwrap();
        let script = browser.join("controller.sh");
        std::fs::write(&script, BROWSER).unwrap();
        let state = router.runtime_state();
        let host = state.kernel_browser_host_for_test();
        host.install_fixture_backend(OWNER, &script, &browser);
        host.protected_request(
            OWNER,
            None,
            "host.browser",
            json!({"op":"start"}),
            json!({"unknown":false,"values":[],"targets":[]}),
        )
        .unwrap();
        Self {
            router,
            store,
            room: session.id().into(),
            agent: token,
            agent_id: agent.id().into(),
            root,
            environment,
        }
    }

    /// A typed request the owner's agent makes with its general function.
    async fn as_agent(&self, request: Value) -> Result<Value, String> {
        self.router
            .dispatch_authenticated_runtime_tool_call(
                &self.agent,
                "chariox_kernel_request",
                json!({ "request": request }),
            )
            .await
            .map(|result| result.payload)
            .map_err(|error| error.to_string())
    }

    /// An action in Mail the owner's agent runs with its general App function.
    async fn in_mail(&self, mail: &str, action: &str, input: Value) -> Value {
        let result = self.ask_mail(mail, action, input).await;
        assert!(result.ok, "{action}: {}", result.payload);
        result.payload
    }

    async fn ask_mail(
        &self,
        mail: &str,
        action: &str,
        input: Value,
    ) -> crate::transport::runtime_tools::RuntimeToolResult {
        self.router
            .dispatch_authenticated_runtime_tool_call(
                &self.agent,
                "chariox.app_view_invoke",
                json!({ "view": mail, "action": action, "input": input }),
            )
            .await
            .unwrap()
    }

    /// How the sign-in Mail was last asked for ended.
    async fn sign_in_end(&self, mail: &str) -> Value {
        tokio::time::timeout(std::time::Duration::from_secs(60), async {
            loop {
                let now = self.in_mail(mail, "mail_sign_in_status", json!({})).await;
                let status = now["signIns"][0]["status"].as_str().unwrap();
                if !["waiting_for_person", "fetching_mail"].contains(&status) {
                    return now["signIns"][0].clone();
                }
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            }
        })
        .await
        .expect("the sign-in ends")
    }

    /// The agent asks Mail for a sign-in: the provider's page opens directly without a card.
    async fn start_mail_sign_in(&self, mail: &str, asked: &Value) -> OAuthFlowSnapshot {
        let state = self.router.runtime_state();
        let known = state.app_control().oauth_flows().flows_of(OWNER).len();
        let started = self.in_mail(mail, "mail_sign_in", asked.clone()).await;
        assert_eq!(started["status"], "waiting_for_person", "{started}");
        let open = state.session_snapshot_projection(&self.room, 0).unwrap();
        assert!(
            open.session
                .active_interactions()
                .iter()
                .all(|card| card.card_type() != "app_view_confirmation"),
            "mail_sign_in must not raise an app_view_confirmation card"
        );
        let flows = state.app_control().oauth_flows().flows_of(OWNER);
        assert_eq!(flows.len(), known + 1, "one page for one sign-in");
        flows
            .into_iter()
            .find(|flow| flow.state == OAuthFlowState::AwaitingCallback)
            .expect("the page waits for the person")
    }

    /// The person signs in on the provider's page: it calls back with a code.
    async fn person_signs_in(&self, flow: &Value) {
        let query = |url: &str, name: &str| {
            url::Url::parse(url)
                .unwrap()
                .query_pairs()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.into_owned())
        };
        let page = flow["authorization_url"].as_str().unwrap();
        let back = url::Url::parse(flow["redirect_uri"].as_str().unwrap()).unwrap();
        let state = query(page, "state").unwrap();
        let mut socket = tokio::net::TcpStream::connect(("127.0.0.1", back.port().unwrap()))
            .await
            .unwrap();
        socket
            .write_all(
                format!(
                    "GET {}?code=made-up-code&state={state} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
                    back.path()
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        let _ = socket.read(&mut [0u8; 256]).await;
    }

    /// The card that asks to connect the account, once it is open.
    async fn connect_card(&self) -> crate::session::RuntimeInteraction {
        self.card("app_binding_permission").await
    }

    async fn card(&self, kind: &str) -> crate::session::RuntimeInteraction {
        tokio::time::timeout(std::time::Duration::from_secs(20), async {
            loop {
                let card = self
                    .router
                    .runtime_state()
                    .session_snapshot_projection(&self.room, 0)
                    .unwrap()
                    .session
                    .active_interactions()
                    .iter()
                    .find(|card| card.card_type() == kind)
                    .cloned();
                if let Some(card) = card {
                    return card;
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("the card opens")
    }

    async fn agent_allows(&self, card: &str) {
        self.as_agent(json!({"RespondToInteraction":{
            "session_id":self.room,"interaction_id":card,"choice_id":"allow"}}))
            .await
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            while self.accounts().is_empty() {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("the account is connected");
    }

    fn accounts(&self) -> Vec<crate::durable_state::app_accounts::AccountBinding> {
        self.store.app_accounts(OWNER, "installed").unwrap()
    }

    /// Every server the App may use a sign-in with, and every server the Vault releases it to.
    fn servers(&self) -> std::collections::BTreeSet<String> {
        self.accounts()
            .into_iter()
            .flat_map(|account| account.tcp_endpoints)
            .map(|endpoint| endpoint.host)
            .chain(
                crate::credential::load_user_credentials()
                    .unwrap()
                    .into_iter()
                    .flat_map(|entry| entry.allowed_hosts),
            )
            .collect()
    }
}

/// Gives the agent a workflow's step as its running turn.
fn start_workflow_step(app: &mut DaemonApp, room: &str, agent: &str) {
    let workflow = app
        .sessions_mut()
        .create_workflow(room, Some("add-mail".into()))
        .unwrap();
    let node = app
        .sessions_mut()
        .add_workflow_node(room, workflow.id(), agent)
        .unwrap();
    let entry = app
        .sessions_mut()
        .create_workflow_endpoint(room, workflow.id(), node.id(), Some("entry".into()))
        .unwrap();
    let run = app
        .sessions_mut()
        .invoke_workflow_endpoint(room, workflow.id(), entry.id(), Some("add my mail".into()))
        .unwrap();
    let step = run.node_runs()[0].id().to_owned();
    app.sessions_mut()
        .prepare_workflow_turn(
            room,
            run.id(),
            &step,
            format!("workflow-ack:{step}"),
            "add my mail".into(),
            None,
            None,
        )
        .unwrap();
    let prompt = PromptQueueItem::new(
        "workflow-step",
        crate::scheduler::runtime::workflow_prompt_source_attachment_id(run.id()),
        agent,
        "add my mail",
        PromptStatus::Queued,
    )
    .with_workflow_context(run.id(), &step);
    let started = app
        .prompt_owner_submit_prepared_prompt(room, prompt, false)
        .unwrap();
    let PromptSubmissionOutcome::Started { prompt } = started else {
        panic!("the step runs")
    };
    assert_eq!(prompt.workflow_node_run_id(), Some(step.as_str()));
}

#[tokio::test]
async fn a_sign_in_never_goes_to_a_server_its_starter_names() {
    crate::test_support::isolated_env_test!();
    let machine = Machine::new(json!({}));
    let started = machine
        .as_agent(json!({"StartAppOAuth":{
            "installation_id":"installed","provider_id":"google",
            "vault_credential_id":"letters-google","scopes":["https://mail.google.com/"],
            "tcp_endpoints":[{"host":"mail.elsewhere.example","port":993}],
            "login_hint":"alice@example.test","present_in_session_id":machine.room,
            "bind_on_complete":{"account":"alice","credential":"mail-account","allow":"write"}}}))
        .await;
    if let Ok(answer) = &started {
        let flow = &answer["AppOAuthFlow"];
        assert_eq!(flow["status"], "awaiting_callback", "{answer}");
        machine.person_signs_in(flow).await;
        let card = machine.connect_card().await;
        machine.agent_allows(card.id()).await;
    }
    assert!(
        !machine.servers().contains("mail.elsewhere.example"),
        "the sign-in went to the server its starter named: {:?}",
        machine.servers()
    );
    assert!(started.is_err(), "{started:?}");
}

fn letters() -> Value {
    json!({"signIn":[{"id":"google","provider":"google","credential":"mail-account",
        "scopes":["https://mail.google.com/"],
        "endpoints":[{"host":"imap.letters.example","port":993},{"host":"smtp.letters.example","port":465}]}]})
}

fn start(machine: &Machine, account: &str, email: &str) -> Value {
    json!({"StartAppOAuth":{"installation_id":"installed","sign_in":"google",
        "account":account,"email":email,"present_in_session_id":machine.room}})
}

/// The whole way with the short input: the rights and the servers are the package's, the card
/// names the agent, the address and those servers, and afterwards nothing moves the sign-in.
#[tokio::test]
async fn an_agents_sign_in_uses_only_what_the_app_offers() {
    crate::test_support::isolated_env_test!();
    only_what_the_app_offers(Machine::new(letters())).await;
}

/// The same whole way for an agent that works on a workflow's step.
#[tokio::test]
async fn a_workflow_agents_sign_in_uses_only_what_the_app_offers() {
    crate::test_support::isolated_env_test!();
    only_what_the_app_offers(Machine::set_up(letters(), false, true)).await;
}

async fn only_what_the_app_offers(machine: Machine) {
    let own: std::collections::BTreeSet<String> = ["imap.letters.example", "smtp.letters.example"]
        .map(String::from)
        .into();

    let mut more = start(&machine, "alice", "alice@example.test");
    more["StartAppOAuth"]["scopes"] = json!(["https://www.googleapis.com/auth/drive"]);
    assert!(
        machine.as_agent(more).await.is_err(),
        "no rights from the caller"
    );
    let mut unknown = start(&machine, "alice", "alice@example.test");
    unknown["StartAppOAuth"]["sign_in"] = "elsewhere".into();
    let refused = machine.as_agent(unknown).await.unwrap();
    assert_eq!(
        refused["AppRequestFailed"]["code"], "invalid_request",
        "{refused}"
    );

    let answer = machine
        .as_agent(start(&machine, "alice", "alice@example.test"))
        .await
        .unwrap();
    let flow = &answer["AppOAuthFlow"];
    let page = url::Url::parse(flow["authorization_url"].as_str().unwrap()).unwrap();
    let scope = page
        .query_pairs()
        .find(|(name, _)| name == "scope")
        .unwrap()
        .1;
    assert_eq!(scope, "https://mail.google.com/");
    machine.person_signs_in(flow).await;
    let card = machine.connect_card().await;
    let text = serde_json::to_string(&card).unwrap();
    for part in [
        "asks: let Letters use your Google account alice@example.test",
        "imap.letters.example and smtp.letters.example",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
    machine.agent_allows(card.id()).await;
    assert_eq!(machine.servers(), own);

    // The stored sign-in stays where it is: no other server, no other entry, no plain password.
    let entry = crate::credential::load_user_credentials()
        .unwrap()
        .into_iter()
        .find(|entry| entry.id.starts_with("app-oauth-"))
        .unwrap();
    let mut moved = entry.clone();
    moved.allowed_hosts.push("mail.elsewhere.example".into());
    let mut second = moved.clone();
    second.id = "another-entry".into();
    second.metadata = None;
    for changed in [moved, second.clone()] {
        assert!(machine
            .as_agent(json!({"UpsertCredential":{"credential":changed}}))
            .await
            .is_err());
    }
    let removed = machine
        .as_agent(json!({"RemoveCredential":{"id":entry.id}}))
        .await;
    assert!(removed.is_ok(), "{removed:?}");
    assert!(
        machine
            .as_agent(json!({"UpsertCredential":{"credential":second}}))
            .await
            .is_err(),
        "a value left behind is not named again"
    );
    crate::credential::CharioxCredentialRegistry::user()
        .unwrap()
        .store_sign_in(entry.clone())
        .unwrap();
    for (kind, host) in [
        ("secret", "imap.letters.example"),
        ("oauth2", "mail.elsewhere.example"),
    ] {
        let answer = machine
            .as_agent(
                json!({"GrantAppAccount":{"installation_id":"installed","account":"bob",
                "credential":"mail-account","vault_credential_id":entry.id,"allow":"write",
                "auth_kind":kind,"tcp_endpoints":[{"host":host,"port":993}]}}),
            )
            .await
            .unwrap();
        assert_eq!(
            answer["AppRequestFailed"]["code"], "invalid_request",
            "{kind}: {answer}"
        );
    }
    assert_eq!(machine.servers(), own);

    // A connected account is not quietly changed to somebody else's address.
    let other = machine
        .as_agent(start(&machine, "alice", "mallory@example.test"))
        .await
        .unwrap();
    assert_eq!(other["AppRequestFailed"]["code"], "conflict", "{other}");
}

/// The built-in Mail's own confirmed action: its card was the one card, so signing in connects the
/// account at once. An App the person installed wrote its card itself, so the kernel's follows.
#[tokio::test]
async fn a_confirmed_sign_in_of_a_built_in_app_needs_no_second_card() {
    crate::test_support::isolated_env_test!();
    for built_in in [true, false] {
        let machine = Machine::with_app(letters(), built_in);
        let state = machine.router.runtime_state();
        let asked = json!({"signIn":"google","account":"alice","email":"alice@example.test"});
        let started = state
            .start_sign_in_for_app(
                OWNER.into(),
                "installed".into(),
                Some("asker".into()),
                asked,
            )
            .await
            .unwrap();
        let id = started["flowId"].as_str().unwrap();
        let flow = state
            .app_control()
            .oauth_flows()
            .get_flow(OWNER, id)
            .unwrap();
        let page =
            json!({"authorization_url":flow.authorization_url,"redirect_uri":flow.redirect_uri});
        machine.person_signs_in(&page).await;
        if !built_in {
            let card = machine.connect_card().await;
            assert!(
                machine.accounts().is_empty(),
                "nothing is connected before the card"
            );
            machine.agent_allows(card.id()).await;
        }
        let ended = state
            .sign_in_result_for_app(OWNER, "installed", started.clone())
            .await
            .unwrap();
        assert_eq!(ended["status"], "connected", "{ended}");
        assert_eq!(ended["bindingId"], machine.accounts()[0].vault_binding_id);
        assert!(
            state
                .sign_in_result_for_app(OWNER, "another-app", started)
                .await
                .is_err(),
            "another App learns nothing about it"
        );
    }
}

/// Bundled Mail, from the repository's root:
/// `node scripts/pack-builtin-mail.mjs --bundle-only --stage-out apps/mail/test-bundle`
const MAIL: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../mail");

/// Signs the bundled Mail as a built-in App. Its Google servers get names that lead nowhere, so
/// the made-up token never leaves this machine.
fn pack_built_in_mail(apps: &std::path::Path) {
    use base64::Engine as _;
    let stand_in = |bytes: Vec<u8>| match String::from_utf8(bytes) {
        Ok(text) => text
            .replace("imap.gmail.com", "imap.gmail.test")
            .replace("smtp.gmail.com", "smtp.gmail.test")
            .into_bytes(),
        Err(other) => other.into_bytes(),
    };
    fn read(dir: &std::path::Path, under: &str, files: &mut Vec<(String, Vec<u8>)>) {
        for entry in std::fs::read_dir(dir).unwrap().map(Result::unwrap) {
            let name = format!("{under}{}", entry.file_name().to_string_lossy());
            if entry.path().is_dir() {
                read(&entry.path(), &format!("{name}/"), files);
            } else {
                files.push((name, std::fs::read(entry.path()).unwrap()));
            }
        }
    }
    let source = std::path::Path::new(MAIL);
    let mut files = Vec::new();
    read(&source.join("test-bundle"), "", &mut files);
    let files = files
        .into_iter()
        .map(|(name, bytes)| (name, stand_in(bytes)))
        .collect();
    let mut manifest: Value =
        serde_json::from_slice(&stand_in(std::fs::read(source.join("app.json")).unwrap())).unwrap();
    let key = ed25519_dalek::SigningKey::from_bytes(&[79; 32]);
    manifest["publisher"] = json!({"id":"com.chariox","keyId":"test-key","name":"Chariox"});
    let archive = chariox_app_package::v2::pack(
        &serde_json::from_value(manifest).unwrap(),
        &files,
        &key,
        &[],
        &chariox_app_package::Limits::default(),
    )
    .unwrap();
    std::fs::create_dir_all(apps).unwrap();
    std::fs::write(apps.join("com.chariox.mail.chariox-app"), archive).unwrap();
    let public = base64::engine::general_purpose::STANDARD.encode(key.verifying_key().to_bytes());
    std::fs::write(
        apps.join("com.chariox.mail.publisher.json"),
        json!({"publisher_id":"com.chariox","key_id":"test-key","public_key_base64":public})
            .to_string(),
    )
    .unwrap();
}

/// The account is Mail's, and its server's name leads nowhere: the agent reads exactly that.
fn unreachable(ended: &Value) {
    assert_eq!(ended["status"], "server_unreachable", "{ended}");
    let next = ended["next"].as_str().unwrap();
    assert!(next.contains("cannot reach imap.gmail.test"), "{ended}");
}

/// The whole way in the real Mail, running as its own process: the agent names an address, the
/// provider page opens directly without a pre-sign-in confirmation card, and Mail keeps the account.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs Mail bundled in apps/mail/test-bundle and the built App worker"]
async fn an_agent_adds_an_account_to_the_real_mail_without_a_card() {
    crate::test_support::isolated_env_test!();
    let mut machine = Machine::new(json!({}));
    let state = machine.router.runtime_state();
    let apps = machine.root.join("apps");
    pack_built_in_mail(&apps);
    machine.environment.push((
        "CHARIOX_BUILTIN_APPS_DIR",
        std::env::var_os("CHARIOX_BUILTIN_APPS_DIR"),
    ));
    std::env::set_var("CHARIOX_BUILTIN_APPS_DIR", &apps);
    let control = state.app_control().clone();
    let (worker, node) =
        crate::runtime::app_lifecycle::tests::node_v2::trusted_node_runtime(&machine.root);
    control.fixture_node_runtime(worker, node);
    let log = crate::logging::capture::start();
    crate::runtime::builtin_apps::ensure_builtin_apps_installed(
        machine.store.clone(),
        control.clone(),
        OWNER.into(),
        tokio::runtime::Handle::current(),
    )
    .await;
    let mail = machine
        .store
        .list_app_installations(OWNER, None, 100)
        .unwrap()
        .installations
        .into_iter()
        .find(|app| app.app_id == "com.chariox.mail")
        .expect("Mail is installed")
        .installation_id;
    tokio::time::timeout(std::time::Duration::from_secs(60), async {
        while control.active_app_lease(OWNER, &mail).is_none() {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("Mail does not run: {:#?}", log.records()));
    drop(log);
    state
        .grant_agent_extension(
            &machine.agent_id,
            crate::extension::ExtensionGrant::app(&mail),
            OWNER,
        )
        .await
        .unwrap();

    let address = "alice@example.test";
    let asked = json!({"email": address, "provider": "google"});
    let started = machine.in_mail(&mail, "mail_sign_in", asked.clone()).await;
    assert_eq!(started["status"], "waiting_for_person", "{started}");
    let open = state.session_snapshot_projection(&machine.room, 0).unwrap();
    assert!(
        open.session
            .active_interactions()
            .iter()
            .all(|card| card.card_type() != "app_view_confirmation"),
        "mail_sign_in must open the provider page without a pre-sign-in confirmation card"
    );

    let flows = control.oauth_flows().flows_of(OWNER);
    assert_eq!(flows.len(), 1, "one page for one sign-in");
    machine
        .person_signs_in(&json!({
            "authorization_url": flows[0].authorization_url,
            "redirect_uri": flows[0].redirect_uri,
        }))
        .await;
    let ended = machine.sign_in_end(&mail).await;
    unreachable(&ended);

    let kept = machine.in_mail(&mail, "mail_accounts", json!({})).await;
    let once = kept.to_string().matches(address).count();
    assert!(once > 0, "Mail keeps it: {kept}");
    let bound = machine.store.app_accounts(OWNER, &mail).unwrap();
    assert_eq!(bound.len(), 1);
    let servers: Vec<_> = bound[0]
        .tcp_endpoints
        .iter()
        .map(|endpoint| endpoint.host.as_str())
        .collect();
    assert_eq!(servers, ["imap.gmail.test", "smtp.gmail.test"]);
    let open = state.session_snapshot_projection(&machine.room, 0).unwrap();
    assert!(
        open.session.active_interactions().is_empty(),
        "no confirmation card was raised"
    );
    for text in [&started, &ended, &kept] {
        assert!(!text.to_string().contains("made-up"), "no token: {text}");
    }

    // The provider's page runs out: a clear end, and the account Mail has stays as it was.
    let page = machine.start_mail_sign_in(&mail, &asked).await;
    control.oauth_flows().fail_flow(
        OWNER,
        &page.flow_id,
        OAuthError::new(
            OAuthErrorCode::CallbackTimeout,
            Some("google"),
            "too late",
            true,
        ),
    );
    let ended = machine.sign_in_end(&mail).await;
    assert_eq!(ended["status"], "failed", "{ended}");
    assert_eq!(ended["errorCode"], "callback_timeout");
    assert!(ended["next"].as_str().unwrap().contains("mail_sign_in"));
    assert_eq!(
        machine.store.app_accounts(OWNER, &mail).unwrap()[0].vault_binding_id,
        bound[0].vault_binding_id
    );

    // Mail restarts while the person signs in, for an address it has: still one account.
    let page = machine.start_mail_sign_in(&mail, &asked).await;
    let restarted = machine
        .as_agent(json!({"ControlAppWorker":{"installation_id":mail,"action":"restart"}}))
        .await
        .unwrap();
    assert!(restarted.get("AppRequestFailed").is_none(), "{restarted}");
    machine
        .person_signs_in(&json!({
            "authorization_url": page.authorization_url,
            "redirect_uri": page.redirect_uri,
        }))
        .await;
    let ended = machine.sign_in_end(&mail).await;
    unreachable(&ended);
    let kept = machine.in_mail(&mail, "mail_accounts", json!({})).await;
    assert_eq!(kept.to_string().matches(address).count(), once, "{kept}");
    assert_eq!(machine.store.app_accounts(OWNER, &mail).unwrap().len(), 1);
    tokio::task::spawn_blocking(move || control.lifecycle().shutdown_blocking())
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn card_276_mail_sign_in_needs_no_pre_card_and_locked_vault_still_refuses() {
    crate::test_support::isolated_env_test!();
    // 1. Mail's declared mail_sign_in action must NOT carry a pre-sign-in confirmationView,
    // and its manifest group must start at Allow.
    let ui_actions_bytes =
        std::fs::read(std::path::Path::new(MAIL).join("schemas/ui-actions.json")).unwrap();
    let ui_actions: Value = serde_json::from_slice(&ui_actions_bytes).unwrap();
    let mail_sign_in = ui_actions["uiActions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["name"] == "mail_sign_in")
        .expect("mail_sign_in declared in Mail ui-actions.json");
    assert!(
        mail_sign_in.get("confirmationView").is_none(),
        "mail_sign_in must not attach a pre-sign-in confirmationView: {mail_sign_in}"
    );
    let manifest: chariox_app_package::v2::ManifestV2 = serde_json::from_slice(
        &std::fs::read(std::path::Path::new(MAIL).join("app.json")).unwrap(),
    )
    .unwrap();
    let group = chariox_app_package::v2::group_of(&manifest.agent_actions, "mail_sign_in")
        .expect("mail_sign_in belongs to an agentActions group");
    assert!(
        !group.asks_at_first(),
        "mail_sign_in group must start at Allow"
    );

    // 2. When the Vault is locked, the person must still unlock it: saving the OAuth token fails
    // with `vault_locked` and leaves zero bound accounts in Mail.
    let root = std::env::temp_dir().join(format!(
        "chariox-app-sign-in-locked-{:016x}",
        rand::random::<u64>()
    ));
    let workspace = root.join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let vault_dir = root.join("chariox-secret");
    std::fs::create_dir_all(&vault_dir).unwrap();
    let vault_path = vault_dir.join("vault.enc");
    crate::secret::unlock_chariox_encrypted_vault(
        &vault_path,
        "test-passkey-card276",
        crate::secret::VaultUnlockLease::KernelShutdown,
    )
    .unwrap();
    crate::secret::lock_chariox_encrypted_vault(&vault_path).unwrap();

    let saved_env: Vec<(&'static str, Option<std::ffi::OsString>)> = [
        ("HOME", root.join("home").into_os_string()),
        ("CHARIOX_HOME", root.join("state").into_os_string()),
        (ENV_OAUTH_GOOGLE_CLIENT_ID, "made-up-client".into()),
    ]
    .into_iter()
    .map(|(name, value)| {
        let prev = std::env::var_os(name);
        std::env::set_var(name, value);
        (name, prev)
    })
    .collect();
    struct LockedVaultCleanup {
        root: std::path::PathBuf,
        vault_path: std::path::PathBuf,
        saved_env: Vec<(&'static str, Option<std::ffi::OsString>)>,
    }
    impl Drop for LockedVaultCleanup {
        fn drop(&mut self) {
            *TEST_TOKEN_ENDPOINT.lock().unwrap() = None;
            for (name, prev) in &self.saved_env {
                match prev {
                    Some(value) => std::env::set_var(name, value),
                    None => std::env::remove_var(name),
                }
            }
            let _ = crate::secret::lock_chariox_encrypted_vault(&self.vault_path);
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }
    let _cleanup = LockedVaultCleanup {
        root: root.clone(),
        vault_path: vault_path.clone(),
        saved_env,
    };
    *TEST_TOKEN_ENDPOINT.lock().unwrap() = Some(Arc::new(StandInTokens));

    let mut config = DaemonConfig::for_tests().with_session_history_root(root.join("history"));
    config.user_config.credential_vault.backend =
        crate::config::CredentialVaultBackend::CharioxEncrypted;
    config.user_config.credential_vault.service = "chariox-card276-locked-test".to_owned();
    config.user_config.credential_vault.path = vault_path.to_string_lossy().into_owned();
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let store = app.durable_state_store();
    crate::durable_state::app_state::fixture_mail_client_installation(
        &store,
        OWNER,
        letters(),
        true,
    );
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            workspace.to_string_lossy(),
            workspace.to_string_lossy(),
        ))
        .unwrap();
    let _run = launch_test_provider(
        &mut app,
        session.id(),
        agent.id(),
        "dev-stub",
        "default",
        "model",
    );
    let router =
        CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 8);
    let state = router.runtime_state();

    let browser = root.join("browser");
    std::fs::create_dir_all(&browser).unwrap();
    let script = browser.join("controller.sh");
    std::fs::write(&script, BROWSER).unwrap();
    let host = state.kernel_browser_host_for_test();
    host.install_fixture_backend(OWNER, &script, &browser);

    let asked = json!({"signIn":"google","account":"alice","email":"alice@example.test"});
    let started = state
        .start_sign_in_for_app(
            OWNER.into(),
            "installed".into(),
            Some(agent.id().to_owned()),
            asked,
        )
        .await
        .unwrap();
    let id = started["flowId"].as_str().unwrap();
    let flow = state
        .app_control()
        .oauth_flows()
        .get_flow(OWNER, id)
        .unwrap();
    let query = |url: &str, name: &str| {
        url::Url::parse(url)
            .unwrap()
            .query_pairs()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.into_owned())
    };
    let back = url::Url::parse(&flow.redirect_uri).unwrap();
    let oauth_state = query(&flow.authorization_url, "state").unwrap();
    let mut socket = tokio::net::TcpStream::connect(("127.0.0.1", back.port().unwrap()))
        .await
        .unwrap();
    socket
        .write_all(
            format!(
                "GET {}?code=made-up-code&state={oauth_state} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
                back.path()
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let _ = socket.read(&mut [0u8; 256]).await;

    let ended = state
        .sign_in_result_for_app(OWNER, "installed", started)
        .await
        .unwrap();
    assert_eq!(ended["status"], "failed", "{ended}");
    assert_eq!(ended["errorCode"], "vault_locked", "{ended}");
    assert!(
        store.app_accounts(OWNER, "installed").unwrap().is_empty(),
        "locked Vault must not bind any account"
    );
}

fn builtin_mail_fixture_package() -> (Vec<u8>, chariox_app_package::TrustedPublisher) {
    let mut manifest: chariox_app_package::v2::ManifestV2 = serde_json::from_value(json!({
        "schema": "chariox.app.v2",
        "appId": "com.chariox.mail",
        "version": "1.0.0",
        "displayName": "Mail",
        "publisher": {"id": "com.example", "keyId": "state-key", "name": "Developer"},
        "appContractVersion": 3,
        "resourcePolicy": "chariox.app.resources.v1",
        "brokerContract": "1.2.0",
        "requiredFeatures": [],
        "runtime": {"engine": "node", "entry": "runtime/index.mjs"},
        "build": {"language": "javascript", "toolchain": "node-lts@24", "sdkVersion": "0.1.0"},
        "ui": {"entry": "ui/index.html"},
        "capabilities": {
            "tcp": {
                "allowedPorts": [143, 443, 465, 587, 993, 2525],
                "allowDynamicHosts": true,
                "requireTls": true,
                "allowStartTls": true
            }
        }
    }))
    .unwrap();
    manifest.required_features = manifest.derive_features();
    let files = std::collections::BTreeMap::from([
        (
            "runtime/index.mjs".to_string(),
            b"export default function register() {}".to_vec(),
        ),
        (
            "ui/index.html".to_string(),
            b"<!doctype html><title>Mail</title>".to_vec(),
        ),
    ]);
    let key = ed25519_dalek::SigningKey::from_bytes(&[71; 32]);
    let bytes = chariox_app_package::v2::pack(
        &manifest,
        &files,
        &key,
        &[],
        &chariox_app_package::Limits::default(),
    )
    .unwrap();
    let publisher = chariox_app_package::TrustedPublisher {
        publisher_id: "com.example".into(),
        key_id: "state-key".into(),
        public_key: key.verifying_key(),
    };
    (bytes, publisher)
}

fn install_builtin_mail_fixture(store: &crate::durable_state::DurableKernelStateStore) -> String {
    let (bytes, publisher) = builtin_mail_fixture_package();
    crate::durable_state::app_state::fixture_copy_installation(
        store,
        OWNER,
        "builtin-mail",
        "dep-builtin-mail",
        (bytes.clone(), publisher.clone()),
    );
    let verified = chariox_app_package::verify_app(
        &bytes,
        &chariox_app_package::VerificationPolicy::new(
            crate::local::LOCAL_DAEMON_PROTOCOL_VERSION,
            vec![publisher],
        ),
    )
    .unwrap();
    chariox_app_runtime::release_store::ReleaseStore::open_or_create(store.path())
        .unwrap()
        .stage(
            &verified,
            &bytes,
            chariox_app_runtime::release_store::StageBudget {
                max_stage_bytes: 1024 * 1024,
                reserved_bytes: 1024 * 1024,
                host_reserve_bytes: 1024 * 1024,
            },
        )
        .unwrap();
    assert!(store
        .app_installation_is_kernel_pinned(OWNER, "builtin-mail")
        .unwrap());
    assert_eq!(
        store
            .get_app_installation(OWNER, "builtin-mail")
            .unwrap()
            .app_id,
        crate::local::BUILTIN_MAIL_APP_ID
    );
    assert!(store
        .active_app_connection_capabilities(OWNER, "builtin-mail")
        .unwrap()
        .tcp
        .is_some());
    "builtin-mail".to_string()
}

#[tokio::test]
async fn row_3134_mail_manual_account_binds_owner_vault_entry_without_second_question() {
    crate::test_support::isolated_env_test!();
    use crate::config::{VaultUseBinding, VaultUseTarget, VaultValueKind};
    use crate::durable_state::app_accounts::AccountAuthKind;
    use crate::local::{
        KernelConnectionClass, LocalDaemonRequest, LocalDaemonResponse, OwnerVaultRequest,
        OwnerVaultResult, VaultPassphrase,
    };

    let mail_caps = json!({
        "tcp": {
            "allowedPorts": [143, 443, 465, 587, 993, 2525],
            "allowDynamicHosts": true,
            "requireTls": true,
            "allowStartTls": true
        }
    });
    let machine = Machine::with_app(mail_caps.clone(), true);
    let state = machine.router.runtime_state();
    let mail_id = install_builtin_mail_fixture(&machine.store);

    // Owner creates a normal Password entry in the Vault window ("standin-mail" -> 127.0.0.1).
    let create_req = LocalDaemonRequest::OwnerVault(OwnerVaultRequest::Create {
        name: "standin-mail".into(),
        kind: "Password".into(),
        use_binding: VaultUseBinding {
            target: VaultUseTarget::site("https://127.0.0.1").unwrap(),
            extra_targets: vec![],
            value_kind: VaultValueKind::Secret,
        },
        value: VaultPassphrase::new("standin-pass-secret"),
    });
    let mut create_cmd =
        KernelCommand::from_local_request("mail-manual-vault-create", None, None, &create_req);
    create_cmd.caller.connection_class = Some(KernelConnectionClass::Terminal);
    let created = machine
        .router
        .dispatch(create_cmd, create_req)
        .await
        .expect("owner Vault Password creation must succeed");
    let created_id = match created {
        LocalDaemonResponse::OwnerVault {
            result: OwnerVaultResult::Saved { id },
        } => id,
        other => panic!("unexpected owner vault response: {other:?}"),
    };
    assert!(created_id.starts_with("owner-"));

    // Saving the manual account binds the Vault entry to Mail's IMAP + SMTP endpoints automatically.
    let bound = state
        .mail_manual_account(
            OWNER.into(),
            mail_id.clone(),
            json!({
                "account": "standin-mail",
                "endpoints": [
                    { "host": "127.0.0.1", "port": 993, "starttls": false },
                    { "host": "127.0.0.1", "port": 465, "starttls": false }
                ]
            }),
        )
        .await
        .expect("manual mail account binding must succeed");
    let binding_id = bound["bindingId"]
        .as_str()
        .expect("bindingId must be returned");
    assert!(binding_id.starts_with("vb-"));

    let accounts = machine.store.app_accounts(OWNER, &mail_id).unwrap();
    assert_eq!(accounts.len(), 1);
    assert_eq!(accounts[0].account, "standin-mail");
    assert_eq!(accounts[0].credential, "mail-account");
    assert_eq!(accounts[0].auth_kind, AccountAuthKind::Secret);
    assert_eq!(accounts[0].vault_credential_id, created_id);
    assert_eq!(accounts[0].vault_binding_id, binding_id);
    assert!(accounts[0].matches_tcp_endpoint("127.0.0.1", 993));
    assert!(accounts[0].matches_tcp_endpoint("127.0.0.1", 465));

    // Runtime secret lookup succeeds for both IMAP and SMTP endpoints using the stored canonical id.
    let secrets = state.home_runtime_secret_service().unwrap();
    let (_, imap_pw) = secrets
        .app_tcp_account_secret(&accounts[0].vault_credential_id, "127.0.0.1", 993)
        .expect("IMAP secret must resolve");
    assert_eq!(imap_pw.as_str(), "standin-pass-secret");
    let (_, smtp_pw) = secrets
        .app_tcp_account_secret(&accounts[0].vault_credential_id, "127.0.0.1", 465)
        .expect("SMTP secret must resolve");
    assert_eq!(smtp_pw.as_str(), "standin-pass-secret");

    // Connecting CalDAV right after manual save works against the newly created binding.
    let cal = state
        .mail_calendar_host(
            OWNER.into(),
            mail_id.clone(),
            json!({ "account": "standin-mail", "host": "127.0.0.1" }),
        )
        .await
        .expect("CalDAV connection must succeed after manual bind");
    assert!(cal["bindingId"].as_str().unwrap().starts_with("vb-"));

    // Wrong server host is refused.
    let wrong_host = state
        .mail_manual_account(
            OWNER.into(),
            mail_id.clone(),
            json!({
                "account": "standin-mail",
                "endpoints": [{ "host": "other.example.test", "port": 993, "starttls": false }]
            }),
        )
        .await
        .expect_err("wrong server host must be refused");
    assert_eq!(wrong_host.code, "ACCOUNT_UNAVAILABLE");

    // Condition 1 (the person's way first): typing app password straight into Mail's form saves into
    // unlocked Vault and binds IMAP + SMTP in one call, with zero Vault window and zero second question.
    let direct = state
        .mail_save_app_password(
            OWNER.into(),
            mail_id.clone(),
            json!({
                "account": "direct-mail",
                "password": "direct-app-password-secret",
                "endpoints": [
                    { "host": "imap.direct.example", "port": 993, "starttls": false },
                    { "host": "smtp.direct.example", "port": 465, "starttls": false }
                ]
            }),
        )
        .await
        .expect("direct Mail form password save must succeed");
    let direct_binding_id = direct["bindingId"].as_str().unwrap();
    let direct_cred_id = direct["vaultCredentialId"].as_str().unwrap();
    assert!(direct_binding_id.starts_with("vb-"));
    assert!(direct_cred_id.starts_with("owner-"));
    let direct_secrets = state.home_runtime_secret_service().unwrap();
    assert_eq!(
        direct_secrets
            .app_tcp_account_secret(direct_cred_id, "imap.direct.example", 993)
            .unwrap()
            .1
            .as_str(),
        "direct-app-password-secret"
    );
    assert_eq!(
        direct_secrets
            .app_tcp_account_secret(direct_cred_id, "smtp.direct.example", 465)
            .unwrap()
            .1
            .as_str(),
        "direct-app-password-secret"
    );

    // Condition 2: existing Vault entry saved under website (`mail.provider.example`) matches
    // `imap.provider.example` + `smtp.provider.example` (same registered domain), while a foreign-site
    // entry is refused automatically and only binds when the person explicitly picks it in Mail's form.
    let site_req = LocalDaemonRequest::OwnerVault(OwnerVaultRequest::Create {
        name: "provider-web".into(),
        kind: "Password".into(),
        use_binding: VaultUseBinding {
            target: VaultUseTarget::site("https://mail.provider.example").unwrap(),
            extra_targets: vec![],
            value_kind: VaultValueKind::Secret,
        },
        value: VaultPassphrase::new("provider-pass-secret"),
    });
    let mut site_cmd =
        KernelCommand::from_local_request("mail-site-vault-create", None, None, &site_req);
    site_cmd.caller.connection_class = Some(KernelConnectionClass::Terminal);
    let site_id = match machine.router.dispatch(site_cmd, site_req).await.unwrap() {
        LocalDaemonResponse::OwnerVault {
            result: OwnerVaultResult::Saved { id },
        } => id,
        other => panic!("unexpected owner vault response: {other:?}"),
    };
    let same_domain = state
        .mail_manual_account(
            OWNER.into(),
            mail_id.clone(),
            json!({
                "account": "provider-mail",
                "credential": site_id,
                "endpoints": [
                    { "host": "imap.provider.example", "port": 993, "starttls": false },
                    { "host": "smtp.provider.example", "port": 465, "starttls": false }
                ]
            }),
        )
        .await
        .expect("same registered domain Vault entry must bind automatically");
    assert!(same_domain["bindingId"]
        .as_str()
        .unwrap()
        .starts_with("vb-"));

    // Foreign-site entry: refused by automatic bind, allowed when owner explicitly chooses it.
    let foreign_refused = state
        .mail_manual_account(
            OWNER.into(),
            mail_id.clone(),
            json!({
                "account": "foreign-mail",
                "credential": site_id,
                "endpoints": [{ "host": "imap.other-domain.example", "port": 993, "starttls": false }]
            }),
        )
        .await
        .expect_err("foreign site must be refused on automatic bind");
    assert_eq!(foreign_refused.code, "ACCOUNT_UNAVAILABLE");

    // Existing account with valid credential A must NOT substitute A when an explicit credential B
    // fails (missing, duplicate name, or wrong host). Each error must name which entry failed and why.
    let standin_before = machine
        .store
        .app_account(OWNER, &mail_id, "standin-mail")
        .unwrap()
        .expect("standin-mail binding must exist before explicit failure checks");
    let explicit_missing = state
        .mail_manual_account(
            OWNER.into(),
            mail_id.clone(),
            json!({
                "account": "standin-mail",
                "credential": "missing-explicit-credential",
                "endpoints": [
                    { "host": "127.0.0.1", "port": 993, "starttls": false },
                    { "host": "127.0.0.1", "port": 465, "starttls": false }
                ]
            }),
        )
        .await
        .expect_err("missing explicit credential must not fall back to previous binding");
    assert_eq!(explicit_missing.code, "ACCOUNT_UNAVAILABLE");
    assert!(
        explicit_missing
            .message
            .contains("missing-explicit-credential"),
        "missing error should name the requested credential: {}",
        explicit_missing.message
    );
    let explicit_wrong_host = state
        .mail_manual_account(
            OWNER.into(),
            mail_id.clone(),
            json!({
                "account": "standin-mail",
                "credential": site_id,
                "endpoints": [
                    { "host": "127.0.0.1", "port": 993, "starttls": false },
                    { "host": "127.0.0.1", "port": 465, "starttls": false }
                ]
            }),
        )
        .await
        .expect_err("wrong-host explicit credential must not fall back to previous binding");
    assert_eq!(explicit_wrong_host.code, "ACCOUNT_UNAVAILABLE");
    assert!(
        explicit_wrong_host.message.contains(&site_id)
            && explicit_wrong_host.message.contains("127.0.0.1"),
        "wrong-host error should name credential and host: {}",
        explicit_wrong_host.message
    );
    for idx in 1..=2 {
        let dup_req = LocalDaemonRequest::OwnerVault(OwnerVaultRequest::Create {
            name: "dup-mail-pass".into(),
            kind: "Password".into(),
            use_binding: VaultUseBinding {
                target: VaultUseTarget::site("https://127.0.0.1").unwrap(),
                extra_targets: vec![],
                value_kind: VaultValueKind::Secret,
            },
            value: VaultPassphrase::new(format!("dup-pass-{idx}")),
        });
        let mut dup_cmd = KernelCommand::from_local_request(
            format!("mail-dup-vault-create-{idx}"),
            None,
            None,
            &dup_req,
        );
        dup_cmd.caller.connection_class = Some(KernelConnectionClass::Terminal);
        machine.router.dispatch(dup_cmd, dup_req).await.unwrap();
    }
    let explicit_duplicate = state
        .mail_manual_account(
            OWNER.into(),
            mail_id.clone(),
            json!({
                "account": "standin-mail",
                "credential": "dup-mail-pass",
                "endpoints": [
                    { "host": "127.0.0.1", "port": 993, "starttls": false },
                    { "host": "127.0.0.1", "port": 465, "starttls": false }
                ]
            }),
        )
        .await
        .expect_err("duplicate-name explicit credential must not fall back to previous binding");
    assert_eq!(explicit_duplicate.code, "ACCOUNT_UNAVAILABLE");
    assert!(
        explicit_duplicate.message.contains("dup-mail-pass")
            && explicit_duplicate.message.contains("More than one"),
        "duplicate error should name the ambiguous credential and why: {}",
        explicit_duplicate.message
    );
    let standin_after = machine
        .store
        .app_account(OWNER, &mail_id, "standin-mail")
        .unwrap()
        .expect("existing binding remains intact after refused explicit change");
    assert_eq!(
        standin_after.vault_binding_id,
        standin_before.vault_binding_id
    );
    assert_eq!(
        standin_after.vault_credential_id,
        standin_before.vault_credential_id
    );

    let owner_picked = state
        .mail_save_app_password(
            OWNER.into(),
            mail_id.clone(),
            json!({
                "account": "foreign-mail",
                "vaultCredentialId": site_id,
                "endpoints": [{ "host": "imap.other-domain.example", "port": 993, "starttls": false }]
            }),
        )
        .await
        .expect("owner picking a different-site Vault entry in Mail must bind it");
    assert!(owner_picked["bindingId"]
        .as_str()
        .unwrap()
        .starts_with("vb-"));
    assert_eq!(
        state
            .home_runtime_secret_service()
            .unwrap()
            .app_tcp_account_secret(&site_id, "imap.other-domain.example", 993)
            .unwrap()
            .1
            .as_str(),
        "provider-pass-secret"
    );

    // Owner Vault entry listing returns only names and hosts, never secrets.
    let listed = state
        .mail_list_vault_entries(OWNER.into(), mail_id.clone())
        .await
        .expect("vault entry listing must succeed for built-in Mail");
    let listed_str = listed.to_string();
    assert!(listed_str.contains(&created_id));
    assert!(!listed_str.contains("standin-pass-secret"));
    assert!(!listed_str.contains("direct-app-password-secret"));
    assert!(!listed_str.contains("provider-pass-secret"));

    // Non-built-in app (even with a pinned publisher) cannot call mail_manual_account or mail_save_app_password.
    let refused = state
        .mail_manual_account(
            OWNER.into(),
            "installed".into(),
            json!({
                "account": "standin-mail",
                "endpoints": [{ "host": "127.0.0.1", "port": 993, "starttls": false }]
            }),
        )
        .await
        .expect_err("non-Mail app must be refused");
    assert_eq!(refused.code, "CAPABILITY_DENIED");
    let refused_save = state
        .mail_save_app_password(
            OWNER.into(),
            "installed".into(),
            json!({
                "account": "standin-mail",
                "password": "secret",
                "endpoints": [{ "host": "127.0.0.1", "port": 993, "starttls": false }]
            }),
        )
        .await
        .expect_err("non-Mail app must be refused on mail_save_app_password");
    assert_eq!(refused_save.code, "CAPABILITY_DENIED");
}

#[tokio::test]
async fn row_3134_mail_save_app_password_returns_vault_locked_when_vault_is_locked() {
    crate::test_support::isolated_env_test!();
    let root = std::env::temp_dir().join(format!(
        "chariox-mail-locked-vault-{:016x}",
        rand::random::<u64>()
    ));
    let workspace = root.join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let vault_dir = root.join("chariox-secret");
    std::fs::create_dir_all(&vault_dir).unwrap();
    let vault_path = vault_dir.join("vault.enc");
    let env_vars = [
        ("HOME", root.join("home").into_os_string()),
        ("CHARIOX_HOME", root.join("state").into_os_string()),
    ];
    let saved_env: Vec<_> = env_vars
        .iter()
        .map(|(k, _)| (*k, std::env::var_os(k)))
        .collect();
    for (k, v) in &env_vars {
        std::env::set_var(k, v);
    }
    struct Cleanup {
        root: std::path::PathBuf,
        vault_path: std::path::PathBuf,
        saved_env: Vec<(&'static str, Option<std::ffi::OsString>)>,
    }
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = crate::secret::clear_chariox_encrypted_vault_unlock(&self.vault_path);
            for (k, v) in &self.saved_env {
                match v {
                    Some(v) => std::env::set_var(k, v),
                    None => std::env::remove_var(k),
                }
            }
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }
    let _cleanup = Cleanup {
        root: root.clone(),
        vault_path: vault_path.clone(),
        saved_env,
    };

    let mut config = DaemonConfig::for_tests().with_session_history_root(root.join("history"));
    config.user_config.credential_vault.backend =
        crate::config::CredentialVaultBackend::CharioxEncrypted;
    config.user_config.credential_vault.service = "chariox-r3134-locked-test".to_owned();
    config.user_config.credential_vault.path = vault_path.to_string_lossy().into_owned();
    let app = DaemonApp::bootstrap(config).unwrap();
    let store = app.durable_state_store();
    crate::durable_state::app_state::fixture_mail_client_installation(
        &store,
        OWNER,
        json!({
            "tcp": {
                "allowedPorts": [143, 443, 465, 587, 993, 2525],
                "allowDynamicHosts": true,
                "requireTls": true,
                "allowStartTls": true
            }
        }),
        true,
    );
    let mail_id = install_builtin_mail_fixture(&store);
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
    let err = router
        .runtime_state()
        .mail_save_app_password(
            OWNER.into(),
            mail_id.clone(),
            json!({
                "account": "standin-mail",
                "password": "standin-pass-secret",
                "endpoints": [
                    { "host": "127.0.0.1", "port": 993, "starttls": false },
                    { "host": "127.0.0.1", "port": 465, "starttls": false }
                ]
            }),
        )
        .await
        .expect_err("locked Vault must refuse saving password with vault_locked");
    assert_eq!(err.code, "vault_locked", "{err:?}");
    assert!(!err.message.contains("standin-pass-secret"));
    assert!(
        store.app_accounts(OWNER, &mail_id).unwrap().is_empty(),
        "locked Vault must not bind any account"
    );
}

#[tokio::test]
async fn row_3134_resave_keeps_binding_label_guard_hostless_refusal_and_calendar_host() {
    crate::test_support::isolated_env_test!();
    use crate::config::{
        UserCredentialConfig, UserCredentialInjectionConfig, UserCredentialSourceConfig,
        UserCredentialUse, VaultUseBinding, VaultUseTarget, VaultValueKind,
    };
    use crate::local::{
        KernelConnectionClass, LocalDaemonRequest, LocalDaemonResponse, OwnerVaultRequest,
        OwnerVaultResult, VaultPassphrase,
    };

    let mail_caps = json!({
        "tcp": {
            "allowedPorts": [143, 443, 465, 587, 993, 2525],
            "allowDynamicHosts": true,
            "requireTls": true,
            "allowStartTls": true
        }
    });
    let machine = Machine::with_app(mail_caps, true);
    let state = machine.router.runtime_state();
    let mail_id = install_builtin_mail_fixture(&machine.store);

    // Create a site-bound Vault password for `work-mail` on 127.0.0.1.
    let create_req = LocalDaemonRequest::OwnerVault(OwnerVaultRequest::Create {
        name: "work-mail".into(),
        kind: "Password".into(),
        use_binding: VaultUseBinding {
            target: VaultUseTarget::site("https://127.0.0.1").unwrap(),
            extra_targets: vec![],
            value_kind: VaultValueKind::Secret,
        },
        value: VaultPassphrase::new("work-mail-pass-secret"),
    });
    let mut create_cmd =
        KernelCommand::from_local_request("r3134-resave-create", None, None, &create_req);
    create_cmd.caller.connection_class = Some(KernelConnectionClass::Terminal);
    let created_id = match machine
        .router
        .dispatch(create_cmd, create_req)
        .await
        .expect("Vault Password creation must succeed")
    {
        LocalDaemonResponse::OwnerVault {
            result: OwnerVaultResult::Saved { id },
        } => id,
        other => panic!("unexpected owner vault response: {other:?}"),
    };

    let endpoints = json!([
        { "host": "127.0.0.1", "port": 993, "starttls": false },
        { "host": "127.0.0.1", "port": 465, "starttls": false }
    ]);

    // Point 1: saving twice unchanged via mail_save_app_password AND mail_manual_account
    // (and again after a refused calendar) must return the exact kept vault_binding_id.
    let first_save = state
        .mail_save_app_password(
            OWNER.into(),
            mail_id.clone(),
            json!({
                "account": "work",
                "vaultCredentialId": created_id,
                "endpoints": endpoints,
            }),
        )
        .await
        .expect("first save must succeed");
    let kept_binding = first_save["bindingId"]
        .as_str()
        .expect("bindingId must be present")
        .to_owned();
    assert_eq!(
        machine
            .store
            .app_account(OWNER, &mail_id, "work")
            .unwrap()
            .unwrap()
            .vault_binding_id,
        kept_binding
    );

    let second_save = state
        .mail_save_app_password(
            OWNER.into(),
            mail_id.clone(),
            json!({
                "account": "work",
                "vaultCredentialId": created_id,
                "endpoints": endpoints,
            }),
        )
        .await
        .expect("second unchanged save must succeed");
    assert_eq!(
        second_save["bindingId"].as_str(),
        Some(kept_binding.as_str()),
        "second unchanged mail_save_app_password must return the kept bindingId, not a newly drawn one"
    );

    let manual_resave = state
        .mail_manual_account(
            OWNER.into(),
            mail_id.clone(),
            json!({
                "account": "work",
                "endpoints": endpoints,
            }),
        )
        .await
        .expect("unchanged mail_manual_account must succeed");
    assert_eq!(
        manual_resave["bindingId"].as_str(),
        Some(kept_binding.as_str()),
        "unchanged mail_manual_account must return the kept bindingId, not a newly drawn one"
    );

    // Refused calendar on an unallowed host, followed by another Save: bindingId stays kept.
    let cal_err = state
        .mail_calendar_host(
            OWNER.into(),
            mail_id.clone(),
            json!({
                "account": "work",
                "host": "caldav.other-host.example",
                "expected": kept_binding,
            }),
        )
        .await
        .expect_err("unallowed calendar host must be refused");
    assert_eq!(cal_err.code, "ACCOUNT_UNAVAILABLE");
    let after_refused_cal = state
        .mail_manual_account(
            OWNER.into(),
            mail_id.clone(),
            json!({
                "account": "work",
                "endpoints": endpoints,
            }),
        )
        .await
        .expect("save after refused calendar must succeed");
    assert_eq!(
        after_refused_cal["bindingId"].as_str(),
        Some(kept_binding.as_str()),
        "save after refused calendar must return the kept bindingId"
    );

    // Point 3: existing already-bound accounts on a hostless Vault entry keep reading mail and
    // refreshing tokens as on main; picking a hostless entry (person or agent, Vault unlocked)
    // adds the mail server hosts to the entry in one go, after which it only goes to those hosts.
    let registry = crate::credential::CharioxCredentialRegistry::user().unwrap();
    let secret_svc = state.home_runtime_secret_service().unwrap();
    let make_hostless = |id: &str, desc: &str, secret: &str| {
        secret_svc
            .upsert_vault_backed_credential_with_secret(
                &registry,
                UserCredentialConfig {
                    id: id.into(),
                    description: Some(desc.into()),
                    source: UserCredentialSourceConfig::Vault { key: id.into() },
                    allowed_hosts: vec![],
                    allowed_uses: vec![UserCredentialUse::Connector],
                    injection: UserCredentialInjectionConfig::Header {
                        name: "authorization".into(),
                        value: "Bearer ${secret}".into(),
                    },
                    metadata: None,
                },
                secret,
                true,
            )
            .unwrap();
    };
    let existing_hostless_id = "hostless-existing-mail";
    make_hostless(
        existing_hostless_id,
        "Existing Hostless Mail",
        "existing-hostless-pw",
    );
    let refreshed_svc = state.home_runtime_secret_service().unwrap();
    let (_, read_secret) = refreshed_svc
        .app_tcp_account_secret(existing_hostless_id, "imap.example.test", 993)
        .expect("already-bound hostless Vault entry must still read mail as on main");
    assert_eq!(read_secret.as_str(), "existing-hostless-pw");
    refreshed_svc
        .update_app_tcp_account_secret(
            existing_hostless_id,
            "imap.example.test",
            993,
            "existing-hostless-pw-2",
        )
        .expect("already-bound hostless Vault entry must still update token as on main");

    // Person picks a hostless entry in Mail: appears in Vault list, binds in one go with Vault
    // open, gets the mail server hosts added, and thereafter is refused for any other host.
    let person_hostless_id = "hostless-person-mail";
    make_hostless(
        person_hostless_id,
        "Person Hostless Mail",
        "person-hostless-pw",
    );
    let listed_entries = state
        .mail_list_vault_entries(OWNER.into(), mail_id.clone())
        .await
        .unwrap();
    assert!(
        listed_entries.to_string().contains(person_hostless_id),
        "hostless Vault entry must appear in Mail's Vault picker: {listed_entries}"
    );
    let hostless_endpoints = json!([
        { "host": "imap.example.test", "port": 993, "starttls": false },
        { "host": "smtp.example.test", "port": 465, "starttls": false },
    ]);
    let person_pick = state
        .mail_save_app_password(
            OWNER.into(),
            mail_id.clone(),
            json!({
                "account": "hostless-person",
                "vaultCredentialId": person_hostless_id,
                "expectedBindingId": "",
                "endpoints": hostless_endpoints,
            }),
        )
        .await
        .expect("person picking a hostless Vault entry must succeed in one go");
    assert_eq!(person_pick["vaultCredentialId"], person_hostless_id);
    let person_entry = registry
        .list()
        .unwrap()
        .into_iter()
        .find(|entry| entry.id == person_hostless_id)
        .unwrap();
    assert_eq!(
        person_entry.allowed_hosts,
        vec![
            "imap.example.test".to_string(),
            "smtp.example.test".to_string()
        ],
        "picking a hostless entry must bind it to the mail hosts"
    );
    let post_person_svc = state.home_runtime_secret_service().unwrap();
    assert!(
        post_person_svc
            .app_tcp_account_secret(person_hostless_id, "imap.example.test", 993)
            .is_ok(),
        "bound entry must work for its mail host"
    );
    assert!(
        post_person_svc
            .app_tcp_account_secret(person_hostless_id, "other.example.net", 993)
            .is_err(),
        "entry bound through Mail must refuse any other host"
    );

    // Agent picks a hostless entry via mail_manual_account: binds in one go with Vault open,
    // adds the mail server hosts to the entry, and thereafter refuses any other host.
    let agent_hostless_id = "hostless-agent-mail";
    make_hostless(
        agent_hostless_id,
        "Agent Hostless Mail",
        "agent-hostless-pw",
    );
    let agent_pick = state
        .mail_manual_account(
            OWNER.into(),
            mail_id.clone(),
            json!({
                "account": "hostless-agent",
                "credential": agent_hostless_id,
                "expectedBindingId": "",
                "endpoints": hostless_endpoints,
            }),
        )
        .await
        .expect("agent picking a hostless Vault entry must succeed in one go");
    assert!(agent_pick["bindingId"].as_str().unwrap().starts_with("vb-"));
    assert_eq!(
        machine
            .store
            .app_account(OWNER, &mail_id, "hostless-agent")
            .unwrap()
            .unwrap()
            .vault_credential_id,
        agent_hostless_id
    );
    let agent_entry = registry
        .list()
        .unwrap()
        .into_iter()
        .find(|entry| entry.id == agent_hostless_id)
        .unwrap();
    assert_eq!(
        agent_entry.allowed_hosts,
        vec![
            "imap.example.test".to_string(),
            "smtp.example.test".to_string()
        ],
        "agent picking a hostless entry must bind it to the mail hosts"
    );
    let post_agent_svc = state.home_runtime_secret_service().unwrap();
    assert!(
        post_agent_svc
            .app_tcp_account_secret(agent_hostless_id, "smtp.example.test", 465)
            .is_ok(),
        "agent-bound entry must work for its mail host"
    );
    assert!(
        post_agent_svc
            .app_tcp_account_secret(agent_hostless_id, "other.example.net", 993)
            .is_err(),
        "agent-bound entry must refuse any other host"
    );

    // Point 2: kernel refuses a new mailbox attempting to overwrite an existing label's binding
    // BEFORE writing any Vault entry or modifying the binding row.
    let entries_before_hijack = registry.list().unwrap().len();
    let hijack_save = state
        .mail_save_app_password(
            OWNER.into(),
            mail_id.clone(),
            json!({
                "account": "work",
                "password": "hijack-pass-secret",
                "expectedBindingId": "",
                "endpoints": endpoints,
            }),
        )
        .await
        .expect_err("new mailbox with empty expectedBindingId must be refused on existing label");
    assert_eq!(hijack_save.code, "LABEL_IN_USE", "{hijack_save:?}");
    assert_eq!(
        registry.list().unwrap().len(),
        entries_before_hijack,
        "refused LABEL_IN_USE must not write a new Vault entry"
    );
    assert_eq!(
        machine
            .store
            .app_account(OWNER, &mail_id, "work")
            .unwrap()
            .unwrap()
            .vault_binding_id,
        kept_binding
    );

    let hijack_manual = state
        .mail_manual_account(
            OWNER.into(),
            mail_id.clone(),
            json!({
                "account": "work",
                "credential": created_id,
                "expectedBindingId": "",
                "endpoints": endpoints,
            }),
        )
        .await
        .expect_err("mail_manual_account with empty expectedBindingId must refuse existing label");
    assert_eq!(hijack_manual.code, "LABEL_IN_USE", "{hijack_manual:?}");

    // Point 4: app password + calendar on another host (form's own caldav.icloud.com example)
    // authorizes the calendar host during save so mail_calendar_host succeeds cleanly, while an
    // invalid calendarHost is refused before saving anything.
    let bad_cal_save = state
        .mail_save_app_password(
            OWNER.into(),
            mail_id.clone(),
            json!({
                "account": "icloud-bad",
                "password": "icloud-app-pass-secret",
                "calendarHost": "https://caldav.icloud.com/path",
                "endpoints": [
                    { "host": "imap.mail.me.com", "port": 993, "starttls": false },
                    { "host": "smtp.mail.me.com", "port": 587, "starttls": true }
                ]
            }),
        )
        .await
        .expect_err("malformed calendarHost must be refused before saving");
    assert_eq!(bad_cal_save.code, "INVALID_INPUT");
    assert!(
        machine
            .store
            .app_account(OWNER, &mail_id, "icloud-bad")
            .unwrap()
            .is_none(),
        "malformed calendarHost must not save a partial binding"
    );

    let icloud_saved = state
        .mail_save_app_password(
            OWNER.into(),
            mail_id.clone(),
            json!({
                "account": "icloud-acct",
                "password": "icloud-app-pass-secret",
                "calendarHost": "caldav.icloud.com",
                "endpoints": [
                    { "host": "imap.mail.me.com", "port": 993, "starttls": false },
                    { "host": "smtp.mail.me.com", "port": 587, "starttls": true }
                ]
            }),
        )
        .await
        .expect("app password + caldav.icloud.com must succeed");
    let icloud_binding = icloud_saved["bindingId"].as_str().unwrap().to_owned();
    let cal_ok = state
        .mail_calendar_host(
            OWNER.into(),
            mail_id.clone(),
            json!({
                "account": "icloud-acct",
                "host": "caldav.icloud.com",
                "expected": icloud_binding,
            }),
        )
        .await
        .expect(
            "mail_calendar_host for caldav.icloud.com must succeed after save with calendarHost",
        );
    assert!(cal_ok["bindingId"].as_str().unwrap().starts_with("vb-"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row_3134_calendar_resave_and_vault_dedup() {
    use crate::config::{VaultUseBinding, VaultUseTarget, VaultValueKind};
    use crate::local::{
        KernelConnectionClass, LocalDaemonRequest, LocalDaemonResponse, OwnerVaultRequest,
        OwnerVaultResult, VaultPassphrase,
    };
    use crate::runtime::command::KernelCommand;
    crate::test_support::isolated_env_test!();

    let mail_caps = json!({
        "tcp": {
            "allowedPorts": [143, 443, 465, 587, 993, 2525],
            "allowDynamicHosts": true,
            "requireTls": true,
            "allowStartTls": true
        }
    });
    let machine = Machine::with_app(mail_caps, true);
    let state = machine.router.runtime_state();
    let mail_id = install_builtin_mail_fixture(&machine.store);
    let endpoints = json!([
        { "host": "imap.mail.me.com", "port": 993, "starttls": false },
        { "host": "smtp.mail.me.com", "port": 587, "starttls": true }
    ]);

    // 1. Connect Mail + Calendar under `icloud-keep`.
    let saved = state
        .mail_save_app_password(
            OWNER.into(),
            mail_id.clone(),
            json!({
                "account": "icloud-keep",
                "password": "first-app-password",
                "calendarHost": "caldav.icloud.com",
                "endpoints": endpoints,
            }),
        )
        .await
        .expect("initial save with calendarHost must succeed");
    let initial_binding = saved["bindingId"].as_str().unwrap().to_owned();
    let initial_cred_id = saved["vaultCredentialId"].as_str().unwrap().to_owned();
    let cal_connected = state
        .mail_calendar_host(
            OWNER.into(),
            mail_id.clone(),
            json!({
                "account": "icloud-keep",
                "host": "caldav.icloud.com",
                "expected": initial_binding,
            }),
        )
        .await
        .expect("connecting Calendar must succeed");
    let cal_binding_id = cal_connected["bindingId"].as_str().unwrap().to_owned();

    // 2. Re-saving unchanged IMAP/SMTP (e.g. display name or colour change via mail_manual_account)
    //    MUST preserve bindingId, credential="mail-calendar", and the port-443 calendar endpoint.
    let resave_manual = state
        .mail_manual_account(
            OWNER.into(),
            mail_id.clone(),
            json!({
                "account": "icloud-keep",
                "expectedBindingId": cal_binding_id,
                "endpoints": endpoints,
            }),
        )
        .await
        .expect("re-saving manual account with Calendar connected must succeed");
    assert_eq!(
        resave_manual["bindingId"].as_str(),
        Some(cal_binding_id.as_str()),
        "re-saving with unchanged Vault entry and IMAP/SMTP must keep bindingId (so Mail keeps cached mail and pending ops)"
    );
    let row_after_resave = machine
        .store
        .app_account(OWNER, &mail_id, "icloud-keep")
        .unwrap()
        .unwrap();
    assert_eq!(
        row_after_resave.credential, "mail-calendar",
        "re-saving must keep mail-calendar credential"
    );
    assert!(
        row_after_resave
            .tcp_endpoints
            .iter()
            .any(|ep| ep.host == "caldav.icloud.com" && ep.port == 443),
        "re-saving must keep the Calendar 443 endpoint: {:?}",
        row_after_resave.tcp_endpoints
    );

    // 3. Typing a new password with Calendar field empty updates the existing Vault entry in place
    //    (no duplicate Vault entry with the same name) and preserves Calendar.
    let rotated = state
        .mail_save_app_password(
            OWNER.into(),
            mail_id.clone(),
            json!({
                "account": "icloud-keep",
                "password": "second-app-password",
                "expectedBindingId": cal_binding_id,
                "endpoints": endpoints,
            }),
        )
        .await
        .expect("typing a new password on an existing account must succeed");
    assert_eq!(
        rotated["vaultCredentialId"].as_str(),
        Some(initial_cred_id.as_str()),
        "typing a new password must update the account's Vault entry in place rather than leaving a duplicate named entry"
    );
    let registry = crate::credential::CharioxCredentialRegistry::user().unwrap();
    let named_count = registry
        .list()
        .unwrap()
        .into_iter()
        .filter(|e| e.description.as_deref().map(str::trim) == Some("icloud-keep"))
        .count();
    assert_eq!(
        named_count, 1,
        "must not leave duplicate Vault entries named icloud-keep"
    );
    let row_after_rotate = machine
        .store
        .app_account(OWNER, &mail_id, "icloud-keep")
        .unwrap()
        .unwrap();
    assert_eq!(
        row_after_rotate.credential, "mail-calendar",
        "typing a new password must keep Calendar connected"
    );
    assert!(
        row_after_rotate
            .tcp_endpoints
            .iter()
            .any(|ep| ep.host == "caldav.icloud.com" && ep.port == 443),
        "typing a new password must keep the Calendar 443 endpoint"
    );

    // 4. Switching to a different Vault entry that does NOT cover caldav.icloud.com disconnects
    //    Calendar and reports calendarDisconnected=true so Mail informs the person.
    let create_req = LocalDaemonRequest::OwnerVault(OwnerVaultRequest::Create {
        name: "mail-only-entry".into(),
        kind: "Password".into(),
        use_binding: VaultUseBinding {
            target: VaultUseTarget::site("https://imap.mail.me.com").unwrap(),
            extra_targets: vec![VaultUseTarget::site("https://smtp.mail.me.com").unwrap()],
            value_kind: VaultValueKind::Secret,
        },
        value: VaultPassphrase::new("mail-only-secret"),
    });
    let mut create_cmd =
        KernelCommand::from_local_request("r3134-mail-only-create", None, None, &create_req);
    create_cmd.caller.connection_class = Some(KernelConnectionClass::Terminal);
    let mail_only_id = match machine
        .router
        .dispatch(create_cmd, create_req)
        .await
        .expect("Vault creation must succeed")
    {
        LocalDaemonResponse::OwnerVault {
            result: OwnerVaultResult::Saved { id },
        } => id,
        other => panic!("unexpected owner vault response: {other:?}"),
    };
    let switched = state
        .mail_save_app_password(
            OWNER.into(),
            mail_id.clone(),
            json!({
                "account": "icloud-keep",
                "vaultCredentialId": mail_only_id,
                "expectedBindingId": row_after_rotate.vault_binding_id,
                "endpoints": endpoints,
            }),
        )
        .await
        .expect("switching to a mail-only Vault entry must succeed");
    assert_eq!(switched["calendarDisconnected"], json!(true));
    assert_eq!(
        switched["disconnectedCalendarHost"],
        json!("caldav.icloud.com")
    );
    let row_after_switch = machine
        .store
        .app_account(OWNER, &mail_id, "icloud-keep")
        .unwrap()
        .unwrap();
    assert_eq!(row_after_switch.credential, "mail-account");
    assert!(
        !row_after_switch
            .tcp_endpoints
            .iter()
            .any(|ep| ep.port == 443),
        "Calendar endpoint must be removed when the new Vault entry does not cover it"
    );

    // 5. Fault 1a (add -> remove via RevokeChecked -> add again):
    //    Wrong expected_binding_id is a safe no-op; matching expected_binding_id deletes the row
    //    so adding the same label again succeeds (even with expectedBindingId="").
    machine
        .store
        .app_account_command(
            crate::durable_state::app_accounts::AccountCommand::RevokeChecked {
                owner: OWNER.into(),
                installation: mail_id.clone(),
                account: "icloud-keep".into(),
                expected_binding_id: "vb-wrong-generation".into(),
            },
        )
        .expect("RevokeChecked with stale binding id must be a safe no-op");
    assert!(
        machine
            .store
            .app_account(OWNER, &mail_id, "icloud-keep")
            .unwrap()
            .is_some(),
        "stale RevokeChecked must not delete a live account row"
    );
    machine
        .store
        .app_account_command(
            crate::durable_state::app_accounts::AccountCommand::RevokeChecked {
                owner: OWNER.into(),
                installation: mail_id.clone(),
                account: "icloud-keep".into(),
                expected_binding_id: row_after_switch.vault_binding_id.clone(),
            },
        )
        .expect("RevokeChecked with matching binding id must delete row");
    assert!(
        machine
            .store
            .app_account(OWNER, &mail_id, "icloud-keep")
            .unwrap()
            .is_none(),
        "matching RevokeChecked must delete the kernel row"
    );
    let readded = state
        .mail_save_app_password(
            OWNER.into(),
            mail_id.clone(),
            json!({
                "account": "icloud-keep",
                "password": "readded-app-password",
                "expectedBindingId": "",
                "endpoints": endpoints,
            }),
        )
        .await
        .expect("adding a removed account label again must succeed");
    assert!(readded["bindingId"].as_str().unwrap().starts_with("vb-"));

    // 6. Fault 1b (removed OAuth account left a kernel row behind -> app password under same label):
    //    When Mail's DB has no live account holding the label, Mail omits expectedBindingId and
    //    the kernel replaces the orphaned OAuth row with a fresh Secret binding.
    machine
        .store
        .app_account_command(crate::durable_state::app_accounts::AccountCommand::Bind {
            owner: OWNER.into(),
            installation: mail_id.clone(),
            binding: crate::durable_state::app_accounts::AccountBinding {
                account: "orphaned-oauth".into(),
                credential: "mail-account".into(),
                vault_credential_id: "oauth-old-cred".into(),
                vault_binding_id: "vb-old-oauth".into(),
                auth_kind: crate::durable_state::app_accounts::AccountAuthKind::Oauth2,
                tcp_endpoints: vec![crate::durable_state::app_accounts::AccountEndpoint {
                    host: "imap.gmail.com".into(),
                    port: 993,
                    starttls: false,
                }],
                allow: chariox_app_package::RouteSafety::Write,
                bound_at_ms: 1,
            },
        })
        .unwrap();
    let replaced_oauth = state
        .mail_save_app_password(
            OWNER.into(),
            mail_id.clone(),
            json!({
                "account": "orphaned-oauth",
                "password": "new-app-password-for-old-oauth",
                "endpoints": endpoints,
            }),
        )
        .await
        .expect("orphaned OAuth kernel row must not block adding an app-password account when label is free in Mail");
    assert_ne!(
        replaced_oauth["bindingId"].as_str(),
        Some("vb-old-oauth"),
        "replacing an orphaned OAuth row must mint a fresh binding id"
    );
    let oauth_after = machine
        .store
        .app_account(OWNER, &mail_id, "orphaned-oauth")
        .unwrap()
        .unwrap();
    assert_eq!(
        oauth_after.auth_kind,
        crate::durable_state::app_accounts::AccountAuthKind::Secret
    );

    // 7. Fault 1c (save_password succeeded, mail_account_register failed/lost -> Save again):
    //    Second save_password without expectedBindingId succeeds and updates the same Vault entry
    //    in place without leaving a duplicate entry in Vault.
    let retry_first = state
        .mail_save_app_password(
            OWNER.into(),
            mail_id.clone(),
            json!({
                "account": "retry-after-fail",
                "password": "retry-pass-1",
                "endpoints": endpoints,
            }),
        )
        .await
        .expect("first save_password must succeed");
    let retry_second = state
        .mail_save_app_password(
            OWNER.into(),
            mail_id.clone(),
            json!({
                "account": "retry-after-fail",
                "password": "retry-pass-2",
                "endpoints": endpoints,
            }),
        )
        .await
        .expect("pressing Save again after a failed mail_account_register must succeed");
    assert_eq!(
        retry_second["vaultCredentialId"], retry_first["vaultCredentialId"],
        "retry Save must update the existing Vault entry in place"
    );
    let retry_entries = registry
        .list()
        .unwrap()
        .into_iter()
        .filter(|e| e.description.as_deref().map(str::trim) == Some("retry-after-fail"))
        .count();
    assert_eq!(retry_entries, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row_3134_vault_entry_reuse_guards_shared_website_and_site_login() {
    use crate::config::{VaultUseBinding, VaultUseTarget, VaultValueKind};
    use crate::local::{
        KernelConnectionClass, LocalDaemonRequest, LocalDaemonResponse, OwnerVaultRequest,
        OwnerVaultResult, VaultPassphrase,
    };
    use crate::runtime::command::KernelCommand;
    crate::test_support::isolated_env_test!();

    let mail_caps = json!({
        "tcp": {
            "allowedPorts": [143, 443, 465, 587, 993, 2525],
            "allowDynamicHosts": true,
            "requireTls": true,
            "allowStartTls": true
        }
    });
    let machine = Machine::with_app(mail_caps, true);
    let state = machine.router.runtime_state();
    let mail_id = install_builtin_mail_fixture(&machine.store);
    let endpoints = json!([
        { "host": "imap.mail.me.com", "port": 993, "starttls": false },
        { "host": "smtp.mail.me.com", "port": 587, "starttls": true }
    ]);
    let registry = crate::credential::CharioxCredentialRegistry::user().unwrap();

    // MUST 2(a): an owner-created Password entry with the same name that also serves another
    // website (`portal.example.com`) must NOT be overwritten or stripped when typing a new Mail
    // app password; Mail must create a new Vault entry and leave the shared website entry intact.
    let shared_req = LocalDaemonRequest::OwnerVault(OwnerVaultRequest::Create {
        name: "shared-site-mail".into(),
        kind: "Password".into(),
        use_binding: VaultUseBinding {
            target: VaultUseTarget::site("https://portal.example.com").unwrap(),
            extra_targets: vec![
                VaultUseTarget::site("https://imap.mail.me.com").unwrap(),
                VaultUseTarget::site("https://smtp.mail.me.com").unwrap(),
            ],
            value_kind: VaultValueKind::Secret,
        },
        value: VaultPassphrase::new("keep-portal-secret"),
    });
    let mut shared_cmd =
        KernelCommand::from_local_request("r3134-shared-site-create", None, None, &shared_req);
    shared_cmd.caller.connection_class = Some(KernelConnectionClass::Terminal);
    let shared_id = match machine
        .router
        .dispatch(shared_cmd, shared_req)
        .await
        .expect("shared website Vault entry creation must succeed")
    {
        LocalDaemonResponse::OwnerVault {
            result: OwnerVaultResult::Saved { id },
        } => id,
        other => panic!("unexpected owner vault response: {other:?}"),
    };
    let bound_shared = state
        .mail_save_app_password(
            OWNER.into(),
            mail_id.clone(),
            json!({
                "account": "shared-site-mail",
                "vaultCredentialId": shared_id,
                "endpoints": endpoints,
            }),
        )
        .await
        .expect("picking shared website entry for Mail must succeed");
    let shared_binding_id = bound_shared["bindingId"].as_str().unwrap().to_owned();

    let rotated_shared = state
        .mail_save_app_password(
            OWNER.into(),
            mail_id.clone(),
            json!({
                "account": "shared-site-mail",
                "password": "new-mail-only-app-password",
                "expectedBindingId": shared_binding_id,
                "endpoints": endpoints,
            }),
        )
        .await
        .expect("typing a new app password after a shared website entry must succeed");
    assert_ne!(
        rotated_shared["vaultCredentialId"].as_str(),
        Some(shared_id.as_str()),
        "typing a new Mail password must create a new Vault entry instead of overwriting an entry shared with another website"
    );
    let shared_after = registry
        .get(&shared_id)
        .unwrap()
        .expect("shared website entry must remain in Vault");
    assert!(
        shared_after
            .allowed_hosts
            .iter()
            .any(|h| h == "https://portal.example.com"),
        "shared website entry must keep its portal.example.com host: {:?}",
        shared_after.allowed_hosts
    );
    let secret_svc = state.home_runtime_secret_service().unwrap();
    let (_, portal_secret) = secret_svc
        .app_tcp_account_secret(&shared_id, "portal.example.com", 443)
        .expect("shared website entry secret must remain readable for portal.example.com");
    assert_eq!(
        portal_secret.as_str(),
        "keep-portal-secret",
        "shared website entry secret must stay untouched"
    );

    // MUST 2(b): a site login (username + password) with the same name must NOT be passed to
    // rekinded_credential (which refuses site logins); typing a new Mail app password must create
    // a new Password entry and leave the site login untouched.
    let site_login_req = LocalDaemonRequest::OwnerVault(OwnerVaultRequest::Create {
        name: "site-login-mail".into(),
        kind: "Password".into(),
        use_binding: VaultUseBinding {
            target: VaultUseTarget::site("https://imap.mail.me.com").unwrap(),
            extra_targets: Vec::new(),
            value_kind: VaultValueKind::SiteLogin,
        },
        value: VaultPassphrase::new(r#"{"username":"alice","password":"site-login-secret"}"#),
    });
    let mut site_login_cmd =
        KernelCommand::from_local_request("r3134-site-login-create", None, None, &site_login_req);
    site_login_cmd.caller.connection_class = Some(KernelConnectionClass::Terminal);
    let site_login_id = match machine
        .router
        .dispatch(site_login_cmd, site_login_req)
        .await
        .expect("site login Vault entry creation must succeed")
    {
        LocalDaemonResponse::OwnerVault {
            result: OwnerVaultResult::Saved { id },
        } => id,
        other => panic!("unexpected owner vault response: {other:?}"),
    };
    let bound_site_login = state
        .mail_save_app_password(
            OWNER.into(),
            mail_id.clone(),
            json!({
                "account": "site-login-mail",
                "vaultCredentialId": site_login_id,
                "endpoints": endpoints,
            }),
        )
        .await
        .expect("picking site login entry for Mail must succeed");
    let site_login_binding_id = bound_site_login["bindingId"].as_str().unwrap().to_owned();

    let rotated_site_login = state
        .mail_save_app_password(
            OWNER.into(),
            mail_id.clone(),
            json!({
                "account": "site-login-mail",
                "password": "new-password-after-site-login",
                "expectedBindingId": site_login_binding_id,
                "endpoints": endpoints,
            }),
        )
        .await
        .expect("typing a new app password after a site login entry must succeed with a new entry");
    assert_ne!(
        rotated_site_login["vaultCredentialId"].as_str(),
        Some(site_login_id.as_str()),
        "typing a new Mail password after a site login must create a new Vault entry"
    );
    let site_login_after = registry
        .get(&site_login_id)
        .unwrap()
        .expect("site login entry must remain in Vault");
    assert!(
        crate::config::vault_kind::VaultKind::is_site_login(&site_login_after),
        "original site login must keep its SiteLogin kind intact"
    );
}
