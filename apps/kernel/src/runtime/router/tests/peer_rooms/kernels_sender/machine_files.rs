//! MP-08 / MP-09 / MP-10 / MP-11 (files r1): an agent on one kernel lists, reads, copies and moves
//! files between the machines of its owner through its Files tools, end to end: its tool call, the
//! other kernel's file service and transfer job, and the bytes on disk. The two kernels share an
//! owner; the relay between them is the in-process link.
use super::*;
use sha2::{Digest, Sha256};
use std::path::Path;

/// `kernel` answers file requests under its id and name, and the peer agent requests as before.
fn machine_link(kernel: &Kernel) {
    let router = kernel.router.clone();
    peer_agent_link_for_tests::register(
        &kernel.id,
        &kernel.name,
        Arc::new(
            move |from: String, owner: String, request: RelayPeerRequest| {
                let router = router.clone();
                Box::pin(async move {
                    match request {
                        RelayPeerRequest::WatchMachineFiles { .. }
                        | RelayPeerRequest::UnwatchMachineFiles { .. }
                        | RelayPeerRequest::MachineFilesChanged { .. }
                        | RelayPeerRequest::StatMachinePath { .. }
                        | RelayPeerRequest::ListMachineDirectory { .. }
                        | RelayPeerRequest::ReadMachineFile { .. }
                        | RelayPeerRequest::DeleteMachinePath { .. }
                        | RelayPeerRequest::TrashMachineFiles { .. }
                        | RelayPeerRequest::RestoreMachineTrash { .. }
                        | RelayPeerRequest::StartFileTransfer { .. }
                        | RelayPeerRequest::GetFileTransfer { .. }
                        | RelayPeerRequest::CancelFileTransfer { .. } => {
                            router.relay_machine_files(&from, request).await
                        }
                        other => router.relay_peer_agent(&from, &owner, other).await,
                    }
                })
            },
        ),
    );
}

async fn tool(
    kernel: &Kernel,
    name: &str,
    arguments: serde_json::Value,
) -> Result<serde_json::Value, String> {
    match kernel
        .router
        .runtime_state
        .dispatch_authenticated_runtime_tool_call(&kernel.token, name, arguments)
        .await
    {
        Ok(result) if result.ok => Ok(result.payload),
        Ok(result) => Err(result.payload.to_string()),
        Err(error) => Err(error.to_string()),
    }
}

fn scratch(name: &str) -> crate::test_support::TestTempDir {
    crate::test_support::TestTempDir::new(&format!("files-tools-{name}"))
}

fn plant(path: &Path, size: usize) -> String {
    let bytes: Vec<u8> = (0..size).map(|i| (i * 31 + i / 4099) as u8).collect();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, &bytes).unwrap();
    format!("{:x}", Sha256::digest(&bytes))
}

fn digest_of(path: &Path) -> String {
    format!("{:x}", Sha256::digest(std::fs::read(path).unwrap()))
}

async fn finished(kernel: &Kernel, machine: Option<&str>, job: &str) -> serde_json::Value {
    let mut arguments = serde_json::json!({"job_id": job, "wait_seconds": 30});
    if let Some(machine) = machine {
        arguments["machine"] = machine.into();
    }
    tool(kernel, "chariox.files.transfer", arguments)
        .await
        .expect("the transfer ended well")
}

