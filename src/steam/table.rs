//! The library keeps a separate order from file details. Narrow views
//! temporarily drop low-priority fields without rewriting preferences.
use serde::{Deserialize, Serialize};
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Column {
    #[default]
    Name,
    Size,
    Played,
    Updated,
    Library,
    Runner,
    AppId,
    Build,
    State,
    Path,
}
use Column::*;
pub const ALL: [Column; 10] = [
    Name, Size, Played, Updated, Library, Runner, AppId, Build, State, Path,
];
impl Column {
    pub fn title(self) -> &'static str {
        match self {
            Name => "Name",
            Size => "Size",
            Played => "Last played",
            Updated => "Updated",
            Library => "Library",
            Runner => "Runner",
            AppId => "App ID",
            Build => "Build",
            State => "Status",
            Path => "Folder",
        }
    }
    pub fn numeric(self) -> bool {
        matches!(self, Size | AppId | Build)
    }
    fn width(self) -> u16 {
        match self {
            Name => 0,
            Size => 100,
            Played | Updated => 121,
            Library => 134,
            Runner => 125,
            AppId => 86,
            Build => 94,
            State => 132,
            Path => 240,
        }
    }
}
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(default)]
pub struct Table {
    pub order: [Column; 10],
    pub sort: Column,
    pub descending: bool,
    pub hidden: u16,
    widths: [u16; 10],
}
impl Default for Table {
    fn default() -> Self {
        Self {
            order: ALL,
            sort: Name,
            descending: false,
            hidden: (1 << State as u16) | (1 << Path as u16),
            widths: ALL.map(Column::width),
        }
    }
}
impl Table {
    pub fn order(&self) -> [Column; 10] {
        if self
            .order
            .iter()
            .fold(0u16, |mask, &f| mask | 1 << (f as u16))
            == 0x3ff
        {
            self.order
        } else {
            ALL
        }
    }
    pub fn reorder(&mut self, src: Column, dst: Column) {
        self.order = self.order();
        let pos = |f| self.order.iter().position(|&item| item == f).unwrap();
        let (a, b) = (pos(src), pos(dst));
        if a < b {
            self.order[a..=b].rotate_left(1)
        } else {
            self.order[b..=a].rotate_right(1)
        }
    }
    pub fn shown(&self, f: Column) -> bool {
        f == Name || self.hidden & (1 << f as u16) == 0
    }
    pub fn toggle(&mut self, f: Column) {
        if f == Name {
            return;
        }
        self.hidden ^= 1 << f as u16;
        if self.sort == f && !self.shown(f) {
            self.sort = Name;
            self.descending = false
        }
    }
    pub fn sort_by(&mut self, f: Column) {
        self.descending = if self.sort == f {
            !self.descending
        } else {
            matches!(f, Played | Updated | Size | Build)
        };
        self.sort = f;
    }
    pub fn width(&self, f: Column) -> u16 {
        self.widths[f as usize].clamp(66, 460)
    }
    pub fn resize(&mut self, f: Column, step: i16) {
        self.widths[f as usize] = self.width(f).saturating_add_signed(step).clamp(66, 460);
        self.hidden &= !(1 << f as u16)
    }
    pub fn layout(&self, space: f32) -> Vec<(Column, f32)> {
        let mut slots = self
            .order()
            .into_iter()
            .filter(|&f| self.shown(f))
            .map(|f| (f, if f == Name { 0. } else { self.width(f) as f32 }))
            .collect::<Vec<_>>();
        let mut room = space - slots.iter().map(|(_, size)| size).sum::<f32>();
        // Keep the sorted field visible in a split pane where possible.
        for f in [
            Path, State, Build, AppId, Runner, Library, Updated, Played, Size,
        ] {
            if room >= 176. {
                break;
            }
            if f != self.sort
                && let Some(i) = slots.iter().position(|v| v.0 == f)
            {
                room += slots.remove(i).1;
            }
        }
        if room < 93.
            && self.sort != Name
            && let Some(i) = slots.iter().position(|v| v.0 == self.sort)
        {
            room += slots.remove(i).1;
        }
        slots.iter_mut().find(|v| v.0 == Name).unwrap().1 = room.max(1.);
        slots
    }
}
#[test]
fn reordering_and_narrow_columns_keep_name_and_restore_the_layout() {
    let mut t = Table::default();
    t.reorder(Played, Name);
    t.sort_by(Played);
    t.toggle(Path);
    assert_eq!(t.order()[0], Played);
    assert!(t.descending);
    let normal = t.layout(1100.);
    let small = t.layout(280.);
    assert_eq!(small, [(Played, 121.), (Name, 159.)]);
    assert_eq!(t.layout(1100.), normal);
    assert_eq!(t.layout(68.), [(Name, 68.)]);
    t.order = [Path; 10];
    assert_eq!(t.order(), ALL);
}
