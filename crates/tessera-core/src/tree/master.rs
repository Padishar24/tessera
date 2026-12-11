//! The zone modes with a main window: `master` (the main window on the
//! left, the others above each other on the right) and `centered` (the main
//! window in the middle, the others on both sides, taking turns). Both are
//! a split of columns at the root; a column is a window, a stack or a split
//! of rows.
//!
//! These rules apply only as long as the zone has that shape: a zone
//! rearranged by hand (dragging) takes new windows as `auto` does.

use super::{Fit, Node, Orientation, Rect, Tree, WindowId, ZoneMode, keep_min};

/// Share of the main column in `master` mode, and with two windows in
/// `centered` mode.
pub const MASTER_SHARE: f32 = 0.55;
/// Share of the main column in `centered` mode with windows on both sides.
pub const CENTER_SHARE: f32 = 0.5;

/// What became of a window that was to be placed by the shape of the zone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Placed {
    Yes,
    /// The tiles would get too small (see [`Fit`]).
    NoRoom,
    /// The zone does not have the shape of its mode.
    OtherShape,
}

impl ZoneMode {
    /// The mode has a main window.
    pub fn has_master(self) -> bool {
        matches!(self, ZoneMode::Master | ZoneMode::Centered)
    }
}

/// The windows of a column, top to bottom; `None` if it holds stacks or
/// further splits.
fn plain_windows(node: &Node) -> Option<Vec<WindowId>> {
    match node {
        Node::Window(id) => Some(vec![*id]),
        Node::Split {
            orientation: Orientation::Vertical,
            children,
            ..
        } => children
            .iter()
            .map(|c| match c {
                Node::Window(id) => Some(*id),
                _ => None,
            })
            .collect(),
        _ => None,
    }
}

fn contains(node: &Node, id: WindowId) -> bool {
    match node {
        Node::Window(w) => *w == id,
        Node::Stack { windows, .. } => windows.contains(&id),
        Node::Split { children, .. } => children.iter().any(|c| contains(c, id)),
    }
}

/// The windows of `node`, those of its stacks included.
fn node_windows(node: &Node) -> Vec<WindowId> {
    match node {
        Node::Window(id) => vec![*id],
        Node::Stack { windows, .. } => windows.clone(),
        Node::Split { children, .. } => children.iter().flat_map(node_windows).collect(),
    }
}

fn window_count(node: &Node) -> usize {
    node_windows(node).len()
}

fn first_window(node: &Node) -> Option<WindowId> {
    match node {
        Node::Window(id) => Some(*id),
        Node::Stack {
            windows, active, ..
        } => windows.get(*active).copied(),
        Node::Split { children, .. } => children.iter().find_map(first_window),
    }
}

/// Windows above each other, equally high.
fn column(windows: &[WindowId]) -> Node {
    match windows {
        [only] => Node::Window(*only),
        _ => Node::Split {
            orientation: Orientation::Vertical,
            children: windows.iter().map(|id| Node::Window(*id)).collect(),
            ratios: vec![1.0 / windows.len() as f32; windows.len()],
        },
    }
}

/// The parts of a column, top to bottom: the children of a split of rows,
/// otherwise the node itself.
fn rows(node: &Node) -> Vec<Node> {
    match node {
        Node::Split {
            orientation: Orientation::Vertical,
            children,
            ..
        } => children.clone(),
        other => vec![other.clone()],
    }
}

/// A column of `parts`, equally high.
fn from_rows(mut parts: Vec<Node>) -> Node {
    if parts.len() == 1 {
        return parts.pop().expect("one part");
    }
    let n = parts.len();
    Node::Split {
        orientation: Orientation::Vertical,
        children: parts,
        ratios: vec![1.0 / n as f32; n],
    }
}