#[test]
fn an_agent_lists_reads_copies_and_moves_files_between_machines_and_sees_only_the_outcome() {
    run_peer_test("files-tools", || async {
        let (a, b) = two_kernels(
            "files-tools",
            AgentPermissionLevel::Yolo,
            AgentPermissionLevel::Yolo,
        );
        machine_link(&a);
        machine_link(&b);
        let (on_a, on_b) = (scratch("a"), scratch("b"));
        let size = 6 * 1024 * 1024 + 77;
        let sha256 = plant(&on_b.join("logs/data.bin"), size);
        std::fs::write(on_b.join("logs/notes.txt"), "line one\nline two\n").unwrap();

        // List and read on the other machine.
        let listed = tool(
            &a,
            "chariox.files.list",
            serde_json::json!({"machine": b.name, "path": on_b.join("logs")}),
        )
        .await
        .unwrap();
        let names: Vec<_> = listed["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["data.bin", "notes.txt"]);
        assert!(listed["entries"][0]["revision"]
            .as_str()
            .is_some_and(|r| !r.is_empty()));
        let page = tool(&a, "chariox.files.read", serde_json::json!({"machine": b.name, "path": on_b.join("logs/notes.txt"), "length": 8})).await.unwrap();
        assert_eq!(
            (page["text"].as_str(), page["eof"].as_bool()),
            (Some("line one"), Some(false))
        );

        // Copy from B to A: this kernel pulls from the other; the result is metadata only.
        let copied = tool(
            &a,
            "chariox.files.copy",
            serde_json::json!({
                "source": {"machine": b.name, "path": on_b.join("logs/data.bin")},
                "destination": {"folder": on_a.path()},
            }),
        )
        .await
        .unwrap();
        assert_eq!(copied["state"], "done", "{copied}");
        assert_eq!(copied["sha256"], sha256.as_str());
        assert_eq!(copied["bytes_done"], size);
        assert!(
            copied.to_string().len() < 1500,
            "the model gets no file bytes: {copied}"
        );
        assert_eq!(digest_of(&on_a.join("data.bin")), sha256);

        // Copy from A to B: the other kernel is told to pull from this one; B's job runs on B.
        let sent = tool(
            &a,
            "chariox.files.copy",
            serde_json::json!({
                "source": {"path": on_a.join("data.bin")},
                "destination": {"machine": b.name, "folder": on_b.join("inbox")},
                "wait_seconds": 0,
            }),
        )
        .await
        .unwrap();
        let done = finished(&a, Some(&b.name), sent["job_id"].as_str().unwrap()).await;
        assert_eq!(done["state"], "done", "{done}");
        assert_eq!(digest_of(&on_b.join("inbox/data.bin")), sha256);

        // The name is taken: the default refuses and says what to do; keep_both and move do as asked.
        let taken = tool(
            &a,
            "chariox.files.copy",
            serde_json::json!({
                "source": {"machine": b.name, "path": on_b.join("logs/data.bin")},
                "destination": {"folder": on_a.path()},
            }),
        )
        .await
        .unwrap_err();
        assert!(
            taken.contains("already exists") && taken.contains("keep_both"),
            "{taken}"
        );
        let both = tool(
            &a,
            "chariox.files.copy",
            serde_json::json!({
                "source": {"machine": b.name, "path": on_b.join("logs/data.bin")},
                "destination": {"folder": on_a.path()},
                "conflict": "keep_both",
                "move": true,
            }),
        )
        .await
        .unwrap();
        assert_eq!(both["state"], "done", "{both}");
        assert_eq!(digest_of(&on_a.join("data (2).bin")), sha256);
        assert!(
            !on_b.join("logs/data.bin").exists(),
            "a move deletes the source once the copy is verified"
        );
        assert!(on_b.join("logs/notes.txt").exists());

        unlink(&[&a, &b]);
    });
}

#[test]
fn the_files_tools_never_touch_a_kernels_state_and_need_the_owners_account() {
    run_peer_test("files-tools-guard", || async {
        let _env = crate::env_lock::lock();
        let (a, b) = two_kernels(
            "files-tools-guard",
            AgentPermissionLevel::Yolo,
            AgentPermissionLevel::Yolo,
        );
        machine_link(&a);
        machine_link(&b);
        let root = scratch("guard");
        let (kernel_home, elsewhere) = (root.join("kernel-home"), root.join("elsewhere"));
        std::fs::create_dir_all(kernel_home.join("vault")).unwrap();
        std::fs::write(kernel_home.join("vault/vault.json"), "secret").unwrap();
        std::fs::create_dir_all(&elsewhere).unwrap();
        let previous = std::env::var_os("CHARIOX_HOME");
        std::env::set_var("CHARIOX_HOME", &kernel_home);

        let refused = tool(
            &a,
            "chariox.files.list",
            serde_json::json!({"machine": b.name, "path": kernel_home}),
        )
        .await
        .unwrap_err();
        assert!(refused.contains("own state or Vault"), "{refused}");
        let refused = tool(
            &a,
            "chariox.files.read",
            serde_json::json!({"path": kernel_home.join("vault/vault.json")}),
        )
        .await
        .unwrap_err();
        assert!(refused.contains("own state or Vault"), "{refused}");
        for copy in [
            serde_json::json!({"source": {"machine": b.name, "path": kernel_home.join("vault/vault.json")}, "destination": {"folder": elsewhere}}),
            serde_json::json!({"source": {"path": kernel_home.join("vault/vault.json")}, "destination": {"machine": b.name, "folder": elsewhere}}),
            serde_json::json!({"source": {"path": elsewhere}, "destination": {"folder": kernel_home.join("vault")}}),
        ] {
            plant(&elsewhere.join("note.txt"), 10);
            let refused = tool(&a, "chariox.files.copy", copy).await.unwrap_err();
            assert!(refused.contains("own state or Vault"), "{refused}");
        }
        assert!(!elsewhere.join("vault.json").exists());
        assert_eq!(
            std::fs::read_to_string(kernel_home.join("vault/vault.json")).unwrap(),
            "secret"
        );

        // A kernel that is not signed in to the owner's account reaches no other machine.
        let c = kernel("files-tools-guard-c", AgentPermissionLevel::Yolo, false);
        let refused = tool(
            &c,
            "chariox.files.list",
            serde_json::json!({"machine": b.name, "path": elsewhere}),
        )
        .await
        .unwrap_err();
        assert!(refused.contains("not signed in"), "{refused}");

        match previous {
            Some(value) => std::env::set_var("CHARIOX_HOME", value),
            None => std::env::remove_var("CHARIOX_HOME"),
        }
        unlink(&[&a, &b]);
    });
}

#[test]
fn an_agent_moves_files_to_the_trash_here_and_on_another_machine_and_undoes_it_without_overwriting()
{
    run_peer_test("files-trash-tools", || async {
        let _env = crate::env_lock::lock();
        let (a, b) = two_kernels(
            "files-trash-tools",
            AgentPermissionLevel::Yolo,
            AgentPermissionLevel::Yolo,
        );
        machine_link(&a);
        machine_link(&b);
        let root = scratch("trash");
        let share = root.join("share");
        let previous = std::env::var_os("XDG_DATA_HOME");
        std::env::set_var("XDG_DATA_HOME", &share);
        let (here, there) = (root.join("here"), root.join("there"));
        std::fs::create_dir_all(&here).unwrap();
        plant(&here.join("old.log"), 100);
        plant(&there.join("remote/old.bin"), 100);

        // This machine: the item moves to the trash and the answer says where it went.
        let trashed = tool(
            &a,
            "chariox.files.trash",
            serde_json::json!({"paths": [here.join("old.log")]}),
        )
        .await
        .unwrap();
        assert!(!here.join("old.log").exists());
        let kept = trashed["trashed"][0].clone();
        assert_eq!(kept["path"], here.join("old.log").display().to_string());
        assert!(
            Path::new(kept["trash_path"].as_str().unwrap()).starts_with(share.join("Trash/files"))
        );
        let back = tool(
            &a,
            "chariox.files.restore",
            serde_json::json!({"items": [kept.clone()]}),
        )
        .await
        .unwrap();
        assert_eq!(
            back["restored"][0],
            here.join("old.log").display().to_string()
        );
        assert!(here.join("old.log").exists());

        // The same request to a path that is taken refuses and keeps the item in the trash.
        let again = tool(
            &a,
            "chariox.files.trash",
            serde_json::json!({"paths": [here.join("old.log")]}),
        )
        .await
        .unwrap()["trashed"][0]
            .clone();
        std::fs::write(here.join("old.log"), "new").unwrap();
        let refused = tool(
            &a,
            "chariox.files.restore",
            serde_json::json!({"items": [again]}),
        )
        .await
        .unwrap_err();
        assert!(refused.contains("is taken"), "{refused}");
        assert_eq!(
            std::fs::read_to_string(here.join("old.log")).unwrap(),
            "new"
        );

        // Another machine of the owner, through its file service.
        let far = tool(
            &a,
            "chariox.files.trash",
            serde_json::json!({"machine": b.name, "paths": [there.join("remote"), there.join("missing")]}),
        )
        .await
        .unwrap();
        assert!(!there.join("remote").exists());
        assert_eq!(far["trashed"].as_array().unwrap().len(), 1);
        assert!(
            far["failed"][0]["message"]
                .as_str()
                .unwrap()
                .contains("does not exist"),
            "{far}"
        );
        tool(
            &a,
            "chariox.files.restore",
            serde_json::json!({"machine": b.name, "items": far["trashed"]}),
        )
        .await
        .unwrap();
        assert!(there.join("remote/old.bin").exists());

        // The kernel's own state is never trashed.
        let state = root.join("kernel-home");
        std::fs::create_dir_all(state.join("vault")).unwrap();
        let home = std::env::var_os("CHARIOX_HOME");
        std::env::set_var("CHARIOX_HOME", &state);
        let refused = tool(
            &a,
            "chariox.files.trash",
            serde_json::json!({"paths": [state]}),
        )
        .await
        .unwrap_err();
        assert!(refused.contains("own state or Vault"), "{refused}");
        match home {
            Some(value) => std::env::set_var("CHARIOX_HOME", value),
            None => std::env::remove_var("CHARIOX_HOME"),
        }
        match previous {
            Some(value) => std::env::set_var("XDG_DATA_HOME", value),
            None => std::env::remove_var("XDG_DATA_HOME"),
        }
        unlink(&[&a, &b]);
    });
}

// Row 778 review: the 11-29 replacement machine ran protocol 1014. Its presence is known when the
// agent names it, so the copy ends at once and that kernel never starts a job it cannot finish.
#[test]
fn a_copy_to_a_machine_of_an_older_release_ends_at_once_and_starts_nothing_there() {
    run_peer_test("files-tools-older", || async {
        let (a, b) = two_kernels(
            "files-tools-older",
            AgentPermissionLevel::Yolo,
            AgentPermissionLevel::Yolo,
        );
        machine_link(&a);
        machine_link(&b);
        peer_agent_link_for_tests::advertise_local_protocol(&b.id, 1014);
        let (on_a, on_b) = (scratch("older-a"), scratch("older-b"));
        plant(&on_a.join("data.bin"), 4096);

        let refused = tool(
            &a,
            "chariox.files.copy",
            serde_json::json!({
                "source": {"path": on_a.join("data.bin")},
                "destination": {"machine": b.name, "folder": on_b.path()},
            }),
        )
        .await
        .unwrap_err();
        assert!(refused.contains("older Chariox release"), "{refused}");
        assert!(b.router.runtime_state.list_file_transfers().is_empty());
        assert!(!on_b.join("data.bin").exists());
        unlink(&[&a, &b]);
    });
}
