//! Source snapshots and conditional file returns for kernel-owned jobs.
mod workspace;
pub(crate) use workspace::*;

/// The selected environment arrives over a private binary pipe, never argv or a file.
pub(crate) const COMMAND_WRAPPER: &str = r#"import json,os,sys
request=json.loads(sys.stdin.buffer.readline())
env={key:os.environ[key] for key in ('PATH','HOME','USER','LOGNAME','LANG','LC_ALL','LC_CTYPE','TZ','TMPDIR','CHARIOX_KERNEL_URL','CHARIOX_AGENT_CLI_TOKEN','CHARIOX_KERNEL_JOB','CHARIOX_CLI','CHARIOX_DAEMON_SOCKET') if key in os.environ}
env.update(request['env'])
if 'CHARIOX_SETUP_CLAIM' in os.environ:
    env['CHARIOX_SETUP_CLAIM']=os.environ['CHARIOX_SETUP_CLAIM']
env['CHARIOX_AGENT_WAKE_ID']=request['job_id']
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
    let room = crate::room_exec::MAX_COMMAND_ARGS.saturating_sub(wrapped.len());
    wrapped.extend(command.into_iter().take(room));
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