/// Adds `id` at the bottom of `node`, which becomes a column if it is none.
fn push_into_column(node: &mut Node, id: WindowId) {
    match node {
        Node::Split {
            orientation: Orientation::Vertical,
            children,
            ratios,
        } => {
            children.push(Node::Window(id));
            let n = children.len();
            let share = 1.0 / n as f32;
            if ratios.iter().all(|r| (r - ratios[0]).abs() < 1e-6) {
                *ratios = vec![share; n];
            } else {
                ratios.iter_mut().for_each(|r| *r *= 1.0 - share);
                ratios.push(share);
                keep_min(ratios);
            }
        }
        _ => {
            let existing = std::mem::replace(node, Node::Window(id));
            *node = Node::Split {
                orientation: Orientation::Vertical,
                children: vec![existing, Node::Window(id)],
                ratios: vec![0.5, 0.5],
            };
        }
    }
}

/// The `centered` arrangement of `master` and the `others` in the order
/// they came: the first on the right, the second on the left, and so on.
fn centered(master: WindowId, others: &[WindowId], share: f32) -> Node {
    match others {
        [] => Node::Window(master),
        [only] => Node::Split {
            orientation: Orientation::Horizontal,
            children: vec![Node::Window(master), Node::Window(*only)],
            ratios: vec![MASTER_SHARE, 1.0 - MASTER_SHARE],
        },
        _ => {
            let right: Vec<WindowId> = others.iter().step_by(2).copied().collect();
            let left: Vec<WindowId> = others.iter().skip(1).step_by(2).copied().collect();
            let side = (1.0 - share) / 2.0;
            Node::Split {
                orientation: Orientation::Horizontal,
                children: vec![column(&left), Node::Window(master), column(&right)],
                ratios: vec![side, share, side],
            }
        }
    }
}

impl Tree {
    /// Index of the main column among the children of the root, if the
    /// tree has the shape of `mode`.
    fn master_column(&self, mode: ZoneMode) -> Option<usize> {
        let Some(Node::Split {
            orientation: Orientation::Horizontal,
            children,
            ..
        }) = &self.root
        else {
            return None;
        };
        match (mode, children.len()) {
            (ZoneMode::Master, 2) | (ZoneMode::Centered, 2) => Some(0),
            (ZoneMode::Centered, 3) => Some(1),
            _ => None,
        }
    }

    fn root_children(&self) -> Option<(&Vec<Node>, &Vec<f32>)> {
        match &self.root {
            Some(Node::Split {
                children, ratios, ..
            }) => Some((children, ratios)),
            _ => None,
        }
    }

    /// The main window of a zone in `mode`: that of the main column; in
    /// other modes, or a zone rearranged by hand, the first window.
    pub fn master(&self, mode: ZoneMode) -> Option<WindowId> {
        match (self.master_column(mode), self.root_children()) {
            (Some(index), Some((children, _))) => first_window(&children[index]),
            _ => self.windows().first().copied(),
        }
    }

    /// The windows in the order a zone in `mode` got them: the main window
    /// first. Tree order, except for `centered`, whose left column comes
    /// before the main window.
    pub(super) fn order_in(&self, mode: ZoneMode) -> Vec<WindowId> {
        match (mode, self.master_column(mode), self.centered_parts()) {
            (ZoneMode::Centered, Some(_), Some((master, mut others, _))) => {
                others.insert(0, master);
                others
            }
            _ => self.windows(),
        }
    }

    /// `centered` mode: the main window, the others in the order they came
    /// and the share of the main column; `None` if the zone does not have
    /// that shape with plain windows in its columns.
    fn centered_parts(&self) -> Option<(WindowId, Vec<WindowId>, f32)> {
        match &self.root {
            Some(Node::Window(id)) => Some((*id, Vec::new(), CENTER_SHARE)),
            Some(Node::Split {
                orientation: Orientation::Horizontal,
                children,
                ratios,
            }) => match children.as_slice() {
                [Node::Window(master), right] => {
                    Some((*master, plain_windows(right)?, CENTER_SHARE))
                }
                [left, Node::Window(master), right] => {
                    let (left, right) = (plain_windows(left)?, plain_windows(right)?);
                    let mut others = Vec::with_capacity(left.len() + right.len());
                    for i in 0..left.len().max(right.len()) {
                        others.extend(right.get(i));
                        others.extend(left.get(i));
                    }
                    Some((*master, others, ratios[1]))
                }
                _ => None,
            },
            _ => None,
        }
    }

