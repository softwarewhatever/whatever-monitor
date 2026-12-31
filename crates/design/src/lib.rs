//! The app's visual language: `gpui-m3` supplies the theme, motion and components, and this crate
//! composes them into the few pieces a monitor needs.

mod action_menu;
mod appearance;
mod assets;
mod bar_chart;
mod chart_style;
mod click_menu;
mod connected;
mod emblem;
mod glide;
mod grid;
mod metric_bar;
mod modal;
mod morphing_shape;
mod nav_rail;
mod pace;
mod palette;
mod picture;
mod plot_cache;
mod plot_paint;
mod popover;
mod progress_bar;
mod readout;
mod series_colors;
mod shape_choice;
mod shape_gauge;
mod sort_button;
mod sparkline;
mod stacked_bar;
mod status_chart;
mod surface_card;
mod tile_board;
mod time_track;
mod title_bar;
mod window_frame;

pub use action_menu::{Action, ActionMenu, ActionShapes, ActionTone};
pub use appearance::{Appearance, ColorEngine, Typeface, set_appearance};
pub use assets::{
    Assets, BATTERY_ICON, BOARD_ICON, BRAND_AMD_LOGO, BRAND_APPLE_LOGO, BRAND_ARM_LOGO,
    BRAND_ASROCK_LOGO, BRAND_ASUS_LOGO, BRAND_DELL_LOGO, BRAND_FRAMEWORK_LOGO, BRAND_GIGABYTE_LOGO,
    BRAND_HP_LOGO, BRAND_INTEL_LOGO, BRAND_LENOVO_LOGO, BRAND_MSI_LOGO, BRAND_NVIDIA_LOGO,
    BRAND_QUALCOMM_LOGO, BRAND_SUPERMICRO_LOGO, CPU_IMAGE, DISK_ICON, GPU_ICON, GPU_IMAGE,
    LAPTOP_ICON, MEMORY_ICON, MOTHERBOARD_IMAGE, NETWORK_ICON, PAUSE_ICON, PLAY_ICON,
    RAM_DIMM_IMAGE, RAM_EMPTY_IMAGE, RAM_SODIMM_IMAGE, TILES_ICON,
};
pub use bar_chart::{BarChart, BarGroup};
pub use chart_style::{ChartClass, ChartStyle};
pub use click_menu::{Choice, ClickMenu, style_choice};
pub use connected::{Connected, SEAM, last_span};
pub use emblem::{Emblem, EmblemState};
pub use glide::{hold_still, set_smooth_slides};
pub use gpui_m3::{
    Avatar, Button, Chip, ColorSwatches, HsvPicker, Icon, IconButton, Menu, MenuItem,
    SchemeVariant, Segment, SegmentedButtons, ShapeName, Slider, Splitter, Switch, TextField,
    TextFieldEvent, Theme, Toast, Tooltip, context_menu, corner,
    motion::presence,
    theme::{
        font_family,
        type_scale::{self, TypeScaleExt},
    },
};
pub use grid::Grid;
pub use metric_bar::MetricBar;
pub use modal::Modal;
pub use morphing_shape::MorphingShape;
pub use nav_rail::{Destination, NavMachine, NavRail, RailPreview};
pub use palette::Palette;
pub use picture::{Picture, PictureError};
pub use popover::Popover;
pub use progress_bar::ProgressBar;
pub use series_colors::series_color;
pub use shape_choice::ShapeChoice;
pub use shape_gauge::ShapeGauge;
pub use sort_button::SortButton;
pub use sparkline::{Series, Sparkline, Track};
pub use stacked_bar::StackedBar;
pub use status_chart::{Health, Status, StatusChart};
pub use surface_card::{SurfaceCard, SurfaceLevel};
pub use tile_board::{Tile, TileBoard, TileSpan};
pub use time_track::TimeTrack;
pub use title_bar::TitleBar;
pub use window_frame::WindowFrame;

use std::{borrow::Cow, sync::Arc};

use gpui::{App, FontFeatures, Styled};

/// Registers `gpui-m3` and the app's own fonts. Call once, and then [`set_appearance`], before opening a window.
pub fn init(cx: &mut App) {
    gpui_m3::init(cx);
    cx.text_system()
        .add_fonts(assets::FONTS.map(Cow::Borrowed).to_vec())
        .expect("the bundled fonts are valid");
}

/// Digits of equal width, so changing values do not jitter.
pub trait TabularNumbers: Styled + Sized {
    fn tabular_numbers(self) -> Self {
        self.font_features(FontFeatures(Arc::new(vec![("tnum".into(), 1)])))
    }
}

impl<E: Styled> TabularNumbers for E {}
