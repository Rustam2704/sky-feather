//! Translation of the C# folder `Pens/`: pen profiles, the OTD index and sync, the
//! resolver, plus a small `hid` module replacing HidSharp on Linux.

pub mod device_profile;
pub mod generic_digitizer_probe;
pub mod hid;
pub mod known_pen_profiles;
pub mod otd_profile_index;
pub mod otd_sync_service;
pub mod pen_database;
pub mod pen_profile_resolver;
pub mod udev_access;

pub use sky_feather_base::pens::*;
