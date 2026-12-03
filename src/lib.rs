//! Rufix core — clean-room Rufus 4.17 parity for Linux.
//!
//! No presets are provided anywhere in this crate: the user gets the exact
//! controls, compatibility rules and Windows User Experience options of Rufus.

pub mod badblocks;
pub mod devices;
pub mod hash;
pub mod iso;
pub mod options;
pub mod rules;
pub mod verify;
pub mod wizard;
pub mod writer;
pub mod wue;
