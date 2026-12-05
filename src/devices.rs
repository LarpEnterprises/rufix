//! Linux block-device discovery via `lsblk --json -b`.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartitionInfo {
    pub name: String,
    pub path: String,
    pub size_bytes: u64,
    pub fstype: Option<String>,
    pub label: Option<String>,
    pub mountpoints: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockDevice {
    pub name: String,
    pub path: String,
    pub size_bytes: u64,
    pub model: String,
    pub vendor: String,
    pub transport: String,
    pub removable: bool,
    /// True when `tran == "usb"`.
    pub is_usb: bool,
    /// Physical sector size (`PHY-SEC`, falling back to `LOG-SEC`, then 512).
    pub sector_size: u32,
    /// Filesystem label reported by lsblk for the whole disk, when any.
    pub label: Option<String>,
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
    #[serde(rename = "phy-sec")]
    phy_sec: Option<u64>,
    #[serde(rename = "log-sec")]
    log_sec: Option<u64>,
    fstype: Option<String>,
    label: Option<String>,
    mountpoints: Option<Vec<Option<String>>>,
    children: Option<Vec<LsblkDevice>>,
}

const SYSTEM_MOUNTS: &[&str] = &["/", "/boot", "/boot/efi", "/home", "/var", "/usr", "/nix"];

