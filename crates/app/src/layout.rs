//! Places of the window and of the panels. Plain rules without any window, for easy testing.

use serde::{Deserialize, Serialize};
use slint::{PhysicalPosition, PhysicalSize};

use crate::catalog::Area;

pub const TITLE_BAR: f32 = 36.0;
pub const GAP: f32 = 8.0;
const MIN_COLUMN: f32 = 290.0;
/// Width of a column without visible panels, the same as in `main.slint`.
const VACANT_COLUMN: f32 = 12.0;
/// So far beside a vacant column a panel can still be dropped into it.
const VACANT_REACH: f32 = 60.0;
pub const MIN_HEIGHT: f32 = 80.0;

/// Panels per column and the share of the width of each column.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Arrangement {
    pub columns: Vec<Vec<Area>>,
    pub weights: Vec<f32>,
}

impl Arrangement {
    /// For one, two and three columns.
    pub fn defaults() -> Vec<Self> {
        use Area::*;
        [
            vec![vec![Cpu, Gpu, Ssd, Board, Psu, Stress]],
            vec![vec![Cpu, Ssd], vec![Gpu, Board, Psu, Stress]],
            vec![vec![Cpu], vec![Gpu], vec![Ssd, Board, Psu, Stress]],
        ]
        .into_iter()
        .map(|columns| Self { weights: vec![1.0; columns.len()], columns })
        .collect()
    }

    /// Settings of an earlier version do not know the newer panels. They go to the end.
    pub fn add_missing(&mut self) {
        for area in Area::ALL {
            if self.position(area).is_none()
                && let Some(last) = self.columns.last_mut()
            {
                last.push(area);
            }
        }
    }

    pub fn all_valid(arrangements: &[Self]) -> bool {
        arrangements.len() == 3
            && arrangements.iter().enumerate().all(|(index, arrangement)| {
                let mut areas: Vec<Area> = arrangement.columns.concat();
                areas.sort();
                areas == Area::ALL
                    && arrangement.columns.len() == index + 1
                    && arrangement.weights.len() == index + 1
                    && arrangement.weights.iter().all(|w| w.is_finite() && *w > 0.0)
            })
    }

    /// Moves a panel in front of another one, or to the end of the column.
    pub fn place(&mut self, area: Area, column: usize, before: Option<Area>) {
        for list in &mut self.columns {
            list.retain(|other| *other != area);
        }
        let list = &mut self.columns[column];
        let position = before
            .and_then(|before| list.iter().position(|other| *other == before))
            .unwrap_or(list.len());
        list.insert(position, area);
    }

    /// Keyboard: moves by columns or places. Does nothing at the edge.
    pub fn nudge(&mut self, area: Area, columns: i32, places: i32) {
        let Some((column, position)) = self.position(area) else { return };
        if columns != 0 {
            let Some(target) = column.checked_add_signed(columns as isize) else { return };
            if target < self.columns.len() {
                self.place(area, target, None);
            }
        } else if let Some(target) = position.checked_add_signed(places as isize)
            && target < self.columns[column].len()
        {
            self.columns[column].swap(position, target);
        }
    }

    fn position(&self, area: Area) -> Option<(usize, usize)> {
        self.columns.iter().enumerate().find_map(|(column, list)| {
            list.iter().position(|other| *other == area).map(|position| (column, position))
        })
    }

    /// Gives a column the wanted width. The neighbour balances the difference. `used` tells
    /// for each column whether it has visible panels.
    pub fn resize_column(
        &mut self,
        column: usize,
        width: f32,
        window_width: f32,
        used: impl Fn(usize) -> bool,
    ) {
        let count = self.columns.len();
        let Some(neighbour) = (column + 1..count).chain((0..column).rev()).find(|c| used(*c))
        else {
            return;
        };
        let vacant = (0..count).filter(|c| !used(*c)).count() as f32;
        let available = window_width - GAP * (count as f32 + 1.0) - VACANT_COLUMN * vacant;
        let sum: f32 = (0..count).filter(|c| used(*c)).map(|c| self.weights[c]).sum();
        let shared = self.weights[column] + self.weights[neighbour];
        let total = available * shared / sum;
        if total < 2.0 * MIN_COLUMN {
            return;
        }
        let width = width.clamp(MIN_COLUMN, total - MIN_COLUMN);
        self.weights[column] = shared * width / total;
        self.weights[neighbour] = shared - self.weights[column];
    }
}

