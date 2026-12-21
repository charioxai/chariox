//! Source snapshots and conditional file returns for kernel-owned jobs.
mod workspace;
pub(crate) use workspace::*;

/// The selected environment arrives over a private binary pipe, never argv or a file.
/// After reading the one-line JSON envelope, fd 0 is redirected to `/dev/null` so the
/// job's command gets immediate EOF instead of hanging if it reads stdin (row 1283).
pub(crate) const COMMAND_WRAPPER: &str = r#"import json,os,sys
request=json.loads(sys.stdin.buffer.readline())
env={key:os.environ[key] for key in ('PATH','HOME','USER','LOGNAME','LANG','LC_ALL','LC_CTYPE','TZ','TMPDIR','CHARIOX_KERNEL_URL','CHARIOX_AGENT_CLI_TOKEN','CHARIOX_KERNEL_JOB','CHARIOX_CLI','CHARIOX_DAEMON_SOCKET') if key in os.environ}
env.update(request['env'])
if 'CHARIOX_SETUP_CLAIM' in os.environ:
    env['CHARIOX_SETUP_CLAIM']=os.environ['CHARIOX_SETUP_CLAIM']
env['CHARIOX_AGENT_WAKE_ID']=request['job_id']
dn=os.open(os.devnull,os.O_RDONLY)
os.dup2(dn,0)
os.close(dn)
os.execvpe(request['argv'][0],request['argv'],env)
"#;

pub(crate) fn wrapper_command() -> Vec<String> {
    vec!["python3".into(), "-c".into(), COMMAND_WRAPPER.into()]
}

/// Wire argv encoding for enveloped `ExecOpenJob` launches (remote jobs): prefixes
/// `COMMAND_WRAPPER` so the target kernel distinguishes enveloped jobs from direct
/// `ExecOpenJob` launches without changing the wire schema, while carrying the real
/// command (up to the exec argument limit) for admission history and listing display.
pub(crate) fn wrap_command_for_wire(command: Vec<String>) -> Vec<String> {
    let mut wrapped = wrapper_command();
    let mut total_bytes: usize = wrapped.iter().map(String::len).sum();
    for arg in command {
        if wrapped.len() >= crate::room_exec::MAX_COMMAND_ARGS {
            break;
        }
        if arg.len() > crate::room_exec::MAX_COMMAND_ARG_BYTES
            || total_bytes.saturating_add(arg.len()) > crate::room_exec::MAX_COMMAND_TOTAL_BYTES
        {
            break;
        }
        total_bytes += arg.len();
        wrapped.push(arg);
    }
    wrapped
}

/// If `command` uses the explicit `COMMAND_WRAPPER` wire prefix, returns the
/// underlying command to record for admission/display (or `command` itself when
/// only the 3-element wrapper was passed).
pub(crate) fn unwrap_wire_command(command: &[String]) -> Option<&[String]> {
    if command.len() >= 3
        && command[0] == "python3"
        && command[1] == "-c"
        && command[2] == COMMAND_WRAPPER
    {
        Some(if command.len() > 3 {
            &command[3..]
        } else {
            command
        })
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrap_command_for_wire_preserves_157_args_and_bounds_total_bytes() {
        let mut cmd = vec!["cargo".to_owned(), "test".to_owned()];
        cmd.extend((1..=155).map(|i| format!("filter_{i:03}")));
        assert_eq!(cmd.len(), 157);
        let wrapped = wrap_command_for_wire(cmd.clone());
        assert_eq!(unwrap_wire_command(&wrapped), Some(cmd.as_slice()));

        // Oversized command (>256 KiB total) must still truncate safely under
        // both MAX_COMMAND_ARGS and MAX_COMMAND_TOTAL_BYTES.
        let mut huge = vec!["cargo".to_owned()];
        huge.extend((0..100).map(|_| "z".repeat(4000)));
        let wrapped_huge = wrap_command_for_wire(huge);
        assert!(wrapped_huge.len() <= crate::room_exec::MAX_COMMAND_ARGS);
        let total_bytes: usize = wrapped_huge.iter().map(String::len).sum();
        assert!(
            total_bytes <= 256 * 1024,
            "wrapped command exceeded 256 KiB: {total_bytes}"
        );
    }
}
