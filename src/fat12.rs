//! Minimal FAT12 image writer for small boot partitions.
//!
//! Builds a complete, deterministic FAT12 volume in memory from a list of
//! `(path, bytes)` pairs. It only supports what a UEFI boot partition needs:
//! 8.3 upper-case names, nested directories and regular files. No root, loop
//! devices or external tools are involved, so the image can be built (and
//! tested) as an ordinary user.

use anyhow::{bail, Context, Result};
use std::collections::BTreeMap;

const SECTOR: usize = 512;
const DIR_ENTRY: usize = 32;
const ROOT_ENTRIES: usize = 64;
const RESERVED_SECTORS: usize = 1;
const FAT_COPIES: usize = 2;
/// Largest cluster count that is still FAT12 (per the FAT specification).
const FAT12_MAX_CLUSTERS: usize = 4084;

const ATTR_VOLUME_ID: u8 = 0x08;
const ATTR_DIRECTORY: u8 = 0x10;
const ATTR_ARCHIVE: u8 = 0x20;

/// Fixed timestamp (2026-01-01 00:00:00) so identical inputs give identical images.
const FAT_DATE: u16 = ((2026 - 1980) << 9) | (1 << 5) | 1;
const FAT_TIME: u16 = 0;

const ATTR_LFN: u8 = 0x0F;
const LFN_CHARS: usize = 13;
const MAX_LFN: usize = 255;

enum Node {
    Dir(String, BTreeMap<String, Node>),
    File(String, Vec<u8>),
}

impl Node {
    fn name(&self) -> &str {
        match self {
            Node::Dir(n, _) | Node::File(n, _) => n,
        }
    }
}

fn valid_short_char(c: u8) -> bool {
    c.is_ascii_uppercase() || c.is_ascii_digit() || b"$%'-_@~`!(){}^#&".contains(&c)
}

/// Validate and normalise one 8.3 path component (`efi` → `EFI`).
fn short_name(component: &str) -> Result<[u8; 11]> {
    let upper = component.to_ascii_uppercase();
    let (base, ext) = match upper.split_once('.') {
        Some((b, e)) => (b, e),
        None => (upper.as_str(), ""),
    };
    let valid = |s: &str| s.bytes().all(valid_short_char);
    if base.is_empty() || base.len() > 8 || ext.len() > 3 || ext.contains('.') || !valid(base) || !valid(ext) {
        bail!("'{component}' is not a valid FAT 8.3 name");
    }
    let mut out = [b' '; 11];
    out[..base.len()].copy_from_slice(base.as_bytes());
    out[8..8 + ext.len()].copy_from_slice(ext.as_bytes());
    Ok(out)
}

fn label_bytes(label: &str) -> Result<[u8; 11]> {
    let upper = label.to_ascii_uppercase();
    if upper.is_empty()
        || upper.len() > 11
        || !upper.bytes().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'_' || c == b'-')
    {
        bail!("'{label}' is not a valid FAT volume label");
    }
    let mut out = [b' '; 11];
    out[..upper.len()].copy_from_slice(upper.as_bytes());
    Ok(out)
}

/// A component that needs a long-name entry, checked for characters FAT forbids.
fn check_long_name(component: &str) -> Result<()> {
    if component.is_empty()
        || component.encode_utf16().count() > MAX_LFN
        || component.ends_with(['.', ' '])
        || component.chars().any(|c| c < ' ' || "\\/:*?\"<>|".contains(c))
    {
        bail!("'{component}' is not a valid FAT file name");
    }
    Ok(())
}

