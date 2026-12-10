//! Выделение треков.
//!
//! Выделение одно на всё окно: его читают все панели модулей. Здесь только
//! логика (что считать выделенным после клика), без GPUI — её можно тестировать
//! обычными тестами.

use std::collections::BTreeSet;

use metamus_core::TrackId;

/// Каким жестом выбрана строка.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClickKind {
    /// Обычный клик — выделен только этот трек.
    Plain,
    /// Cmd-клик — добавить трек к выделению или убрать его.
    Toggle,
    /// Shift-клик — диапазон от опорного трека до этого.
    Range,
}

/// Набор выделенных треков и «опорный» трек для Shift-клика.
#[derive(Debug, Default, Clone)]
pub struct Selection {
    ids: BTreeSet<TrackId>,
    anchor: Option<TrackId>,
}

impl Selection {
    /// Выделение из одного трека.
    pub fn single(id: TrackId) -> Self {
        let mut ids = BTreeSet::new();
        ids.insert(id);
        Self {
            ids,
            anchor: Some(id),
        }
    }

    pub fn contains(&self, id: TrackId) -> bool {
        self.ids.contains(&id)
    }

    /// Снять выделение целиком: ни треков, ни опорного.
    pub fn clear(&mut self) {
        self.ids.clear();
        self.anchor = None;
    }

    /// Первый выделенный трек в порядке списка — его показывают панели.
    pub fn first(&self) -> Option<TrackId> {
        self.ids.iter().copied().next()
    }

    #[cfg(test)]
    pub fn ids(&self) -> impl Iterator<Item = TrackId> + '_ {
        self.ids.iter().copied()
    }

    /// Применить клик по треку. `order` — порядок треков в списке, нужен для
    /// диапазона при Shift-клике.
    pub fn apply(&mut self, id: TrackId, kind: ClickKind, order: &[TrackId]) {
        match kind {
            ClickKind::Plain => {
                self.ids.clear();
                self.ids.insert(id);
                self.anchor = Some(id);
            }
            ClickKind::Toggle => {
                if !self.ids.remove(&id) {
                    self.ids.insert(id);
                }
                self.anchor = Some(id);
            }
            ClickKind::Range => {
                let Some(anchor) = self.anchor.filter(|a| order.contains(a)) else {
                    self.apply(id, ClickKind::Plain, order);
                    return;
                };
                let (Some(from), Some(to)) = (position(order, anchor), position(order, id)) else {
                    self.apply(id, ClickKind::Plain, order);
                    return;
                };
                let (lo, hi) = (from.min(to), from.max(to));
                self.ids = order[lo..=hi].iter().copied().collect();
                // Опорный трек остаётся прежним: повторный Shift-клик снова
                // меряет диапазон от него, как в Finder.
            }
        }
    }
}

fn position(order: &[TrackId], id: TrackId) -> Option<usize> {
    order.iter().position(|candidate| *candidate == id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn order() -> Vec<TrackId> {
        (1..=5).map(TrackId::new).collect()
    }

    fn selected(selection: &Selection) -> Vec<u64> {
        selection.ids().map(TrackId::get).collect()
    }

    #[test]
    fn plain_click_replaces_selection() {
        let mut selection = Selection::default();
        selection.apply(TrackId::new(2), ClickKind::Plain, &order());
        assert_eq!(selected(&selection), vec![2]);
        selection.apply(TrackId::new(4), ClickKind::Plain, &order());
        assert_eq!(selected(&selection), vec![4]);
    }

    #[test]
    fn toggle_adds_and_removes() {
        let mut selection = Selection::single(TrackId::new(1));
        selection.apply(TrackId::new(3), ClickKind::Toggle, &order());
        assert_eq!(selected(&selection), vec![1, 3]);
        selection.apply(TrackId::new(1), ClickKind::Toggle, &order());
        assert_eq!(selected(&selection), vec![3]);
        assert_eq!(selection.first(), Some(TrackId::new(3)));
    }

    #[test]
    fn shift_click_selects_range_inclusive() {
        let mut selection = Selection::single(TrackId::new(2));
        selection.apply(TrackId::new(4), ClickKind::Range, &order());
        assert_eq!(selected(&selection), vec![2, 3, 4]);
    }

    #[test]
    fn shift_click_works_backwards() {
        let mut selection = Selection::single(TrackId::new(4));
        selection.apply(TrackId::new(2), ClickKind::Range, &order());
        assert_eq!(selected(&selection), vec![2, 3, 4]);
    }

    #[test]
    fn shift_click_keeps_anchor_for_repeated_ranges() {
        let mut selection = Selection::single(TrackId::new(2));
        selection.apply(TrackId::new(4), ClickKind::Range, &order());
        selection.apply(TrackId::new(3), ClickKind::Range, &order());
        assert_eq!(selected(&selection), vec![2, 3]);
    }

    #[test]
    fn shift_click_without_anchor_selects_one() {
        let mut selection = Selection::default();
        selection.apply(TrackId::new(3), ClickKind::Range, &order());
        assert_eq!(selected(&selection), vec![3]);
    }

    #[test]
    fn clear_forgets_selection_and_anchor() {
        let mut selection = Selection::single(TrackId::new(2));
        selection.clear();
        assert_eq!(selected(&selection), Vec::<u64>::new());
        // Опорного больше нет — Range вырождается в одиночное выделение.
        selection.apply(TrackId::new(3), ClickKind::Range, &order());
        assert_eq!(selected(&selection), vec![3]);
    }

    #[test]
    fn plain_click_on_selected_keeps_it() {
        let mut selection = Selection::single(TrackId::new(3));
        selection.apply(TrackId::new(3), ClickKind::Plain, &order());
        assert_eq!(selected(&selection), vec![3]);
        assert!(selection.contains(TrackId::new(3)));
    }
}
