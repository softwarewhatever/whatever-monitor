use serde::{Deserialize, Serialize};

use crate::assets::{
    CHART_AREA_ICON, CHART_AUTO_ICON, CHART_BARS_ICON, CHART_DENSE_ICON, CHART_LINE_ICON,
    CHART_STACKED_ICON, CHART_STEPS_ICON,
};

/// How a chart draws its values. Settings save it, so rename one only with
/// `#[serde(alias = "...")]`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ChartStyle {
    /// What suits what the chart shows at the moment.
    #[default]
    Automatic,
    Line,
    Area,
    Bars,
    /// Level for as long as each sample stands for.
    Steps,
    /// A thin row for each line, whose color is stronger the higher the value.
    Dense,
    /// Bars on top of each other.
    Stacked,
}

impl ChartStyle {
    pub fn label(self) -> &'static str {
        match self {
            Self::Automatic => "Automatic",
            Self::Line => "Lines",
            Self::Area => "Areas",
            Self::Bars => "Bars",
            Self::Steps => "Steps",
            Self::Dense => "Dense",
            Self::Stacked => "Stacked bars",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Self::Automatic => CHART_AUTO_ICON,
            Self::Line => CHART_LINE_ICON,
            Self::Area => CHART_AREA_ICON,
            Self::Bars => CHART_BARS_ICON,
            Self::Steps => CHART_STEPS_ICON,
            Self::Dense => CHART_DENSE_ICON,
            Self::Stacked => CHART_STACKED_ICON,
        }
    }
}

/// What kind of values a chart shows, which decides the styles that make sense for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChartClass {
    /// Usage, temperatures, speeds, amounts, or several of them together.
    Values,
    /// Many lines of the same kind in one chart, such as all cores.
    Group,
    /// What is only up or down.
    Status,
    /// Totals of whole periods.
    Totals,
}

impl ChartClass {
    /// The first is what a chart starts with.
    pub fn styles(self) -> &'static [ChartStyle] {
        use ChartStyle::*;
        match self {
            Self::Values => &[Automatic, Line, Area, Bars, Steps, Dense],
            Self::Group => &[Automatic, Steps, Dense],
            Self::Status => &[Automatic, Dense],
            Self::Totals => &[Bars, Stacked],
        }
    }

    /// `style`, or what the chart starts with if it cannot look like that. It may come from a config
    /// edited by hand, or from when the chart showed something else.
    pub fn resolve(self, style: ChartStyle) -> ChartStyle {
        let styles = self.styles();
        if styles.contains(&style) {
            style
        } else {
            styles[0]
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui::AssetSource;

    use super::*;
    use crate::Assets;

    const CLASSES: [ChartClass; 4] = [
        ChartClass::Values,
        ChartClass::Group,
        ChartClass::Status,
        ChartClass::Totals,
    ];

    #[test]
    fn a_style_that_a_chart_does_not_have_becomes_its_first() {
        for class in CLASSES {
            for style in class.styles() {
                assert_eq!(class.resolve(*style), *style);
            }
        }
        let resolved = CLASSES.map(|class| class.resolve(ChartStyle::Bars));
        assert_eq!(
            resolved,
            [
                ChartStyle::Bars,
                ChartStyle::Automatic,
                ChartStyle::Automatic,
                ChartStyle::Bars
            ]
        );
        assert_eq!(
            ChartClass::Totals.resolve(ChartStyle::Automatic),
            ChartStyle::Bars
        );
    }

    #[test]
    fn every_style_has_an_icon() {
        for style in CLASSES.iter().flat_map(|class| class.styles()) {
            assert!(Assets.load(style.icon()).unwrap().is_some(), "{style:?}");
        }
    }
}