/// Discover physical block devices.
///
/// * `list_usb_hard_drives == false` (Rufus default): only USB removable media
///   are returned. Non-removable USB disks require the advanced toggle.
/// * `include_all_fixed == true`: every non-loop/zram/optical disk is returned
///   (used by the CLI when the user explicitly targets a device by path), but
///   `has_system_mount` is still computed accurately so callers can refuse it.
pub fn list_devices(list_usb_hard_drives: bool, include_all_fixed: bool) -> Result<Vec<BlockDevice>> {
    let output = Command::new(crate::writer::find_binary("lsblk"))
        .args([
            "--json",
            "--bytes",
            "--output",
            "NAME,PATH,TYPE,SIZE,MODEL,VENDOR,TRAN,RM,RO,PHY-SEC,LOG-SEC,FSTYPE,LABEL,MOUNTPOINTS",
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

    parse_lsblk_json(
        &String::from_utf8_lossy(&output.stdout),
        list_usb_hard_drives,
        include_all_fixed,
    )
}

pub fn parse_lsblk_json(
    json_str: &str,
    list_usb_hard_drives: bool,
    include_all_fixed: bool,
) -> Result<Vec<BlockDevice>> {
    let parsed: LsblkOutput =
        serde_json::from_str(json_str).context("failed to parse lsblk JSON output")?;

    let mut devices = Vec::new();
    for dev in parsed.blockdevices {
        if dev.dev_type.as_deref() != Some("disk") {
            continue;
        }
        // Skip loop, zram and optical devices.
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
        let is_usb = transport == "usb";

        let mut partitions = Vec::new();
        let mut has_system_mount = false;
        let self_mounts = collect_mounts(&dev.mountpoints);
        if self_mounts.iter().any(|m| is_system_mount(m)) {
            has_system_mount = true;
        }

        if let Some(children) = dev.children {
            for child in children {
                let child_mounts = collect_mounts(&child.mountpoints);
                if child_mounts.iter().any(|m| is_system_mount(m))
                    || descendants_have_system_mount(&child)
                {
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

        if !include_all_fixed {
            // USB removable media always; USB hard drives only via the toggle.
            if !is_usb || (!removable && !list_usb_hard_drives) || has_system_mount {
                continue;
            }
        }

        let sector_size = dev
            .phy_sec
            .or(dev.log_sec)
            .unwrap_or(512)
            .clamp(512, 65536) as u32;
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
            is_usb,
            sector_size,
            label: dev.label.filter(|s| !s.is_empty()),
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

/// Recursively inspect nested `lsblk` children (e.g. LUKS `crypt` or LVM `lvm`
/// volumes stacked inside a partition) so encrypted/LVM system disks are never
/// misclassified as safe targets.
fn descendants_have_system_mount(dev: &LsblkDevice) -> bool {
    let Some(children) = &dev.children else {
        return false;
    };
    for child in children {
        if collect_mounts(&child.mountpoints)
            .iter()
            .any(|m| is_system_mount(m))
        {
            return true;
        }
        if descendants_have_system_mount(child) {
            return true;
        }
    }
    false
}

fn matches_device_or_partition(source: &str, device_path: &str) -> bool {
    if source == device_path {
        return true;
    }
    if let Some(suffix) = source.strip_prefix(device_path) {
        if let Some(after_p) = suffix.strip_prefix('p') {
            return !after_p.is_empty() && after_p.chars().all(|c| c.is_ascii_digit());
        }
        return !suffix.is_empty() && suffix.chars().all(|c| c.is_ascii_digit());
    }
    false
}

/// Check a `/proc/mounts`-formatted table and refuse only if `device_path` (or
/// any of its partitions) is mounted at a critical system location.
/// Normal removable mounts (e.g. `/run/media/user/USB`) are allowed because
/// the writer unmounts child partitions explicitly before repartitioning.
pub fn refuse_system_mounts_in(mounts_text: &str, device_path: &str) -> Result<()> {
    for line in mounts_text.lines() {
        let mut fields = line.split_whitespace();
        let source = fields.next().unwrap_or("");
        let mountpoint = fields.next().unwrap_or("");
        if matches_device_or_partition(source, device_path)
            && (is_system_mount(mountpoint) || mountpoint == "[SWAP]")
        {
            anyhow::bail!(
                "REFUSED: {device_path} ({source}) is mounted on protected system path '{mountpoint}'"
            );
        }
    }
    Ok(())
}

/// Force a device path to be rejected when it (or any child partition) is
/// mounted at a system location. Used by every destructive entry point.
pub fn refuse_system_device(path: &str) -> Result<()> {
    let mounts = std::fs::read_to_string("/proc/mounts").unwrap_or_default();
    refuse_system_mounts_in(&mounts, path)?;

    if let Ok(all) = list_devices(false, true) {
        if let Some(dev) = all.iter().find(|d| d.path == path || d.name == path) {
            if dev.has_system_mount {
                anyhow::bail!(
                    "REFUSED: {} contains a mounted system filesystem (/, /boot, /home, etc.)",
                    dev.path
                );
            }
        }
    }
    Ok(())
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

/// Returns true when a line from `udevadm monitor --udev --subsystem-match=block`
/// represents a relevant block device hotplug event (ignoring banners and
/// virtual loop/zram noise).
pub fn is_udev_block_event_line(line: &str) -> bool {
    let trimmed = line.trim();
    if !trimmed.starts_with("UDEV") {
        return false;
    }
    if trimmed.contains("/block/loop") || trimmed.contains("/block/zram") {
        return false;
    }
    trimmed.contains(" add ") || trimmed.contains(" remove ") || trimmed.contains(" change ")
}

/// Event-driven, zero-polling Linux block-device hotplug monitor backed by
/// `udevadm monitor --udev --subsystem-match=block`.
///
/// The child process blocks in kernel epoll until udev processes a block event,
/// consuming ~0% CPU while idle. Bursts of events (e.g. disk + partitions on
/// USB insertion) are debounced into a single notification.
pub struct BlockDeviceMonitor {
    child: Arc<Mutex<Option<Child>>>,
    rx: Arc<Mutex<mpsc::Receiver<()>>>,
}

impl BlockDeviceMonitor {
    /// Start monitoring block-device hotplug events. Returns `Err` if `udevadm`
    /// cannot be spawned.
    pub fn start(debounce: Duration) -> Result<Self> {
        let mut child = Command::new(crate::writer::find_binary("udevadm"))
            .args(["monitor", "--udev", "--subsystem-match=block"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .context("failed to spawn `udevadm monitor` for USB hotplug detection")?;

        let stdout = child
            .stdout
            .take()
            .context("`udevadm monitor` did not provide stdout")?;
        let child_handle = Arc::new(Mutex::new(Some(child)));

        let (raw_tx, raw_rx) = mpsc::channel::<()>();
        let (out_tx, out_rx) = mpsc::sync_channel::<()>(1);

        std::thread::Builder::new()
            .name("rufix-udev-reader".into())
            .spawn(move || {
                let reader = BufReader::new(stdout);
                for line in reader.lines() {
                    let Ok(line) = line else { break };
                    if is_udev_block_event_line(&line) && raw_tx.send(()).is_err() {
                        break;
                    }
                }
            })
            .context("failed to spawn udev reader thread")?;

        std::thread::Builder::new()
            .name("rufix-udev-debounce".into())
            .spawn(move || {
                while raw_rx.recv().is_ok() {
                    // Drain any follow-up events in the same hotplug burst.
                    while raw_rx.recv_timeout(debounce).is_ok() {}
                    match out_tx.try_send(()) {
                        Ok(()) | Err(mpsc::TrySendError::Full(())) => {}
                        Err(mpsc::TrySendError::Disconnected(())) => break,
                    }
                }
            })
            .context("failed to spawn udev debounce thread")?;

        Ok(Self {
            child: child_handle,
            rx: Arc::new(Mutex::new(out_rx)),
        })
    }

    /// Cloneable receiver handle for blocking `recv()` on a background task.
    pub fn receiver(&self) -> Arc<Mutex<mpsc::Receiver<()>>> {
        Arc::clone(&self.rx)
    }
}

impl Drop for BlockDeviceMonitor {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.child.lock() {
            if let Some(mut child) = guard.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"{
        "blockdevices": [
            {
                "name": "nvme0n1", "path": "/dev/nvme0n1", "type": "disk",
                "size": 512110190592, "model": "Samsung SSD 980", "vendor": null,
                "tran": "nvme", "rm": false, "ro": false,
                "phy-sec": 512, "log-sec": 512,
                "mountpoints": [null],
                "children": [
                    {"name": "nvme0n1p1", "path": "/dev/nvme0n1p1", "size": 536870912, "mountpoints": ["/boot/efi"]},
                    {"name": "nvme0n1p2", "path": "/dev/nvme0n1p2", "size": 511570000000, "mountpoints": ["/"]}
                ]
            },
            {
                "name": "sdb", "path": "/dev/sdb", "type": "disk",
                "size": 31000000000, "model": "Ultra Fit", "vendor": "SanDisk",
                "tran": "usb", "rm": true, "ro": false,
                "phy-sec": 4096, "log-sec": 512, "label": "ULTRA",
                "mountpoints": [null],
                "children": [
                    {"name": "sdb1", "path": "/dev/sdb1", "size": 30990000000,
                     "fstype": "vfat", "label": "WINDOWS", "mountpoints": ["/run/media/user/WINDOWS"]}
                ]
            },
            {
                "name": "sdc", "path": "/dev/sdc", "type": "disk",
                "size": 2000000000000, "model": "USB HDD", "vendor": "WD",
                "tran": "usb", "rm": false, "ro": false,
                "phy-sec": 512, "log-sec": 512,
                "mountpoints": [null]
            }
        ]
    }"#;

    #[test]
    fn default_view_lists_only_usb_removable_media() {
        let devs = parse_lsblk_json(SAMPLE, false, false).unwrap();
        assert_eq!(devs.len(), 1);
        assert_eq!(devs[0].path, "/dev/sdb");
        assert!(devs[0].is_usb);
        assert!(devs[0].removable);
        assert_eq!(devs[0].sector_size, 4096);
        assert_eq!(devs[0].label.as_deref(), Some("ULTRA"));
        assert!(!devs[0].has_system_mount);
    }

    #[test]
    fn usb_hard_drive_toggle_includes_non_removable_usb() {
        let devs = parse_lsblk_json(SAMPLE, true, false).unwrap();
        assert_eq!(devs.len(), 2);
        assert!(devs.iter().any(|d| d.path == "/dev/sdc" && !d.removable));
    }

    #[test]
    fn include_all_fixed_keeps_system_mount_flag() {
        let devs = parse_lsblk_json(SAMPLE, false, true).unwrap();
        assert_eq!(devs.len(), 3);
        assert!(devs.iter().any(|d| d.path == "/dev/nvme0n1" && d.has_system_mount));
    }

    #[test]
    fn refuse_system_mounts_allows_removable_media_and_blocks_system_paths() {
        let mounts = "\
/dev/nvme0n1p2 / btrfs rw 0 0
/dev/nvme0n1p1 /boot/efi vfat rw 0 0
/dev/sda1 /run/media/valerio/RUFIX vfat rw 0 0
";
        assert!(refuse_system_mounts_in(mounts, "/dev/sda").is_ok());
        assert!(refuse_system_mounts_in(mounts, "/dev/nvme0n1").is_err());
    }

    #[test]
    fn udev_block_event_filter_matches_usb_and_skips_noise() {
        assert!(is_udev_block_event_line(
            "UDEV  [1234.567890] add      /devices/pci0000:00/usb1/block/sdb (block)"
        ));
        assert!(is_udev_block_event_line(
            "UDEV  [1235.123456] remove   /devices/pci0000:00/usb1/block/sdb/sdb1 (block)"
        ));
        assert!(is_udev_block_event_line(
            "UDEV  [1236.000000] change   /devices/pci0000:00/usb1/block/sdb (block)"
        ));
        assert!(!is_udev_block_event_line(
            "monitor will print the received events for:"
        ));
        assert!(!is_udev_block_event_line(
            "KERNEL[1234.567890] add      /devices/pci0000:00/usb1/block/sdb (block)"
        ));
        assert!(!is_udev_block_event_line(
            "UDEV  [1234.567890] add      /devices/virtual/block/loop0 (block)"
        ));
        assert!(!is_udev_block_event_line(
            "UDEV  [1234.567890] change   /devices/virtual/block/zram0 (block)"
        ));
    }

    #[test]
    fn nested_luks_and_lvm_system_mounts_mark_parent_disk_protected() {
        let luks_json = r#"{
            "blockdevices": [
                {
                    "name": "sda", "path": "/dev/sda", "type": "disk",
                    "size": 512000000000, "model": "USB SSD", "vendor": "Samsung",
                    "tran": "usb", "rm": true, "ro": false,
                    "phy-sec": 512, "log-sec": 512, "mountpoints": [null],
                    "children": [
                        {
                            "name": "sda1", "path": "/dev/sda1", "type": "part",
                            "size": 511000000000, "mountpoints": [null],
                            "children": [
                                {
                                    "name": "cryptroot", "path": "/dev/mapper/cryptroot", "type": "crypt",
                                    "size": 510900000000, "mountpoints": [null],
                                    "children": [
                                        {
                                            "name": "vg0-root", "path": "/dev/mapper/vg0-root", "type": "lvm",
                                            "size": 510000000000, "mountpoints": ["/"]
                                        }
                                    ]
                                }
                            ]
                        }
                    ]
                }
            ]
        }"#;
        // Filtered out of normal USB list because of nested `/` mount.
        let safe_only = parse_lsblk_json(luks_json, true, false).unwrap();
        assert!(safe_only.is_empty());
        // Still flagged as `has_system_mount` when listing all fixed disks.
        let all = parse_lsblk_json(luks_json, true, true).unwrap();
        assert_eq!(all.len(), 1);
        assert!(all[0].has_system_mount);
    }
}
