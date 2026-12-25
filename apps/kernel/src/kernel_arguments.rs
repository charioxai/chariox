// SPDX-License-Identifier: AGPL-3.0-only

//! Argument admission runs before logging, identity, broker or runtime setup.
use std::ffi::OsString;
use std::path::PathBuf;

pub enum Command {
    Run,
    Help,
    Version,
    SourceCommit,
    ProtocolVersion,
    HandoverFormat,
    CheckState(Option<PathBuf>),
    ExportDirectIdentity(PathBuf),
    ApproveDirectPeer(PathBuf),
    PrepareProtectedSliceIdentity(u16),
    OwnerManagedEnroll,
    OwnerManagedReady,
    OwnerManagedSelfEnroll,
    OwnerManagedDeviceEnroll,
}

pub const USAGE: &str = "usage: chariox-kernel [--help | --version | --source-commit | --print-local-daemon-protocol-version | --check-state [--home DIR] | --prepare-protected-slice-identity PORT]

With no arguments, run the kernel. Configure it through CHARIOX_HOME,
CHARIOX_KERNEL_HOST, CHARIOX_KERNEL_PORT and the Chariox configuration.
  -h, --help                            Print usage and exit
  --version                             Print the package version and exit
  --source-commit                       Print the commit this binary was built from and exit
  --print-local-daemon-protocol-version  Print the shared protocol version and exit
  --check-state [--home DIR]            Check startup state replay without starting the kernel
  --export-direct-identity FILE         Save this machine’s public pairing identity in a new file
  --approve-direct-peer FILE            Approve a trusted machine from its public identity file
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
        ("--source-commit", 1) => Ok(Command::SourceCommit),
        ("--print-local-daemon-protocol-version", 1) => Ok(Command::ProtocolVersion),
        ("--handover-format", 1) => Ok(Command::HandoverFormat),
        ("--export-direct-identity", 2) if !args[1].is_empty() => {
            Ok(Command::ExportDirectIdentity(PathBuf::from(&args[1])))
        }
        ("--approve-direct-peer", 2) if !args[1].is_empty() => {
            Ok(Command::ApproveDirectPeer(PathBuf::from(&args[1])))
        }
        ("--export-direct-identity" | "--approve-direct-peer", _) => {
            Err(format!("{first} requires exactly one file path"))
        }
        ("--check-state", 1) => Ok(Command::CheckState(None)),
        ("--check-state", 3) if args[1] == "--home" && !args[2].is_empty() => {
            Ok(Command::CheckState(Some(PathBuf::from(&args[2]))))
        }
        ("--check-state", _) => Err("--check-state accepts only an optional --home DIR".into()),
        ("--owner-managed-enroll-stdin", 1) => Ok(Command::OwnerManagedEnroll),
        ("--owner-managed-ready", 1) => Ok(Command::OwnerManagedReady),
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
            | "--source-commit"
            | "--print-local-daemon-protocol-version"
            | "--handover-format",
            _,
        ) => Err(format!("{first} does not accept additional arguments")),
        _ => Err(format!("unknown argument {first}")),
    }
}

#[cfg(feature = "test-group-surface")]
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
    }

    #[test]
    fn byom_mp07_mp08_mp11_enroll_stdin_flags_are_admitted() {
        {
            // Byom mp07 mp08 mp11 self ticket flag is admitted.
            assert!(matches!(
                parse(vec!["--owner-managed-self-enroll-stdin".into()]),
                Ok(Command::OwnerManagedSelfEnroll)
            ));
        }
        {
            // Byom mp07 mp08 mp11 device flag is admitted.
            assert!(matches!(
                parse(vec!["--owner-managed-device-enroll-stdin".into()]),
                Ok(Command::OwnerManagedDeviceEnroll)
            ));
        }
    }

    #[test]
    fn direct_signal_pairing_commands_require_one_path() {
        for flag in ["--export-direct-identity", "--approve-direct-peer"] {
            assert!(parse(vec![flag.into(), "public.json".into()]).is_ok());
            assert!(parse(vec![flag.into()]).is_err());
            assert!(parse(vec![flag.into(), "".into()]).is_err());
            assert!(parse(vec![flag.into(), "a".into(), "b".into()]).is_err());
        }
    }

    #[test]
    fn source_commit_flag_is_admitted_alone() {
        assert!(matches!(
            parse(vec!["--source-commit".into()]),
            Ok(Command::SourceCommit)
        ));
        assert!(parse(vec!["--source-commit".into(), "extra".into()]).is_err());
    }

    #[test]
    fn byom_mp11_bootstrap_flags_reject_extra_arguments() {
        for flag in [
            "--owner-managed-enroll-stdin",
            "--owner-managed-ready",
            "--owner-managed-self-enroll-stdin",
            "--owner-managed-device-enroll-stdin",
        ] {
            assert!(parse(vec![flag.into(), "unexpected".into()]).is_err());
        }
    }
}
