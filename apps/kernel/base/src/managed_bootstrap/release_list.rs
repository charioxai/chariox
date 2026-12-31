//! What a file of a signed release may be. The signature decides which files a release has; this
//! rule only keeps them inside the folders of Chariox. The installer in the machine pictures and
//! the release check carry the same rule (`deploy/runtime-release/boot-release.mjs`), and
//! `deploy/runtime-release/release-list-cases.json` holds the cases that all of them answer alike.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

pub(super) const MAX_RELEASE_FILES: usize = 128;
const RELEASE_FOLDERS: [&str; 4] = [
    "/usr/local/lib/chariox/",
    "/usr/local/share/chariox/",
    "/usr/local/share/doc/chariox/",
    "/usr/lib/chariox/",
];
/// A machine cannot start without these three.
const START_FILES: [(&str, &str); 3] = [
    ("chariox-kernel", "/usr/local/bin/chariox-kernel"),
    (
        "chariox-managed-bootstrap",
        "/usr/local/bin/chariox-managed-bootstrap",
    ),
    (
        "chariox-managed-bootstrap.service",
        "/etc/systemd/system/chariox-managed-bootstrap.service",
    ),
];
/// In `/usr/lib/chariox/` the installer writes the first five itself, and the picture keeps its
/// browser there.
const MACHINE_FILES: [&str; 6] = [
    "release-manifest.json",
    "release-manifest.sig",
    "release-public-key",
    "releases",
    "current",
    "browser",
];
/// A new service of a shared machine needs no change here; settings of a service do.
const SERVICE_SETTINGS: [&str; 2] = [
    "/etc/systemd/system/chariox-rootless-docker.service.d/50-chariox-data-volume.conf",
    "/etc/systemd/system/chariox-slice-disk-quota-allocator.service.d/50-chariox-data-volume.conf",
];
pub(super) const RETIRED_SERVICE_NAMES: [&str; 3] = [
    "chariox-disposable-worker-bootstrap.service",
    "chariox-kernel.service",
    "chariox-relay.service",
];
pub(super) const BUILTIN_APPS_ARTIFACT_NAME: &str = "chariox-builtin-apps";
pub(super) const BUILTIN_APPS_PATH: &str = "/usr/local/share/chariox/apps";

pub(super) fn shown(name: &str) -> String {
    let plain = name
        .chars()
        .map(|c| if matches!(c, ' '..='~') { c } else { '?' })
        .take(80)
        .collect::<String>();
    format!("{plain:?}")
}

fn is_word(text: &str, first: fn(u8) -> bool, others: &[u8]) -> bool {
    text.bytes().next().is_some_and(first)
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || others.contains(&byte))
}

fn letter_digit_underscore(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn is_plain_name(name: &str) -> bool {
    name.len() <= 128 && is_word(name, letter_digit_underscore, b"._+@-")
}

fn shared_machine_service(path: &str) -> Option<&str> {
    let name = path.strip_prefix("/etc/systemd/system/")?;
    let parts = name.strip_prefix("chariox-")?.strip_suffix(".service")?;
    parts
        .split('-')
        .all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        })
        .then_some(name)
}

fn place_problem(path: &str, shared: bool) -> Option<String> {
    let clean = path.len() <= 255
        && path.strip_prefix('/').is_some_and(|rest| {
            rest.split('/')
                .all(|part| is_word(part, letter_digit_underscore, b"._+@-"))
        });
    if !clean {
        return Some("its path is not a clean absolute path".into());
    }
    let kept = path.split('/').any(|part| part.ends_with(".boot-new"))
        || path
            .strip_prefix("/usr/lib/chariox/")
            .and_then(|rest| rest.split('/').next())
            .is_some_and(|first| MACHINE_FILES.contains(&first));
    if kept {
        return Some(format!("its path {path} is kept for the machine itself"));
    }
    let service = shared_machine_service(path).filter(|_| shared);
    if service.is_some_and(|name| RETIRED_SERVICE_NAMES.contains(&name)) {
        return Some(format!(
            "its path {path} is a service that Chariox no longer has"
        ));
    }
    let program = path
        .strip_prefix("/usr/local/bin/chariox")
        .is_some_and(|rest| {
            rest.is_empty() || (rest.len() > 1 && rest.starts_with('-') && !rest.contains('/'))
        });
    let inside = program
        || RELEASE_FOLDERS
            .iter()
            .any(|folder| path.starts_with(folder))
        || path == START_FILES[2].1
        || (shared && (service.is_some() || SERVICE_SETTINGS.contains(&path)));
    (!inside).then(|| format!("its path {path} is outside the folders of Chariox"))
}