    /// Places `id` as `mode` (`master` or `centered`) places a new window,
    /// if the tiles keep the room `fit` asks for.
    pub(super) fn insert_shaped(
        &mut self,
        id: WindowId,
        mode: ZoneMode,
        area: Rect,
        gap: i32,
        fit: &Fit,
    ) -> Placed {
        let mut candidate = self.clone();
        match (&mut candidate.root, mode) {
            (None, _) => {
                candidate.root = Some(Node::Window(id));
                *self = candidate;
                return Placed::Yes;
            }
            // The second window opens the column of the others.
            (Some(node @ (Node::Window(_) | Node::Stack { .. })), _) => {
                let existing = std::mem::replace(node, Node::Window(id));
                *node = Node::Split {
                    orientation: Orientation::Horizontal,
                    children: vec![existing, Node::Window(id)],
                    ratios: vec![MASTER_SHARE, 1.0 - MASTER_SHARE],
                };
            }
            (Some(root), ZoneMode::Master) => {
                if self.master_column(mode).is_none() {
                    return Placed::OtherShape;
                }
                let Node::Split { children, .. } = root else {
                    unreachable!("checked above");
                };
                push_into_column(&mut children[1], id);
            }
            (Some(_), ZoneMode::Centered) => {
                if self.master_column(mode).is_none() {
                    return Placed::OtherShape;
                }
                // Stacks in the columns (overflow): no room for more.
                let Some((master, mut others, share)) = self.centered_parts() else {
                    return Placed::NoRoom;
                };
                others.push(id);
                candidate.root = Some(centered(master, &others, share));
            }
            (Some(_), _) => return Placed::OtherShape,
        }
        let before = self.layout(area, gap);
        candidate.fit_all(area, gap, fit);
        if fit.allows(&before, &candidate.layout(area, gap), area) {
            *self = candidate;
            Placed::Yes
        } else {
            Placed::NoRoom
        }
    }

    /// The window that overflowing windows join: the last one outside the
    /// main column, so that the main window keeps its tile.
    pub(super) fn overflow_target(&self, mode: ZoneMode) -> Option<WindowId> {
        let master = self.master_column(mode).and_then(|index| {
            let (children, _) = self.root_children()?;
            Some(&children[index])
        });
        let windows = self.windows();
        let outside = windows
            .iter()
            .rev()
            .find(|w| master.is_none_or(|column| !contains(column, **w)));
        outside.or(windows.last()).copied()
    }

    /// Removes `id` from a zone in `mode` so that it keeps its shape: a main
    /// window that goes is followed by the first of the others, in the
    /// place and the size of the main column, and `centered` takes its turns
    /// anew. `false` (nothing removed) if the zone does not have the shape
    /// of its mode: then it is removed as from any zone.
    pub fn remove_shaped(&mut self, id: WindowId, mode: ZoneMode) -> bool {
        let Some(index) = self.master_column(mode) else {
            return false;
        };
        match mode {
            ZoneMode::Master => {
                let (children, _) = self.root_children().expect("has a master column");
                if children[index] == Node::Window(id)
                    && let Some(next) = first_window(&children[1])
                {
                    self.swap(id, next);
                }
                self.remove(id)
            }
            ZoneMode::Centered => {
                let Some((mut master, mut others, share)) = self.centered_parts() else {
                    return self.remove_centered_stacked(id, index);
                };
                if master == id {
                    if others.is_empty() {
                        return false;
                    }
                    master = others.remove(0);
                } else if !others.contains(&id) {
                    return false;
                }
                others.retain(|w| *w != id);
                self.root = Some(centered(master, &others, share));
                self.recent.forget(id);
                if self.monocle == Some(id) {
                    self.monocle = None;
                }
                true
            }
            _ => false,
        }
    }

