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
    OwnerManagedCutoverBegin,
    OwnerManagedCutoverVerify,
    OwnerManagedCutoverAbort,
    OwnerManagedCutoverResolve,
    OwnerManagedSelfEnroll,
    OwnerManagedDeviceEnroll,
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
        ("--owner-managed-cutover-begin", 1) => Ok(Command::OwnerManagedCutoverBegin),
        ("--owner-managed-cutover-verify", 1) => Ok(Command::OwnerManagedCutoverVerify),
        ("--owner-managed-cutover-abort", 1) => Ok(Command::OwnerManagedCutoverAbort),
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
            Ok(Command::OwnerManagedCutoverBegin)
        ));
        assert!(matches!(
            parse(vec!["--owner-managed-cutover-verify".into()]),
            Ok(Command::OwnerManagedCutoverVerify)
        ));
        assert!(matches!(
            parse(vec!["--owner-managed-cutover-abort".into()]),
            Ok(Command::OwnerManagedCutoverAbort)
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
            "--owner-managed-cutover-begin",
            "--owner-managed-cutover-verify",
            "--owner-managed-cutover-abort",
            "--owner-managed-cutover-resolve-stdin",
            "--owner-managed-self-enroll-stdin",
            "--owner-managed-device-enroll-stdin",
        ] {
            assert!(parse(vec![flag.into(), "unexpected".into()]).is_err());
        }
    }
}
