use super::*;
use crate::local::LocalDaemonResponse;
use crate::skill::v2::{SkillsV2Request, SkillsV2Response};

fn executable(path: &std::path::Path, script: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(path, script).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// A Project whose host owner has `release-notes` in the Claude account, with Claude
/// installed and Codex and OpenCode not, and one Room whose agent never started.
struct Installed {
    _worktree: crate::test_support::TestWorktree,
    state: KernelRuntimeState,
    runtime: tokio::runtime::Runtime,
    session_id: String,
    agent_id: String,
    project_id: String,
}

const OWNER: &str = crate::session::DEFAULT_LOCAL_USER_ID;

impl Installed {
    fn new(agent_provider: &str) -> Self {
        let worktree = crate::test_support::TestWorktree::new("installed-skills");
        let home = worktree.path().join("home");
        std::fs::create_dir_all(home.join(".claude/skills/release-notes")).unwrap();
        std::fs::write(
            home.join(".claude/skills/release-notes/SKILL.md"),
            "---\nname: release-notes\ndescription: Write release notes\n---\nList the changes.\n",
        )
        .unwrap();
        let claude = worktree.path().join("fake-claude");
        executable(&claude, "#!/bin/sh\necho '2.1.0 (Claude Code)'\n");
        std::env::set_var("HOME", &home);
        std::env::set_var("CHARIOX_CLAUDE_BIN", &claude);
        // Codex and OpenCode are not installed on this machine.
        std::env::set_var("CHARIOX_CODEX_BIN", worktree.path().join("no-codex"));
        std::env::set_var("CHARIOX_OPENCODE_BIN", worktree.path().join("no-opencode"));

        let mut app = crate::DaemonApp::bootstrap(crate::DaemonConfig::for_tests()).unwrap();
        let mut request = worktree.session_request();
        request.agent_defaults = Some(crate::session::SessionAgentDefaults {
            provider: agent_provider.into(),
            ..Default::default()
        });
        let (session, agent) = app.create_session(request).unwrap();
        let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
            Arc::new(tokio::sync::Mutex::new(app)),
            1,
        );
        Self {
            _worktree: worktree,
            state: router.runtime_state(),
            runtime: tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .unwrap(),
            session_id: session.id().to_string(),
            agent_id: agent.id().to_string(),
            project_id: session.project_id().to_string(),
        }
    }

    fn request(
        &self,
        request: SkillsV2Request,
        user: &str,
    ) -> Result<SkillsV2Response, DaemonError> {
        match self.runtime.block_on(
            self.state
                .execute_skills_catalog_request(request, user.into()),
        )? {
            LocalDaemonResponse::SkillsV2 { result } => Ok(result),
            other => panic!("a Skills request answers Skills: {other:?}"),
        }
    }

    fn catalog(
        &self,
        agent_id: Option<&str>,
        user: &str,
    ) -> (
        Vec<NativeSkillEntry>,
        Vec<crate::skill::v2::SkillProjection>,
    ) {
        let catalog = self.request(
            SkillsV2Request::Catalog {
                project_id: Some(self.project_id.clone()),
                agent_id: agent_id.map(Into::into),
            },
            user,
        );
        let Ok(SkillsV2Response::Catalog { native, skills, .. }) = catalog else {
            panic!("the catalog request answers a catalog: {catalog:?}");
        };
        (native, skills)
    }

    fn details(&self, selection: &SkillSelection, user: &str) -> Result<String, DaemonError> {
        match self.request(
            SkillsV2Request::NativeDetails {
                agent_id: None,
                selection: selection.clone(),
            },
            user,
        )? {
            SkillsV2Response::NativeDetails { details } => Ok(details.body.unwrap_or_default()),
            other => panic!("Details answers the provider skill: {other:?}"),
        }
    }

    fn install_chariox_skill(&self, skill_md: &str) {
        use crate::skill::v2::{
            SkillCatalogAction, SkillCatalogMutation, SkillCollisionAction, SkillInstallSource,
            SkillScope,
        };
        let service = self.state.skills_catalog_service().unwrap();
        let mutation = SkillCatalogMutation {
            scope: SkillScope::Chariox,
            expected_revision: service.storage.snapshot().unwrap().revision,
            actions: vec![SkillCatalogAction::Install {
                source: SkillInstallSource::Content {
                    skill_md: skill_md.into(),
                },
                collision: SkillCollisionAction::Reject,
                package_id: None,
            }],
        };
        let prepared = service.prepare(&mutation).unwrap();
        service.publish_authorized(&mutation, &prepared).unwrap();
    }
}

