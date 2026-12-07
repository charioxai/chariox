//! Pure-Rust Mach-O LC_LOAD_DYLIB inspector so macOS Seatbelt grants read +
//! map-executable ONLY to the exact non-system dylibs linked by the pinned Node
//! binary (plus their transitive dependencies), without spawning `otool`.
#[cfg(target_os = "macos")]
use std::{
    collections::{BTreeSet, VecDeque},
    fs, io,
    path::{Path, PathBuf},
};

const MH_MAGIC_64: u32 = 0xfeed_facf;
const FAT_MAGIC: u32 = 0xcafe_babe;
const FAT_CIGAM: u32 = 0xbeba_feca;
const LC_LOAD_DYLIB: u32 = 0x0c;
const LC_LOAD_WEAK_DYLIB: u32 = 0x8000_0018;
const LC_REEXPORT_DYLIB: u32 = 0x8000_001f;
const LC_RPATH: u32 = 0x8000_001c;

/// Collect exact canonical and declared paths of non-system dylibs loaded by `binary`.
#[cfg(target_os = "macos")]
pub(super) fn collect_non_system_dylibs(binary: &Path) -> io::Result<Vec<PathBuf>> {
    let mut visited = BTreeSet::new();
    let mut grants = BTreeSet::new();
    let mut queue = VecDeque::new();
    let root = fs::canonicalize(binary)?;
    let exec_dir = root.parent().map(Path::to_path_buf).unwrap_or_default();
    queue.push_back(root);

    while let Some(current) = queue.pop_front() {
        if !visited.insert(current.clone()) {
            continue;
        }
        let Ok(bytes) = fs::read(&current) else {
            continue;
        };
        let Some((dylibs, rpaths)) = parse_macho_deps(&bytes) else {
            continue;
        };
        let loader_dir = current.parent().unwrap_or(&exec_dir);
        for raw in dylibs {
            if raw.starts_with("/usr/lib/") || raw.starts_with("/System/Library/") {
                continue;
            }
            for resolved in resolve_dylib_path(&raw, &exec_dir, loader_dir, &rpaths) {
                if resolved.exists() {
                    // Seatbelt evaluates every intermediate symlink step and final target.
                    collect_resolution_chain(&resolved, &mut grants);
                    if let Ok(canon) = fs::canonicalize(&resolved) {
                        grants.insert(canon.clone());
                        if !visited.contains(&canon) {
                            queue.push_back(canon);
                        }
                    }
                    break;
                }
            }
        }
    }
    Ok(grants.into_iter().collect())
}

#[cfg(target_os = "macos")]
fn collect_resolution_chain(path: &Path, grants: &mut BTreeSet<PathBuf>) {
    let mut current = PathBuf::new();
    for comp in path.components() {
        match comp {
            std::path::Component::ParentDir => {
                current.pop();
                continue;
            }
            std::path::Component::CurDir => continue,
            _ => current.push(comp),
        }
        if fs::symlink_metadata(&current).is_ok_and(|m| m.file_type().is_symlink()) {
            grants.insert(current.clone());
            if let Ok(resolved) = fs::canonicalize(&current) {
                grants.insert(resolved.clone());
                current = resolved;
            }
        }
    }
    grants.insert(current);
}

#[cfg(target_os = "macos")]
fn resolve_dylib_path(
    raw: &str,
    exec_dir: &Path,
    loader_dir: &Path,
    rpaths: &[String],
) -> Vec<PathBuf> {
    if let Some(rest) = raw.strip_prefix("@loader_path/") {
        return vec![loader_dir.join(rest)];
    }
    if let Some(rest) = raw.strip_prefix("@executable_path/") {
        return vec![exec_dir.join(rest)];
    }
    if let Some(rest) = raw.strip_prefix("@rpath/") {
        return rpaths
            .iter()
            .map(|rpath| {
                if let Some(r) = rpath.strip_prefix("@loader_path/") {
                    loader_dir.join(r).join(rest)
                } else if let Some(r) = rpath.strip_prefix("@executable_path/") {
                    exec_dir.join(r).join(rest)
                } else {
                    PathBuf::from(rpath).join(rest)
                }
            })
            .collect();
    }
    vec![PathBuf::from(raw)]
}

