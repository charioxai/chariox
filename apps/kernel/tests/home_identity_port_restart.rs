use std::fs;
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .expect("bind ephemeral port")
        .local_addr()
        .expect("ephemeral local addr")
        .port()
}

struct RunningKernel {
    child: Child,
}

impl RunningKernel {
    fn start(home: &Path, port: u16, mcp_port: u16) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_chariox-kernel"));
        command
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", home)
            .env("CHARIOX_HOME", home)
            .env("CHARIOX_MACHINE_ID", "machine-row-1340-restart-drill")
            .env("CHARIOX_KERNEL_HOST", "127.0.0.1")
            .env("CHARIOX_KERNEL_PORT", port.to_string())
            .env("CHARIOX_MCP_PORT", mcp_port.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        let child = command.spawn().expect("spawn chariox-kernel");
        Self { child }
    }

    fn stop(mut self) {
        #[cfg(unix)]
        unsafe {
            libc::kill(self.child.id() as i32, libc::SIGTERM);
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            if Instant::now() >= deadline {
                let _ = self.child.kill();
                let _ = self.child.wait();
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for RunningKernel {
    fn drop(&mut self) {
        if let Ok(None) = self.child.try_wait() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

fn wait_for_kernel_ready(
    kernel: &mut RunningKernel,
    home: &Path,
    expected_port: u16,
) -> (Value, Value) {
    let deadline = Instant::now() + Duration::from_secs(30);
    let registry_path = home.join("kernels").join("registry.json");
    let endpoint = format!("127.0.0.1:{expected_port}");
    loop {
        if let Ok(Some(status)) = kernel.child.try_wait() {
            let stderr = kernel
                .child
                .stderr
                .take()
                .and_then(|mut err| {
                    let mut buf = String::new();
                    std::io::Read::read_to_string(&mut err, &mut buf).ok()?;
                    Some(buf)
                })
                .unwrap_or_default();
            panic!(
                "chariox-kernel exited prematurely with {status} while waiting for port {expected_port}:\n{stderr}"
            );
        }
        if let Ok(raw_registry) = fs::read_to_string(&registry_path) {
            if let Ok(registry) = serde_json::from_str::<Value>(&raw_registry) {
                if let Some(kernel_id) = registry["kernels"][&endpoint]["kernel_id"].as_str() {
                    let presence_path = home
                        .join("kernels")
                        .join("active")
                        .join(format!("{kernel_id}.json"));
                    if let Ok(raw_presence) = fs::read_to_string(&presence_path) {
                        if let Ok(presence) = serde_json::from_str::<Value>(&raw_presence) {
                            if presence["port"].as_u64() == Some(u64::from(expected_port))
                                && TcpStream::connect(("127.0.0.1", expected_port)).is_ok()
                            {
                                return (registry, presence);
                            }
                        }
                    }
                }
            }
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for chariox-kernel on port {expected_port}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn real_kernel_restart_on_different_port_keeps_home_identity_and_enrollment() {
    let root = tempfile::tempdir().expect("create tempdir");
    let home = root.path().join("kernel-home");
    fs::create_dir_all(&home).expect("create CHARIOX_HOME");

    let port_a = free_port();
    let mcp_a = free_port();
    let mut first = RunningKernel::start(&home, port_a, mcp_a);
    let (registry_a, presence_a) = wait_for_kernel_ready(&mut first, &home, port_a);
    let endpoint_a = format!("127.0.0.1:{port_a}");
    let entry_a = &registry_a["kernels"][&endpoint_a];
    let kernel_id = entry_a["kernel_id"]
        .as_str()
        .expect("kernel_id on first boot")
        .to_string();
    let relay_public_key = entry_a["relay_public_key"]
        .as_str()
        .expect("relay_public_key on first boot")
        .to_string();
    let relay_private_key = entry_a["relay_private_key"]
        .as_str()
        .expect("relay_private_key on first boot")
        .to_string();
    assert_eq!(presence_a["kernel_id"].as_str(), Some(kernel_id.as_str()));
    assert_eq!(presence_a["port"].as_u64(), Some(u64::from(port_a)));
    first.stop();

    // Persist a kernel-private Cloud enrollment bound to this kernel_id.
    let cloud_state_path = home.join("state").join("cloud-relay.json");
    assert!(
        home.join("state").join("kernel.db").exists(),
        "first boot should initialize durable state in CHARIOX_HOME/state/kernel.db"
    );
    let enrolled = json!({
        "kernel_id": kernel_id,
        "profile": {
            "api_url": "http://127.0.0.1:1",
            "email": "drill@example.invalid",
            "account_id": "acct-row-1340",
            "user_id": "user-row-1340",
            "account_slug": "row-1340",
            "realm_id": "realm-row-1340",
            "relay_url": "ws://127.0.0.1:1",
            "issuer_id": "issuer-row-1340",
            "kernel_id": kernel_id,
            "kernel_credential": "synthetic-row-1340-enrollment"
        },
        "relay_url": null,
        "relay_token": null
    });
    fs::write(
        &cloud_state_path,
        serde_json::to_vec_pretty(&enrolled).unwrap(),
    )
    .expect("write cloud-relay.json");

    // Restart the exact same CHARIOX_HOME on a different port.
    let mut port_b = free_port();
    while port_b == port_a {
        port_b = free_port();
    }
    let mcp_b = free_port();
    let mut second = RunningKernel::start(&home, port_b, mcp_b);
    let (registry_b, presence_b) = wait_for_kernel_ready(&mut second, &home, port_b);
    let endpoint_b = format!("127.0.0.1:{port_b}");
    let kernels_b = registry_b["kernels"].as_object().expect("kernels map");
    assert_eq!(
        kernels_b.len(),
        1,
        "restarted CHARIOX_HOME must keep a single kernel registry entry: {registry_b}"
    );
    let entry_b = kernels_b
        .get(&endpoint_b)
        .expect("registry entry moved to new port");
    assert_eq!(entry_b["kernel_id"].as_str(), Some(kernel_id.as_str()));
    assert_eq!(
        entry_b["relay_public_key"].as_str(),
        Some(relay_public_key.as_str())
    );
    assert_eq!(
        entry_b["relay_private_key"].as_str(),
        Some(relay_private_key.as_str())
    );
    assert_eq!(entry_b["port"].as_u64(), Some(u64::from(port_b)));
    assert_eq!(presence_b["kernel_id"].as_str(), Some(kernel_id.as_str()));
    assert_eq!(presence_b["port"].as_u64(), Some(u64::from(port_b)));

    let identity_doc: Value = serde_json::from_str(
        &fs::read_to_string(home.join("kernels").join(&kernel_id).join("identity.json"))
            .expect("read per-kernel identity.json"),
    )
    .expect("parse identity.json");
    assert_eq!(identity_doc["kernel_id"].as_str(), Some(kernel_id.as_str()));
    assert_eq!(
        identity_doc["relay_public_key"].as_str(),
        Some(relay_public_key.as_str())
    );
    assert_eq!(identity_doc["port"].as_u64(), Some(u64::from(port_b)));

    // Verify no second kernel directory was minted under CHARIOX_HOME/kernels.
    let kernel_dirs: Vec<String> = fs::read_dir(home.join("kernels"))
        .expect("read kernels dir")
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let name = entry.file_name().into_string().ok()?;
            if entry.file_type().ok()?.is_dir() && name != "active" {
                Some(name)
            } else {
                None
            }
        })
        .collect();
    assert_eq!(kernel_dirs, vec![kernel_id.clone()]);

    // Cloud enrollment remains intact and bound to the same kernel_id.
    let cloud_after: Value = serde_json::from_str(
        &fs::read_to_string(&cloud_state_path).expect("read cloud-relay.json"),
    )
    .expect("parse cloud-relay.json");
    assert_eq!(cloud_after["kernel_id"].as_str(), Some(kernel_id.as_str()));
    assert_eq!(
        cloud_after["profile"]["kernel_credential"].as_str(),
        Some("synthetic-row-1340-enrollment")
    );
    second.stop();

    // `--check-state --home` succeeds without passing CHARIOX_KERNEL_PORT.
    let check_state = Command::new(env!("CARGO_BIN_EXE_chariox-kernel"))
        .env_clear()
        .env("TMPDIR", root.path())
        .args(["--check-state", "--home"])
        .arg(&home)
        .output()
        .expect("run chariox-kernel --check-state");
    assert_eq!(
        check_state.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&check_state.stdout),
        String::from_utf8_lossy(&check_state.stderr)
    );
}
