//! Source snapshots and conditional file returns for kernel-owned jobs.
mod workspace;
pub(crate) use workspace::*;

/// The selected environment arrives over a private binary pipe, never argv or a file.
/// If stdin closes without an envelope (a direct `ExecOpenJob` caller), run the command
/// passed in `argv` with only the allowlisted minimal environment.
pub(crate) const COMMAND_WRAPPER: &str = r#"import json,os,sys
line=sys.stdin.buffer.readline()
env={key:os.environ[key] for key in ('PATH','HOME','USER','LOGNAME','LANG','LC_ALL','LC_CTYPE','TZ','TMPDIR','CHARIOX_KERNEL_URL','CHARIOX_AGENT_CLI_TOKEN','CHARIOX_KERNEL_JOB','CHARIOX_CLI','CHARIOX_DAEMON_SOCKET') if key in os.environ}
if line:
    request=json.loads(line)
    env.update(request['env'])
    env['CHARIOX_AGENT_WAKE_ID']=request['job_id']
    argv=request['argv']
else:
    argv=sys.argv[1:]
os.execvpe(argv[0],argv,env)
"#;