fn read_u32_le(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice: [u8; 4] = bytes.get(offset..offset + 4)?.try_into().ok()?;
    Some(u32::from_le_bytes(slice))
}

fn read_u32_be(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice: [u8; 4] = bytes.get(offset..offset + 4)?.try_into().ok()?;
    Some(u32::from_be_bytes(slice))
}

fn parse_macho_deps(bytes: &[u8]) -> Option<(Vec<String>, Vec<String>)> {
    let magic = read_u32_le(bytes, 0)?;
    if magic == MH_MAGIC_64 {
        return parse_thin_64(bytes);
    }
    if magic == FAT_CIGAM || magic == FAT_MAGIC {
        let count = read_u32_be(bytes, 4)? as usize;
        let mut all_dylibs = Vec::new();
        let mut all_rpaths = Vec::new();
        for index in 0..count.min(16) {
            let entry = 8 + index * 20;
            let offset = read_u32_be(bytes, entry + 8)? as usize;
            let size = read_u32_be(bytes, entry + 12)? as usize;
            if let Some(slice) = bytes.get(offset..offset.checked_add(size)?) {
                if let Some((d, r)) = parse_thin_64(slice) {
                    all_dylibs.extend(d);
                    all_rpaths.extend(r);
                }
            }
        }
        return Some((all_dylibs, all_rpaths));
    }
    None
}

fn parse_thin_64(bytes: &[u8]) -> Option<(Vec<String>, Vec<String>)> {
    if read_u32_le(bytes, 0)? != MH_MAGIC_64 {
        return None;
    }
    let ncmds = read_u32_le(bytes, 16)? as usize;
    let mut offset = 32usize;
    let mut dylibs = Vec::new();
    let mut rpaths = Vec::new();
    for _ in 0..ncmds.min(4096) {
        let cmd = read_u32_le(bytes, offset)?;
        let cmdsize = read_u32_le(bytes, offset + 4)? as usize;
        if cmdsize < 8 || offset.checked_add(cmdsize)? > bytes.len() {
            break;
        }
        match cmd {
            LC_LOAD_DYLIB | LC_LOAD_WEAK_DYLIB | LC_REEXPORT_DYLIB => {
                let name_offset = read_u32_le(bytes, offset + 8)? as usize;
                if let Some(name) = read_cstr(bytes, offset + name_offset, offset + cmdsize) {
                    dylibs.push(name);
                }
            }
            LC_RPATH => {
                let path_offset = read_u32_le(bytes, offset + 8)? as usize;
                if let Some(path) = read_cstr(bytes, offset + path_offset, offset + cmdsize) {
                    rpaths.push(path);
                }
            }
            _ => {}
        }
        offset += cmdsize;
    }
    Some((dylibs, rpaths))
}

fn read_cstr(bytes: &[u8], start: usize, end: usize) -> Option<String> {
    let slice = bytes.get(start..end)?;
    let nul = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
    std::str::from_utf8(&slice[..nul]).ok().map(String::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_synthetic_macho_load_dylib_command() {
        let path = b"/opt/homebrew/opt/libuv/lib/libuv.1.dylib\0";
        let cmdsize = (24 + path.len() + 7) & !7;
        let mut buf = vec![0u8; 32 + cmdsize];
        buf[0..4].copy_from_slice(&MH_MAGIC_64.to_le_bytes());
        buf[16..20].copy_from_slice(&1u32.to_le_bytes());
        buf[20..24].copy_from_slice(&(cmdsize as u32).to_le_bytes());
        buf[32..36].copy_from_slice(&LC_LOAD_DYLIB.to_le_bytes());
        buf[36..40].copy_from_slice(&(cmdsize as u32).to_le_bytes());
        buf[40..44].copy_from_slice(&24u32.to_le_bytes());
        buf[32 + 24..32 + 24 + path.len()].copy_from_slice(path);

        let (dylibs, rpaths) = parse_macho_deps(&buf).unwrap();
        assert_eq!(dylibs, vec!["/opt/homebrew/opt/libuv/lib/libuv.1.dylib"]);
        assert!(rpaths.is_empty());
    }
}