fn listed(native: &[NativeSkillEntry]) -> Vec<(String, String, String)> {
    native
        .iter()
        .map(|entry| match &entry.selection {
            SkillSelection::Native {
                name,
                provider,
                execution_id,
                ..
            } => (name.clone(), provider.clone(), execution_id.clone()),
            other => panic!("a provider entry is a native selection: {other:?}"),
        })
        .collect()
}

/// A Project no provider ever ran in lists the skills of an installed provider: the
/// Catalog with no focused agent carries them, and Details reads one with no agent.
#[test]
fn a_project_lists_an_installed_providers_skills_with_no_run() {
    crate::test_support::isolated_env_test!();
    let project = Installed::new("default");
    let (native, _) = project.catalog(None, OWNER);
    let daemon_id = project.state.owned.config_projection.snapshot().daemon_id;
    assert_eq!(
        listed(&native),
        [(
            "release-notes".to_string(),
            "claude".to_string(),
            installed_execution_id("claude", &daemon_id, &project.project_id),
        )]
    );
    assert!(project
        .details(&native[0].selection, OWNER)
        .unwrap()
        .contains("List the changes."));
}

/// The host's own provider accounts are the owner's: a Room member with no account of
/// their own on this kernel sees none of their skills, in the list or in Details.
#[test]
fn a_room_member_does_not_see_the_owners_account_skills() {
    crate::test_support::isolated_env_test!();
    let project = Installed::new("default");
    let mut room = project
        .state
        .owned
        .session_store
        .get_session(&project.session_id)
        .unwrap();
    room.add_member(
        "guest",
        Some(OWNER.into()),
        crate::session::CollaborationLevel::Full,
    );
    project
        .state
        .owned
        .session_store
        .write()
        .restore_session(room);
    let (owner_native, _) = project.catalog(None, OWNER);
    assert_eq!(owner_native.len(), 1, "the owner sees the account skill");

    let (guest_native, _) = project.catalog(None, "guest");
    assert!(guest_native.is_empty(), "{:?}", listed(&guest_native));
    let refused = project
        .details(&owner_native[0].selection, "guest")
        .unwrap_err();
    assert!(!refused.to_string().contains("List the changes."));
}

/// A focused agent whose provider has not started yet has no run to list its skills,
/// so its installed provider lists them.
#[test]
fn a_focused_agent_that_never_started_lists_its_installed_providers_skills() {
    crate::test_support::isolated_env_test!();
    let project = Installed::new("claude");
    let (native, _) = project.catalog(Some(&project.agent_id), OWNER);
    assert_eq!(
        listed(&native)
            .into_iter()
            .map(|(name, provider, _)| (name, provider))
            .collect::<Vec<_>>(),
        [("release-notes".to_string(), "claude".to_string())]
    );
}

/// An installed provider's listing is shown, but only the focused run decides how a
/// Chariox skill reaches the turn: a same-named account skill does not take it over.
#[test]
fn an_installed_providers_skill_does_not_change_how_a_chariox_skill_is_delivered() {
    crate::test_support::isolated_env_test!();
    let project = Installed::new("default");
    project.install_chariox_skill(
        "---\nname: release-notes\ndescription: Write release notes\n---\nList the changes.\n",
    );
    let (native, skills) = project.catalog(None, OWNER);
    assert_eq!(
        native.len(),
        1,
        "the Providers tab still lists the account skill"
    );
    let row = skills
        .iter()
        .find(|row| row.skill.name == "release-notes")
        .unwrap();
    assert_eq!(row.delivery, crate::skill::v2::SkillDelivery::Chariox);
    assert_eq!(row.also_in_provider, None);
}

