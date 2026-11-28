//! M6: split panes -- a tab's terminal area as a tree of viewers (`Mux.SplitPane*`).
//!
//! Pure geometry + tree surgery, no widgets: the UI hands it a `Rect` and draws the
//! leaves. One leaf per viewer, so a split also means a second `Session`.
//!
//! ponytail: layout only. Dockable panes (`Dock.TogglePane*`) and `Tmux.SelectLayout`
//! presets come later; a docked pane is another panel, not a new tree.

use eframe::egui::{Pos2, Rect};

/// Where the new pane lands relative to the pane being split.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Split {
    Right,
    Down,
    Left,
    Up,
}

/// Direction of a `Mux.SelectPane*` move.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Side {
    Left,
    Right,
    Up,
    Down,
}

/// One leaf: the viewer id plus the label shown in the pane header.
#[derive(Clone, PartialEq, Debug)]
pub struct Pane {
    pub id: usize,
    pub title: String,
    /// `Window.SetTabColor*` tint; `None` = the default header color.
    pub color: Option<(u8, u8, u8)>,
}

/// Divider between two panes; `index` is the pre-order position of its branch.
#[derive(Clone, Copy, Debug)]
pub struct Divider {
    pub index: usize,
    pub side_by_side: bool,
    pub ratio: f32,
    /// The line the user drags, in the same space as the rects.
    pub pos: f32,
    pub start: f32,
    pub end: f32,
}

/// Gap between two panes; also the divider hit area.
pub const GAP: f32 = 4.0;
/// A branch never leaves a child less than this on its split axis.
const MIN_PANE: f32 = 60.0;
/// Ratio limits, so a drag cannot collapse a pane to nothing.
const MIN_RATIO: f32 = 0.05;
const MAX_RATIO: f32 = 0.95;

#[derive(Clone, Debug)]
enum Node {
    Leaf(usize),
    Split {
        /// `true` = children sit next to each other (Left/Right).
        side_by_side: bool,
        /// Share of the first child along the split axis.
        ratio: f32,
        first: Box<Node>,
        second: Box<Node>,
    },
}

/// The pane tree of one tab, plus its zoom state.
pub struct Layout {
    root: Node,
    panes: Vec<Pane>,
    /// `Some(id)` = this pane fills the whole area until zoom is toggled again.
    zoomed: Option<usize>,
    next: usize,
}

impl Layout {
    /// A single pane with viewer id 0.
    pub fn new(title: String) -> Self {
        Self {
            root: Node::Leaf(0),
            panes: vec![Pane { id: 0, title, color: None }],
            zoomed: None,
            next: 1,
        }
    }

    pub fn panes(&self) -> &[Pane] {
        &self.panes
    }

    pub fn count(&self) -> usize {
        self.panes.len()
    }

    pub fn zoomed(&self) -> Option<usize> {
        self.zoomed
    }

    pub fn title(&self, id: usize) -> Option<&str> {
        self.panes
            .iter()
            .find(|pane| pane.id == id)
            .map(|pane| pane.title.as_str())
    }

    pub fn set_title(&mut self, id: usize, title: String) {
        if let Some(pane) = self.panes.iter_mut().find(|pane| pane.id == id) {
            pane.title = title;
        }
    }

    /// Tint one pane's header (`Window.SetTabColor*`).
    pub fn set_color(&mut self, id: usize, color: Option<(u8, u8, u8)>) {
        if let Some(pane) = self.panes.iter_mut().find(|pane| pane.id == id) {
            pane.color = color;
        }
    }