/// Short name for `name` within a directory whose other short names are
/// `taken`: the 8.3 form itself when it fits, otherwise a `BASE~N.EXT` alias.
/// The flag says whether a long-name entry is needed.
fn short_name_for(name: &str, taken: &[[u8; 11]]) -> Result<([u8; 11], bool)> {
    if name == name.to_ascii_uppercase() {
        if let Ok(short) = short_name(name) {
            return Ok((short, false));
        }
    }
    if let Ok(short) = short_name(name) {
        // Fits 8.3 but has lower case: keep the alias plain, add a long name for the case.
        if !taken.contains(&short) {
            return Ok((short, true));
        }
    }
    check_long_name(name)?;
    let upper = name.to_ascii_uppercase();
    let (base, ext) = match upper.rsplit_once('.') {
        Some((b, e)) => (b, e),
        None => (upper.as_str(), ""),
    };
    let clean = |s: &str, n: usize| -> String {
        s.bytes()
            .filter(|&c| c != b' ' && c != b'.')
            .map(|c| if valid_short_char(c) { c as char } else { '_' })
            .take(n)
            .collect()
    };
    let ext = clean(ext, 3);
    let base = clean(base, 8);
    for n in 1..1_000_000u32 {
        let tail = format!("~{n}");
        let mut alias = [b' '; 11];
        let stem = &base[..base.len().min(8 - tail.len())];
        let stem = if stem.is_empty() { "_" } else { stem };
        let full = format!("{stem}{tail}");
        alias[..full.len()].copy_from_slice(full.as_bytes());
        alias[8..8 + ext.len()].copy_from_slice(ext.as_bytes());
        if !taken.contains(&alias) {
            return Ok((alias, true));
        }
    }
    bail!("could not find a short alias for '{name}'")
}

fn lfn_checksum(short: &[u8; 11]) -> u8 {
    short.iter().fold(0u8, |sum, &c| ((sum & 1) << 7).wrapping_add(sum >> 1).wrapping_add(c))
}

/// Long-name entries for `name`, in on-disk order (last fragment first).
fn lfn_entries(name: &str, short: &[u8; 11]) -> Vec<u8> {
    let mut units: Vec<u16> = name.encode_utf16().collect();
    if units.len() % LFN_CHARS != 0 {
        units.push(0);
        while units.len() % LFN_CHARS != 0 {
            units.push(0xFFFF);
        }
    }
    let count = units.len() / LFN_CHARS;
    let checksum = lfn_checksum(short);
    let mut out = Vec::with_capacity(count * DIR_ENTRY);
    for seq in (1..=count).rev() {
        let chunk = &units[(seq - 1) * LFN_CHARS..seq * LFN_CHARS];
        let mut e = [0u8; DIR_ENTRY];
        e[0] = seq as u8 | if seq == count { 0x40 } else { 0 };
        e[11] = ATTR_LFN;
        e[13] = checksum;
        let offsets = [1, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30];
        for (unit, off) in chunk.iter().zip(offsets) {
            e[off..off + 2].copy_from_slice(&unit.to_le_bytes());
        }
        out.extend(e);
    }
    out
}

/// Directory entries (long-name ones first) for every child, with the
/// cluster and size of each filled in by `place`.
fn entries_len(children: &BTreeMap<String, Node>) -> Result<usize> {
    let mut taken = Vec::new();
    let mut slots = 0;
    for node in children.values() {
        let (short, long) = short_name_for(node.name(), &taken)?;
        taken.push(short);
        slots += 1 + if long { node.name().encode_utf16().count().div_ceil(LFN_CHARS) } else { 0 };
    }
    Ok(slots * DIR_ENTRY)
}

fn insert(root: &mut BTreeMap<String, Node>, path: &str, data: &[u8]) -> Result<()> {
    let parts: Vec<&str> = path.split(['/', '\\']).filter(|p| !p.is_empty()).collect();
    let Some((file, dirs)) = parts.split_last() else {
        bail!("empty path in FAT image");
    };
    let mut cur = root;
    for dir in dirs {
        check_long_name(dir)?;
        let node = cur
            .entry(dir.to_lowercase())
            .or_insert_with(|| Node::Dir(dir.to_string(), BTreeMap::new()));
        cur = match node {
            Node::Dir(_, children) => children,
            Node::File(..) => bail!("'{path}': '{dir}' is already a file"),
        };
    }
    check_long_name(file)?;
    let key = file.to_lowercase();
    if cur.contains_key(&key) {
        bail!("'{path}' appears twice in the FAT image");
    }
    cur.insert(key, Node::File(file.to_string(), data.to_vec()));
    Ok(())
}