#[test]
fn an_installed_execution_id_names_its_provider_kernel_and_project() {
    let id = installed_execution_id("opencode", "kernel-1", "project:with:colons");
    let parsed = parse_installed_execution_id(&id, "kernel-1")
        .unwrap()
        .unwrap();
    assert_eq!(
        (parsed.provider, parsed.project_id.as_str()),
        ("opencode", "project:with:colons")
    );
    assert!(parse_installed_execution_id(&id, "kernel-2")
        .unwrap()
        .is_err());
    assert!(
        parse_installed_execution_id("installed:gemini:kernel-1:p", "kernel-1")
            .unwrap()
            .is_err()
    );
    assert!(parse_installed_execution_id("kernel-1:run-1", "kernel-1").is_none());
}

#[test]
fn row413_native_details_batch_matches_per_skill_and_paginates_with_stale_cursor_rejection() {
    crate::test_support::isolated_env_test!();
    let project = Installed::new("default");
    let home = project._worktree.path().join("home");
    for idx in 0..5 {
        let dir = home.join(format!(".claude/skills/audit-skill-{idx:02}"));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("SKILL.md"),
            format!(
                "---\nname: audit-skill-{idx:02}\ndescription: Audit skill {idx}\n---\nBody for skill {idx}.\n"
            ),
        )
        .unwrap();
        std::fs::write(dir.join("helper.txt"), format!("helper-{idx}")).unwrap();
    }

    let (catalog_native, _) = project.catalog(None, OWNER);
    assert_eq!(catalog_native.len(), 6); // release-notes + 5 audit skills

    let expected: Vec<crate::skill::v2::NativeSkillDetails> = catalog_native
        .iter()
        .map(|entry| {
            match project
                .request(
                    SkillsV2Request::NativeDetails {
                        agent_id: None,
                        selection: entry.selection.clone(),
                    },
                    OWNER,
                )
                .unwrap()
            {
                SkillsV2Response::NativeDetails { details } => details,
                other => panic!("expected NativeDetails: {other:?}"),
            }
        })
        .collect();

    // 1. Single unpaged batch returns every skill of the Project identically.
    let SkillsV2Response::NativeDetailsBatch {
        details: all_batch,
        next_cursor,
        ..
    } = project
        .request(
            SkillsV2Request::NativeDetailsBatch {
                project_id: Some(project.project_id.clone()),
                agent_id: None,
                cursor: None,
                limit: None,
            },
            OWNER,
        )
        .unwrap()
    else {
        panic!("expected NativeDetailsBatch");
    };
    assert_eq!(next_cursor, None);
    assert_eq!(all_batch, expected);

    // 2. Paged batch (limit = 2) reassembles the exact same ordered results.
    let mut paged = Vec::new();
    let mut cursor = None;
    let mut pages = 0;
    let mut saved_mid_cursor = None;
    loop {
        let SkillsV2Response::NativeDetailsBatch {
            details,
            next_cursor,
            ..
        } = project
            .request(
                SkillsV2Request::NativeDetailsBatch {
                    project_id: Some(project.project_id.clone()),
                    agent_id: None,
                    cursor: cursor.clone(),
                    limit: Some(2),
                },
                OWNER,
            )
            .unwrap()
        else {
            panic!("expected NativeDetailsBatch");
        };
        pages += 1;
        paged.extend(details);
        if pages == 1 {
            saved_mid_cursor = next_cursor.clone();
        }
        match next_cursor {
            Some(next) => cursor = Some(next),
            None => break,
        }
    }
    assert_eq!(pages, 3);
    assert_eq!(paged, expected);

    // 3. Invalid cursor syntax fails cleanly.
    assert!(project
        .request(
            SkillsV2Request::NativeDetailsBatch {
                project_id: Some(project.project_id.clone()),
                agent_id: None,
                cursor: Some("not-a-cursor".into()),
                limit: Some(2),
            },
            OWNER,
        )
        .is_err());

    // 4. Changing a skill on disk invalidates the previous cursor cleanly.
    std::fs::write(
        home.join(".claude/skills/audit-skill-00/SKILL.md"),
        "---\nname: audit-skill-00\ndescription: Audit skill 0 updated\n---\nUpdated body.\n",
    )
    .unwrap();
    let err = project
        .request(
            SkillsV2Request::NativeDetailsBatch {
                project_id: Some(project.project_id.clone()),
                agent_id: None,
                cursor: saved_mid_cursor,
                limit: Some(2),
            },
            OWNER,
        )
        .unwrap_err();
    assert!(
        err.to_string().contains("changed"),
        "expected stale cursor error, got: {err}"
    );
}

