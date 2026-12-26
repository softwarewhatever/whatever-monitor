//! The kind of memory of an AMD card, which the driver only tells through a query to its device file.
//! Any user may make it.

use std::{
    fs::{self, File},
    io,
    os::fd::AsRawFd,
    path::Path,
};

use monitor_core::{FailureCause, VramKind};

/// `struct drm_amdgpu_info` of the kernel's `amdgpu_drm.h`, for queries without parameters.
#[repr(C)]
struct Request {
    /// A pointer. It takes 64 bits on every architecture.
    answer: u64,
    answer_size: u32,
    query: u32,
    parameters: [u32; 4],
}

/// `DRM_IOCTL_AMDGPU_INFO`: write (1), the size of the request, DRM's letter, and the command.
const INFO: u32 = 1 << 30 | (size_of::<Request>() as u32) << 16 | (b'd' as u32) << 8 | 0x45;
/// `AMDGPU_INFO_DEV_INFO`, answered with a `struct drm_amdgpu_info_device`.
const DEVICE_INFO: u32 = 0x16;
/// Where `vram_type` is in it. The kernel never moves a field, since programs depend on that.
const KIND_OFFSET: usize = 176;

pub(super) fn read_kind(device: &Path) -> Result<VramKind, FailureCause> {
    let node = fs::read_dir(device.join("drm"))?
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .find(|name| name.starts_with("renderD"))
        .ok_or(FailureCause::Missing)?;
    let file = File::open(Path::new("/dev/dri").join(node))?;

    let mut answer = [0_u8; KIND_OFFSET + size_of::<u32>()];
    let request = Request {
        answer: answer.as_mut_ptr().expose_provenance() as u64,
        answer_size: answer.len() as u32,
        query: DEVICE_INFO,
        parameters: [0; 4],
    };
    // SAFETY: the kernel only reads `request`, whose layout is the one it expects, and writes at
    // most `answer_size` bytes to `answer`. Both outlive the call.
    let result = unsafe { libc::ioctl(file.as_raw_fd(), INFO as _, &raw const request) };
    if result != 0 {
        return Err(io::Error::last_os_error().into());
    }
    let mut number = [0; size_of::<u32>()];
    number.copy_from_slice(&answer[KIND_OFFSET..]);
    from_number(u32::from_ne_bytes(number)).ok_or(FailureCause::Malformed)
}

/// The `AMDGPU_VRAM_TYPE_*` constants.
fn from_number(number: u32) -> Option<VramKind> {
    Some(match number {
        2 => VramKind::Ddr2,
        3 => VramKind::Gddr3,
        4 => VramKind::Gddr4,
        5 => VramKind::Gddr5,
        6 => VramKind::Hbm,
        7 => VramKind::Ddr3,
        8 => VramKind::Ddr4,
        9 => VramKind::Gddr6,
        10 => VramKind::Ddr5,
        11 => VramKind::Lpddr4,
        12 => VramKind::Lpddr5,
        13 => VramKind::Hbm3e,
        14 => VramKind::Hbm4,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_request_is_the_one_the_kernel_expects() {
        assert_eq!(INFO, 0x4020_6445);
        assert_eq!(size_of::<Request>(), 32);
    }

    #[test]
    fn says_why_the_kind_is_unknown() {
        let folder = tempfile::tempdir().unwrap();
        assert_eq!(read_kind(folder.path()), Err(FailureCause::Missing));
        assert_eq!(from_number(0), None);
    }
}