fn dir_entry(name: &[u8; 11], attr: u8, cluster: u16, size: u32) -> [u8; DIR_ENTRY] {
    let mut e = [0u8; DIR_ENTRY];
    e[..11].copy_from_slice(name);
    e[11] = attr;
    for off in [14, 22] {
        e[off..off + 2].copy_from_slice(&FAT_TIME.to_le_bytes());
    }
    for off in [16, 18, 24] {
        e[off..off + 2].copy_from_slice(&FAT_DATE.to_le_bytes());
    }
    e[26..28].copy_from_slice(&cluster.to_le_bytes());
    e[28..32].copy_from_slice(&size.to_le_bytes());
    e
}

struct Layout {
    total_sectors: usize,
    fat_sectors: usize,
    root_sectors: usize,
    clusters: usize,
}

impl Layout {
    fn new(size_bytes: u64) -> Result<Self> {
        if size_bytes % SECTOR as u64 != 0 {
            bail!("FAT image size {size_bytes} is not a multiple of {SECTOR}");
        }
        let total_sectors = (size_bytes / SECTOR as u64) as usize;
        let root_sectors = ROOT_ENTRIES * DIR_ENTRY / SECTOR;
        // The FAT size depends on the cluster count, which depends on the FAT
        // size: iterate until it settles (it does within two rounds).
        let mut fat_sectors = 1;
        loop {
            let meta = RESERVED_SECTORS + FAT_COPIES * fat_sectors + root_sectors;
            if meta >= total_sectors {
                bail!("FAT image of {size_bytes} bytes is too small");
            }
            let clusters = total_sectors - meta;
            let needed = ((clusters + 2) * 3).div_ceil(2).div_ceil(SECTOR);
            if needed <= fat_sectors {
                if clusters > FAT12_MAX_CLUSTERS {
                    bail!("FAT image of {size_bytes} bytes is too large for FAT12");
                }
                return Ok(Self { total_sectors, fat_sectors, root_sectors, clusters });
            }
            fat_sectors = needed;
        }
    }

    fn data_start(&self) -> usize {
        (RESERVED_SECTORS + FAT_COPIES * self.fat_sectors + self.root_sectors) * SECTOR
    }
}

fn set_fat12(fat: &mut [u8], cluster: usize, value: u16) {
    let off = cluster * 3 / 2;
    if cluster % 2 == 0 {
        fat[off] = value as u8;
        fat[off + 1] = (fat[off + 1] & 0xF0) | ((value >> 8) as u8 & 0x0F);
    } else {
        fat[off] = (fat[off] & 0x0F) | ((value << 4) as u8);
        fat[off + 1] = (value >> 4) as u8;
    }
}

struct Writer<'a> {
    layout: &'a Layout,
    image: Vec<u8>,
    fat: Vec<u8>,
    next_cluster: usize,
}

