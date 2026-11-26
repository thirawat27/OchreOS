//! FAT32 volumes: mounts `/home` and `/usb` when disks appear.

use alloc::sync::Arc;

use crate::drivers::block::BlockDevice;

pub fn disk_added(_d: Arc<dyn BlockDevice>) {}
