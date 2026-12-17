import assert from "node:assert/strict"
import { readFile } from "node:fs/promises"
import test from "node:test"
import { fileURLToPath } from "node:url"

const provisioner = fileURLToPath(new URL("./provision-linux-docker-slice.sh", import.meta.url))
const apparmorProfile = fileURLToPath(new URL("./chariox-slice-provider.apparmor", import.meta.url))
const dockerfile = fileURLToPath(new URL("./docker/Dockerfile", import.meta.url))
const bubblewrapLauncher = fileURLToPath(new URL("./docker/managed-provider-bwrap.sh", import.meta.url))
const seccompSource = fileURLToPath(new URL("./docker/managed-provider-seccomp.c", import.meta.url))
const runtime = fileURLToPath(new URL("./docker/start-runtime.sh", import.meta.url))

test("a configured slice memory limit does not acquire extra swap", async () => {
  const source = await readFile(provisioner, "utf8")

  assert.match(source, /--memory \"\$SLICE_DOCKER_MEMORY\"/)
  assert.match(source, /--memory-swap \"\$SLICE_DOCKER_MEMORY\"/)
})

test("the shared slice disk reserve reaches the browser controller container", async () => {
  const source = await readFile(provisioner, "utf8")

  assert.match(source, /-e "CHARIOX_SLICE_MIN_FREE_MB=\$SLICE_MIN_FREE_MB"/)
  assert.match(source, /-e CHARIOX_SLICE_MIN_FREE_MB="\$SLICE_MIN_FREE_MB"/)
})

test("provider listener ranges are reserved from container ephemeral ports", async () => {
  const source = await readFile(provisioner, "utf8")

  assert.match(
    source,
    /--sysctl \"net\.ipv4\.ip_local_reserved_ports=\$SLICE_CODEX_PORT_RANGE,\$SLICE_OPENCODE_PORT_RANGE\"/,
  )
})

test("nested provider namespaces can use a host-installed AppArmor profile", async () => {
  const [source, profile, image, launcher, seccomp, runtimeSource] = await Promise.all([
    readFile(provisioner, "utf8"),
    readFile(apparmorProfile, "utf8"),
    readFile(dockerfile, "utf8"),
    readFile(bubblewrapLauncher, "utf8"),
    readFile(seccompSource, "utf8"),
    readFile(runtime, "utf8"),
  ])

  assert.match(source, /CHARIOX_SLICE_APPARMOR_PROFILE/)
  assert.match(source, /--cap-add SYS_ADMIN/)
  assert.match(source, /--cap-add NET_ADMIN/)
  assert.match(source, /--cap-add SYS_PTRACE/)
  assert.match(source, /--security-opt apparmor="\$SLICE_APPARMOR_PROFILE"/)
  assert.match(image, /chmod 4755 \/usr\/bin\/bwrap/)
  // MP-02/MP-08/MP-10: launch must use the no-new-privs mode admitted by the probe,
  // including on rootful Docker where setuid bwrap can fail at the sysctl write.
  assert.match(launcher, /exec \/usr\/bin\/setpriv --no-new-privs \/usr\/bin\/bwrap --seccomp 3 "\$@"/)
  assert.doesNotMatch(launcher, /\/proc\/self\/uid_map/)
  // The compatibility probe must exercise the same unprivileged launch mode.
  assert.match(source, /setpriv --no-new-privs\s*\\\s*bwrap[\s\S]*--disable-userns/)
  assert.match(seccomp, /SCMP_SYS\(unshare\)/)
  assert.match(seccomp, /SCMP_SYS\(clone3\)/)
  assert.match(runtimeSource, /CHARIOX_MANAGED_PROVIDER_BWRAP="\/usr\/local\/libexec\/chariox\/managed-provider-bwrap"/)
  assert.match(profile, /profile chariox-slice-provider flags=\(unconfined\)/)
  assert.match(profile, /^\s*userns,\s*$/m)
})

test("protected default provider accounts stay in the private root, outside the shared provider HOME", async () => {
  const runtimeSource = await readFile(runtime, "utf8")

  assert.match(runtimeSource, /DEFAULT_PROVIDER_ROOT="\$CHARIOX_SLICE_PRIVATE_ROOT\/provider-default"/)
  assert.match(runtimeSource, /CODEX_HOME="\$DEFAULT_PROVIDER_ROOT\/codex" CLAUDE_CONFIG_DIR="\$DEFAULT_PROVIDER_ROOT\/claude" CHARIOX_ANTIGRAVITY_GEMINI_DIR="\$DEFAULT_PROVIDER_ROOT\/antigravity"/)
  assert.doesNotMatch(runtimeSource, /(?:CODEX_HOME|CLAUDE_CONFIG_DIR|CHARIOX_ANTIGRAVITY_GEMINI_DIR)="\$PROVIDER_HOME/)
  assert.match(runtimeSource, /screen -L -Logfile "\$LOGS\/kernel\.log" -dmS chariox-slice-kernel env \\\n(?:\s+[A-Z_]+=\S+ \\\n)*\s+"\$\{default_provider_env\[@\]\}"/)
})

test("the isolation probe runs on its own kernel and the slice kernel starts without probe env", async () => {
  const source = await readFile(runtime, "utf8")
  const probeStart = source.match(/^  start_slice_kernel \\\n((?:    .*\n)+)/m)?.[1] ?? ""
  assert.match(probeStart, /CHARIOX_ACCEPT_REMOTE_LEASES=0/)
  assert.match(probeStart, /CHARIOX_CODEX_BIN="\$ROOT\/managed-provider-isolation-probe-wrapper\.sh"/)
  // Probe overrides come after the defaults so they win in env(1).
  assert.match(source, /CHARIOX_ACCEPT_REMOTE_LEASES=1 \\\n\s+"\$@" \\\n\s+python3 "\$ROOT\/runtime-process-owner\.py" run --record "\$PRIVATE_RUNTIME_ROOT\/kernel-owner\.json" -- "\$ROOT\/bin\/chariox-kernel"/)
  // MP-11: the probe kernel and its descendants stop through their recorded launch generation.
  assert.match(source, /python3 "\$ROOT\/runtime-process-owner\.py" stop --record "\$PRIVATE_RUNTIME_ROOT\/kernel-owner\.json"/)
  assert.doesNotMatch(source, /\bpkill\b/)
  assert.match(source, /\nfi\nstart_slice_kernel\n/)
})