impl Writer<'_> {
    /// Reserve a cluster chain big enough for `len` bytes (at least one
    /// cluster) and return its first cluster.
    fn allocate(&mut self, len: usize) -> Result<usize> {
        let count = len.div_ceil(SECTOR).max(1);
        let first = self.next_cluster;
        let last = first + count - 1;
        if last >= self.layout.clusters + 2 {
            bail!(
                "contents do not fit in the {}-byte FAT image ({} bytes free)",
                self.layout.total_sectors * SECTOR,
                (self.layout.clusters + 2 - first) * SECTOR
            );
        }
        for c in first..last {
            set_fat12(&mut self.fat, c, (c + 1) as u16);
        }
        set_fat12(&mut self.fat, last, 0xFFF);
        self.next_cluster = last + 1;
        Ok(first)
    }

    fn put(&mut self, cluster: usize, bytes: &[u8]) {
        let off = self.layout.data_start() + (cluster - 2) * SECTOR;
        self.image[off..off + bytes.len()].copy_from_slice(bytes);
    }

    /// Write a directory's children; returns their directory entries.
    fn write_children(&mut self, children: &BTreeMap<String, Node>, self_cluster: u16) -> Result<Vec<u8>> {
        let mut entries = Vec::new();
        let mut taken = Vec::new();
        for node in children.values() {
            let (short, long) = short_name_for(node.name(), &taken)?;
            taken.push(short);
            if long {
                entries.extend(lfn_entries(node.name(), &short));
            }
            match node {
                Node::File(_, data) => {
                    let size = u32::try_from(data.len()).context("file too large for FAT")?;
                    let cluster = if data.is_empty() { 0 } else { self.allocate(data.len())? };
                    if cluster != 0 {
                        self.put(cluster, data);
                    }
                    entries.extend(dir_entry(&short, ATTR_ARCHIVE, cluster as u16, size));
                }
                Node::Dir(_, sub) => {
                    let len = 2 * DIR_ENTRY + entries_len(sub)?;
                    let cluster = self.allocate(len)?;
                    let mut body = Vec::with_capacity(len);
                    body.extend(dir_entry(b".          ", ATTR_DIRECTORY, cluster as u16, 0));
                    body.extend(dir_entry(b"..         ", ATTR_DIRECTORY, self_cluster, 0));
                    body.extend(self.write_children(sub, cluster as u16)?);
                    self.put(cluster, &body);
                    entries.extend(dir_entry(&short, ATTR_DIRECTORY, cluster as u16, 0));
                }
            }
        }
        Ok(entries)
    }
}

