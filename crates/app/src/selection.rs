use std::marker::PhantomData;

use monitor_core::Metric;
use serde::{Deserialize, Serialize, de::DeserializeOwned};

/// Which metrics a chart shows. There is always at least one. Saved as a list of their names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    try_from = "Vec<M>",
    into = "Vec<M>",
    bound(
        serialize = "M: Metric + Serialize",
        deserialize = "M: Metric + DeserializeOwned"
    )
)]
pub struct Selection<M> {
    /// One for each of `M::ALL`.
    bits: u32,
    metrics: PhantomData<M>,
}

impl<M: Metric> Selection<M> {
    pub fn only(metric: M) -> Self {
        Self {
            bits: Self::bit(metric),
            metrics: PhantomData,
        }
    }

    pub fn all() -> Self {
        let bits = M::ALL.iter().map(|metric| Self::bit(*metric)).sum();
        Self {
            bits,
            metrics: PhantomData,
        }
    }

    fn bit(metric: M) -> u32 {
        let index = M::ALL.iter().position(|other| *other == metric);
        1 << index.expect("`Metric::ALL` has every metric")
    }

    pub fn contains(self, metric: M) -> bool {
        self.bits & Self::bit(metric) != 0
    }

    /// Adds or removes it, except that the last one stays.
    pub fn toggle(&mut self, metric: M) {
        let bits = self.bits ^ Self::bit(metric);
        if bits != 0 {
            self.bits = bits;
        }
    }

    /// In the order of `M::ALL`.
    pub fn iter(self) -> impl Iterator<Item = M> {
        let all = M::ALL.iter().copied();
        all.filter(move |metric| self.contains(*metric))
    }
}

impl<M: Metric> From<Selection<M>> for Vec<M> {
    fn from(selection: Selection<M>) -> Self {
        selection.iter().collect()
    }
}

impl<M: Metric> TryFrom<Vec<M>> for Selection<M> {
    type Error = &'static str;

    fn try_from(metrics: Vec<M>) -> Result<Self, Self::Error> {
        let bits = metrics.into_iter().map(Self::bit).fold(0, |a, b| a | b);
        if bits == 0 {
            return Err("a chart shows at least one thing");
        }
        Ok(Self {
            bits,
            metrics: PhantomData,
        })
    }
}

#[cfg(test)]
mod tests {
    use monitor_core::GpuMetric::{self, Copy, Render, Usage};

    use super::*;

    #[test]
    fn something_is_always_selected() {
        let mut selection = Selection::only(Usage);
        selection.toggle(Usage);
        assert_eq!(selection, Selection::only(Usage));
        selection.toggle(Copy);
        selection.toggle(Render);
        assert_eq!(selection.iter().collect::<Vec<_>>(), [Usage, Render, Copy]);
        selection.toggle(Usage);
        assert!(!selection.contains(Usage));
        assert!(Selection::<GpuMetric>::try_from(Vec::new()).is_err());
    }
}
