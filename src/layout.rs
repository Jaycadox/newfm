//! Window-local split trees. The leaves hold handles, never copies of file or PTY state.
use crate::ui::appearance::units;
pub const PLACES_WIDTH: f32 = 196.;
pub const RAIL_WIDTH: f32 = 32.;
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum Item {
    Files(usize),
    Shell(usize),
    Preview,
    Places,
    Tool(crate::ui::tools::Kind),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Side {
    Left,
    Right,
    Top,
    Bottom,
    Tab,
}
impl Side {
    pub fn horizontal(self) -> bool {
        matches!(self, Self::Left | Self::Right)
    }
    pub fn before(self) -> bool {
        matches!(self, Self::Left | Self::Top)
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Left => "Left",
            Self::Right => "Right",
            Self::Top => "Top",
            Self::Bottom => "Bottom",
            Self::Tab => "Tab",
        }
    }
}
#[derive(Default, Clone, Copy, Debug)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}
impl Rect {
    pub fn contains(self, x: f32, y: f32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h
    }
    pub fn zone(self, x: f32, y: f32) -> Side {
        let dx = (x - self.x) / self.w;
        let dy = (y - self.y) / self.h;
        if y - self.y < 35. {
            return Side::Tab;
        }
        let (edge, side) = [
            (dx, Side::Left),
            (1. - dx, Side::Right),
            (dy, Side::Top),
            (1. - dy, Side::Bottom),
        ]
        .into_iter()
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .unwrap();
        if edge < 0.26 { side } else { Side::Tab }
    }
    pub fn drop_rect(self, side: Side, item: Item) -> Self {
        if side == Side::Tab {
            return self;
        }
        let ratio = if item == Item::Places && side.horizontal() {
            self.places_ratio(side.before())
        } else {
            0.5
        };
        let (a, b) = self.divide(side.horizontal(), ratio);
        if side.before() { a } else { b }
    }
    fn places_ratio(self, left: bool) -> f32 {
        let share = (units(PLACES_WIDTH) / self.w.max(1.)).min(0.4);
        if left { share } else { 1. - share }
    }
    fn divide(self, horizontal: bool, ratio: f32) -> (Self, Self) {
        let (length, min): (f32, f32) = if horizontal {
            (self.w, 168.)
        } else {
            (self.h, 105.)
        };
        let min = min.min(length / 2.);
        let offset = (length * ratio).round().clamp(min, length - min);
        if horizontal {
            (
                Self { w: offset, ..self },
                Self {
                    x: self.x + offset,
                    w: self.w - offset,
                    ..self
                },
            )
        } else {
            (
                Self { h: offset, ..self },
                Self {
                    y: self.y + offset,
                    h: self.h - offset,
                    ..self
                },
            )
        }
    }
}
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub enum Node {
    Tabs(Vec<Item>, Item, bool),
    Split {
        horizontal: bool,
        ratio: f32,
        auto_places: Option<usize>,
        children: Box<[Node; 2]>,
    },
}
#[derive(Clone)]
pub struct Group {
    pub rect: Rect,
    pub tabs: Vec<Item>,
    pub active: Item,
    pub side: Option<Side>,
    pub collapsed: bool,
}
#[derive(Clone)]
pub struct Divider {
    pub path: Vec<usize>,
    pub bounds: Rect,
    pub horizontal: bool,
    pub at: f32,
}
impl Node {
    pub fn one(item: Item) -> Self {
        Self::Tabs(vec![item], item, false)
    }
    pub fn first(&self) -> Item {
        match self {
            Self::Tabs(_, a, _) => *a,
            Self::Split { children, .. } => children[0].first(),
        }
    }
    pub fn contains(&self, item: Item) -> bool {
        match self {
            Self::Tabs(t, _, _) => t.contains(&item),
            Self::Split { children, .. } => children.iter().any(|c| c.contains(item)),
        }
    }
    pub fn group(&mut self, item: Item) -> Option<&mut Self> {
        match self {
            Self::Tabs(t, _, _) if !t.contains(&item) => None,
            Self::Tabs(..) => Some(self),
            Self::Split { children, .. } => children.iter_mut().find_map(|c| c.group(item)),
        }
    }
    pub fn select(&mut self, item: Item) {
        if let Some(Self::Tabs(_, a, collapsed)) = self.group(item) {
            *collapsed = false;
            *a = item
        }
    }
    pub fn split(&mut self, other: Node, side: Side, share: f32) {
        let auto_places = (side.horizontal()
            && matches!(&other, Self::Tabs(t, _, _) if t.contains(&Item::Places)))
        .then_some(usize::from(!side.before()));
        let old = std::mem::replace(self, Self::one(other.first()));
        let (children, ratio) = if side.before() {
            ([other, old], share)
        } else {
            ([old, other], 1. - share)
        };
        *self = Self::Split {
            horizontal: side.horizontal(),
            auto_places,
            ratio,
            children: Box::new(children),
        };
    }
    pub fn insert(&mut self, target: Item, item: Item, side: Side) {
        let Some(group) = self.group(target) else {
            return;
        };
        if side == Side::Tab {
            if let Self::Tabs(t, a, collapsed) = group {
                *collapsed = false;
                t.push(item);
                *a = item
            }
        } else {
            group.split(Self::one(item), side, 0.5)
        }
    }
    pub fn relocate(&mut self, source: Item, target: Item, side: Side, before: Option<Item>) {
        let Some(Self::Tabs(t, _, _)) = self.group(target) else {
            return;
        };
        let same = t.contains(&source);
        if same && side == Side::Tab {
            if before == Some(source) {
                return;
            }
            t.retain(|i| *i != source);
            let at = t.iter().position(|&i| Some(i) == before).unwrap_or(t.len());
            t.insert(at, source);
            self.select(source);
            return;
        }
        if same && t.len() == 1 {
            return;
        }
        let anchor = t.iter().copied().find(|&i| i != source).unwrap();
        self.retain(&|i| i != source);
        self.insert(anchor, source, side);
        if before.is_some() && side == Side::Tab {
            self.relocate(source, anchor, side, before)
        }
    }
    // False means the parent should collapse this branch.
    pub fn retain(&mut self, keep: &impl Fn(Item) -> bool) -> bool {
        match self {
            Self::Tabs(t, a, _) => {
                let old = t.iter().position(|i| i == a).unwrap_or(0);
                t.retain(|&i| keep(i));
                if t.is_empty() {
                    return false;
                }
                if !t.contains(a) {
                    *a = t[old.min(t.len() - 1)]
                }
            }
            Self::Split { children, .. } => {
                let left = children[0].retain(keep);
                let right = children[1].retain(keep);
                if !left && !right {
                    return false;
                }
                if left != right {
                    *self = children[usize::from(right)].clone()
                }
            }
        }
        true
    }
    pub fn shift_files(&mut self, removed: usize) {
        match self {
            Self::Tabs(t, a, _) => {
                for i in t.iter_mut().chain([a]) {
                    if let Item::Files(n) = i
                        && *n > removed
                    {
                        *n -= 1
                    }
                }
            }
            Self::Split { children, .. } => {
                for c in children.iter_mut() {
                    c.shift_files(removed)
                }
            }
        }
    }
    pub fn reset_size(&mut self, path: &[usize]) {
        if let Self::Split {
            horizontal,
            ratio,
            auto_places,
            children,
        } = self
        {
            if let Some((&i, rest)) = path.split_first() {
                children[i].reset_size(rest);
            } else {
                *ratio = 0.5;
                if *horizontal {
                    *auto_places = children
                        .iter()
                        .position(|n| matches!(n,Self::Tabs(t,_,_) if t.contains(&Item::Places)));
                }
            }
        }
    }
    pub fn resize(&mut self, path: &[usize], value: f32) {
        if let Self::Split {
            ratio,
            children,
            auto_places,
            ..
        } = self
        {
            if let Some((&i, rest)) = path.split_first() {
                children[i].resize(rest, value)
            } else {
                *auto_places = None;
                *ratio = value.clamp(0., 1.)
            }
        }
    }
    pub fn fold(&mut self, item: Item, folded: bool) {
        if let Some(Self::Tabs(_, _, state)) = self.group(item) {
            *state = folded;
        }
    }
    pub fn arrange(
        &self,
        r: Rect,
        path: &mut Vec<usize>,
        groups: &mut Vec<Group>,
        dividers: &mut Vec<Divider>,
    ) {
        match self {
            Self::Tabs(t, a, _) => groups.push(Group {
                rect: r,
                tabs: t.clone(),
                active: *a,
                side: None,
                collapsed: false,
            }),
            Self::Split {
                horizontal,
                ratio,
                auto_places,
                children,
            } => {
                let folded = if *horizontal {
                    children
                        .iter()
                        .position(|node| matches!(node, Self::Tabs(_, _, true)))
                } else {
                    None
                };
                let (a, b) = if let Some(i) = folded {
                    let rail = units(RAIL_WIDTH).round().min(r.w / 2.);
                    let offset = if i == 0 { rail } else { r.w - rail };
                    (
                        Rect { w: offset, ..r },
                        Rect {
                            x: r.x + offset,
                            w: r.w - offset,
                            ..r
                        },
                    )
                } else {
                    let ratio = auto_places
                        .filter(|&i| children[i].contains(Item::Places))
                        .map_or(*ratio, |i| r.places_ratio(i == 0));
                    r.divide(*horizontal, ratio)
                };
                if folded.is_none() {
                    dividers.push(Divider {
                        path: path.clone(),
                        bounds: r,
                        horizontal: *horizontal,
                        at: if *horizontal { b.x } else { b.y },
                    });
                }
                for (i, rect) in [a, b].into_iter().enumerate() {
                    path.push(i);
                    children[i].arrange(rect, path, groups, dividers);
                    if *horizontal && matches!(children[i], Self::Tabs(..)) {
                        let group = groups.last_mut().unwrap();
                        group.collapsed = folded == Some(i);
                        if folded.is_none() || group.collapsed {
                            group.side = Some(if i == 0 { Side::Left } else { Side::Right });
                        }
                    }
                    path.pop();
                }
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::{Item::*, Side::*, *};
    fn groups(root: &Node, width: f32) -> Vec<Group> {
        let mut groups = vec![];
        root.arrange(
            Rect {
                w: width,
                h: 800.,
                ..Default::default()
            },
            &mut vec![],
            &mut groups,
            &mut vec![],
        );
        groups
    }

    #[test]
    fn places_docks_compactly_on_either_side_until_resized() {
        let mut root = Node::one(Files(0));
        root.insert(Files(0), Places, Left);
        assert_eq!(groups(&root, 1200.)[0].rect.w, PLACES_WIDTH);
        root.relocate(Places, Files(0), Right, None);
        for width in [800., 1360., 3000.] {
            let group = &groups(&root, width)[1];
            assert_eq!(group.rect.w, PLACES_WIDTH);
            assert_eq!(group.side, Some(Right));
        }
        root.resize(&[], 0.75);
        assert_eq!(groups(&root, 1200.)[1].rect.w, 300.);
        root.reset_size(&[]);
        assert_eq!(groups(&root, 1200.)[1].rect.w, PLACES_WIDTH);
    }

    #[test]
    fn folding_opposite_groups_keeps_tabs_selection_and_resize() {
        let mut root = Node::one(Files(0));
        root.insert(Files(0), Places, Left);
        root.insert(Places, Shell(4), Tab);
        root.insert(Files(0), Preview, Right);
        root.insert(Preview, Files(1), Tab);
        root.resize(&[], 0.25);
        root.fold(Places, true);
        root.fold(Files(1), true);
        let g = groups(&root, 1200.);
        assert_eq!(g[0].rect.w, RAIL_WIDTH);
        assert_eq!(g[2].rect.w, RAIL_WIDTH);
        assert_eq!(g[1].rect.w, 1200. - 2. * RAIL_WIDTH);
        root.fold(Places, false);
        root.select(Preview);
        let g = groups(&root, 1200.);
        assert_eq!(g[0].tabs, [Places, Shell(4)]);
        assert_eq!(g[0].active, Shell(4));
        assert_eq!(g[0].rect.w, 300.);
        assert_eq!(g[2].active, Preview);
        assert!(!g[2].collapsed);
    }

    #[test]
    fn mixed_reparent_and_collapse() {
        let mut root = Node::one(Files(0));
        root.insert(Files(0), Shell(4), Right);
        root.insert(Shell(4), Preview, Bottom);
        root.relocate(Files(0), Preview, Tab, Some(Preview));
        assert!(
            matches!(root.group(Preview),Some(Node::Tabs(t,Files(0),_)) if t==&[Files(0),Preview])
        );
        root.relocate(Files(0), Files(0), Left, None);
        root.relocate(Shell(4), Files(0), Tab, None);
        assert!(root.retain(&|i| i == Preview));
        assert!(matches!(root, Node::Tabs(_, Preview, _)));
    }
    #[test]
    fn nested_sizes_cover_even_tiny_windows() {
        let mut root = Node::one(Files(0));
        root.insert(Files(0), Preview, Left);
        root.insert(Files(0), Shell(1), Top);
        root.resize(&[1], 0.23);
        for (w, h) in [(1151., 700.), (300., 144.)] {
            let mut g = vec![];
            root.arrange(
                Rect { x: 0., y: 0., w, h },
                &mut vec![],
                &mut g,
                &mut vec![],
            );
            assert_eq!(g.iter().map(|i| i.rect.w * i.rect.h).sum::<f32>(), w * h);
            assert_eq!(g.len(), 3);
        }
    }
}
