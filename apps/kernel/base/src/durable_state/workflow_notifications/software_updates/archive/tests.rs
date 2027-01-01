// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;
use flate2::{write::GzEncoder, Compression};
use serde_json::json;
use std::io::Write;

fn pack(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
    encoder.write_all(bytes).unwrap();
    encoder.finish().unwrap()
}

fn descriptor(hour: u64, bytes: &[u8]) -> Value {
    json!({"hour":hour,"sha256":format!("{:x}", Sha256::digest(bytes)),
        "count":bytes.iter().filter(|b| **b == b'\n').count()})
}

fn index(hours: Vec<Value>, warnings: Value) -> Vec<u8> {
    serde_json::to_vec(&json!({"hours":hours,"warnings":warnings})).unwrap()
}

#[test]
fn three_days_offline_fetch_each_missed_hour_and_current_warnings() {
    let warning = b"{\"kind\":\"advisory\",\"occurrence_id\":\"adv-1\",\"revision\":\"r1\"}\n";
    let hours = (20..100).map(|h| descriptor(h, b"")).collect();
    let plan = catch_up(&index(hours, descriptor(100, warning)), 28).unwrap();
    assert_eq!(plan.len(), 73);
    for (n, file) in plan[..72].iter().enumerate() {
        assert_eq!(file.name(), format!("{}.gz", n + 28));
        assert_eq!(file.completed_hour(), Some(n as u64 + 28));
        assert!(file.decode(&pack(b"")).unwrap().is_empty());
    }
    let tail = &plan[72];
    assert_eq!(
        tail.name(),
        format!("warnings-100-{:x}.gz", Sha256::digest(warning))
    );
    assert_eq!(tail.completed_hour(), None);
    assert_eq!(
        tail.decode(&pack(warning)).unwrap()[0]["occurrence_id"],
        "adv-1"
    );
}

#[test]
fn never_jump_a_gap_or_move_backwards_on_a_stale_index() {
    let last = descriptor(8, b"");
    for hours in [vec![], vec![7], vec![5, 7], vec![5, 6, 6, 7], vec![6, 5, 7]] {
        let data = index(
            hours.into_iter().map(|h| descriptor(h, b"")).collect(),
            last.clone(),
        );
        assert!(catch_up(&data, 5).is_err());
    }
    let data = index(vec![], last);
    assert!(catch_up(&data, 9).is_err());
    assert_eq!(catch_up(&data, 8).unwrap().len(), 1);
}

#[test]
fn reject_damaged_or_incomplete_hours_before_publishing_any_item() {
    let line =
        b"{\"kind\":\"release\",\"occurrence_id\":\"npm:pine-kit@2.4.1\",\"revision\":\"2.4.1\"}\n";
    let plan = catch_up(&index(vec![descriptor(8, line)], descriptor(9, line)), 8).unwrap();
    assert_eq!(plan[0].decode(&pack(line)).unwrap().len(), 1);
    assert!(plan[1].decode(&pack(line)).is_err());
    assert!(plan[0].decode(&pack(b"")).is_err());
    let mut bytes = pack(line);
    bytes.pop();
    assert!(plan[0].decode(&bytes).is_err());
    assert!(plan[0].decode(&[pack(line), pack(b"")].concat()).is_err());
    for bad in [
        &line[..line.len() - 1],
        &[line.as_slice(), b"broken\n"].concat(),
        b"{}\n",
    ] {
        let files = catch_up(&index(vec![descriptor(8, bad)], descriptor(9, b"")), 8).unwrap();
        assert!(files[0].decode(&pack(bad)).is_err());
    }
    let mut wrong = descriptor(8, line);
    wrong["count"] = json!(2);
    let files = catch_up(&index(vec![wrong], descriptor(9, b"")), 8).unwrap();
    assert!(files[0].decode(&pack(line)).is_err());
    let mut path = descriptor(9, b"");
    path["sha256"] = json!("../bad");
    assert!(catch_up(&index(vec![], path), 9).is_err());
}

#[test]
fn the_index_and_public_files_have_fixed_bounds() {
    assert!(catch_up(&vec![b' '; MAX_INDEX_BYTES + 1], 0).is_err());
    let hours = (0..=168).map(|h| descriptor(h, b"")).collect();
    assert!(catch_up(&index(hours, descriptor(169, b"")), 0).is_err());
    let plan = catch_up(&index(vec![], descriptor(0, b"")), 0).unwrap();
    assert!(plan[0].decode(&vec![0; MAX_DOWNLOAD_BYTES + 1]).is_err());
    for line in [
        b"{\"kind\":\"advisory\",\"occurrence_id\":\"i\",\"revision\":null}\n".as_slice(),
        b"{\"kind\":\"advisory\",\"occurrence_id\":\"\",\"revision\":\"r\"}\n",
    ] {
        let plan = catch_up(&index(vec![], descriptor(0, line)), 0).unwrap();
        assert!(plan[0].decode(&pack(line)).is_err());
    }
}

#[test]
fn archived_warning_after_restart_does_not_repeat_the_immediate_notification() {
    use super::super::{apply_batch, register, DurableKernelStateStore, RuntimeProject};
    use crate::durable_state::workflow_notifications::tests::{cleanup, Fixture};
    use crate::session::RuntimeProjectKind;
    let mut f = Fixture::new();
    let project = RuntimeProject::new(
        "garden",
        "local",
        f.root.to_str().unwrap(),
        "Garden",
        RuntimeProjectKind::Named,
    );
    let source = register(&f.store, "daemon-test", &project).unwrap();
    let (workflow, _, endpoint) = f.workflow("notify");
    f.attach(&source, &workflow, &endpoint);
    std::fs::write(
        f.root.join("package.json"),
        r#"{"dependencies":{"pine-kit":"2.4.0"}}"#,
    )
    .unwrap();
    let warning = json!({"kind":"advisory","occurrence_id":"DEMO-1:abc","revision":"r1",
        "id":"DEMO-1","modified":"2027-01-01T10:00:00Z",
        "affected":[{"package":{"ecosystem":"npm","name":"pine-kit"},"range":"< 2.4.1"}]});
    let other = json!({"kind":"release","occurrence_id":"npm:other@2.5.0","revision":"2.5.0",
        "package":"other","ecosystem":"npm","versions":["2.5.0"]});
    let bytes = format!("{warning}\n{other}\n").into_bytes();
    apply_batch(&f.store, "daemon-test", &project, &[warning]).unwrap();
    assert_eq!(f.candidates(false).len(), 1);
    drop(f.store);
    f.store = DurableKernelStateStore::open_owned(f.root.join("kernel.sqlite")).unwrap();
    let plan = catch_up(&index(vec![descriptor(8, &bytes)], descriptor(9, b"")), 8).unwrap();
    let facts = plan[0].decode(&pack(&bytes)).unwrap();
    apply_batch(&f.store, "daemon-test", &project, &facts).unwrap();
    let queued = f.candidates(false);
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0].1.output.data()["security"], true);
    cleanup(f);
}
