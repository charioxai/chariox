//! Argument admission runs before logging, identity, broker or runtime setup.
use std::ffi::OsString;
use std::path::PathBuf;

pub enum Command {
    Run,
    Help,
    Version,
    ProtocolVersion,
    HandoverFormat,
    CheckState(Option<PathBuf>),
    PrepareProtectedSliceIdentity(u16),
    OwnerManagedEnroll,
    OwnerManagedReady,
    OwnerManagedCutoverBegin(Option<String>),
    OwnerManagedCutoverVerify(Option<String>),
    OwnerManagedCutoverCommitStop {
        operation_id: String,
        handoff_token: String,
    },
    OwnerManagedCutoverAbort {
        operation_id: Option<String>,
        handoff_token: Option<String>,
    },
    OwnerManagedCutoverResolve,
    OwnerManagedSelfEnroll,
    OwnerManagedDeviceEnroll,
}

fn parse_cutover_token(arg: &OsString, flag: &str, name: &str) -> Result<String, String> {
    let value = arg
        .to_str()
        .filter(|value| {
            !value.is_empty()
                && value.len() <= 128
                && value
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        })
        .ok_or_else(|| format!("{flag} requires a valid {name}"))?;
    Ok(value.to_string())
}

pub const USAGE: &str = "usage: chariox-kernel [--help | --version | --print-local-daemon-protocol-version | --check-state [--home DIR] | --prepare-protected-slice-identity PORT]

With no arguments, run the kernel. Configure it through CHARIOX_HOME,
CHARIOX_KERNEL_HOST, CHARIOX_KERNEL_PORT and the Chariox configuration.
  -h, --help                            Print usage and exit
  --version                             Print the package version and exit
  --print-local-daemon-protocol-version  Print the shared protocol version and exit
  --check-state [--home DIR]            Check startup state replay without starting the kernel
  --handover-format                     Print the hot-reload handover format and exit
  --prepare-protected-slice-identity PORT
                                        Prepare a protected slice identity";

