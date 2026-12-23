// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! The owner's H.264 setting reaches a controller that runs and one that starts later.
use super::*;
use serde_json::json;

const CONTROLLER: &str = r#"set -eu
root=$1
printf 'start %s\n' "$CHARIOX_BROWSER_H264" >> "$root/h264"
while IFS= read -r request; do
 id=${request#*:}; id=${id%%,*}
 case "$request" in
 *'"method":"health"'*) printf '{"id":%s,"ok":true,"result":{"state":"ready","process_id":%s,"diagnostic_code":null}}\n' "$id" "$$" ;;
 *'"method":"host.video_codecs"'*'"h264":false'*) printf 'told 0\n' >> "$root/h264"; printf '{"id":%s,"ok":true,"result":{"updated":true}}\n' "$id" ;;
 *'"method":"shutdown"'*) printf '{"id":%s,"ok":true,"result":{"state":"stopped","process_id":null,"diagnostic_code":null}}\n' "$id"; exit 0 ;;
 *) printf '{"id":%s,"ok":true,"result":{"generation":1,"tabs":[]}}\n' "$id" ;;
 esac
done
"#;

#[test]
fn turning_h264_off_tells_the_running_controller_and_the_next_one_starts_without_it() {
    let root = tempfile::tempdir().unwrap();
    let script = root.path().join("controller.sh");
    std::fs::write(&script, CONTROLLER).unwrap();
    let host = KernelBrowserHost::new(root.path().to_path_buf());
    host.install_fixture_backend("alice", &script, root.path());
    let request = |op: &str| {
        host.protected_request(
            "alice",
            None,
            "host.browser",
            json!({ "op": op }),
            json!({"values":[],"targets":[],"unknown":false}),
        )
        .unwrap()
    };
    let seen = || std::fs::read_to_string(root.path().join("h264")).unwrap();
    request("start");
    assert_eq!(seen(), "start 1\n");
    host.update_h264(false).unwrap();
    assert_eq!(seen(), "start 1\ntold 0\n");
    request("restart");
    assert_eq!(seen(), "start 1\ntold 0\nstart 0\n");
    host.shutdown().ok();
}
