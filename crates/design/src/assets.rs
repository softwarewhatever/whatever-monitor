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
pub(crate) const CHART_AUTO_ICON: &str = "design/chart-auto.svg";
pub(crate) const CHART_LINE_ICON: &str = "design/chart-line.svg";
pub(crate) const CHART_AREA_ICON: &str = "design/chart-area.svg";
pub(crate) const CHART_BARS_ICON: &str = "design/chart-bars.svg";
pub(crate) const CHART_STEPS_ICON: &str = "design/chart-steps.svg";
pub(crate) const CHART_DENSE_ICON: &str = "design/chart-dense.svg";
pub(crate) const CHART_STACKED_ICON: &str = "design/chart-stacked.svg";
/// What something is dragged by.
pub(crate) const GRIP: &str = "design/grip.svg";
/// What something is resized by, in its bottom right corner.
pub(crate) const RESIZE: &str = "design/resize.svg";
pub(crate) const MINIMIZE: &str = "design/window-minimize.svg";
pub(crate) const MAXIMIZE: &str = "design/window-maximize.svg";
pub(crate) const RESTORE: &str = "design/window-restore.svg";

/// Hardware illustrations and brand logo tiles rendered in full color via `img(...)`.
pub const RAM_DIMM_IMAGE: &str = "design/hardware/ram-dimm.svg";
pub const RAM_SODIMM_IMAGE: &str = "design/hardware/ram-sodimm.svg";
pub const RAM_EMPTY_IMAGE: &str = "design/hardware/ram-empty.svg";
pub const CPU_IMAGE: &str = "design/hardware/cpu-chip.svg";
pub const GPU_IMAGE: &str = "design/hardware/gpu-card.svg";
pub const MOTHERBOARD_IMAGE: &str = "design/hardware/motherboard.svg";
pub const BRAND_AMD_LOGO: &str = "design/hardware/brand-amd.svg";
pub const BRAND_INTEL_LOGO: &str = "design/hardware/brand-intel.svg";
pub const BRAND_NVIDIA_LOGO: &str = "design/hardware/brand-nvidia.svg";
pub const BRAND_ARM_LOGO: &str = "design/hardware/brand-arm.svg";
pub const BRAND_APPLE_LOGO: &str = "design/hardware/brand-apple.svg";
pub const BRAND_QUALCOMM_LOGO: &str = "design/hardware/brand-qualcomm.svg";
pub const BRAND_MSI_LOGO: &str = "design/hardware/brand-msi.svg";
pub const BRAND_ASUS_LOGO: &str = "design/hardware/brand-asus.svg";
pub const BRAND_GIGABYTE_LOGO: &str = "design/hardware/brand-gigabyte.svg";
pub const BRAND_ASROCK_LOGO: &str = "design/hardware/brand-asrock.svg";
pub const BRAND_DELL_LOGO: &str = "design/hardware/brand-dell.svg";
pub const BRAND_LENOVO_LOGO: &str = "design/hardware/brand-lenovo.svg";
pub const BRAND_HP_LOGO: &str = "design/hardware/brand-hp.svg";
pub const BRAND_FRAMEWORK_LOGO: &str = "design/hardware/brand-framework.svg";
pub const BRAND_SUPERMICRO_LOGO: &str = "design/hardware/brand-supermicro.svg";

