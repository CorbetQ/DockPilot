//! Map Docker sources to kernel mount points without looking up arbitrary paths
//! supplied by a container. One physical filesystem can appear under many binds.
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::CString;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Default)]
struct Usage {
    names: BTreeSet<String>,
    roles: BTreeSet<&'static str>,
    services: BTreeSet<String>,
}

fn unescape(field: &str) -> String {
    // Escaped backslashes come last so names containing "\040" stay literal.
    field
        .replace("\\040", " ")
        .replace("\\011", "\t")
        .replace("\\012", "\n")
        .replace("\\134", "\\")
}

fn mounts(text: &str) -> BTreeMap<PathBuf, &str> {
    text.lines()
        .filter_map(|line| {
            let mut fields = line.split_ascii_whitespace();
            let device = fields.nth(2)?;
            let name = unescape(fields.nth(1)?);
            if !name.starts_with('/') {
                return None;
            }
            Some((PathBuf::from(name), device))
        })
        .collect()
}

fn group(
    mounts: &BTreeMap<PathBuf, &str>,
    rows: &[Value],
    docker_root: Option<&str>,
) -> BTreeMap<String, Usage> {
    let mut groups = BTreeMap::<String, Usage>::new();
    let mut add = |source: &str, role, service: Option<&str>| {
        let Some((name, device)) = Path::new(source)
            .ancestors()
            .find_map(|p| mounts.get_key_value(p))
        else {
            return;
        };
        let group = groups.entry((*device).to_owned()).or_default();
        group.names.insert(name.to_string_lossy().to_string());
        group.roles.insert(role);
        if let Some(name) = service
            && !name.is_empty()
        {
            group
                .services
                .insert(name.trim_start_matches('/').to_owned());
        }
    };
    add("/", "Système", None);
    add("/opt/dockpilot/state", "Projets et sauvegardes", None);
    add("/opt/dockpilot/backups", "Sauvegardes", None);
    if let Some(path) = docker_root {
        add(path, "Docker", None);
    }
    for row in rows {
        for mount in row["Mounts"].as_array().into_iter().flatten() {
            if matches!(mount["Type"].as_str(), Some("bind" | "volume"))
                && let Some(src) = mount["Source"].as_str()
            {
                add(src, "Données", row["Names"][0].as_str());
            }
        }
    }
    groups
}

fn capacity(stat: &libc::statvfs) -> Option<Value> {
    let unit = stat.f_frsize;
    let total = stat.f_blocks.checked_mul(unit)?;
    let free = stat.f_bfree.checked_mul(unit)?;
    // f_bavail excludes the root reservation. On a filesystem over quota
    // negative availability may be exposed as an unsigned value.
    let available = (stat.f_bavail as i64).max(0) as u64;
    let available = available.checked_mul(unit)?.min(free);
    let used = total.checked_sub(free)?;
    let usable = used.checked_add(available)?;
    let inodes = stat.f_files;
    let free_inodes = ((stat.f_favail as i64).max(0) as u64).min(inodes);
    Some(json!({
        "total":total, "available":available, "used":used, "usable":usable,
        "usedPercent":(total>0).then_some(if usable == 0 { 100.0 } else { 100. * used as f64 / usable as f64 }),
        "inodes":(inodes>0).then_some(inodes), "freeInodes":(inodes>0).then_some(free_inodes),
        "inodePercent":(inodes>0).then_some(100. * (inodes-free_inodes) as f64 / inodes as f64),
    }))
}

pub(super) fn stats(name: &str) -> Option<Value> {
    let path = CString::new(name).ok()?;
    let mut buf = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: path is a NUL-terminated string, statvfs initializes buf on success.
    unsafe {
        if libc::statvfs(path.as_ptr(), buf.as_mut_ptr()) != 0 {
            return None;
        }
        capacity(&buf.assume_init())
    }
}

pub(super) fn list(rows: &[Value], docker_root: Option<&str>) -> Value {
    let mut disks = Vec::new();
    let Ok(input) = fs::read_to_string("/proc/self/mountinfo") else {
        return Value::Null;
    };
    let mounts = mounts(&input);
    for (_, usage) in group(&mounts, rows, docker_root) {
        let Some(name) = usage.names.first() else {
            continue;
        };
        let mut row = stats(name).unwrap_or_else(|| json!({}));
        row["name"] = json!(name);
        row["mounts"] = json!(usage.names);
        row["services"] = json!(usage.services);
        row["roles"] = json!(usage.roles);
        disks.push(row);
    }
    Value::Array(disks)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn data_and_backup_aliases_share_device_not_root() {
        let input = "1 0 8:0 / / rw - ext4 /dev/x rw\n2 1 8:1 / /mnt/mes\\040photos rw - ext4 /dev/y rw\n3 1 8:1 /backup /opt/dockpilot/backups rw - ext4 /dev/y rw\n4 1 8:2 / /var/lib/docker rw - ext4 /dev/z rw";
        let rows = [
            json!({"Names":["/photos"],"Mounts":[{"Type":"bind","Source":"/mnt/mes photos/a"}]}),
            json!({"Names":["/other"],"Mounts":[{"Type":"bind","Source":"/mnt/mes photos_old/a"}]}),
        ];
        let devices = group(&mounts(input), &rows, Some("/var/lib/docker"));
        assert_eq!(devices.len(), 3);
        assert!(devices["8:1"].roles.contains("Sauvegardes"));
        assert!(devices["8:1"].services.contains("photos"));
        assert!(devices["8:0"].services.contains("other"));
        assert!(devices["8:2"].roles.contains("Docker"));
    }

    #[test]
    fn reservations_and_inodes_are_independent() {
        // SAFETY: statvfs is a C structure of integers.
        let mut sample: libc::statvfs = unsafe { std::mem::zeroed() };
        sample.f_blocks = 100;
        sample.f_bfree = 10;
        sample.f_bavail = 0;
        sample.f_frsize = 1024;
        let result = capacity(&sample).unwrap();
        assert_eq!(result["available"], 0);
        assert_eq!(result["usedPercent"], 100.);
        assert!(result["inodePercent"].is_null());
        sample.f_bavail = 10;
        sample.f_files = 50;
        let result = capacity(&sample).unwrap();
        assert_eq!(result["usedPercent"], 90.);
        assert_eq!(result["inodePercent"], 100.);
    }
}