/// One sentence that names the first file which may not be in a release and says why.
/// `kernel_path` is where this machine has its kernel; everywhere else that is the usual place.
pub(super) fn release_list_problem<'a>(
    files: impl ExactSizeIterator<Item = (&'a str, &'a Path)>,
    kernel_path: &Path,
    shared: bool,
) -> Option<String> {
    if files.len() > MAX_RELEASE_FILES {
        return Some(format!(
            "release list refused: it has {} files, at most {MAX_RELEASE_FILES} are allowed",
            files.len()
        ));
    }
    let mut names = BTreeSet::new();
    let mut paths = BTreeMap::new();
    for (name, path) in files {
        let refused = |why: &str| Some(format!("release file {} refused: {why}", shown(name)));
        if !is_plain_name(name) {
            return refused("its name is not a plain file name");
        }
        if !names.insert(name) {
            return refused("its name is in the list twice");
        }
        let text = path.to_str().unwrap_or_default();
        if name == START_FILES[0].0 {
            if path != kernel_path {
                return refused(&format!("it must be at {}", kernel_path.display()));
            }
        } else if let Some(problem) = place_problem(text, shared) {
            return refused(&problem);
        } else if let Some((_, place)) = START_FILES[1..].iter().find(|(start, _)| *start == name) {
            if text != *place {
                return refused(&format!("it must be at {place}"));
            }
        }
        if (name == BUILTIN_APPS_ARTIFACT_NAME) != (text == BUILTIN_APPS_PATH) {
            return refused(&format!(
                "the built-in Apps are {BUILTIN_APPS_ARTIFACT_NAME} at {BUILTIN_APPS_PATH}"
            ));
        }
        if paths.insert(text, name).is_some() {
            return refused("its path is in the list twice");
        }
    }
    for (path, name) in &paths {
        for (end, _) in path.match_indices('/') {
            if let Some(outer) = paths.get(&path[..end]) {
                return Some(format!(
                    "release file {} refused: its path lies inside {}",
                    shown(name),
                    shown(outer)
                ));
            }
        }
    }
    START_FILES
        .iter()
        .find(|(name, _)| !names.contains(name))
        .map(|(name, _)| {
            format!("release list refused: {name} is missing, the machine cannot start without it")
        })
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use serde_json::Value;

    use super::release_list_problem;

    const FILES: &str = include_str!("../../../../../deploy/runtime-release/release-files.json");
    const CASES: &str =
        include_str!("../../../../../deploy/runtime-release/release-list-cases.json");

    fn texts(value: &Value) -> Vec<&str> {
        value
            .as_array()
            .map(|items| items.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default()
    }

    #[test]
    fn the_kernel_answers_every_case_of_a_signed_list_like_the_other_checkers() {
        let files: Vec<Value> = serde_json::from_str(FILES).unwrap();
        let cases: Vec<Value> = serde_json::from_str(CASES).unwrap();
        let mut answered = 0;
        for case in &cases {
            let title = case["title"].as_str().unwrap();
            let change = &case["change"];
            // What does not even fit the form of an entry is refused while reading, before this rule.
            let odd_form = change["add"]
                .as_array()
                .is_some_and(|add| add.iter().any(|entry| entry.as_object().unwrap().len() > 2));
            if odd_form {
                continue;
            }
            for machine in texts(&case["machines"]) {
                let removed = texts(&change["remove"]);
                let mut list = files
                    .iter()
                    .filter(|file| texts(&file["signed"]).contains(&machine))
                    .chain(change["add"].as_array().into_iter().flatten())
                    .map(|file| {
                        (
                            file["name"].as_str().unwrap().to_owned(),
                            PathBuf::from(file["path"].as_str().unwrap()),
                        )
                    })
                    .collect::<Vec<_>>();
                let added = change["add"].as_array().map_or(0, Vec::len);
                let own = list.len() - added;
                let mut index = 0;
                list.retain(|(name, _)| {
                    index += 1;
                    index > own || !removed.contains(&name.as_str())
                });
                let fill_to = change["fillTo"].as_u64().unwrap_or(0) as usize;
                for i in list.len()..fill_to {
                    list.push((
                        format!("fill-{i}"),
                        format!("/usr/local/share/chariox/fill/{i}").into(),
                    ));
                }
                let problem = release_list_problem(
                    list.iter()
                        .map(|(name, path)| (name.as_str(), path.as_path())),
                    Path::new("/usr/local/bin/chariox-kernel"),
                    machine == "shared",
                );
                match case["refused"].as_str() {
                    Some(why) => assert!(
                        problem.as_deref().is_some_and(|text| text.contains(why)),
                        "{machine}, {title}: {problem:?}"
                    ),
                    None => assert_eq!(problem, None, "{machine}, {title}"),
                }
                answered += 1;
            }
        }
        assert!(answered > 80, "only {answered} cases were answered");
    }
}