pub fn column_count(window_width: f32) -> usize {
    match window_width {
        w if w >= 920.0 => 3,
        w if w >= 620.0 => 2,
        _ => 1,
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ColumnBox {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PanelBox {
    pub area: Area,
    pub column: usize,
    pub y: f32,
    pub height: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Target {
    pub column: usize,
    pub before: Option<Area>,
    /// Top edge of the line that shows the place.
    pub line_y: f32,
    pub line_height: f32,
}

/// Where a panel lands if it is dropped at this position.
pub fn drop_target(
    area: Area,
    x: f32,
    y: f32,
    columns: &[ColumnBox],
    panels: &[PanelBox],
) -> Option<Target> {
    let vacant = |index: usize| panels.iter().all(|panel| panel.column != index);
    let hit = |(index, column): &(usize, &ColumnBox)| {
        let reach = if vacant(*index) { VACANT_REACH } else { GAP / 2.0 };
        x >= column.x - reach
            && x <= column.x + column.width + reach
            && y >= column.y
            && y <= column.y + column.height
    };
    // Vacant columns first, because they reach into their neighbours.
    let hits = || columns.iter().enumerate().filter(hit);
    let (index, column) = hits().find(|(index, _)| vacant(*index)).or_else(|| hits().next())?;
    if vacant(index) {
        return Some(Target {
            column: index,
            before: None,
            line_y: column.y,
            line_height: column.height,
        });
    }
    let mut others: Vec<&PanelBox> =
        panels.iter().filter(|panel| panel.column == index && panel.area != area).collect();
    others.sort_by(|a, b| a.y.total_cmp(&b.y));
    let before = others.iter().find(|panel| y < panel.y + panel.height / 2.0);
    let line = match (before, others.last()) {
        (Some(panel), _) => panel.y - 5.0,
        (None, Some(last)) => last.y + last.height + 3.0,
        (None, None) => column.y,
    };
    Some(Target {
        column: index,
        before: before.map(|panel| panel.area),
        line_y: line.clamp(column.y, column.y + column.height - 3.0),
        line_height: 3.0,
    })
}

/// Whether enough of the title bar is on a monitor to move the window with the mouse.
pub fn is_reachable(
    position: PhysicalPosition,
    title_bar: PhysicalSize,
    monitors: &[(PhysicalPosition, PhysicalSize)],
) -> bool {
    const ENOUGH: i32 = 100;
    let right = position.x + title_bar.width as i32;
    let bottom = position.y + title_bar.height as i32;
    monitors.iter().any(|(at, size)| {
        let width = right.min(at.x + size.width as i32) - position.x.max(at.x);
        width >= ENOUGH && position.y >= at.y && bottom <= at.y + size.height as i32
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use Area::*;

    #[test]
    fn window_on_a_missing_monitor_is_not_reachable() {
        let main = (PhysicalPosition::new(0, 0), PhysicalSize::new(2560, 1440));
        let second = (PhysicalPosition::new(-1920, 200), PhysicalSize::new(1920, 1080));
        let title_bar = PhysicalSize::new(1000, 36);
        let reachable =
            |x, y, monitors: &[_]| is_reachable(PhysicalPosition::new(x, y), title_bar, monitors);
        assert!(reachable(-1500, 300, &[main, second]));
        assert!(!reachable(-1500, 300, &[main]));
        assert!(!reachable(100, 1430, &[main, second]));
        assert!(!reachable(100, -10, &[main]));
        assert!(reachable(2400, 0, &[main]));
    }

    #[test]
    fn defaults_are_valid_and_damaged_ones_are_not() {
        let mut arrangements = Arrangement::defaults();
        assert!(Arrangement::all_valid(&arrangements));
        arrangements[2].columns[0].push(Gpu);
        assert!(!Arrangement::all_valid(&arrangements));
    }

    #[test]
    fn panels_of_a_newer_version_are_added() {
        let mut old = Arrangement::defaults();
        for arrangement in &mut old {
            arrangement.columns.iter_mut().for_each(|list| list.retain(|area| *area != Stress));
        }
        old[2].columns = vec![vec![Psu, Cpu], vec![Gpu], vec![Ssd, Board]];
        old.iter_mut().for_each(Arrangement::add_missing);
        assert!(Arrangement::all_valid(&old));
        assert_eq!(old[2].columns, [vec![Psu, Cpu], vec![Gpu], vec![Ssd, Board, Stress]]);
    }

    #[test]
    fn places_before_a_panel_or_at_the_end() {
        let mut three = Arrangement::defaults().remove(2);
        three.place(Cpu, 2, Some(Board));
        assert_eq!(three.columns, [vec![], vec![Gpu], vec![Ssd, Cpu, Board, Psu, Stress]]);
        three.place(Cpu, 0, None);
        assert_eq!(three.columns[0], [Cpu]);
    }

    #[test]
    fn nudge_stops_at_the_edges() {
        let mut three = Arrangement::defaults().remove(2);
        let before = three.clone();
        three.nudge(Cpu, -1, 0);
        three.nudge(Ssd, 0, -1);
        three.nudge(Stress, 1, 0);
        three.nudge(Stress, 0, 1);
        assert_eq!(three, before);
        three.nudge(Ssd, 0, 1);
        assert_eq!(three.columns[2], [Board, Ssd, Psu, Stress]);
    }

    #[test]
    fn column_width_is_taken_from_the_neighbour() {
        let mut three = Arrangement::defaults().remove(2);
        // 968 pixels for three columns.
        three.resize_column(0, 340.0, 1000.0, |_| true);
        let sum: f32 = three.weights.iter().sum();
        assert!((sum - 3.0).abs() < 0.001);
        assert!((three.weights[0] / sum * 968.0 - 340.0).abs() < 0.1);
        assert!((three.weights[2] / sum * 968.0 - 968.0 / 3.0).abs() < 0.1);
        three.resize_column(0, 900.0, 1000.0, |_| true);
        assert!((three.weights[1] / sum * 968.0 - 290.0).abs() < 0.1);
    }

    #[test]
    fn column_width_ignores_vacant_columns() {
        let mut three = Arrangement::defaults().remove(2);
        // 1000 - 4 * 8 - 12 pixels remain for the first and the last column.
        three.resize_column(0, 500.0, 1000.0, |column| column != 1);
        assert!(
            (three.weights[0] / (three.weights[0] + three.weights[2]) * 956.0 - 500.0).abs() < 0.1
        );
        assert_eq!(three.weights[1], 1.0);
        let before = three.clone();
        three.resize_column(0, 500.0, 1000.0, |column| column == 0);
        assert_eq!(three, before);
    }

    #[test]
    fn vacant_column_accepts_panels_next_to_it() {
        let columns = [
            ColumnBox { x: 8.0, y: 36.0, width: 12.0, height: 600.0 },
            ColumnBox { x: 28.0, y: 36.0, width: 300.0, height: 600.0 },
        ];
        let panels = [PanelBox { area: Cpu, column: 1, y: 36.0, height: 400.0 }];
        let target = |x| drop_target(Cpu, x, 300.0, &columns, &panels).unwrap();
        assert_eq!((target(70.0).column, target(70.0).line_height), (0, 600.0));
        assert_eq!((target(100.0).column, target(100.0).line_height), (1, 3.0));
    }

    #[test]
    fn drop_position_follows_the_middle_of_the_panels() {
        let columns = [
            ColumnBox { x: 8.0, y: 36.0, width: 300.0, height: 600.0 },
            ColumnBox { x: 316.0, y: 36.0, width: 300.0, height: 600.0 },
        ];
        let panels = [
            PanelBox { area: Cpu, column: 0, y: 36.0, height: 400.0 },
            PanelBox { area: Gpu, column: 1, y: 36.0, height: 200.0 },
            PanelBox { area: Ssd, column: 1, y: 244.0, height: 100.0 },
        ];
        let target = |x, y| drop_target(Cpu, x, y, &columns, &panels);
        assert_eq!(target(400.0, 100.0).unwrap().before, Some(Gpu));
        let middle = target(400.0, 200.0).unwrap();
        assert_eq!((middle.column, middle.before, middle.line_y), (1, Some(Ssd), 239.0));
        assert_eq!(target(400.0, 500.0).unwrap().before, None);
        assert_eq!(target(100.0, 300.0).unwrap().line_y, 36.0);
        assert_eq!(target(700.0, 300.0), None);
    }
}
