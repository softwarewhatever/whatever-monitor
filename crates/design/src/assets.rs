use std::borrow::Cow;

use gpui::{AssetSource, Result, SharedString};

/// The icon of a memory module, usable wherever the name of a `gpui-m3` icon is.
pub const MEMORY_ICON: &str = "design/memory.svg";
/// The icon of a graphics card.
pub const GPU_ICON: &str = "design/gpu.svg";
/// The icon of a disk.
pub const DISK_ICON: &str = "design/disk.svg";
/// The icon of a network adapter.
pub const NETWORK_ICON: &str = "design/network.svg";
pub const BATTERY_ICON: &str = "design/battery.svg";
pub const LAPTOP_ICON: &str = "design/laptop.svg";
/// The icon of a motherboard.
pub const BOARD_ICON: &str = "design/board.svg";
pub const PAUSE_ICON: &str = "design/pause.svg";
pub const PLAY_ICON: &str = "design/play.svg";
/// Tiles of different sizes.
pub const TILES_ICON: &str = "design/tiles.svg";
/// What something is dragged by.
pub(crate) const GRIP: &str = "design/grip.svg";
/// What something is resized by, in its bottom right corner.
pub(crate) const RESIZE: &str = "design/resize.svg";
pub(crate) const MINIMIZE: &str = "design/window-minimize.svg";
pub(crate) const MAXIMIZE: &str = "design/window-maximize.svg";
pub(crate) const RESTORE: &str = "design/window-restore.svg";

const ICONS: [(&str, &[u8]); 15] = [
    (NETWORK_ICON, include_bytes!("../assets/icons/network.svg")),
    (BATTERY_ICON, include_bytes!("../assets/icons/battery.svg")),
    (LAPTOP_ICON, include_bytes!("../assets/icons/laptop.svg")),
    (BOARD_ICON, include_bytes!("../assets/icons/board.svg")),
    (MEMORY_ICON, include_bytes!("../assets/icons/memory.svg")),
    (GPU_ICON, include_bytes!("../assets/icons/gpu.svg")),
    (DISK_ICON, include_bytes!("../assets/icons/disk.svg")),
    (PAUSE_ICON, include_bytes!("../assets/icons/pause.svg")),
    (PLAY_ICON, include_bytes!("../assets/icons/play.svg")),
    (TILES_ICON, include_bytes!("../assets/icons/tiles.svg")),
    (GRIP, include_bytes!("../assets/icons/grip.svg")),
    (RESIZE, include_bytes!("../assets/icons/resize.svg")),
    (
        MINIMIZE,
        include_bytes!("../assets/icons/window-minimize.svg"),
    ),
    (
        MAXIMIZE,
        include_bytes!("../assets/icons/window-maximize.svg"),
    ),
    (
        RESTORE,
        include_bytes!("../assets/icons/window-restore.svg"),
    ),
];

/// Google Sans Flex, in the weights of the type scale. As a single variable file it would lose them:
/// GPUI draws those only at their default weight.
pub(crate) const FONTS: [&[u8]; 4] = [
    include_bytes!("../assets/fonts/GoogleSansFlex-Regular.ttf"),
    include_bytes!("../assets/fonts/GoogleSansFlex-Medium.ttf"),
    include_bytes!("../assets/fonts/GoogleSansFlex-SemiBold.ttf"),
    include_bytes!("../assets/fonts/GoogleSansFlex-Bold.ttf"),
];

/// The icons and fonts of `gpui-m3`, and the few icons it lacks.
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        match ICONS.iter().find(|(name, _)| *name == path) {
            Some((_, bytes)) => Ok(Some(Cow::Borrowed(bytes))),
            None => gpui_m3::Assets.load(path),
        }
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut found = gpui_m3::Assets.list(path)?;
        let own = ICONS.iter().filter(|(name, _)| name.starts_with(path));
        found.extend(own.map(|(name, _)| SharedString::from(*name)));
        Ok(found)
    }
}