pub fn parse(args: Vec<OsString>) -> Result<Command, String> {
    let Some(first) = args.first().and_then(|arg| arg.to_str()) else {
        return if args.is_empty() {
            Ok(Command::Run)
        } else {
            Err("arguments must be valid UTF-8".into())
        };
    };
    match (first, args.len()) {
        ("--help" | "-h", 1) => Ok(Command::Help),
        ("--version", 1) => Ok(Command::Version),
        ("--print-local-daemon-protocol-version", 1) => Ok(Command::ProtocolVersion),
        ("--handover-format", 1) => Ok(Command::HandoverFormat),
        ("--check-state", 1) => Ok(Command::CheckState(None)),
        ("--check-state", 3) if args[1] == "--home" && !args[2].is_empty() => {
            Ok(Command::CheckState(Some(PathBuf::from(&args[2]))))
        }
        ("--check-state", _) => Err("--check-state accepts only an optional --home DIR".into()),
        ("--owner-managed-enroll-stdin", 1) => Ok(Command::OwnerManagedEnroll),
        ("--owner-managed-ready", 1) => Ok(Command::OwnerManagedReady),
        ("--owner-managed-cutover-begin", 1) => Ok(Command::OwnerManagedCutoverBegin(None)),
        ("--owner-managed-cutover-begin", 2) => Ok(Command::OwnerManagedCutoverBegin(Some(
            parse_cutover_token(&args[1], "--owner-managed-cutover-begin", "operation ID")?,
        ))),
        ("--owner-managed-cutover-verify", 1) => Ok(Command::OwnerManagedCutoverVerify(None)),
        ("--owner-managed-cutover-verify", 2) => Ok(Command::OwnerManagedCutoverVerify(Some(
            parse_cutover_token(&args[1], "--owner-managed-cutover-verify", "operation ID")?,
        ))),
        ("--owner-managed-cutover-commit-stop", 3) => Ok(Command::OwnerManagedCutoverCommitStop {
            operation_id: parse_cutover_token(
                &args[1],
                "--owner-managed-cutover-commit-stop",
                "operation ID",
            )?,
            handoff_token: parse_cutover_token(
                &args[2],
                "--owner-managed-cutover-commit-stop",
                "handoff token",
            )?,
        }),
        ("--owner-managed-cutover-abort", 1) => Ok(Command::OwnerManagedCutoverAbort {
            operation_id: None,
            handoff_token: None,
        }),
        ("--owner-managed-cutover-abort", 2) => Ok(Command::OwnerManagedCutoverAbort {
            operation_id: Some(parse_cutover_token(
                &args[1],
                "--owner-managed-cutover-abort",
                "operation ID",
            )?),
            handoff_token: None,
        }),
        ("--owner-managed-cutover-abort", 3) => Ok(Command::OwnerManagedCutoverAbort {
            operation_id: Some(parse_cutover_token(
                &args[1],
                "--owner-managed-cutover-abort",
                "operation ID",
            )?),
            handoff_token: Some(parse_cutover_token(
                &args[2],
                "--owner-managed-cutover-abort",
                "handoff token",
            )?),
        }),
        ("--owner-managed-cutover-resolve-stdin", 1) => Ok(Command::OwnerManagedCutoverResolve),
        ("--owner-managed-self-enroll-stdin", 1) => Ok(Command::OwnerManagedSelfEnroll),
        ("--owner-managed-device-enroll-stdin", 1) => Ok(Command::OwnerManagedDeviceEnroll),
        ("--prepare-protected-slice-identity", 2) => {
            let port = args[1]
                .to_str()
                .and_then(|value| value.parse::<u16>().ok())
                .filter(|port| *port > 0)
                .ok_or("--prepare-protected-slice-identity requires a port from 1 to 65535")?;
            Ok(Command::PrepareProtectedSliceIdentity(port))
        }
        ("--prepare-protected-slice-identity", _) => {
            Err("--prepare-protected-slice-identity requires exactly one PORT argument".into())
        }
        (
            "--help"
            | "-h"
            | "--version"
            | "--print-local-daemon-protocol-version"
            | "--handover-format",
            _,
        ) => Err(format!("{first} does not accept additional arguments")),
        _ => Err(format!("unknown argument {first}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn byom_mp07_mp08_mp11_bootstrap_flags_are_admitted() {
        assert!(matches!(
            parse(vec!["--owner-managed-enroll-stdin".into()]),
            Ok(Command::OwnerManagedEnroll)
        ));
        assert!(matches!(
            parse(vec!["--owner-managed-ready".into()]),
            Ok(Command::OwnerManagedReady)
        ));
        assert!(matches!(
            parse(vec!["--owner-managed-cutover-begin".into()]),
            Ok(Command::OwnerManagedCutoverBegin(None))
        ));
        assert!(matches!(
            parse(vec![
                "--owner-managed-cutover-begin".into(),
                "cutover-op-1234".into()
            ]),
            Ok(Command::OwnerManagedCutoverBegin(Some(ref op))) if op == "cutover-op-1234"
        ));
        assert!(matches!(
            parse(vec!["--owner-managed-cutover-verify".into()]),
            Ok(Command::OwnerManagedCutoverVerify(None))
        ));
        assert!(matches!(
            parse(vec![
                "--owner-managed-cutover-verify".into(),
                "cutover-op-1234".into()
            ]),
            Ok(Command::OwnerManagedCutoverVerify(Some(ref op))) if op == "cutover-op-1234"
        ));
        assert!(matches!(
            parse(vec![
                "--owner-managed-cutover-commit-stop".into(),
                "cutover-op-1234".into(),
                "cutover-handoff-abcd".into()
            ]),
            Ok(Command::OwnerManagedCutoverCommitStop {
                ref operation_id,
                ref handoff_token
            }) if operation_id == "cutover-op-1234" && handoff_token == "cutover-handoff-abcd"
        ));
        assert!(parse(vec![
            "--owner-managed-cutover-commit-stop".into(),
            "cutover-op-1234".into()
        ])
        .is_err());
        assert!(matches!(
            parse(vec!["--owner-managed-cutover-abort".into()]),
            Ok(Command::OwnerManagedCutoverAbort {
                operation_id: None,
                handoff_token: None
            })
        ));
        assert!(matches!(
            parse(vec![
                "--owner-managed-cutover-abort".into(),
                "cutover-op-1234".into(),
                "cutover-handoff-abcd".into()
            ]),
            Ok(Command::OwnerManagedCutoverAbort {
                operation_id: Some(ref op),
                handoff_token: Some(ref tok)
            }) if op == "cutover-op-1234" && tok == "cutover-handoff-abcd"
        ));
        assert!(matches!(
            parse(vec!["--owner-managed-cutover-resolve-stdin".into()]),
            Ok(Command::OwnerManagedCutoverResolve)
        ));
    }

    #[test]
    fn byom_mp07_mp08_mp11_self_ticket_flag_is_admitted() {
        assert!(matches!(
            parse(vec!["--owner-managed-self-enroll-stdin".into()]),
            Ok(Command::OwnerManagedSelfEnroll)
        ));
    }

    #[test]
    fn byom_mp07_mp08_mp11_device_flag_is_admitted() {
        assert!(matches!(
            parse(vec!["--owner-managed-device-enroll-stdin".into()]),
            Ok(Command::OwnerManagedDeviceEnroll)
        ));
    }

    #[test]
    fn byom_mp11_bootstrap_flags_reject_extra_arguments() {
        for flag in [
            "--owner-managed-enroll-stdin",
            "--owner-managed-ready",
            "--owner-managed-cutover-resolve-stdin",
            "--owner-managed-self-enroll-stdin",
            "--owner-managed-device-enroll-stdin",
        ] {
            assert!(parse(vec![flag.into(), "unexpected".into()]).is_err());
        }
        assert!(parse(vec![
            "--owner-managed-cutover-begin".into(),
            "op-1".into(),
            "extra".into()
        ])
        .is_err());
        assert!(parse(vec![
            "--owner-managed-cutover-verify".into(),
            "op-1".into(),
            "extra".into()
        ])
        .is_err());
        assert!(parse(vec![
            "--owner-managed-cutover-abort".into(),
            "op-1".into(),
            "tok-1".into(),
            "extra".into()
        ])
        .is_err());
        assert!(parse(vec![
            "--owner-managed-cutover-begin".into(),
            "bad space".into()
        ])
        .is_err());
    }
}