    /// `centered` with stacks in its columns, which [`centered`] cannot
    /// arrange anew: a main window that goes is followed by the first window
    /// of a side column, as in `master`; the right column gives it if it
    /// keeps a window, otherwise the left one (a left column that goes
    /// leaves the shape of two columns). `false` (nothing removed) if
    /// removing `id` would take the right column of three away.
    fn remove_centered_stacked(&mut self, id: WindowId, index: usize) -> bool {
        let Some((children, _)) = self.root_children() else {
            return false;
        };
        let left = index.checked_sub(1).map(|i| &children[i]);
        let right = children.get(index + 1);
        if children[index] == Node::Window(id) {
            let next = right
                .filter(|c| window_count(c) > 1)
                .or(left)
                .or(right)
                .and_then(first_window);
            let Some(next) = next else {
                return false;
            };
            self.swap(id, next);
            return self.remove(id);
        }
        let keeps_shape = children.iter().enumerate().any(|(i, column)| {
            node_windows(column).contains(&id)
                && (window_count(column) > 1 || i < index || children.len() == 2)
        });
        keeps_shape && self.remove(id)
    }

    /// Removes `id` so that a zone in `mode` keeps its shape (see
    /// [`remove_shaped`](Self::remove_shaped)).
    pub fn remove_in_mode(&mut self, id: WindowId, mode: ZoneMode) -> bool {
        (mode.has_master() && self.remove_shaped(id, mode)) || self.remove(id)
    }

    /// Swaps `id` with the main window; the main window itself swaps with
    /// the first of the others. `false` if nothing changed.
    pub fn promote(&mut self, id: WindowId, mode: ZoneMode) -> bool {
        if !mode.has_master() {
            return false;
        }
        let Some(master) = self.master(mode) else {
            return false;
        };
        if id != master {
            return self.swap(id, master);
        }
        let next = match (mode, self.centered_parts()) {
            (ZoneMode::Centered, Some((_, others, _))) => others.first().copied(),
            _ => self.windows().into_iter().find(|w| *w != master),
        };
        next.is_some_and(|next| self.swap(master, next))
    }

    /// `master` mode: one window more (`more`) or less in the main column:
    /// the top one of the others joins it at the bottom, or its bottom one
    /// goes back to the top of the others. `false` if that is not possible:
    /// a side would be empty, or the one to move is no single window (but
    /// e.g. an overflow stack).
    pub fn change_masters(&mut self, mode: ZoneMode, more: bool) -> bool {
        if mode != ZoneMode::Master || self.master_column(mode).is_none() {
            return false;
        }
        let Some(Node::Split { children, .. }) = &mut self.root else {
            return false;
        };
        let (from, to) = if more { (1, 0) } else { (0, 1) };
        let mut leaving = rows(&children[from]);
        if leaving.len() < 2 {
            return false;
        }
        let index = if more { 0 } else { leaving.len() - 1 };
        if !matches!(leaving[index], Node::Window(_)) {
            return false;
        }
        let moving = leaving.remove(index);
        let mut joining = rows(&children[to]);
        if more {
            joining.push(moving);
        } else {
            joining.insert(0, moving);
        }
        children[from] = from_rows(leaving);
        children[to] = from_rows(joining);
        true
    }

    /// Rearranges the windows in `order` as `mode` (`master` or `centered`)
    /// does: the first is the main window. Windows that do not fit join an
    /// overflow stack outside the main column (see
    /// [`insert_mode_shaped`](Self::insert_mode_shaped)).
    pub(super) fn rebuild_shaped(
        &mut self,
        order: &[WindowId],
        mode: ZoneMode,
        area: Rect,
        gap: i32,
        fit: &Fit,
    ) {
        for &id in order {
            self.insert_mode_shaped(id, mode, None, area, gap, fit);
        }
    }