const ICONS: [(&str, &[u8]); 43] = [
    (
        CHART_AUTO_ICON,
        include_bytes!("../assets/icons/chart-auto.svg"),
    ),
    (
        CHART_LINE_ICON,
        include_bytes!("../assets/icons/chart-line.svg"),
    ),
    (
        CHART_AREA_ICON,
        include_bytes!("../assets/icons/chart-area.svg"),
    ),
    (
        CHART_BARS_ICON,
        include_bytes!("../assets/icons/chart-bars.svg"),
    ),
    (
        CHART_STEPS_ICON,
        include_bytes!("../assets/icons/chart-steps.svg"),
    ),
    (
        CHART_DENSE_ICON,
        include_bytes!("../assets/icons/chart-dense.svg"),
    ),
    (
        CHART_STACKED_ICON,
        include_bytes!("../assets/icons/chart-stacked.svg"),
    ),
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
    (
        RAM_DIMM_IMAGE,
        include_bytes!("../assets/hardware/ram-dimm.svg"),
    ),
    (
        RAM_SODIMM_IMAGE,
        include_bytes!("../assets/hardware/ram-sodimm.svg"),
    ),
    (
        RAM_EMPTY_IMAGE,
        include_bytes!("../assets/hardware/ram-empty.svg"),
    ),
    (CPU_IMAGE, include_bytes!("../assets/hardware/cpu-chip.svg")),
    (GPU_IMAGE, include_bytes!("../assets/hardware/gpu-card.svg")),
    (
        MOTHERBOARD_IMAGE,
        include_bytes!("../assets/hardware/motherboard.svg"),
    ),
    (
        BRAND_AMD_LOGO,
        include_bytes!("../assets/hardware/brand-amd.svg"),
    ),
    (
        BRAND_INTEL_LOGO,
        include_bytes!("../assets/hardware/brand-intel.svg"),
    ),
    (
        BRAND_NVIDIA_LOGO,
        include_bytes!("../assets/hardware/brand-nvidia.svg"),
    ),
    (
        BRAND_ARM_LOGO,
        include_bytes!("../assets/hardware/brand-arm.svg"),
    ),
    (
        BRAND_APPLE_LOGO,
        include_bytes!("../assets/hardware/brand-apple.svg"),
    ),
    (
        BRAND_QUALCOMM_LOGO,
        include_bytes!("../assets/hardware/brand-qualcomm.svg"),
    ),
    (
        BRAND_MSI_LOGO,
        include_bytes!("../assets/hardware/brand-msi.svg"),
    ),
    (
        BRAND_ASUS_LOGO,
        include_bytes!("../assets/hardware/brand-asus.svg"),
    ),
    (
        BRAND_GIGABYTE_LOGO,
        include_bytes!("../assets/hardware/brand-gigabyte.svg"),
    ),
    (
        BRAND_ASROCK_LOGO,
        include_bytes!("../assets/hardware/brand-asrock.svg"),
    ),
    (
        BRAND_DELL_LOGO,
        include_bytes!("../assets/hardware/brand-dell.svg"),
    ),
    (
        BRAND_LENOVO_LOGO,
        include_bytes!("../assets/hardware/brand-lenovo.svg"),
    ),
    (
        BRAND_HP_LOGO,
        include_bytes!("../assets/hardware/brand-hp.svg"),
    ),
    (
        BRAND_FRAMEWORK_LOGO,
        include_bytes!("../assets/hardware/brand-framework.svg"),
    ),
    (
        BRAND_SUPERMICRO_LOGO,
        include_bytes!("../assets/hardware/brand-supermicro.svg"),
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

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gpui::SvgRenderer;

    use super::*;

    #[test]
    fn every_hardware_and_brand_svg_loads_and_parses() {
        let renderer = SvgRenderer::new(Arc::new(()));
        let assets = [
            RAM_DIMM_IMAGE,
            RAM_SODIMM_IMAGE,
            RAM_EMPTY_IMAGE,
            CPU_IMAGE,
            GPU_IMAGE,
            MOTHERBOARD_IMAGE,
            BRAND_AMD_LOGO,
            BRAND_INTEL_LOGO,
            BRAND_NVIDIA_LOGO,
            BRAND_ARM_LOGO,
            BRAND_APPLE_LOGO,
            BRAND_QUALCOMM_LOGO,
            BRAND_MSI_LOGO,
            BRAND_ASUS_LOGO,
            BRAND_GIGABYTE_LOGO,
            BRAND_ASROCK_LOGO,
            BRAND_DELL_LOGO,
            BRAND_LENOVO_LOGO,
            BRAND_HP_LOGO,
            BRAND_FRAMEWORK_LOGO,
            BRAND_SUPERMICRO_LOGO,
        ];
        for path in assets {
            let bytes = Assets
                .load(path)
                .expect("asset lookup succeeds")
                .unwrap_or_else(|| panic!("missing asset {path}"));
            let text = std::str::from_utf8(&bytes).unwrap_or_else(|_| panic!("utf8 {path}"));
            assert!(
                !text.contains("<text"),
                "{path} must use pure vector paths, never <text>"
            );
            renderer
                .parse_svg(&bytes)
                .unwrap_or_else(|err| panic!("failed to parse {path}: {err}"));
        }
    }
}
