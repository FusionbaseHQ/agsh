//! Children may retain their original PATH after their parent exits. Never
//! collect a generation just because its creator PID is gone. Only tag local
//! OS temporary directories, where a boot change rules out surviving children.
use super::{verify_private_shim_directory, SHIM_FILE_MODE};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

#[cfg(target_os = "linux")]
fn boot_id(base: &Path) -> Option<String> {
    (base == Path::new("/tmp")).then_some(())?;
    std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()
}

#[cfg(target_os = "macos")]
fn boot_id(base: &Path) -> Option<String> {
    if base != Path::new("/private/tmp")
        && !(base.starts_with("/private/var/folders") && base.ends_with("T"))
    {
        return None;
    }
    let output = std::process::Command::new("/usr/sbin/sysctl")
        .args(["-n", "kern.bootsessionuuid"])
        .env_clear()
        .output()
        .ok()?;
    output.status.success().then_some(())?;
    String::from_utf8(output.stdout).ok()
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn boot_id(_: &Path) -> Option<String> {
    None
}

fn hex(s: &str, len: usize) -> bool {
    s.len() == len && s.bytes().all(|c| c.is_ascii_hexdigit())
}

pub(super) fn generation_kind(base: &Path, kind: &str) -> String {
    let Some(id) = boot_id(base) else {
        return kind.to_owned();
    };
    let id = id.trim().replace('-', "");
    if !hex(&id, 32) {
        return kind.to_owned();
    }
    // A fixed FNV-1a stamp, independent of Rust's hasher or machine word
    // size. A shell upgrade or a Rosetta child must see the same boot.
    let hash = id
        .to_ascii_lowercase()
        .bytes()
        .fold(0xcbf29ce484222325u64, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x100000001b3)
        });
    let stamp = format!("{hash:016x}");
    prune(base, kind, &stamp);
    format!("{kind}-v2-{stamp}")
}

pub(super) fn prune(base: &Path, kind: &str, stamp: &str) {
    let prefix = format!("agsh-{kind}-v2-");
    let Ok(entries) = std::fs::read_dir(base) else {
        return;
    };
    for entry in entries.take(4096).flatten() {
        let name = entry.file_name();
        let Some(tail) = name.to_str().and_then(|s| s.strip_prefix(&prefix)) else {
            continue;
        };
        let mut parts = tail.split('-');
        let (Some(boot), Some(pid), Some(nanos), Some(seq), None) = (
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
        ) else {
            continue;
        };
        if boot == stamp
            || !hex(boot, 16)
            || pid.parse::<u32>().is_err()
            || !hex(nanos, 32)
            || !hex(seq, 16)
        {
            continue;
        }
        let path = entry.path();
        if verify_private_shim_directory(&path, kind).is_err() {
            continue;
        }
        let Ok(children) = std::fs::read_dir(&path) else {
            continue;
        };
        let mut files = Vec::new();
        let safe = children.take(6).all(|child| {
            let Ok(child) = child else { return false };
            if !matches!(
                child.file_name().to_str(),
                Some("bash" | "sh" | "dash" | "ksh" | "zsh")
            ) {
                return false;
            }
            let Ok(meta) = std::fs::symlink_metadata(child.path()) else {
                return false;
            };
            if !meta.is_file()
                || meta.nlink() != 1
                || meta.mode() & 0o7777 != SHIM_FILE_MODE
                || meta.uid() != rustix::process::geteuid().as_raw()
            {
                return false;
            }
            files.push(child.path());
            true
        });
        if safe && files.len() <= 5 {
            for file in files {
                let _ = std::fs::remove_file(file);
            }
            let _ = std::fs::remove_dir(path);
        }
    }
}
