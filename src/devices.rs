use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::process::Command;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PartitionInfo {
    pub name: String,
    pub path: String,
    pub size_bytes: u64,
    pub fstype: Option<String>,
    pub label: Option<String>,
    pub mountpoints: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BlockDevice {
    pub name: String,
    pub path: String,
    pub size_bytes: u64,
    pub model: String,
    pub vendor: String,
    pub transport: String,
    pub removable: bool,
    pub read_only: bool,
    pub has_system_mount: bool,
    pub partitions: Vec<PartitionInfo>,
}

#[derive(Debug, Deserialize)]
struct LsblkOutput {
    blockdevices: Vec<LsblkDevice>,
}

#[derive(Debug, Deserialize)]
struct LsblkDevice {
    name: String,
    path: Option<String>,
    #[serde(rename = "type")]
    dev_type: Option<String>,
    size: Option<u64>,
    model: Option<String>,
    vendor: Option<String>,
    tran: Option<String>,
    rm: Option<bool>,
    ro: Option<bool>,
    fstype: Option<String>,
    label: Option<String>,
    mountpoints: Option<Vec<Option<String>>>,
    children: Option<Vec<LsblkDevice>>,
}

const SYSTEM_MOUNTS: &[&str] = &["/", "/boot", "/boot/efi", "/home", "/var", "/usr", "/nix"];

/// Discover physical block devices on Linux using `lsblk --json -b`.
/// By default returns only safe USB/removable target drives unless `include_fixed` is true.
pub fn list_devices(include_fixed: bool) -> Result<Vec<BlockDevice>> {
    let output = Command::new(crate::writer::find_binary("lsblk"))
        .args([
            "--json",
            "--bytes",
            "--output",
            "NAME,PATH,TYPE,SIZE,MODEL,VENDOR,TRAN,RM,RO,FSTYPE,LABEL,MOUNTPOINTS",
        ])
        .output()
        .context("failed to execute `lsblk` — is util-linux installed?")?;

    if !output.status.success() {
        anyhow::bail!(
            "`lsblk` exited with {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
    }

    parse_lsblk_json(&String::from_utf8_lossy(&output.stdout), include_fixed)
}

pub fn parse_lsblk_json(json_str: &str, include_fixed: bool) -> Result<Vec<BlockDevice>> {
    let parsed: LsblkOutput =
        serde_json::from_str(json_str).context("failed to parse lsblk JSON output")?;

    let mut devices = Vec::new();
    for dev in parsed.blockdevices {
        if dev.dev_type.as_deref() != Some("disk") {
            continue;
        }
        // Skip loop, zram, sr (optical), and zero-byte devices
        if dev.name.starts_with("loop")
            || dev.name.starts_with("zram")
            || dev.name.starts_with("sr")
        {
            continue;
        }
        let size_bytes = dev.size.unwrap_or(0);
        if size_bytes == 0 {
            continue;
        }

        let transport = dev.tran.clone().unwrap_or_default().to_lowercase();
        let removable = dev.rm.unwrap_or(false);
        let is_usb_or_removable = transport == "usb" || removable;

        let mut partitions = Vec::new();
        let mut has_system_mount = false;

        let self_mounts = collect_mounts(&dev.mountpoints);
        if self_mounts.iter().any(|m| is_system_mount(m)) {
            has_system_mount = true;
        }

        if let Some(children) = dev.children {
            for child in children {
                let child_mounts = collect_mounts(&child.mountpoints);
                if child_mounts.iter().any(|m| is_system_mount(m)) {
                    has_system_mount = true;
                }
                let child_path = child
                    .path
                    .unwrap_or_else(|| format!("/dev/{}", child.name));
                partitions.push(PartitionInfo {
                    name: child.name,
                    path: child_path,
                    size_bytes: child.size.unwrap_or(0),
                    fstype: child.fstype,
                    label: child.label,
                    mountpoints: child_mounts,
                });
            }
        }

        if !include_fixed && (!is_usb_or_removable || has_system_mount) {
            continue;
        }

        let path = dev.path.unwrap_or_else(|| format!("/dev/{}", dev.name));
        devices.push(BlockDevice {
            name: dev.name,
            path,
            size_bytes,
            model: dev.model.unwrap_or_default().trim().to_string(),
            vendor: dev.vendor.unwrap_or_default().trim().to_string(),
            transport: if transport.is_empty() {
                "unknown".to_string()
            } else {
                transport
            },
            removable,
            read_only: dev.ro.unwrap_or(false),
            has_system_mount,
            partitions,
        });
    }

    Ok(devices)
}

fn collect_mounts(raw: &Option<Vec<Option<String>>>) -> Vec<String> {
    raw.as_ref()
        .map(|v| {
            v.iter()
                .filter_map(|m| m.as_ref())
                .filter(|s| !s.is_empty())
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

fn is_system_mount(mount: &str) -> bool {
    SYSTEM_MOUNTS.contains(&mount) || mount.starts_with("/sys") || mount == "[SWAP]"
}

pub fn format_bytes(bytes: u64) -> String {
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    const KIB: f64 = 1024.0;
    let b = bytes as f64;
    if b >= GIB {
        format!("{:.2} GiB", b / GIB)
    } else if b >= MIB {
        format!("{:.1} MiB", b / MIB)
    } else if b >= KIB {
        format!("{:.1} KiB", b / KIB)
    } else {
        format!("{} B", bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_system_disks_and_keeps_usb() {
        let sample = r#"{
            "blockdevices": [
                {
                    "name": "nvme0n1",
                    "path": "/dev/nvme0n1",
                    "type": "disk",
                    "size": 512110190592,
                    "model": "Samsung SSD 980",
                    "vendor": null,
                    "tran": "nvme",
                    "rm": false,
                    "ro": false,
                    "mountpoints": [null],
                    "children": [
                        {"name": "nvme0n1p1", "path": "/dev/nvme0n1p1", "size": 536870912, "mountpoints": ["/boot/efi"]},
                        {"name": "nvme0n1p2", "path": "/dev/nvme0n1p2", "size": 511570000000, "mountpoints": ["/"]}
                    ]
                },
                {
                    "name": "sdb",
                    "path": "/dev/sdb",
                    "type": "disk",
                    "size": 31000000000,
                    "model": "Ultra Fit",
                    "vendor": "SanDisk",
                    "tran": "usb",
                    "rm": true,
                    "ro": false,
                    "mountpoints": [null],
                    "children": [
                        {"name": "sdb1", "path": "/dev/sdb1", "size": 30990000000, "fstype": "vfat", "label": "WINDOWS", "mountpoints": ["/run/media/user/WINDOWS"]}
                    ]
                }
            ]
        }"#;

        let usb_only = parse_lsblk_json(sample, false).unwrap();
        assert_eq!(usb_only.len(), 1);
        assert_eq!(usb_only[0].path, "/dev/sdb");
        assert_eq!(usb_only[0].vendor, "SanDisk");
        assert!(!usb_only[0].has_system_mount);

        let all = parse_lsblk_json(sample, true).unwrap();
        assert_eq!(all.len(), 2);
        assert!(all[0].has_system_mount);
    }
}
