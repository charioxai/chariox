//! A stand-in for the sign-in commands of OpenCode 2, as version 2.6.7 answers them.
use std::path::{Path, PathBuf};

/// Like the real one it cannot be started twice at the same moment in a folder it has not set up.
/// Its database is one JSON file. `store SERVICE KEY` is what a sign-in in the terminal ends with.
const PROGRAM: &str = r#"#!/usr/bin/env python3
import json, os, sys, time
folder = os.path.join(os.environ.get("XDG_DATA_HOME", "/nowhere"), "opencode")
path = os.path.join(folder, "opencode.db")
def set_up():
    if os.path.exists(os.path.join(folder, "stand-in-ready")):
        return
    os.makedirs(folder, exist_ok=True)
    try:
        os.mkdir(os.path.join(folder, "stand-in-begun"))
    except FileExistsError:
        sys.exit("Standalone server exited before reporting readiness")
    time.sleep(0.5)
    open(os.path.join(folder, "stand-in-ready"), "w").close()
def held():
    first = os.path.join(folder, "auth.json")
    if not os.path.exists(path):
        if os.path.exists(first):
            keep([{"id": "cred_%s" % service, "integrationID": service, "label": "API key", "active": True,
                   "value": {"type": "key", "key": entry["key"]}} for service, entry in json.load(open(first)).items()])
        else:
            keep([])
    return json.load(open(path))
def keep(entries):
    os.makedirs(folder, exist_ok=True)
    json.dump(entries, open(path, "w"))
def main(arguments):
    if arguments == ["--version"]:
        return print("opencode v2.6.7")
    if arguments == ["stats", "--all", "--json", "--standalone"]:
        return print(json.dumps({"tokens": {"input": 1000, "output": 200, "reasoning": 34}, "cost": 0.42}))
    set_up()
    if arguments[:1] == ["store"]:
        service, key = arguments[1:]
        entries = held()
        for entry in entries:
            entry["active"] = entry["active"] and entry["integrationID"] != service
        entries.append({"id": "cred_%d" % len(entries), "integrationID": service, "label": service,
                        "active": True, "value": {"type": "key", "key": key}})
        return keep(entries)
    if arguments[:1] != ["auth"] or arguments[-1] != "--standalone":
        sys.exit("unexpected command: %s" % arguments)
    action, rest = arguments[1], arguments[2:-1]
    if action == "export":
        return print(json.dumps(held()))
    if action == "import":
        entries = held()
        for entry in json.load(open(rest[0])):
            if entry["id"] not in [known["id"] for known in entries]:
                taken = [known for known in entries if known["integrationID"] == entry["integrationID"]]
                entries.append({**entry, "active": not taken})
        return keep(entries)
    if action == "logout" and len(rest) == 2:
        return keep([entry for entry in held() if [entry["integrationID"], entry["id"]] != rest])
    sys.exit("unexpected command: %s" % arguments)
main(sys.argv[1:])
"#;

/// Writes the stand-in and returns its path, for `CHARIOX_OPENCODE_BIN`.
pub(crate) fn write_program(folder: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt as _;
    let program = folder.join("opencode-2-stand-in");
    std::fs::write(&program, PROGRAM).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
    program
}
