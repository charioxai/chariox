// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

use crate::provider::OpenCodePart;

#[derive(Debug)]
pub(super) struct Shell {
    pub pid: u32,
    pub id: String,
    pub started: u64,
    pub ended: u64,
}

/// OpenCode 2 closes the foreground call on timeout. Its structured result says whether
/// the command itself is still running. A deliberate background launch is not a timeout.
pub(super) fn timed_out(part: &OpenCodePart) -> Option<Shell> {
    let state = part.state.as_ref()?;
    if part.tool != "bash"
        || state.status != "completed"
        || state.metadata["status"] != "running"
        || state.input["background"] == true
        || state.input["run_in_background"] == true
    {
        return None;
    }
    let time = state.time.as_ref()?;
    let id = state.metadata["shellID"].as_str()?.strip_prefix("sh_")?;
    let pid = u32::try_from(state.metadata["pid"].as_u64()?).ok()?;
    let (started, ended) = (time.start?, time.end?);
    (pid > 1 && !id.is_empty() && started <= ended).then(|| Shell {
        pid,
        id: part.id.clone(),
        started,
        ended,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_a_timeout_still_running_in_opencode_counts() {
        let mut part: OpenCodePart = serde_json::from_value(json!({
            "id":"call","type":"tool","tool":"bash","state":{"status":"completed",
                "input":{"command":"cat"},"time":{"start":100,"end":600100},
                "metadata":{"status":"running","pid":77,"shellID":"sh_rose"}}
        }))
        .unwrap();
        assert_eq!(timed_out(&part).unwrap().pid, 77);
        for flag in ["background", "run_in_background"] {
            part.state.as_mut().unwrap().input[flag] = json!(true);
            assert!(timed_out(&part).is_none());
            part.state.as_mut().unwrap().input[flag] = json!(false);
        }
        let state = part.state.as_mut().unwrap();
        state.metadata = json!({});
        state.output = "Command moved to the background (shell ID: sh_rose).\nPID: 77".into();
        assert!(timed_out(&part).is_none());
    }
}