    /// Split `at`, returning the new pane id; `None` when `at` is unknown or the
    /// pane is too small to give both halves a usable grid.
    pub fn split(&mut self, at: usize, side: Split, area: Rect) -> Option<usize> {
        let rect = self.pane_rect(at, area)?;
        if rect.width() < MIN_PANE * 2.0 || rect.height() < MIN_PANE * 2.0 {
            return None;
        }
        let id = self.next;
        let title = self.title(at).unwrap_or_default().to_owned();
        let mut did = false;
        split_leaf(&mut self.root, at, id, side, &mut did);
        if !did {
            return None;
        }
        self.next += 1;
        // A new pane must be visible at once; zooming the old pane would hide it.
        self.zoomed = None;
        let pane = Pane { id, title, color: None };
        match self.panes.iter().position(|pane| pane.id == at) {
            Some(index) if matches!(side, Split::Left | Split::Up) => self.panes.insert(index, pane),
            Some(index) => self.panes.insert(index + 1, pane),
            None => self.panes.push(pane),
        }
        Some(id)
    }

    /// Drop one pane; `false` for the last one (the tab closes instead).
    pub fn remove(&mut self, id: usize) -> bool {
        if self.count() < 2 {
            return false;
        }
        let Some(root) = prune(self.root.clone(), id) else {
            return false;
        };
        self.root = root;
        self.panes.retain(|pane| pane.id != id);
        if self.zoomed == Some(id) {
            self.zoomed = None;
        }
        true
    }

    /// Toggle full-area zoom for `id`; tapping the zoomed pane again restores the split.
    pub fn zoom(&mut self, id: usize) {
        self.zoomed = (self.zoomed != Some(id) && self.panes.iter().any(|pane| pane.id == id))
            .then_some(id);
    }

    /// Swap two panes' positions (`Mux.SwapPane*`); `false` when either is unknown.
    pub fn swap(&mut self, a: usize, b: usize) -> bool {
        if a == b || !self.known(a) || !self.known(b) {
            return false;
        }
        swap_ids(&mut self.root, a, b);
        let (ia, ib) = (self.index(a).unwrap(), self.index(b).unwrap());
        self.panes.swap(ia, ib);
        true
    }

    /// Rect of every visible pane; a zoomed layout returns just that one.
    pub fn rects(&self, area: Rect) -> Vec<(usize, Rect)> {
        if let Some(id) = self.zoomed {
            return vec![(id, area)];
        }
        let mut out = Vec::new();
        collect(&self.root, area, &mut out);
        out
    }

    /// Divider positions, for drawing and drag hit-testing.
    pub fn dividers(&self, area: Rect) -> Vec<Divider> {
        if self.zoomed.is_some() {
            return Vec::new();
        }
        let mut out = Vec::new();
        let mut index = 0;
        collect_dividers(&self.root, area, &mut index, &mut out);
        out
    }

    /// Move a branch by its pre-order index; clamped so no pane collapses.
    pub fn set_ratio(&mut self, index: usize, ratio: f32) {
        let ratio = ratio.clamp(MIN_RATIO, MAX_RATIO);
        let mut count = 0;
        set_ratio(&mut self.root, index, &mut count, ratio);
    }