/// Build a FAT12 volume of exactly `size_bytes` holding `files`.
///
/// Paths use `/` or `\` separators. Names that are not plain upper-case 8.3
/// get a VFAT long-name entry plus a `NAME~N.EXT` alias, as any FAT driver
/// (UEFI's included) expects. Fails if the files do not fit.
pub fn build_fat12_image(size_bytes: u64, label: &str, serial: u32, files: &[(&str, &[u8])]) -> Result<Vec<u8>> {
    let layout = Layout::new(size_bytes)?;
    let label = label_bytes(label)?;
    let mut root = BTreeMap::new();
    for (path, data) in files {
        insert(&mut root, path, data)?;
    }
    if DIR_ENTRY + entries_len(&root)? > ROOT_ENTRIES * DIR_ENTRY {
        bail!("too many entries in the FAT root directory");
    }

    let fat_bytes = layout.fat_sectors * SECTOR;
    let mut w = Writer {
        layout: &layout,
        image: vec![0u8; layout.total_sectors * SECTOR],
        fat: vec![0u8; fat_bytes],
        next_cluster: 2,
    };
    set_fat12(&mut w.fat, 0, 0xFF8);
    set_fat12(&mut w.fat, 1, 0xFFF);

    let mut root_dir = dir_entry(&label, ATTR_VOLUME_ID, 0, 0).to_vec();
    root_dir.extend(w.write_children(&root, 0)?);
    let root_off = (RESERVED_SECTORS + FAT_COPIES * layout.fat_sectors) * SECTOR;
    w.image[root_off..root_off + root_dir.len()].copy_from_slice(&root_dir);

    for copy in 0..FAT_COPIES {
        let off = (RESERVED_SECTORS + copy * layout.fat_sectors) * SECTOR;
        w.image[off..off + fat_bytes].copy_from_slice(&w.fat);
    }

    let bs = &mut w.image[..SECTOR];
    bs[0..3].copy_from_slice(&[0xEB, 0x3C, 0x90]);
    bs[3..11].copy_from_slice(b"RUFIX1.0");
    bs[11..13].copy_from_slice(&(SECTOR as u16).to_le_bytes());
    bs[13] = 1; // sectors per cluster
    bs[14..16].copy_from_slice(&(RESERVED_SECTORS as u16).to_le_bytes());
    bs[16] = FAT_COPIES as u8;
    bs[17..19].copy_from_slice(&(ROOT_ENTRIES as u16).to_le_bytes());
    if layout.total_sectors < 0x10000 {
        bs[19..21].copy_from_slice(&(layout.total_sectors as u16).to_le_bytes());
    } else {
        bs[32..36].copy_from_slice(&(layout.total_sectors as u32).to_le_bytes());
    }
    bs[21] = 0xF8; // fixed media
    bs[22..24].copy_from_slice(&(layout.fat_sectors as u16).to_le_bytes());
    bs[24..26].copy_from_slice(&32u16.to_le_bytes()); // sectors per track
    bs[26..28].copy_from_slice(&64u16.to_le_bytes()); // heads
    bs[36] = 0x80; // drive number
    bs[38] = 0x29; // extended boot signature
    bs[39..43].copy_from_slice(&serial.to_le_bytes());
    bs[43..54].copy_from_slice(&label);
    bs[54..62].copy_from_slice(b"FAT12   ");
    // Not BIOS-bootable: the boot code just asks the BIOS to try the next device.
    bs[62..64].copy_from_slice(&[0xCD, 0x18]); // int 18h
    bs[510] = 0x55;
    bs[511] = 0xAA;
    Ok(w.image)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_mib_layout_is_fat12() {
        let l = Layout::new(1024 * 1024).unwrap();
        assert_eq!(l.total_sectors, 2048);
        assert!(l.clusters <= FAT12_MAX_CLUSTERS);
        assert!((l.clusters + 2) * 3 / 2 <= l.fat_sectors * SECTOR);
    }

    #[test]
    fn rejects_long_names_and_overflow() {
        assert!(build_fat12_image(1 << 20, "X", 0, &[("efi/bad:name.efi", b"x")]).is_err());
        assert!(build_fat12_image(1 << 20, "X", 0, &[("a/B.EFI", b"x"), ("A/b.efi", b"y")]).is_err());
        let big = vec![0u8; 1 << 20];
        let err = build_fat12_image(1 << 20, "X", 0, &[("big.bin", &big)]).unwrap_err();
        assert!(err.to_string().contains("do not fit"), "{err}");
    }

    #[test]
    fn fat12_packing_round_trips() {
        let mut fat = vec![0u8; 16];
        for (c, v) in [(2, 0x123), (3, 0xABC), (4, 0xFFF), (5, 0x001)] {
            set_fat12(&mut fat, c, v);
        }
        let get = |c: usize| {
            let off = c * 3 / 2;
            let pair = u16::from_le_bytes([fat[off], fat[off + 1]]);
            if c % 2 == 0 { pair & 0xFFF } else { pair >> 4 }
        };
        assert_eq!([get(2), get(3), get(4), get(5)], [0x123, 0xABC, 0xFFF, 0x001]);
    }

    #[test]
    fn long_names_get_unique_aliases_and_checksummed_lfn_entries() {
        let (a, long_a) = short_name_for("exfat_ia32.efi", &[]).unwrap();
        assert!(long_a);
        assert_eq!(&a, b"EXFAT_~1EFI");
        let (b, _) = short_name_for("exfat_aa64.efi", &[a]).unwrap();
        assert_eq!(&b, b"EXFAT_~2EFI");
        assert_eq!(short_name_for("BOOT", &[]).unwrap(), (*b"BOOT       ", false));
        assert_eq!(short_name_for("boot", &[]).unwrap(), (*b"BOOT       ", true));
        let lfn = lfn_entries("exfat_ia32.efi", &a);
        assert_eq!(lfn.len(), 2 * DIR_ENTRY);
        assert_eq!(lfn[0], 0x42);
        assert_eq!(lfn[DIR_ENTRY], 0x01);
        assert_eq!(lfn[13], lfn_checksum(&a));
    }

    #[test]
    fn same_input_gives_same_image() {
        let files: &[(&str, &[u8])] = &[("efi/boot/bootx64.efi", b"loader"), ("efi/rufus/ntfs_x64.efi", b"drv")];
        let a = build_fat12_image(1 << 20, "UEFI_NTFS", 1, files).unwrap();
        let b = build_fat12_image(1 << 20, "UEFI_NTFS", 1, files).unwrap();
        assert_eq!(a, b);
        assert_eq!(a.len(), 1 << 20);
    }
}