    /// [`insert_shaped`](Self::insert_shaped); where that has no room, the
    /// window joins the overflow stack outside the main column. A main
    /// window that leaves no room for a column beside it (one large
    /// program in a narrow zone), or a zone of another shape, gets the
    /// window as `auto` places it ([`insert_fitting`](Self::insert_fitting),
    /// next to `focus`): below the main window rather than in a stack
    /// behind it.
    pub(super) fn insert_mode_shaped(
        &mut self,
        id: WindowId,
        mode: ZoneMode,
        focus: Option<WindowId>,
        area: Rect,
        gap: i32,
        fit: &Fit,
    ) {
        let alone = matches!(self.root, Some(Node::Window(_) | Node::Stack { .. }));
        match self.insert_shaped(id, mode, area, gap, fit) {
            Placed::Yes => {}
            Placed::NoRoom if !alone => {
                let target = self.overflow_target(mode).expect("not empty");
                self.overflow(id, target, area, gap, fit);
            }
            Placed::NoRoom | Placed::OtherShape => self.insert_fitting(id, focus, area, gap, fit),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::MinSize;

    const AREA: Rect = Rect::new(0, 0, 1000, 600);
    const GAP: i32 = 10;

    fn rects(t: &Tree) -> Vec<(WindowId, Rect)> {
        t.layout(AREA, GAP)
            .into_iter()
            .filter(|p| p.visible)
            .map(|p| (p.id, p.rect))
            .collect()
    }

    fn rect_of(t: &Tree, id: WindowId) -> Rect {
        t.layout(AREA, GAP)
            .into_iter()
            .find(|p| p.id == id)
            .unwrap()
            .rect
    }

    fn filled(mode: ZoneMode, n: u64) -> Tree {
        let mut t = Tree::default();
        for id in 1..=n {
            // The focus on the newest window, as after opening it.
            let focus = (id > 1).then_some(id - 1);
            t.insert_in_mode(id, mode, focus, AREA, GAP, &Fit::default());
        }
        t
    }

    #[test]
    fn master_keeps_the_left_and_the_others_go_below_each_other() {
        let t = filled(ZoneMode::Master, 4);
        assert_eq!(rect_of(&t, 1), Rect::new(0, 0, 545, 600));
        let right: Vec<Rect> = (2..=4).map(|id| rect_of(&t, id)).collect();
        assert!(right.iter().all(|r| r.x == 555 && r.width == 445));
        assert!(right.windows(2).all(|w| w[0].y < w[1].y));
        assert_eq!(t.master(ZoneMode::Master), Some(1));
    }

    #[test]
    fn a_closed_master_is_followed_by_the_next_and_the_share_stays() {
        let mut t = filled(ZoneMode::Master, 3);
        // Wider by hand.
        t.resize(1, 0.1);
        let width = rect_of(&t, 1).width;
        assert!(t.remove_in_mode(1, ZoneMode::Master));
        assert_eq!(t.master(ZoneMode::Master), Some(2));
        assert_eq!(rect_of(&t, 2), Rect::new(0, 0, width, 600));
        assert_eq!(rect_of(&t, 3).height, 600);
        // The next window goes back to the right.
        t.insert_in_mode(4, ZoneMode::Master, Some(3), AREA, GAP, &Fit::default());
        assert_eq!(rect_of(&t, 2).width, width);
        assert_eq!(rect_of(&t, 4).x, rect_of(&t, 3).x);
        // Down to one window, then two again.
        t.remove_in_mode(2, ZoneMode::Master);
        t.remove_in_mode(3, ZoneMode::Master);
        assert_eq!(rects(&t), [(4, AREA)]);
        t.insert_in_mode(5, ZoneMode::Master, Some(4), AREA, GAP, &Fit::default());
        assert_eq!(t.master(ZoneMode::Master), Some(4));
        assert_eq!(rect_of(&t, 4).width, 545);
    }

    #[test]
    fn promote_swaps_with_the_master_and_back() {
        let mut t = filled(ZoneMode::Master, 3);
        assert!(t.promote(3, ZoneMode::Master));
        assert_eq!(t.master(ZoneMode::Master), Some(3));
        assert_eq!(rect_of(&t, 1).x, 555);
        // The master itself: swaps with the first of the others.
        assert!(t.promote(3, ZoneMode::Master));
        assert_eq!(t.master(ZoneMode::Master), Some(2));
        let mut one = filled(ZoneMode::Master, 1);
        assert!(!one.promote(1, ZoneMode::Master));
        // No main window in other modes.
        let mut auto = filled(ZoneMode::Auto, 3);
        assert!(!auto.promote(3, ZoneMode::Auto));
    }

    #[test]
    fn more_and_fewer_masters() {
        let mut t = filled(ZoneMode::Master, 4);
        assert!(!t.change_masters(ZoneMode::Master, false));
        assert!(t.change_masters(ZoneMode::Master, true));
        // 1 above 2 on the left, 3 above 4 on the right.
        assert_eq!(rect_of(&t, 2).x, 0);
        assert!(rect_of(&t, 2).y > 0);
        assert_eq!(rect_of(&t, 3), Rect::new(555, 0, 445, 295));
        assert!(t.change_masters(ZoneMode::Master, true));
        // The last one stays on the right.
        assert!(!t.change_masters(ZoneMode::Master, true));
        assert!(t.change_masters(ZoneMode::Master, false));
        assert!(t.change_masters(ZoneMode::Master, false));
        assert_eq!(rect_of(&t, 1).height, 600);
        assert_eq!(rect_of(&t, 2).x, 555);
        // A new window still goes to the right.
        t.insert_in_mode(5, ZoneMode::Master, Some(1), AREA, GAP, &Fit::default());
        assert_eq!(rect_of(&t, 5).x, 555);
        assert!(!t.change_masters(ZoneMode::Auto, true));
    }

    #[test]
    fn more_masters_beside_an_overflow_stack() {
        let fit = Fit {
            tile: MinSize::new(300, 250),
            ..Fit::default()
        };
        let mut t = Tree::default();
        for id in 1..=5 {
            t.insert_in_mode(id, ZoneMode::Master, Some(id - 1), AREA, GAP, &fit);
        }
        assert!(!t.stacks().is_empty());
        let top = rects(&t)
            .into_iter()
            .filter(|(id, r)| *id != 1 && r.y == 0)
            .map(|(id, _)| id)
            .next()
            .unwrap();
        assert!(t.change_masters(ZoneMode::Master, true));
        assert_eq!(rect_of(&t, top).x, 0);
        assert!(t.change_masters(ZoneMode::Master, false));
        assert_eq!(rect_of(&t, top).x, 555);
        assert_eq!(t.master(ZoneMode::Master), Some(1));
        // The stack is all that is left on the right: it stays there.
        while t.change_masters(ZoneMode::Master, true) {}
        assert!(t.stacks().iter().all(|(w, _)| !w.contains(&1)));
        assert_eq!(rect_of(&t, t.stacks()[0].0[0]).x, 555);
    }

    #[test]
    fn centered_with_one_two_three_and_more_windows() {
        let one = filled(ZoneMode::Centered, 1);
        assert_eq!(rects(&one), [(1, AREA)]);
        let two = filled(ZoneMode::Centered, 2);
        assert_eq!(rect_of(&two, 1), Rect::new(0, 0, 545, 600));
        assert_eq!(rect_of(&two, 2).x, 555);
        let three = filled(ZoneMode::Centered, 3);
        // 3 | 1 | 2: the main window in the middle, half the width.
        assert_eq!(rect_of(&three, 3).x, 0);
        assert_eq!(rect_of(&three, 1), Rect::new(255, 0, 490, 600));
        assert_eq!(rect_of(&three, 2).x, 755);
        let five = filled(ZoneMode::Centered, 5);
        // Right: 2 above 4; left: 3 above 5.
        assert_eq!(rect_of(&five, 1).x, 255);
        assert_eq!(rect_of(&five, 2).x, 755);
        assert_eq!(rect_of(&five, 4).x, 755);
        assert!(rect_of(&five, 4).y > rect_of(&five, 2).y);
        assert_eq!(rect_of(&five, 3).x, 0);
        assert_eq!(rect_of(&five, 5).x, 0);
        assert_eq!(five.master(ZoneMode::Centered), Some(1));
    }

    #[test]
    fn centered_takes_turns_anew_when_a_window_goes() {
        let mut t = filled(ZoneMode::Centered, 5);
        // 2 leaves the right: 3 moves over, 4 and 5 follow.
        assert!(t.remove_in_mode(2, ZoneMode::Centered));
        assert_eq!(rect_of(&t, 3).x, 755);
        assert_eq!(rect_of(&t, 4).x, 0);
        assert_eq!(rect_of(&t, 5).x, 755);
        // The main window goes: the first of the others follows it.
        assert!(t.remove_in_mode(1, ZoneMode::Centered));
        assert_eq!(t.master(ZoneMode::Centered), Some(3));
        assert_eq!(rect_of(&t, 3).x, 255);
        assert!(t.remove_in_mode(4, ZoneMode::Centered));
        assert_eq!(rect_of(&t, 3), Rect::new(0, 0, 545, 600));
        assert!(t.remove_in_mode(3, ZoneMode::Centered));
        assert_eq!(rects(&t), [(5, AREA)]);
        assert!(t.remove_in_mode(5, ZoneMode::Centered));
        assert!(t.is_empty());
    }

    #[test]
    fn overflow_never_takes_the_main_tile() {
        let fit = Fit {
            tile: MinSize::new(300, 250),
            ..Fit::default()
        };
        for mode in [ZoneMode::Master, ZoneMode::Centered] {
            let mut t = Tree::default();
            for id in 1..=6 {
                t.insert_in_mode(id, mode, Some(id - 1), AREA, GAP, &fit);
            }
            let master = t.master(mode).unwrap();
            assert_eq!(master, 1, "{mode:?}");
            assert!(
                t.stacks().iter().all(|(windows, _)| !windows.contains(&1)),
                "{mode:?}: {:?}",
                t.stacks()
            );
            assert!(!t.stacks().is_empty(), "{mode:?}");
            // Room comes free: a window of the stack gets a tile again.
            let stacked = t.stacks()[0].0.to_vec();
            let before = t.stacks().iter().map(|(w, _)| w.len()).sum::<usize>();
            let other = t
                .windows()
                .into_iter()
                .find(|w| *w != 1 && !stacked.contains(w))
                .unwrap();
            t.remove_in_mode(other, mode);
            t.spread(mode, AREA, GAP, &fit);
            let after = t.stacks().iter().map(|(w, _)| w.len()).sum::<usize>();
            assert!(after < before, "{mode:?}");
            assert_eq!(t.master(mode), Some(1), "{mode:?}");
        }
    }

    #[test]
    fn rebuild_makes_the_first_window_the_master() {
        for mode in [ZoneMode::Master, ZoneMode::Centered] {
            let mut t = filled(ZoneMode::Columns, 4);
            t.rebuild(mode, Some(3), AREA, GAP, &Fit::default());
            assert_eq!(t.master(mode), Some(1), "{mode:?}");
            assert!(t.stacks().is_empty());
            assert_eq!(t.windows().len(), 4);
        }
    }

    #[test]
    fn the_main_window_stays_when_the_mode_changes() {
        let fit = Fit::default();
        // 3 | 1 | 2 / 4 ...: the main window 1 is not the first in the tree.
        let centered = filled(ZoneMode::Centered, 5);
        let mut t = centered.clone();
        t.rebuild_from(
            ZoneMode::Centered,
            ZoneMode::Centered,
            None,
            AREA,
            GAP,
            &fit,
        );
        assert_eq!(t, centered);
        t.rebuild_from(ZoneMode::Centered, ZoneMode::Master, None, AREA, GAP, &fit);
        assert_eq!(t.master(ZoneMode::Master), Some(1));
        assert_eq!(t.windows(), [1, 2, 3, 4, 5]);
        t.rebuild_from(ZoneMode::Master, ZoneMode::Centered, None, AREA, GAP, &fit);
        assert_eq!(t, centered);
        // Three columns that only look centered keep their order.
        let mut columns = filled(ZoneMode::Columns, 3);
        columns.rebuild_from(ZoneMode::Columns, ZoneMode::Master, None, AREA, GAP, &fit);
        assert_eq!(columns.master(ZoneMode::Master), Some(1));
    }

    #[test]
    fn a_zone_rearranged_by_hand_takes_windows_as_auto_does() {
        let mut t = filled(ZoneMode::Master, 3);
        // All in one column by hand.
        t.rebuild(ZoneMode::Rows, None, AREA, GAP, &Fit::default());
        t.insert_in_mode(4, ZoneMode::Master, Some(3), AREA, GAP, &Fit::default());
        assert_eq!(t.windows().len(), 4);
        assert!(t.remove_in_mode(1, ZoneMode::Master));
        assert_eq!(t.windows(), [2, 3, 4]);
    }

    #[test]
    fn saved_shapes_come_back_and_repair_keeps_them() {
        for mode in [ZoneMode::Master, ZoneMode::Centered] {
            let t = filled(mode, 5);
            let saved = t.to_saved(|id| Some(id as usize));
            let restored = Tree::from_saved(&saved, |i| Some(i as WindowId)).unwrap();
            assert_eq!(restored, t, "{mode:?}");
            let mut repaired = restored.clone();
            let fit = Fit {
                tile: MinSize::new(100, 100),
                ..Fit::default()
            };
            assert!(!repaired.repair(mode, AREA, GAP, &fit), "{mode:?}");
            assert_eq!(repaired, t);
        }
    }

    #[test]
    fn dwindle_splits_the_newest_tile_whatever_has_the_focus() {
        let mut dwindle = Tree::default();
        let mut auto = Tree::default();
        for id in 1..=4 {
            // The focus stays on the first window.
            dwindle.insert_in_mode(id, ZoneMode::Dwindle, Some(1), AREA, GAP, &Fit::default());
            auto.insert_in_mode(id, ZoneMode::Auto, Some(1), AREA, GAP, &Fit::default());
        }
        // 1 | (2 / (3 | 4)): each one half of the one before.
        assert_eq!(rect_of(&dwindle, 1).width, 495);
        assert_eq!(rect_of(&dwindle, 2), Rect::new(505, 0, 495, 295));
        assert_eq!(rect_of(&dwindle, 3), Rect::new(505, 305, 243, 295));
        assert_eq!(rect_of(&dwindle, 4), Rect::new(758, 305, 242, 295));
        // Auto splits the focused window again and again.
        assert_ne!(rects(&auto), rects(&dwindle));
        // A closed window: the next one goes into the newest tile again.
        dwindle.remove_in_mode(4, ZoneMode::Dwindle);
        dwindle.insert_in_mode(5, ZoneMode::Dwindle, Some(1), AREA, GAP, &Fit::default());
        assert_eq!(rect_of(&dwindle, 5), Rect::new(758, 305, 242, 295));
    }

    #[test]
    fn mode_names() {
        for mode in ZoneMode::ALL {
            assert_eq!(mode.name().parse::<ZoneMode>(), Ok(mode));
            let json = serde_json::to_string(&mode).unwrap();
            assert_eq!(json, format!("\"{}\"", mode.name()));
        }
        assert!("Master".parse::<ZoneMode>().is_ok());
        assert!("spiral".parse::<ZoneMode>().is_err());
        assert_eq!(ZoneMode::Centered.known_to_older_versions(), ZoneMode::Auto);
        assert_eq!(ZoneMode::Rows.known_to_older_versions(), ZoneMode::Rows);
    }
}
