//! С какой стороны окна стоит список треков.

/// Сторона, с которой рисуется колонка треков.
///
/// Это параметр, а не жёсткая вёрстка: окно собирается под любое значение.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SidebarSide {
    #[default]
    Left,
    Right,
}

impl SidebarSide {
    /// Сторона панели модулей — противоположная списку.
    pub fn panel_side(self) -> Self {
        match self {
            Self::Left => Self::Right,
            Self::Right => Self::Left,
        }
    }

    /// `true`, если список стоит первым в горизонтальном ряду.
    pub fn is_first(self) -> bool {
        matches!(self, Self::Left)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_left() {
        assert_eq!(SidebarSide::default(), SidebarSide::Left);
    }

    #[test]
    fn sides_swap() {
        assert_eq!(SidebarSide::Left.panel_side(), SidebarSide::Right);
        assert_eq!(SidebarSide::Right.panel_side(), SidebarSide::Left);
    }

    #[test]
    fn only_left_is_first() {
        assert!(SidebarSide::Left.is_first());
        assert!(!SidebarSide::Right.is_first());
    }
}
