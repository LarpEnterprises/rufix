//! Read/write bad-block verification prior to partitioning (Rufus advanced
//! format option). Uses the standard Linux `badblocks` utility.

use anyhow::{Context, Result};
use std::process::Command;

use crate::devices::{list_devices, refuse_system_device};
use crate::options::BadBlocksPasses;
use crate::writer::find_binary;

#[derive(Debug, Clone)]
pub struct BadBlocksReport {
    pub passes: BadBlocksPasses,
    pub tool: String,
    pub bad_blocks: usize,
    pub read_errors: usize,
    pub write_errors: usize,
    pub corruption_errors: usize,
    pub output: String,
}

impl BadBlocksReport {
    pub fn is_clean(&self) -> bool {
        self.bad_blocks == 0
            && self.read_errors == 0
            && self.write_errors == 0
            && self.corruption_errors == 0
    }
}

/// Rufus's 1/2/4-pass test patterns. All four-pass variants write the same
/// four complementary patterns; the SLC/MLC/TLC labels describe media type.
pub fn patterns_for_passes(passes: BadBlocksPasses) -> Vec<u8> {
    match passes {
        BadBlocksPasses::OnePass => vec![0x55],
        BadBlocksPasses::TwoPasses => vec![0x55, 0xaa],
        BadBlocksPasses::FourPassesSlc
        | BadBlocksPasses::FourPassesMlc
        | BadBlocksPasses::FourPassesTlc => vec![0x55, 0xaa, 0xff, 0x00],
    }
}

/// Build the complete `badblocks` command (without the executable itself).
pub fn build_badblocks_args(device_path: &str, passes: BadBlocksPasses) -> Vec<String> {
    let mut args = vec![
        "-w".to_string(), // destructive read-write test
        "-s".to_string(), // show progress
        "-v".to_string(), // verbose (required for a machine-parsable summary)
    ];
    for pattern in patterns_for_passes(passes) {
        args.push("-t".to_string());
        args.push(format!("0x{pattern:02x}"));
    }
    args.push(device_path.to_string());
    args
}

/// Parse the verbose `badblocks` summary into error counts.
pub fn parse_badblocks_output(output: &str) -> (usize, usize, usize, usize) {
    let (mut bad, mut read, mut write, mut corruption) = (0, 0, 0, 0);
    for line in output.lines() {
        let lower = line.to_ascii_lowercase();
        let words: Vec<&str> = lower.split_whitespace().collect();
        for i in 1..words.len() {
            let previous = match words[i - 1].parse::<usize>() {
                Ok(n) => n,
                Err(_) => continue,
            };
            match (words[i], words.get(i + 1)) {
                ("bad", Some(&"blocks")) => bad += previous,
                ("read", Some(&"errors")) => read += previous,
                ("write", Some(&"errors")) => write += previous,
                ("corruption", Some(&"errors")) => corruption += previous,
                _ => {}
            }
        }
    }
    (bad, read, write, corruption)
}

fn ensure_safe_target(device_path: &str, disk_size: u64) -> Result<()> {
    if disk_size == 0 {
        anyhow::bail!("REFUSED: {} reports a zero-sized device", device_path);
    }
    refuse_system_device(device_path)?;

    // Only removable/USB media may be destructively scanned by default.
    if let Ok(devices) = list_devices(false, true) {
        if let Some(dev) = devices
            .iter()
            .find(|d| d.path == device_path || d.name == device_path)
        {
            if dev.has_system_mount
                || dev
                    .partitions
                    .iter()
                    .any(|p| !p.mountpoints.is_empty())
            {
                anyhow::bail!("REFUSED: {device_path} has mounted partitions");
            }
            if dev.transport != "usb" && !dev.removable {
                anyhow::bail!(
                    "REFUSED: {device_path} is not USB and not removable (transport={})",
                    dev.transport
                );
            }
        }
    }
    Ok(())
}

/// Run a destructive bad-block scan on an unmounted, non-system device.
pub fn run_bad_blocks_check(
    device_path: &str,
    disk_size: u64,
    passes: BadBlocksPasses,
) -> Result<BadBlocksReport> {
    ensure_safe_target(device_path, disk_size)?;

    let exe = find_binary("badblocks");
    let args = build_badblocks_args(device_path, passes);
    let output = Command::new(&exe)
        .args(&args)
        .output()
        .with_context(|| format!("failed to execute `badblocks` ({})", exe.display()))?;

    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let (bad_blocks, read_errors, write_errors, corruption_errors) = parse_badblocks_output(&text);

    Ok(BadBlocksReport {
        passes,
        tool: "badblocks".to_string(),
        bad_blocks,
        read_errors,
        write_errors,
        corruption_errors,
        output: text,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_native_pass_patterns() {
        assert_eq!(patterns_for_passes(BadBlocksPasses::OnePass), vec![0x55]);
        assert_eq!(patterns_for_passes(BadBlocksPasses::TwoPasses), vec![0x55, 0xaa]);
        assert_eq!(
            patterns_for_passes(BadBlocksPasses::FourPassesTlc),
            vec![0x55, 0xaa, 0xff, 0x00]
        );
        let args = build_badblocks_args("/dev/sdb", BadBlocksPasses::TwoPasses);
        assert_eq!(args[0..3], ["-w", "-s", "-v"]);
        assert!(args.contains(&"0x55".to_string()));
        assert!(args.contains(&"0xaa".to_string()));
        assert_eq!(args.last().unwrap(), "/dev/sdb");
    }

    #[test]
    fn parses_verbose_summary() {
        let text = "Pass 1: 0 bad blocks found\n\
                    12 bad blocks found\n\
                    3 read errors detected\n\
                    4 write errors detected\n\
                    5 corruption errors detected\n";
        assert_eq!(parse_badblocks_output(text), (12, 3, 4, 5));
    }
}