    /// Nearest pane in `side` from `from`: panes sharing a band with it win, then distance.
    pub fn neighbor(&self, area: Rect, from: usize, side: Side) -> Option<usize> {
        let rects = self.rects(area);
        let current = rects.iter().find(|(id, _)| *id == from)?.1;
        rects
            .iter()
            .filter(|(id, rect)| *id != from && side.has(current.center(), rect.center()))
            .min_by(|(ida, a), (idb, b)| {
                side.key(current, *a, *ida)
                    .partial_cmp(&side.key(current, *b, *idb))
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .map(|(id, _)| *id)
    }

    fn known(&self, id: usize) -> bool {
        self.panes.iter().any(|pane| pane.id == id)
    }

    fn index(&self, id: usize) -> Option<usize> {
        self.panes.iter().position(|pane| pane.id == id)
    }

    /// Rect of one pane before any split; `None` when the id is unknown.
    fn pane_rect(&self, id: usize, area: Rect) -> Option<Rect> {
        self.rects(area)
            .into_iter()
            .find(|(other, _)| *other == id)
            .map(|(_, rect)| rect)
    }
}

impl Side {
    /// Whether `to` sits strictly on this side of `from`.
    fn has(self, from: Pos2, to: Pos2) -> bool {
        match self {
            Side::Left => to.x < from.x - 1.0,
            Side::Right => to.x > from.x + 1.0,
            Side::Up => to.y < from.y - 1.0,
            Side::Down => to.y > from.y + 1.0,
        }
    }

    /// Sort key: panes sharing a band with the source come first, then closest edge, then age.
    fn key(self, from: Rect, to: Rect, id: usize) -> (u8, f32, usize) {
        let overlap = match self {
            Side::Left | Side::Right => from.max.y.min(to.max.y) - from.min.y.max(to.min.y),
            Side::Up | Side::Down => from.max.x.min(to.max.x) - from.min.x.max(to.min.x),
        };
        let gap = match self {
            Side::Left => from.min.x - to.max.x,
            Side::Right => to.min.x - from.max.x,
            Side::Up => from.min.y - to.max.y,
            Side::Down => to.min.y - from.max.y,
        };
        // 0 = same row/column as the source pane, which beats a further pane in a nearer band.
        (u8::from(overlap <= 0.0), gap.max(0.0), id)
    }
}

/// Replace one leaf with a two-leaf split; `*did` tells the caller it happened.
fn split_leaf(node: &mut Node, at: usize, id: usize, side: Split, did: &mut bool) {
    match node {
        Node::Leaf(leaf) if *leaf == at => {
            let (first, second) = match side {
                Split::Right | Split::Down => (Node::Leaf(at), Node::Leaf(id)),
                Split::Left | Split::Up => (Node::Leaf(id), Node::Leaf(at)),
            };
            *node = Node::Split {
                side_by_side: matches!(side, Split::Left | Split::Right),
                ratio: 0.5,
                first: Box::new(first),
                second: Box::new(second),
            };
            *did = true;
        }
        Node::Leaf(_) => {}
        Node::Split { first, second, .. } => {
            split_leaf(first, at, id, side, did);
            if !*did {
                split_leaf(second, at, id, side, did);
            }
        }
    }
}

/// `None` = this subtree was the removed leaf, so its parent collapses onto the sibling.
fn prune(node: Node, id: usize) -> Option<Node> {
    match node {
        Node::Leaf(leaf) if leaf == id => None,
        leaf @ Node::Leaf(_) => Some(leaf),
        Node::Split { side_by_side, ratio, first, second } => {
            match (prune(*first, id), prune(*second, id)) {
                (Some(first), Some(second)) => Some(Node::Split {
                    side_by_side,
                    ratio,
                    first: Box::new(first),
                    second: Box::new(second),
                }),
                // One child gone: the survivor takes the whole branch, keeping its own ratio.
                (Some(only), None) | (None, Some(only)) => Some(only),
                (None, None) => None,
            }
        }
    }
}

fn swap_ids(node: &mut Node, a: usize, b: usize) {
    match node {
        Node::Leaf(leaf) => {
            if *leaf == a {
                *leaf = b;
            } else if *leaf == b {
                *leaf = a;
            }
        }
        Node::Split { first, second, .. } => {
            swap_ids(first, a, b);
            swap_ids(second, a, b);
        }
    }
}

fn collect(node: &Node, rect: Rect, out: &mut Vec<(usize, Rect)>) {
    match node {
        Node::Leaf(id) => out.push((*id, rect)),
        Node::Split { side_by_side, ratio, first, second } => {
            let (a, b) = carve(rect, *side_by_side, *ratio);
            // A degenerate split is drawn as one pane rather than as a zero-width rect.
            if a.width() <= 1.0 || a.height() <= 1.0 || b.width() <= 1.0 || b.height() <= 1.0 {
                out.push((leaf_id(first), rect));
                return;
            }
            collect(first, a, out);
            collect(second, b, out);
        }
    }
}

/// Cut `rect` into the two child rects, leaving `GAP` between them.
fn carve(rect: Rect, side_by_side: bool, ratio: f32) -> (Rect, Rect) {
    let (min, max) = (rect.min, rect.max);
    if side_by_side {
        let cut = min.x + ((rect.width() - GAP) * ratio).max(0.0);
        (
            Rect::from_min_max(min, Pos2::new(cut, max.y)),
            Rect::from_min_max(Pos2::new(cut + GAP, min.y), max),
        )
    } else {
        let cut = min.y + ((rect.height() - GAP) * ratio).max(0.0);
        (
            Rect::from_min_max(min, Pos2::new(max.x, cut)),
            Rect::from_min_max(Pos2::new(min.x, cut + GAP), max),
        )
    }
}

fn leaf_id(node: &Node) -> usize {
    match node {
        Node::Leaf(id) => *id,
        Node::Split { first, .. } => leaf_id(first),
    }
}

fn collect_dividers(node: &Node, rect: Rect, index: &mut usize, out: &mut Vec<Divider>) {
    let Node::Split { side_by_side, ratio, first, second } = node else {
        return;
    };
    let mine = *index;
    *index += 1;
    let (a, b) = carve(rect, *side_by_side, *ratio);
    out.push(Divider {
        index: mine,
        side_by_side: *side_by_side,
        ratio: *ratio,
        pos: if *side_by_side { a.max.x + GAP * 0.5 } else { a.max.y + GAP * 0.5 },
        start: if *side_by_side { rect.min.y } else { rect.min.x },
        end: if *side_by_side { rect.max.y } else { rect.max.x },
    });
    collect_dividers(first, a, index, out);
    collect_dividers(second, b, index, out);
}

fn set_ratio(node: &mut Node, target: usize, count: &mut usize, ratio: f32) -> bool {
    let Node::Split { ratio: mine, first, second, .. } = node else {
        return false;
    };
    let here = *count;
    *count += 1;
    if here == target {
        *mine = ratio;
        return true;
    }
    set_ratio(first, target, count, ratio) || set_ratio(second, target, count, ratio)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area() -> Rect {
        Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(800.0, 400.0))
    }

    #[test]
    fn split_places_the_new_pane_on_the_requested_side() {
        let mut layout = Layout::new("shell".to_owned());
        let right = layout.split(0, Split::Right, area()).unwrap();
        let rects = layout.rects(area());
        assert_eq!(rects.len(), 2);
        assert_eq!(rects[0].0, 0, "Split Right keeps the old pane on the left");
        assert_eq!(rects[1].0, right);
        assert!(rects[0].1.max.x < rects[1].1.min.x, "ada celah pembatas");
        assert_eq!(rects[0].1.center().y, rects[1].1.center().y, "satu baris");

        let mut layout = Layout::new("shell".to_owned());
        layout.split(0, Split::Left, area()).unwrap();
        assert_eq!(layout.rects(area())[0].0, 1, "Split Left puts the new pane first");

        let mut layout = Layout::new("shell".to_owned());
        layout.split(0, Split::Down, area()).unwrap();
        let rects = layout.rects(area());
        assert!(rects[0].1.center().y < rects[1].1.center().y, "Down menumpuk ke bawah");
        assert_eq!(rects[0].1.center().x, rects[1].1.center().x, "satu kolom");
    }

    #[test]
    fn close_collapses_the_parent_branch() {
        let mut layout = Layout::new("a".to_owned());
        let right = layout.split(0, Split::Right, area()).unwrap();
        let down = layout.split(right, Split::Down, area()).unwrap();
        assert_eq!(layout.count(), 3);

        assert!(layout.remove(down));
        assert_eq!(layout.count(), 2);
        assert!(layout.remove(right));
        assert_eq!(layout.rects(area()), vec![(0, area())], "pane terakhir mengisi penuh");
        // The last pane cannot be closed: the tab goes instead.
        assert!(!layout.remove(0));
        assert_eq!(layout.count(), 1);
    }

    #[test]
    fn zoom_shows_one_pane_and_resets_on_split() {
        let mut layout = Layout::new("a".to_owned());
        let right = layout.split(0, Split::Right, area()).unwrap();
        layout.zoom(right);
        assert_eq!(layout.rects(area()), vec![(right, area())]);
        assert!(layout.dividers(area()).is_empty(), "pane ter-zoom tanpa pembatas");
        layout.zoom(right);
        assert_eq!(layout.zoomed(), None, "toggle kedua mengembalikan split");
        assert_eq!(layout.rects(area()).len(), 2);
        // Another split clears the zoom so the new pane is visible.
        layout.zoom(right);
        layout.split(right, Split::Down, area()).unwrap();
        assert_eq!(layout.zoomed(), None);
    }

    #[test]
    fn neighbor_picks_the_pane_in_that_direction() {
        let mut layout = Layout::new("a".to_owned());
        let right = layout.split(0, Split::Right, area()).unwrap();
        let down = layout.split(right, Split::Down, area()).unwrap();
        assert_eq!(layout.neighbor(area(), 0, Side::Right), Some(right));
        assert_eq!(layout.neighbor(area(), right, Side::Down), Some(down));
        assert_eq!(layout.neighbor(area(), down, Side::Up), Some(right));
        assert_eq!(layout.neighbor(area(), 0, Side::Left), None, "tak ada pane di kiri");
        // The column on the right is shared by two panes, so nothing is strictly right of it.
        assert_eq!(layout.neighbor(area(), down, Side::Right), None);
        assert_eq!(layout.neighbor(area(), right, Side::Right), None);
    }

    #[test]
    fn swap_exchanges_two_panes_and_keeps_the_geometry() {
        let mut layout = Layout::new("a".to_owned());
        let right = layout.split(0, Split::Right, area()).unwrap();
        let before = layout.rects(area());
        assert!(layout.swap(0, right));
        let after = layout.rects(area());
        assert_eq!(after[0].0, right, "swap menukar isi, bukan bentuk");
        assert_eq!(after[0].1, before[0].1);
        assert!(!layout.swap(0, 99));
        assert!(!layout.swap(0, 0));
    }

    #[test]
    fn dragging_a_divider_clamps_and_resizes_the_panes() {
        let mut layout = Layout::new("a".to_owned());
        layout.split(0, Split::Right, area()).unwrap();
        let divider = layout.dividers(area())[0];
        assert_eq!((divider.index, divider.side_by_side), (0, true));

        layout.set_ratio(divider.index, 0.25);
        assert!((layout.dividers(area())[0].ratio - 0.25).abs() < 1e-6);
        let rects = layout.rects(area());
        assert!(rects[0].1.width() < rects[1].1.width());

        // A drag past the edge clamps instead of collapsing a pane.
        layout.set_ratio(0, -3.0);
        assert!((layout.dividers(area())[0].ratio - 0.05).abs() < 1e-6);
        assert!(layout.rects(area()).iter().all(|(_, rect)| rect.width() > 1.0));
    }

    #[test]
    fn a_too_small_pane_refuses_to_split() {
        let mut layout = Layout::new("a".to_owned());
        let small = Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(80.0, 30.0));
        assert_eq!(layout.split(0, Split::Right, small), None);
        assert_eq!(layout.count(), 1);
        assert_eq!(layout.split(42, Split::Right, area()), None, "id tak dikenal");
    }

    #[test]
    fn titles_and_colors_follow_the_pane() {
        let mut layout = Layout::new("shell".to_owned());
        let right = layout.split(0, Split::Right, area()).unwrap();
        assert_eq!(layout.title(right), Some("shell"), "anak mewarisi judul induk");
        layout.set_title(right, "build".to_owned());
        assert_eq!(layout.title(right), Some("build"));
        layout.set_color(right, Some((0x11, 0x22, 0x33)));
        let pane = layout.panes().iter().find(|pane| pane.id == right).unwrap();
        assert_eq!(pane.color, Some((0x11, 0x22, 0x33)));
    }
}
