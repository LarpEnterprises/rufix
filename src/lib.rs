//! Rufix core — clean-room Rufus 4.17 parity for Linux.
//!
//! No presets are provided anywhere in this crate: the user gets the exact
//! controls, compatibility rules and Windows User Experience options of Rufus.

pub mod badblocks;
pub mod bios_boot;
pub mod ca2023;
pub mod config_file;
pub mod devices;
pub mod distros;
pub mod download;
pub mod fat12;
pub mod hash;
pub mod iso;
pub mod isodb;
pub mod linux_boot;
pub mod notify;
pub mod options;
pub mod payload;
pub mod rules;
pub mod standalone_boot;
pub mod uefi_ntfs;
pub mod update;
pub mod ventoy;
pub mod verify;
pub mod wizard;
pub mod writer;
pub mod wue;