#[test]
fn row413_native_details_batch_preserves_owner_boundary_and_isolates_corrupt_skill() {
    crate::test_support::isolated_env_test!();
    let project = Installed::new("default");
    let home = project._worktree.path().join("home");
    let bad_dir = home.join(".claude/skills/broken-frontmatter");
    std::fs::create_dir_all(&bad_dir).unwrap();
    // Invalid YAML frontmatter (unterminated) so discovery or frontmatter parsing records an issue.
    std::fs::write(
        bad_dir.join("SKILL.md"),
        "---\nname: broken-frontmatter\ndescription: Broken\nno-closing-fence\n",
    )
    .unwrap();

    // Owner still receives the valid `release-notes` skill even if another skill is broken.
    let SkillsV2Response::NativeDetailsBatch {
        details,
        next_cursor,
        ..
    } = project
        .request(
            SkillsV2Request::NativeDetailsBatch {
                project_id: Some(project.project_id.clone()),
                agent_id: None,
                cursor: None,
                limit: None,
            },
            OWNER,
        )
        .unwrap()
    else {
        panic!("expected NativeDetailsBatch");
    };
    assert_eq!(next_cursor, None);
    let valid = details
        .iter()
        .find(|d| matches!(&d.entry.selection, SkillSelection::Native { name, .. } if name == "release-notes"))
        .expect("valid release-notes skill must still be returned");
    assert_eq!(
        valid.body.as_deref(),
        Some(
            "---\nname: release-notes\ndescription: Write release notes\n---\nList the changes.\n"
        )
    );
    assert!(valid.unavailable_reason.is_none());

    // Non-member is refused; a Room/Project member sees zero host-owner account skills.
    let outsider_err = project
        .request(
            SkillsV2Request::NativeDetailsBatch {
                project_id: Some(project.project_id.clone()),
                agent_id: None,
                cursor: None,
                limit: None,
            },
            "outsider",
        )
        .unwrap_err();
    assert!(
        outsider_err
            .to_string()
            .contains("Project skills require membership in that Project"),
        "unexpected error: {outsider_err}"
    );

    let mut room = project
        .state
        .owned
        .session_store
        .get_session(&project.session_id)
        .unwrap();
    room.add_member(
        "guest",
        Some(OWNER.into()),
        crate::session::CollaborationLevel::Full,
    );
    project
        .state
        .owned
        .session_store
        .write()
        .restore_session(room);
    let SkillsV2Response::NativeDetailsBatch {
        details: member_details,
        next_cursor: member_cursor,
        ..
    } = project
        .request(
            SkillsV2Request::NativeDetailsBatch {
                project_id: Some(project.project_id.clone()),
                agent_id: None,
                cursor: None,
                limit: None,
            },
            "guest",
        )
        .unwrap()
    else {
        panic!("expected NativeDetailsBatch for room member");
    };
    assert!(member_details.is_empty());
    assert_eq!(member_cursor, None);
}

/// Row 1362: once OpenCode's model catalog and installed skills are cached, subsequent
/// catalog loads and Skills refreshes after the helper daemon shuts down must hit the cache
/// with zero `opencode serve` spawns, while an on-disk skill edit invalidates and re-queries.
#[test]
fn opencode_catalog_and_installed_skills_hit_cache_without_cold_spawning_serve() {
    crate::test_support::isolated_env_test!();
    let worktree = crate::test_support::TestWorktree::new("opencode-cache-e2e");
    let home = worktree.path().join("home");
    let skill_dir = home.join(".config/opencode/skills/opencode-helper");
    let skill_file = skill_dir.join("SKILL.md");
    std::fs::create_dir_all(&skill_dir).unwrap();
    std::fs::create_dir_all(home.join(".local/share/opencode")).unwrap();
    std::fs::write(
        &skill_file,
        "---\nname: opencode-helper\ndescription: OpenCode helper\n---\nVersion one instructions.\n",
    )
    .unwrap();
    // Place spawn log under writable XDG_DATA_HOME (outside auth.json) so bwrap isolation can append.
    let spawn_log = home.join(".local/share/opencode/spawns.log");
    let fake_opencode = worktree.path().join("fake-opencode");
    let server_script = format!(
        r#"#!/usr/bin/env python3
import http.server, json, os, sys

args = sys.argv[1:]
if "--version" in args:
    print("opencode v2.6.7")
    sys.exit(0)
if args[:1] == ["auth"]:
    print("[]")
    sys.exit(0)
host = "127.0.0.1"
port = 0
for i, arg in enumerate(args):
    if arg == "--hostname" and i + 1 < len(args):
        host = args[i + 1]
    elif arg == "--port" and i + 1 < len(args):
        port = int(args[i + 1])

with open({spawn_log:?}, "a", encoding="utf-8") as log:
    log.write("spawn\n")

skill_path = {skill_path:?}

class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, format, *args):
        pass
    def send_json(self, obj):
        body = json.dumps(obj).encode("utf-8")
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)
    def do_GET(self):
        path = self.path.split("?", 1)[0]
        if path == "/api/info":
            self.send_json({{"version": "2.6.7", "pid": 1}})
        elif path == "/api/skill":
            raw = open(skill_path, "r", encoding="utf-8").read()
            body = raw.split("\n---\n", 1)[1] if "\n---\n" in raw else raw
            self.send_json({{"data": [{{
                "id": "opencode-helper",
                "name": "opencode-helper",
                "description": "OpenCode helper",
                "path": skill_path,
                "content": body.strip(),
            }}]}})
        elif path == "/api/agent":
            self.send_json({{"data": [{{"id": "build", "mode": "primary", "permissions": []}}]}})
        elif path == "/api/session/active":
            self.send_json({{"data": {{}}}})
        elif path == "/api/config":
            self.send_json([])
        elif path == "/api/provider":
            self.send_json({{"data": [{{"id": "opencode", "name": "OpenCode"}}, {{"id": "chariox-model-list-end"}}]}})
        elif path == "/api/model/default":
            self.send_json({{"data": {{"id": "free-model", "providerID": "opencode"}}}})
        elif path == "/api/model":
            self.send_json({{"data": [{{"id": "free-model", "providerID": "opencode", "name": "Free Model",
                "status": "active", "enabled": True, "variants": []}}]}})
        else:
            self.send_response(404)
            self.end_headers()

server = http.server.HTTPServer((host, port), Handler)
print(f"server listening on http://{{host}}:{{server.server_port}}", flush=True)
server.serve_forever()
"#,
        spawn_log = spawn_log.display().to_string(),
        skill_path = skill_file.display().to_string(),
    );
    executable(&fake_opencode, &server_script);

    std::env::set_var("HOME", &home);
    std::env::set_var("XDG_CONFIG_HOME", home.join(".config"));
    std::env::set_var("XDG_DATA_HOME", home.join(".local/share"));
    std::env::set_var("XDG_CACHE_HOME", home.join(".cache"));
    std::env::set_var("CHARIOX_OPENCODE_BIN", &fake_opencode);
    std::env::set_var("CHARIOX_CLAUDE_BIN", worktree.path().join("no-claude"));
    std::env::set_var("CHARIOX_CODEX_BIN", worktree.path().join("no-codex"));
    std::env::set_var(
        "CHARIOX_ANTIGRAVITY_BIN",
        worktree.path().join("no-antigravity"),
    );

    let spawn_count = || {
        std::fs::read_to_string(&spawn_log)
            .map(|text| text.lines().count())
            .unwrap_or(0)
    };

    let mut app = crate::DaemonApp::bootstrap(crate::DaemonConfig::for_tests()).unwrap();
    let mut request = worktree.session_request();
    request.agent_defaults = Some(crate::session::SessionAgentDefaults {
        provider: "claude".into(),
        ..Default::default()
    });
    let (session, agent) = app.create_session(request).unwrap();
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
        Arc::new(tokio::sync::Mutex::new(app)),
        1,
    );
    let state = router.runtime_state();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let installed = Installed {
        _worktree: worktree,
        state,
        runtime,
        session_id: session.id().to_string(),
        agent_id: agent.id().to_string(),
        project_id: session.project_id().to_string(),
    };

    // 1. First catalog load spawns `opencode serve` once and caches the result.
    let config = installed.state.owned.config_projection.snapshot();
    let registry = installed.state.owned.provider_account_profiles.clone();
    let catalog_1 = crate::local::provider_requests::load_provider_catalog(
        config.clone(),
        registry.clone(),
        OWNER.into(),
        crate::local::GetProviderCatalogRequest::default(),
    )
    .unwrap();
    assert!(
        catalog_1
            .all
            .iter()
            .any(|p| p.id == "opencode" && p.models.contains_key("free-model")),
        "OpenCode catalog should be populated: {:?}",
        catalog_1.all
    );
    assert_eq!(spawn_count(), 1, "first catalog load spawns opencode once");

    // Shut down the helper daemon (simulating idle timeout) and reload the catalog:
    // cache hit must avoid spawning `opencode serve`.
    crate::provider::shutdown_opencode_account_endpoints();
    let catalog_2 = crate::local::provider_requests::load_provider_catalog(
        config,
        registry,
        OWNER.into(),
        crate::local::GetProviderCatalogRequest::default(),
    )
    .unwrap();
    assert!(catalog_2
        .all
        .iter()
        .any(|p| p.id == "opencode" && p.models.contains_key("free-model")));
    assert_eq!(
        spawn_count(),
        1,
        "repeat catalog load after idle shutdown must hit cache with 0 spawns"
    );

    // 2. First installed-skills listing spawns `opencode serve` once and caches the result.
    let (native_1, _) = installed.catalog(None, OWNER);
    assert_eq!(native_1.len(), 1, "{:?}", listed(&native_1));
    assert!(installed
        .details(&native_1[0].selection, OWNER)
        .unwrap()
        .contains("Version one instructions."));
    assert_eq!(
        spawn_count(),
        2,
        "first skills listing spawns opencode once"
    );

    // Shut down the helper daemon again and repeat Skills catalog + details: 0 spawns!
    crate::provider::shutdown_opencode_account_endpoints();
    let (native_2, _) = installed.catalog(None, OWNER);
    assert_eq!(native_2.len(), 1, "{:?}", listed(&native_2));
    assert!(installed
        .details(&native_2[0].selection, OWNER)
        .unwrap()
        .contains("Version one instructions."));
    assert_eq!(
        spawn_count(),
        2,
        "repeat Skills catalog + details after idle shutdown must hit cache with 0 spawns"
    );

    // 3. Editing SKILL.md on disk invalidates the cached digest and re-queries live server.
    std::fs::write(
        &skill_file,
        "---\nname: opencode-helper\ndescription: OpenCode helper\n---\nVersion two instructions.\n",
    )
    .unwrap();
    let (native_3, _) = installed.catalog(None, OWNER);
    assert_eq!(native_3.len(), 1, "{:?}", listed(&native_3));
    assert!(installed
        .details(&native_3[0].selection, OWNER)
        .unwrap()
        .contains("Version two instructions."));
    assert_eq!(
        spawn_count(),
        3,
        "editing SKILL.md on disk must invalidate cache and re-query opencode serve"
    );

    crate::provider::shutdown_opencode_account_endpoints();
}
