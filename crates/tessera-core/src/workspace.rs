//! Workspace of a monitor on a virtual desktop: the zones
//! of a layout, each with its own tiling tree.

use std::collections::{HashMap, HashSet};

use crate::action::Direction;
use crate::geometry::Rect;
use crate::nav;
use crate::state::{SavedLayout, SavedWorkspace, StackPlace};
use crate::tree::{Fit, Orientation, Placement, SavedTree, Tree, WindowId, ZoneMode};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Zone {
    pub rect: Rect,
    pub tree: Tree,
    /// How new windows are arranged in this zone.
    pub mode: ZoneMode,
    /// The tree as it was before windows were taken out for a while (see
    /// [`Workspace::take_out`]).
    remembered: Option<Tree>,
    /// The workspace shown in this zone, in workspace mode "zone".
    pub group: Option<GroupTag>,
}

/// A workspace that is a group of windows in one zone (workspace mode
/// "zone"): its number and name while it is shown there.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GroupTag {
    pub number: u32,
    pub name: Option<String>,
    /// The window of the group that had the focus last.
    pub last_focus: Option<WindowId>,
}

impl GroupTag {
    pub fn new(number: u32) -> Self {
        Self {
            number,
            name: None,
            last_focus: None,
        }
    }
}

/// Everything a zone holds but its area: what moves when a group of
/// windows moves to another zone.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ZoneContent {
    pub tree: Tree,
    pub mode: ZoneMode,
    /// Where windows that are minimized return to (see [`Zone`]).
    remembered: Option<Tree>,
    pub group: Option<GroupTag>,
}

impl ZoneContent {
    /// Nothing in it, arranged in `mode`.
    pub fn empty(mode: ZoneMode) -> Self {
        Self {
            mode,
            ..Self::default()
        }
    }

    /// Neither windows in it nor windows minimized from it.
    pub fn is_unused(&self) -> bool {
        self.tree.is_empty() && self.remembered.as_ref().is_none_or(Tree::is_empty)
    }
}

impl Zone {
    /// Are windows taken out (minimized) that keep their room for when
    /// they return? The windows of an overflow stack do not take it.
    fn has_windows_out(&self) -> bool {
        self.remains_of_remembered()
            && self
                .remembered
                .as_ref()
                .is_some_and(|memory| memory.windows().into_iter().any(|w| !self.tree.contains(w)))
    }

    /// Is the tree what is left of the remembered one, i.e. only windows
    /// were taken out since?
    fn remains_of_remembered(&self) -> bool {
        self.remembered.as_ref().is_some_and(|memory| {
            memory
                .pruned(|w| self.tree.contains(w))
                .same_arrangement(&self.tree)
        })
    }
}

/// Where a dragged window lands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DropTarget {
    pub zone: usize,
    /// Window under the mouse pointer and the side at which it is inserted.
    pub beside: Option<(WindowId, DropSide)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropSide {
    Edge(Direction),
    /// Center: into the stack of the target window.
    Stack,
    /// Into the stack of the target window, directly before or after it
    /// (dropped on its entry in the task bar).
    StackBeside {
        after: bool,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Workspace {
    /// Number of the workspace, unique across all monitors and desktops
    /// (see [`crate::spaces`]); 0 until it is given one.
    pub number: u32,
    /// Name the user gave the workspace.
    pub name: Option<String>,
    /// Name of the layout the zones come from.
    pub layout: String,
    zones: Vec<Zone>,
    /// Gap between windows in pixels.
    gap: i32,
    /// How small tiles may get before new windows are stacked instead.
    fit: Fit,
    /// Paused: windows are still sorted in, but not positioned.
    pub paused: bool,
    /// Last focused window; new windows go next to it.
    pub last_focus: Option<WindowId>,
    /// How the windows were arranged in the other layouts used here, by
    /// layout name: switching back brings that arrangement back.
    other_layouts: HashMap<String, Vec<SavedZone>>,
}

/// Arrangement and mode of a zone, kept while another layout is used.
type SavedZone = (Tree, ZoneMode);

/// Layout name of a workspace that holds a hidden group of windows (see
/// [`Workspace::from_zone`]).
pub const GROUP_LAYOUT: &str = "group";

impl Workspace {
    pub fn new(layout: impl Into<String>, zones: &[Rect], gap: i32) -> Self {
        Self {
            number: 0,
            name: None,
            layout: layout.into(),
            zones: zones
                .iter()
                .map(|rect| Zone {
                    rect: *rect,
                    tree: Tree::default(),
                    mode: ZoneMode::Auto,
                    remembered: None,
                    group: None,
                })
                .collect(),
            gap,
            fit: Fit::default(),
            paused: false,
            last_focus: None,
            other_layouts: HashMap::new(),
        }
    }

    /// One zone covering the whole area (pure auto-tiling).
    pub fn single(area: Rect, gap: i32) -> Self {
        Self::new("single", &[area], gap)
    }

    pub fn zones(&self) -> &[Zone] {
        &self.zones
    }

    /// A workspace of one zone, `rect`, holding a group of windows that is
    /// hidden (workspace mode "zone"); number and name come from the
    /// group.
    pub fn from_zone(content: ZoneContent, rect: Rect, gap: i32, fit: Fit) -> Self {
        let group = content.group.unwrap_or_default();
        let mut ws = Self::new(GROUP_LAYOUT, &[rect], gap);
        ws.number = group.number;
        ws.name = group.name;
        ws.last_focus = group.last_focus;
        ws.fit = fit;
        let zone = &mut ws.zones[0];
        zone.tree = content.tree;
        zone.mode = content.mode;
        zone.remembered = content.remembered;
        ws
    }

    /// The group of windows of a workspace made by
    /// [`from_zone`](Self::from_zone), to be shown in a zone.
    pub fn into_zone(mut self) -> ZoneContent {
        let zone = self.zones.swap_remove(0);
        let last_focus = self.last_focus.filter(|f| zone.tree.contains(*f));
        ZoneContent {
            tree: zone.tree,
            mode: zone.mode,
            remembered: zone.remembered,
            group: Some(GroupTag {
                number: self.number,
                name: self.name,
                last_focus,
            }),
        }
    }

    /// The group shown in zone `index` (workspace mode "zone").
    pub fn group(&self, index: usize) -> Option<&GroupTag> {
        self.zones.get(index)?.group.as_ref()
    }

    pub fn group_mut(&mut self, index: usize) -> Option<&mut GroupTag> {
        self.zones.get_mut(index)?.group.as_mut()
    }

    /// The zone that shows group `number`.
    pub fn zone_of_group(&self, number: u32) -> Option<usize> {
        self.zones
            .iter()
            .position(|z| z.group.as_ref().is_some_and(|g| g.number == number))
    }

    /// Puts `content` into zone `index` in place of what it held, which is
    /// returned: windows, arrangement, mode, the places of minimized
    /// windows and the group. The windows are fitted to the zone's area.
    pub fn put_zone(&mut self, index: usize, content: ZoneContent) -> ZoneContent {
        let zone = &mut self.zones[index];
        let mut old = ZoneContent {
            tree: std::mem::replace(&mut zone.tree, content.tree),
            mode: std::mem::replace(&mut zone.mode, content.mode),
            remembered: std::mem::replace(&mut zone.remembered, content.remembered),
            group: std::mem::replace(&mut zone.group, content.group),
        };
        if let Some(focus) = self.last_focus.filter(|f| old.tree.contains(*f)) {
            if let Some(group) = old.group.as_mut() {
                group.last_focus = Some(focus);
            }
            self.last_focus = None;
        }
        if self.last_focus.is_none() {
            self.last_focus = self.zones[index]
                .group
                .as_ref()
                .and_then(|g| g.last_focus)
                .filter(|f| self.zones[index].tree.contains(*f));
        }
        self.repair(index);
        self.spread(index);
        old
    }

    /// Takes everything out of zone `index` (see
    /// [`put_zone`](Self::put_zone)); it is left empty, in the same mode.
    pub fn take_zone(&mut self, index: usize) -> ZoneContent {
        let mode = self.zones[index].mode;
        self.put_zone(index, ZoneContent::empty(mode))
    }

    /// Takes the groups off all zones (the windows stay).
    pub fn clear_groups(&mut self) {
        for zone in &mut self.zones {
            zone.group = None;
        }
    }

    /// Gives a number (from `next`) to each zone that holds windows, or has
    /// windows minimized from it, and shows no group yet. Whether any got
    /// one.
    pub fn ensure_groups(&mut self, mut next: impl FnMut() -> u32) -> bool {
        let mut changed = false;
        for zone in &mut self.zones {
            let used = !zone.tree.is_empty() || zone.has_windows_out();
            if zone.group.is_none() && used {
                zone.group = Some(GroupTag::new(next()));
                changed = true;
            }
        }
        changed
    }

    /// Switches to layout `name` with the zones `rects`, keeping each
    /// zone's group in the zone with the same number (workspace mode
    /// "zone"). Zones that are new are empty. Returns the groups of the
    /// zones that are gone, with their zone numbers (0-based).
    pub fn regroup_zones(
        &mut self,
        name: impl Into<String>,
        rects: &[Rect],
        gap: i32,
    ) -> Vec<(usize, ZoneContent)> {
        self.layout = name.into();
        self.gap = gap;
        let mut gone = Vec::new();
        while self.zones.len() > rects.len() {
            let index = self.zones.len() - 1;
            let content = self.take_zone(index);
            self.zones.pop();
            if content.group.is_some() || !content.is_unused() {
                gone.push((index, content));
            }
        }
        while self.zones.len() < rects.len() {
            self.zones.push(Zone::default());
        }
        for (index, rect) in rects.iter().enumerate() {
            self.zones[index].rect = *rect;
            self.repair(index);
            self.spread(index);
        }
        gone.reverse();
        gone
    }

    /// How the workspace is shown to people: its number, and its name if
    /// it has one, e.g. `3: Mail`.
    pub fn label(&self) -> String {
        match &self.name {
            Some(name) => format!("{}: {name}", self.number),
            None => self.number.to_string(),
        }
    }

    pub fn gap(&self) -> i32 {
        self.gap
    }

    /// Sets how small tiles may get (smallest tile, smallest size of the
    /// windows); applies to windows that join from now on.
    pub fn set_fit(&mut self, fit: Fit) {
        self.fit = fit;
    }

    /// New zone areas. With the same zone count the trees are kept;
    /// otherwise the windows are distributed in order across the new zones.
    pub fn set_zones(&mut self, rects: &[Rect], gap: i32) {
        self.gap = gap;
        if rects.len() == self.zones.len() {
            for (zone, rect) in self.zones.iter_mut().zip(rects) {
                zone.rect = *rect;
            }
            // A zone that shrank may be too small for its windows; one that
            // grew has room for windows of its overflow stack.
            for index in 0..self.zones.len() {
                self.repair(index);
                self.spread(index);
            }
            return;
        }
        let windows = self.windows();
        self.zones = rects
            .iter()
            .map(|rect| Zone {
                rect: *rect,
                tree: Tree::default(),
                mode: ZoneMode::Auto,
                remembered: None,
                group: None,
            })
            .collect();
        let (m, n) = (windows.len(), self.zones.len());
        for (i, id) in windows.into_iter().enumerate() {
            // Few windows: one per zone. Many: contiguous groups.
            let index = if m <= n { i } else { i * n / m };
            let zone = &mut self.zones[index];
            zone.tree
                .insert_in_mode(id, zone.mode, None, zone.rect, gap, &self.fit);
        }
    }

    /// Switches to layout `name` with the zones `rects`. The arrangement of
    /// the current layout is kept; if `name` was used here before (with as
    /// many zones as now), its arrangement comes back: zone modes, splits
    /// and stacks, without the windows that left since. Windows that came
    /// since go into the zone with their current zone's number (or the
    /// last one). Otherwise the windows are distributed as by
    /// [`set_zones`](Self::set_zones).
    pub fn switch_layout(&mut self, name: impl Into<String>, rects: &[Rect], gap: i32) {
        let name = name.into();
        if name == self.layout {
            self.set_zones(rects, gap);
            return;
        }
        let current = self
            .zones
            .iter()
            .map(|z| (z.tree.clone(), z.mode))
            .collect();
        let old = std::mem::replace(&mut self.layout, name.clone());
        self.other_layouts.insert(old, current);
        match self
            .other_layouts
            .remove(&name)
            .filter(|saved| saved.len() == rects.len())
        {
            Some(saved) => self.restore_zones(saved, rects, gap),
            None => self.set_zones(rects, gap),
        }
    }

    /// Takes over the arrangement of `saved`, a copy of this workspace from
    /// earlier (e.g. before the monitor setup changed): zone modes, splits
    /// and stacks come back for the windows that are still here, as with
    /// [`switch_layout`](Self::switch_layout). `false` (nothing changes) if
    /// the layout is another one now.
    pub fn restore_arrangement(&mut self, saved: &Workspace) -> bool {
        if saved.layout != self.layout || saved.zones.len() != self.zones.len() {
            return false;
        }
        let rects: Vec<Rect> = self.zones.iter().map(|z| z.rect).collect();
        let zones = saved
            .zones
            .iter()
            .map(|z| (z.tree.clone(), z.mode))
            .collect();
        self.restore_zones(zones, &rects, self.gap);
        true
    }

    /// The arrangement of the zones for saving, and those of the other
    /// layouts used here (by name), with windows as `index_of` gives them.
    pub fn saved_trees(
        &self,
        index_of: impl Fn(WindowId) -> Option<usize>,
    ) -> (Vec<SavedTree>, Vec<SavedLayout>) {
        let trees = self
            .zones
            .iter()
            .map(|z| z.tree.to_saved(&index_of))
            .collect();
        let mut others: Vec<SavedLayout> = self
            .other_layouts
            .iter()
            .map(|(layout, zones)| SavedLayout {
                layout: layout.clone(),
                zones: zones.iter().map(|(_, mode)| *mode).collect(),
                trees: zones.iter().map(|(t, _)| t.to_saved(&index_of)).collect(),
                modes: Vec::new(),
            })
            .collect();
        others.sort_by(|a, b| a.layout.cmp(&b.layout));
        (trees, others)
    }

    /// Takes over an arrangement saved in an earlier run (`saved`, with
    /// the windows `id_of` finds for its positions): the zones get theirs
    /// back as with [`restore_arrangement`](Self::restore_arrangement) if
    /// the layout is the same, and the other layouts used there are
    /// remembered for switching back unless one is remembered already.
    /// Returns whether the zones were restored.
    pub fn restore_saved(
        &mut self,
        saved: &SavedWorkspace,
        id_of: impl Fn(usize) -> Option<WindowId>,
    ) -> bool {
        let zones = |modes: &[ZoneMode], trees: &[SavedTree]| -> Option<Vec<SavedZone>> {
            if modes.len() != trees.len() {
                return None;
            }
            modes
                .iter()
                .zip(trees)
                .map(|(mode, tree)| Some((Tree::from_saved(tree, &id_of)?, *mode)))
                .collect()
        };
        for other in &saved.other_layouts {
            if other.layout == self.layout || self.other_layouts.contains_key(&other.layout) {
                continue;
            }
            if let Some(restored) = zones(&other.zones, &other.trees) {
                self.other_layouts.insert(other.layout.clone(), restored);
            }
        }
        if saved.layout != self.layout || saved.trees.len() != self.zones.len() {
            return false;
        }
        let Some(restored) = zones(&saved.zones, &saved.trees) else {
            return false;
        };
        let rects: Vec<Rect> = self.zones.iter().map(|z| z.rect).collect();
        self.restore_zones(restored, &rects, self.gap);
        true
    }

    /// Puts back the arrangement `saved` (one entry per rect) for the
    /// windows that are here; the others join by zone number. A zone that
    /// is arranged that way already stays as it is, with what it remembers
    /// for windows that are minimized.
    fn restore_zones(&mut self, saved: Vec<SavedZone>, rects: &[Rect], gap: i32) {
        let here: Vec<(WindowId, usize)> = self
            .zones
            .iter()
            .enumerate()
            .flat_map(|(index, z)| z.tree.windows().into_iter().map(move |id| (id, index)))
            .collect();
        let present: HashSet<WindowId> = here.iter().map(|(id, _)| *id).collect();
        self.gap = gap;
        let mut old = std::mem::take(&mut self.zones).into_iter();
        self.zones = saved
            .into_iter()
            .zip(rects)
            .map(|((tree, mode), rect)| {
                let tree = tree.pruned(|w| present.contains(&w));
                let before = old.next();
                let group = before.as_ref().and_then(|z| z.group.clone());
                let remembered = before
                    .filter(|z| z.tree == tree && z.mode == mode)
                    .and_then(|z| z.remembered);
                Zone {
                    rect: *rect,
                    tree,
                    mode,
                    remembered,
                    group,
                }
            })
            .collect();
        let last = self.zones.len().saturating_sub(1);
        for (id, index) in here {
            if !self.contains(id) {
                let zone = &mut self.zones[index.min(last)];
                zone.tree
                    .insert_in_mode(id, zone.mode, None, zone.rect, gap, &self.fit);
            }
        }
        // Saved without the minimum sizes of the windows, or for another
        // monitor.
        for index in 0..self.zones.len() {
            self.repair(index);
        }
    }

    /// Sets the mode of a zone and rearranges its windows accordingly;
    /// `focus` stays visible in a stack.
    pub fn set_zone_mode(&mut self, zone: usize, mode: ZoneMode, focus: Option<WindowId>) {
        let gap = self.gap;
        if let Some(zone) = self.zones.get_mut(zone) {
            let old = std::mem::replace(&mut zone.mode, mode);
            zone.tree
                .rebuild_from(old, mode, focus, zone.rect, gap, &self.fit);
            zone.remembered = None;
        }
    }

    /// Applies saved zone modes if the zone count matches (the
    /// layout may have changed since). A zone that has its mode already
    /// is left as it is: rearranging it would reset its splits and the
    /// front window of its stack.
    pub fn restore_modes(&mut self, modes: &[ZoneMode]) {
        if modes.len() != self.zones.len() {
            return;
        }
        for (index, mode) in modes.iter().enumerate() {
            if self.zones[index].mode != *mode {
                self.set_zone_mode(index, *mode, None);
            }
        }
    }

    pub fn contains(&self, id: WindowId) -> bool {
        self.zone_of(id).is_some()
    }

    pub fn zone_of(&self, id: WindowId) -> Option<usize> {
        self.zones.iter().position(|z| z.tree.contains(id))
    }

    pub fn windows(&self) -> Vec<WindowId> {
        self.zones.iter().flat_map(|z| z.tree.windows()).collect()
    }

    pub fn is_empty(&self) -> bool {
        self.zones.iter().all(|z| z.tree.is_empty())
    }

    /// Are windows taken out (minimized) that keep their places here for
    /// when they return (see [`take_out`](Self::take_out))?
    pub fn has_windows_out(&self) -> bool {
        self.zones.iter().any(Zone::has_windows_out)
    }

    /// Inserts a window: into `zone`, otherwise into the zone of the last
    /// focused window, otherwise into the first. `next_to` is the neighbor in
    /// the tree (default: last focused window).
    pub fn insert(&mut self, id: WindowId, zone: Option<usize>, next_to: Option<WindowId>) {
        if self.contains(id) {
            return;
        }
        let focus = next_to.or(self.last_focus);
        let index = zone
            .filter(|z| *z < self.zones.len())
            .or_else(|| focus.and_then(|f| self.zone_of(f)))
            .unwrap_or(0);
        let gap = self.gap;
        let zone = &mut self.zones[index];
        zone.tree
            .insert_in_mode(id, zone.mode, focus, zone.rect, gap, &self.fit);
    }

    /// Inserts a window that returns to where it was in the last run:
    /// with `place` into the stack it belonged to, otherwise like
    /// [`insert`](Self::insert) - but beside a stack and not into it, as a
    /// new window would go that is opened while a stack has the focus. It
    /// was not part of that stack.
    pub fn insert_restored(
        &mut self,
        id: WindowId,
        zone: Option<usize>,
        next_to: Option<WindowId>,
        place: Option<StackPlace>,
    ) {
        if self.contains(id) {
            return;
        }
        if let (Some(zone), Some(place)) = (zone, place)
            && self.zone_of(place.target) == Some(zone)
        {
            let side = DropSide::StackBeside { after: place.after };
            self.insert_at(
                id,
                DropTarget {
                    zone,
                    beside: Some((place.target, side)),
                },
            );
            // The one that joins is in front; the one that was stays.
            if let Some(front) = place.front.filter(|front| *front != id) {
                self.with_tree(front, |tree, _, _| tree.activate(front));
            }
            // A stack that formed again as it was: an overflow stack stays one.
            if place.overflow {
                self.with_tree(id, |tree, _, _| tree.mark_overflow(id));
            }
            return;
        }
        let focus = next_to.or(self.last_focus);
        let index = zone
            .filter(|z| *z < self.zones.len())
            .or_else(|| focus.and_then(|f| self.zone_of(f)))
            .unwrap_or(0);
        let gap = self.gap;
        let zone = &mut self.zones[index];
        if zone.mode == ZoneMode::Auto {
            let target = focus
                .filter(|f| zone.tree.contains(*f))
                .or_else(|| zone.tree.windows().last().copied());
            let stacked = |target: &WindowId| {
                zone.tree
                    .stacks()
                    .iter()
                    .any(|(windows, _)| windows.contains(target))
            };
            if let Some(target) = target.filter(stacked)
                && !zone.tree.in_overflow(target)
            {
                let before = zone.tree.layout(zone.rect, gap);
                let rect = before
                    .iter()
                    .find(|p| p.id == target)
                    .map_or(zone.rect, |p| p.rect);
                let side = match Orientation::for_rect(rect) {
                    Orientation::Horizontal => Direction::Right,
                    Orientation::Vertical => Direction::Down,
                };
                // Only where there is room; otherwise as a new window goes.
                let mut beside = zone.tree.clone();
                if beside.insert_beside(id, target, side)
                    && self
                        .fit
                        .allows(&before, &beside.layout(zone.rect, gap), zone.rect)
                {
                    zone.tree = beside;
                    return;
                }
            }
        }
        zone.tree
            .insert_in_mode(id, zone.mode, focus, zone.rect, gap, &self.fit);
    }

    /// Removes a window for good (closed, floating, gone elsewhere); the
    /// windows of an overflow stack in its zone may take its room.
    /// Also for a window that is taken out (minimized) and does not come
    /// back: its zone no longer keeps its room.
    pub fn remove(&mut self, id: WindowId) -> bool {
        let mut freed = Vec::new();
        for (index, zone) in self.zones.iter_mut().enumerate() {
            if let Some(memory) = zone.remembered.as_mut()
                && memory.contains(id)
            {
                *memory = memory.pruned(|w| w != id);
                freed.push(index);
            }
        }
        // A main window that goes is followed by the next one (`master`,
        // `centered`); a minimized one is only detached (`take_out`), so
        // that it finds its place again.
        let shaped = self.zone_of(id).filter(|index| {
            let zone = &mut self.zones[*index];
            zone.mode.has_master() && zone.tree.remove_shaped(id, zone.mode)
        });
        let removed = match shaped {
            Some(index) => {
                if self.last_focus == Some(id) {
                    self.last_focus = None;
                }
                Some(index)
            }
            None => self.detach(id),
        };
        freed.extend(removed);
        for index in freed {
            // The window that follows a main window may need more room.
            self.refit(index);
        }
        removed.is_some()
    }

    /// Removes a window, nothing else changes; returns its zone.
    fn detach(&mut self, id: WindowId) -> Option<usize> {
        if self.last_focus == Some(id) {
            self.last_focus = None;
        }
        let index = self.zone_of(id)?;
        self.zones[index].tree.remove(id);
        Some(index)
    }

    /// After the program of window `id` changed its minimum size (in the
    /// [`Fit`] given with [`set_fit`](Self::set_fit)): its zone gives it the
    /// room it requires now (see [`repair`](Self::repair)). `false` if it is
    /// in no zone. Under Wayland programs say so after their window is
    /// tiled.
    pub fn refit_window(&mut self, id: WindowId) -> bool {
        let Some(index) = self.zone_of(id) else {
            return false;
        };
        self.repair(index);
        true
    }

    /// Gives the windows of zone `index` the room their programs require
    /// (see [`Tree::repair`]) - not while windows are taken out of the zone:
    /// they would not find their place when they return.
    fn repair(&mut self, index: usize) {
        let zone = &mut self.zones[index];
        if !zone.has_windows_out() {
            zone.tree.repair(zone.mode, zone.rect, self.gap, &self.fit);
        }
    }

    /// After windows changed places in zone `index`: each gets the room its
    /// program requires, a window left with a sliver joins an overflow
    /// stack (see [`Tree::refit`]), and windows of overflow stacks
    /// get a tile of their own where room came free
    /// ([`spread`](Self::spread)).
    fn refit(&mut self, index: usize) {
        let zone = &mut self.zones[index];
        if !zone.has_windows_out() {
            zone.tree.refit(zone.mode, zone.rect, self.gap, &self.fit);
        }
        self.spread(index);
    }

    /// Grows (`delta > 0`) or shrinks the share of window `id` in its split,
    /// but not below the room the programs require.
    pub fn resize(&mut self, id: WindowId, delta: f32) -> bool {
        let required = self.fit.programs_only();
        let gap = self.gap;
        self.with_tree(id, |tree, area, _| {
            tree.resize_fitting(id, delta, area, gap, &required)
        })
        .unwrap_or(false)
    }

    /// Gives windows of the overflow stacks of zone `index` a tile of their
    /// own where there is room now - not while windows are taken out of the
    /// zone: they would not find their place when they return.
    fn spread(&mut self, index: usize) {
        let zone = &mut self.zones[index];
        if !zone.has_windows_out() {
            zone.tree.spread(zone.mode, zone.rect, self.gap, &self.fit);
        }
    }

    /// Takes a window out for a while (it was minimized) and returns its
    /// zone. The zone remembers its arrangement, so that
    /// [`put_back`](Self::put_back) finds the window's place again - also
    /// when several windows leave and return in any order (Win+D).
    pub fn take_out(&mut self, id: WindowId) -> Option<usize> {
        let index = self.zone_of(id)?;
        let zone = &mut self.zones[index];
        // An older memory stays as long as the zone still is what is left
        // of it; otherwise the zone was rearranged and is remembered anew.
        if !zone.remains_of_remembered() {
            zone.remembered = Some(zone.tree.clone());
        }
        // Not `remove`: its room stays free for when it returns.
        self.detach(id);
        Some(index)
    }

    /// Puts a window back where [`take_out`](Self::take_out) took it from
    /// in `zone`: same splits, shares and stack, and visible. `false`
    /// (nothing is inserted) if the zone was rearranged in the meantime;
    /// the caller then inserts the window like a new one.
    pub fn put_back(&mut self, id: WindowId, index: usize) -> bool {
        if self.contains(id) {
            return false;
        }
        let Some(zone) = self.zones.get_mut(index) else {
            return false;
        };
        if !zone.remains_of_remembered() {
            zone.remembered = None;
            return false;
        }
        if !zone.remembered.as_ref().is_some_and(|m| m.contains(id)) {
            return false;
        }
        let memory = zone.remembered.take().expect("checked above");
        let mut tree = memory.pruned(|w| w == id || zone.tree.contains(w));
        // What is in front of the stacks now stays there.
        for (windows, active) in zone.tree.stacks() {
            tree.activate(windows[active]);
        }
        tree.reveal(id);
        // Others are still out: keep the memory for them.
        if tree.windows().len() < memory.windows().len() {
            zone.remembered = Some(memory);
        }
        zone.tree = tree;
        // Room that came free while it was out (once all are back).
        self.spread(index);
        true
    }

    /// Swaps `id` with the main window of its zone (see [`Tree::promote`]).
    pub fn promote(&mut self, id: WindowId) -> bool {
        let Some(index) = self.zone_of(id) else {
            return false;
        };
        let zone = &mut self.zones[index];
        let mode = zone.mode;
        let changed = zone.tree.promote(id, mode);
        if changed {
            self.refit(index);
        }
        changed
    }

    /// One main window more or fewer in the zone of `id` (see
    /// [`Tree::change_masters`]).
    pub fn change_masters(&mut self, id: WindowId, more: bool) -> bool {
        let Some(index) = self.zone_of(id) else {
            return false;
        };
        let zone = &mut self.zones[index];
        let mode = zone.mode;
        let changed = zone.tree.change_masters(mode, more);
        if changed {
            self.refit(index);
        }
        changed
    }

    /// Moves a (contained or new) window into zone `zone`.
    pub fn move_to_zone(&mut self, id: WindowId, zone: usize) -> bool {
        if zone >= self.zones.len() || self.zone_of(id) == Some(zone) {
            return false;
        }
        self.remove(id);
        let gap = self.gap;
        let target = &mut self.zones[zone];
        target
            .tree
            .insert_in_mode(id, target.mode, None, target.rect, gap, &self.fit);
        true
    }

    pub fn placements(&self) -> Vec<Placement> {
        self.zones
            .iter()
            .flat_map(|z| z.tree.layout(z.rect, self.gap))
            .collect()
    }

    pub fn rect_of(&self, id: WindowId) -> Option<Rect> {
        self.placements()
            .into_iter()
            .find(|p| p.id == id)
            .map(|p| p.rect)
    }

    /// Visible neighbor in direction `dir` within this workspace.
    pub fn neighbor(&self, id: WindowId, dir: Direction) -> Option<WindowId> {
        let placements = self.placements();
        let from = placements.iter().find(|p| p.id == id)?.rect;
        nav::neighbor(
            from,
            dir,
            placements
                .iter()
                .filter(|p| p.visible && p.id != id)
                .map(|p| (p.id, p.rect)),
        )
    }

    /// Swaps with the neighbor in direction `dir` (also across zones).
    /// `false` if there is no neighbor there.
    pub fn swap_dir(&mut self, id: WindowId, dir: Direction) -> bool {
        let Some(other) = self.neighbor(id, dir) else {
            return false;
        };
        self.swap(id, other)
    }

    /// Moves a window in direction `dir`. If a window of the same zone comes
    /// first, the two swap places. If another zone comes first (empty or
    /// not), the window moves into it and is sorted in there
    /// automatically. `false` if nothing follows in that direction
    /// (edge of the workspace).
    pub fn move_dir(&mut self, id: WindowId, dir: Direction) -> bool {
        #[derive(Clone, Copy)]
        enum Target {
            Window(WindowId),
            Zone(usize),
        }
        let Some(own) = self.zone_of(id) else {
            return false;
        };
        let zone = &self.zones[own];
        let placements = zone.tree.layout(zone.rect, self.gap);
        let Some(from) = placements.iter().find(|p| p.id == id).map(|p| p.rect) else {
            return false;
        };
        let same_zone = placements
            .iter()
            .filter(|p| p.visible && p.id != id)
            .map(|p| (Target::Window(p.id), p.rect));
        // Other zones count as a whole, not via their windows.
        let other_zones = self
            .zones
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != own)
            .map(|(i, z)| (Target::Zone(i), z.rect));
        match nav::neighbor(from, dir, same_zone.chain(other_zones)) {
            Some(Target::Window(other)) => self.swap(id, other),
            Some(Target::Zone(zone)) => self.move_to_zone(id, zone),
            None => false,
        }
    }

    pub fn swap(&mut self, a: WindowId, b: WindowId) -> bool {
        let (Some(za), Some(zb)) = (self.zone_of(a), self.zone_of(b)) else {
            return false;
        };
        if za == zb {
            let swapped = self.zones[za].tree.swap(a, b);
            if swapped {
                self.refit(za);
            }
            return swapped;
        }
        // Across zones: placeholder swap across both trees.
        const PLACEHOLDER: WindowId = WindowId::MAX;
        let ok = self.zones[za].tree.swap_out(a, PLACEHOLDER)
            && self.zones[zb].tree.swap_out(b, a)
            && self.zones[za].tree.swap_out(PLACEHOLDER, b);
        debug_assert!(ok);
        if ok {
            self.refit(za);
            self.refit(zb);
        }
        ok
    }

    /// Puts `new`, which is not in this workspace, in the place of `old`
    /// (for swapping windows across workspaces).
    pub fn replace(&mut self, old: WindowId, new: WindowId) -> bool {
        if self.contains(new) {
            return false;
        }
        if self.last_focus == Some(old) {
            self.last_focus = None;
        }
        self.zones
            .iter_mut()
            .find(|z| z.tree.contains(old))
            .is_some_and(|z| z.tree.swap_out(old, new))
    }

    /// Zone under the point; for overlapping zones the smallest.
    pub fn zone_at(&self, x: i32, y: i32) -> Option<usize> {
        self.zones
            .iter()
            .enumerate()
            .filter(|(_, z)| z.rect.contains_point(x, y))
            .min_by_key(|(_, z)| z.rect.area())
            .map(|(i, _)| i)
    }

    /// Target for a dragged window `dragged` at point `(x, y)`.
    pub fn drop_target(&self, x: i32, y: i32, dragged: WindowId) -> Option<DropTarget> {
        let zone = self.zone_at(x, y)?;
        let z = &self.zones[zone];
        let beside = z
            .tree
            .layout(z.rect, self.gap)
            .into_iter()
            .filter(|p| p.visible && p.id != dragged)
            .min_by_key(|p| {
                // Window under the pointer, otherwise the nearest one.
                let (cx, cy) = p.rect.center();
                (
                    !p.rect.contains_point(x, y),
                    i64::from(cx - x).pow(2) + i64::from(cy - y).pow(2),
                )
            })
            .map(|p| (p.id, drop_side(p.rect, x, y)));
        Some(DropTarget { zone, beside })
    }

    /// Inserts `id` at the target (removing it from its old place first).
    pub fn insert_at(&mut self, id: WindowId, target: DropTarget) {
        if target.zone >= self.zones.len() {
            return;
        }
        let from = self.detach(id);
        let gap = self.gap;
        let zone = &mut self.zones[target.zone];
        let inserted = match target.beside {
            Some((other, DropSide::Edge(dir))) => zone.tree.insert_beside(id, other, dir),
            Some((other, DropSide::Stack)) => zone.tree.insert_stacked(id, other),
            Some((other, DropSide::StackBeside { after })) => {
                zone.tree.insert_stacked_beside(id, other, after)
            }
            None => false,
        };
        if !inserted {
            zone.tree
                .insert_in_mode(id, zone.mode, None, zone.rect, gap, &self.fit);
        }
        if let Some(from) = from.filter(|from| *from != target.zone) {
            self.spread(from);
        }
    }

    /// Where `id` would end up after [`insert_at`](Self::insert_at).
    pub fn preview(&self, id: WindowId, target: DropTarget) -> Option<Rect> {
        let mut copy = self.clone();
        copy.insert_at(id, target);
        copy.rect_of(id)
    }

    /// Applies a resize done with the mouse: every edge that moved from
    /// `before` to `after` moves the matching boundary in the tree.
    pub fn resize_edges(&mut self, id: WindowId, before: Rect, after: Rect) -> bool {
        /// Smaller deviations are rounding, not dragging.
        const THRESHOLD: i32 = 2;
        let edges = [
            (Direction::Left, after.x - before.x),
            (Direction::Right, after.right() - before.right()),
            (Direction::Up, after.y - before.y),
            (Direction::Down, after.bottom() - before.bottom()),
        ];
        // Not below the room the programs require.
        let required = self.fit.programs_only();
        self.with_tree(id, |tree, area, gap| {
            edges
                .into_iter()
                .filter(|(_, delta)| delta.abs() > THRESHOLD)
                .fold(false, |changed, (edge, delta)| {
                    tree.resize_edge_fitting(id, edge, delta, area, gap, &required) || changed
                })
        })
        .unwrap_or(false)
    }

    /// Runs `f` on the tree containing `id`.
    pub fn with_tree<R>(
        &mut self,
        id: WindowId,
        f: impl FnOnce(&mut Tree, Rect, i32) -> R,
    ) -> Option<R> {
        let gap = self.gap;
        let zone = self.zones.iter_mut().find(|z| z.tree.contains(id))?;
        Some(f(&mut zone.tree, zone.rect, gap))
    }
}

/// Middle third = stack, otherwise the nearest edge.
fn drop_side(rect: Rect, x: i32, y: i32) -> DropSide {
    let fx = (x - rect.x) as f32 / rect.width.max(1) as f32;
    let fy = (y - rect.y) as f32 / rect.height.max(1) as f32;
    let middle = 1.0 / 3.0..2.0 / 3.0;
    if middle.contains(&fx) && middle.contains(&fy) {
        return DropSide::Stack;
    }
    let edges = [
        (fx, Direction::Left),
        (1.0 - fx, Direction::Right),
        (fy, Direction::Up),
        (1.0 - fy, Direction::Down),
    ];
    let (_, dir) = edges
        .into_iter()
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .expect("four edges");
    DropSide::Edge(dir)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::MinSize;

    const AREA: Rect = Rect::new(0, 0, 1000, 600);
    const LEFT: Rect = Rect::new(0, 0, 500, 600);
    const RIGHT: Rect = Rect::new(500, 0, 500, 600);

    fn two_zones() -> Workspace {
        Workspace::new("columns-2", &[LEFT, RIGHT], 10)
    }

    #[test]
    fn a_group_moves_between_zones_with_its_arrangement() {
        let mut ws = two_zones();
        ws.set_zone_mode(0, ZoneMode::Stack, None);
        ws.insert(1, Some(0), None);
        ws.insert(2, Some(0), None);
        ws.insert(3, Some(1), None);
        let mut next = 0;
        assert!(ws.ensure_groups(|| {
            next += 1;
            next
        }));
        assert_eq!(ws.group(0).map(|g| g.number), Some(1));
        assert_eq!(ws.group(1).map(|g| g.number), Some(2));
        assert_eq!(ws.zone_of_group(2), Some(1));
        ws.last_focus = Some(2);
        let left = ws.take_zone(0);
        assert_eq!(left.mode, ZoneMode::Stack);
        assert_eq!(left.tree.windows(), [1, 2]);
        assert_eq!(left.group.as_ref().and_then(|g| g.last_focus), Some(2));
        assert_eq!(ws.last_focus, None);
        assert!(ws.zones()[0].tree.is_empty() && ws.group(0).is_none());
        // Into the other zone: the group there comes out, this one stays
        // a stack with the same window in front.
        let right = ws.put_zone(1, left);
        assert_eq!(right.tree.windows(), [3]);
        assert_eq!(ws.group(1).map(|g| g.number), Some(1));
        assert_eq!(ws.zones()[1].mode, ZoneMode::Stack);
        assert_eq!(ws.last_focus, Some(2));
        assert_eq!(ws.zone_of(1), Some(1));
        // Nothing new to number: the empty zone stays without a group.
        assert!(!ws.ensure_groups(|| unreachable!()));
    }

    #[test]
    fn a_hidden_group_is_a_workspace_of_one_zone() {
        let mut ws = two_zones();
        ws.insert(1, Some(1), None);
        ws.insert(2, Some(1), None);
        ws.ensure_groups(|| 7);
        ws.group_mut(1).expect("tagged").name = Some("Mail".into());
        let content = ws.take_zone(1);
        let hidden = Workspace::from_zone(content.clone(), AREA, 10, Fit::default());
        assert_eq!((hidden.number, hidden.name.as_deref()), (7, Some("Mail")));
        assert_eq!(hidden.layout, GROUP_LAYOUT);
        assert_eq!(hidden.windows(), [1, 2]);
        assert!(!crate::spaces::disposable(&hidden));
        assert_eq!(hidden.into_zone(), content);
    }

    #[test]
    fn a_group_whose_windows_are_all_minimized_is_kept() {
        let mut ws = two_zones();
        ws.insert(1, Some(0), None);
        ws.insert(2, Some(0), None);
        ws.ensure_groups(|| 4);
        ws.take_out(1);
        ws.take_out(2);
        let content = ws.take_zone(0);
        assert!(!content.is_unused());
        let hidden = Workspace::from_zone(content, LEFT, 10, Fit::default());
        assert!(!crate::spaces::disposable(&hidden));
        // Shown again, the windows find their places.
        ws.put_zone(0, hidden.into_zone());
        assert!(ws.put_back(1, 0));
        assert!(ws.put_back(2, 0));
        assert_eq!(ws.zones()[0].tree.windows(), [1, 2]);
    }

    #[test]
    fn windows_that_enter_a_zone_get_it_a_group() {
        let mut ws = two_zones();
        ws.insert(1, Some(0), None);
        ws.ensure_groups(|| 1);
        assert!(ws.move_dir(1, Direction::Right));
        assert!(ws.ensure_groups(|| 2));
        assert_eq!(ws.group(1).map(|g| g.number), Some(2));
        // The group stays with the zone it was given to, empty now.
        assert_eq!(ws.group(0).map(|g| g.number), Some(1));
        ws.insert_at(
            3,
            DropTarget {
                zone: 0,
                beside: None,
            },
        );
        assert!(!ws.ensure_groups(|| unreachable!()));
    }

    #[test]
    fn fewer_zones_give_up_their_groups() {
        let mut ws = Workspace::new("columns-3", &[LEFT, RIGHT, AREA], 10);
        ws.insert(1, Some(0), None);
        ws.insert(3, Some(2), None);
        let mut next = 0;
        ws.ensure_groups(|| {
            next += 1;
            next
        });
        let gone = ws.regroup_zones("columns-2", &[LEFT, RIGHT], 10);
        assert_eq!(gone.len(), 1);
        assert_eq!(gone[0].0, 2);
        assert_eq!(gone[0].1.tree.windows(), [3]);
        assert_eq!(ws.layout, "columns-2");
        assert_eq!(ws.zones().len(), 2);
        assert_eq!(ws.group(0).map(|g| g.number), Some(1));
        assert!(ws.group(1).is_none());
        // More zones again: the new one is empty.
        assert!(
            ws.regroup_zones("columns-3", &[LEFT, RIGHT, AREA], 10)
                .is_empty()
        );
        assert!(ws.zones()[2].tree.is_empty() && ws.group(2).is_none());
    }

    #[test]
    fn new_windows_go_next_to_last_focus() {
        let mut ws = Workspace::single(AREA, 10);
        ws.insert(1, None, None);
        ws.insert(2, None, None);
        ws.last_focus = Some(1);
        ws.insert(3, None, None);
        // 1 was split (495x600 → one above the other), 2 stays on the right.
        let r1 = ws.rect_of(1).unwrap();
        let r3 = ws.rect_of(3).unwrap();
        assert_eq!(r1.x, r3.x);
        assert!(r3.y > r1.y);
        assert_eq!(ws.rect_of(2).unwrap().x, 505);
    }

    #[test]
    fn swap_dir_and_neighbor() {
        let mut ws = Workspace::single(AREA, 10);
        ws.insert(1, None, None);
        ws.insert(2, None, Some(1));
        assert_eq!(ws.neighbor(1, Direction::Right), Some(2));
        assert_eq!(ws.neighbor(1, Direction::Left), None);
        assert!(ws.swap_dir(1, Direction::Right));
        assert_eq!(ws.rect_of(1).unwrap().x, 505);
        assert!(!ws.swap_dir(1, Direction::Right));
    }

    #[test]
    fn swap_across_zones() {
        let mut ws = two_zones();
        ws.insert(1, Some(0), None);
        ws.insert(2, Some(1), None);
        assert_eq!(ws.zone_of(2), Some(1));
        assert!(ws.swap(1, 2));
        assert_eq!((ws.zone_of(1), ws.zone_of(2)), (Some(1), Some(0)));
        assert_eq!(ws.rect_of(1), Some(RIGHT));
    }

    #[test]
    fn replace_takes_over_the_place_of_another_window() {
        let mut ws = two_zones();
        ws.insert(1, Some(0), None);
        ws.insert(2, Some(1), None);
        ws.last_focus = Some(2);
        assert!(ws.replace(2, 3));
        assert_eq!((ws.zone_of(2), ws.zone_of(3)), (None, Some(1)));
        assert_eq!(ws.rect_of(3), Some(RIGHT));
        assert_eq!(ws.last_focus, None);
        // Not for windows already in the workspace or missing ones.
        assert!(!ws.replace(1, 3));
        assert!(!ws.replace(9, 4));
    }

    #[test]
    fn move_dir_enters_empty_zone() {
        let mut ws = two_zones();
        ws.insert(1, Some(0), None);
        ws.insert(2, Some(0), Some(1));
        assert!(ws.move_dir(2, Direction::Right));
        assert_eq!(ws.zone_of(2), Some(1));
        assert_eq!(ws.rect_of(1), Some(LEFT));
        // To the right is now a window in another zone → move instead of swap.
        assert!(ws.move_dir(1, Direction::Right));
        assert_eq!((ws.zone_of(1), ws.zone_of(2)), (Some(1), Some(1)));
        assert!(ws.zones()[0].tree.is_empty());
        assert!(!ws.move_dir(1, Direction::Right));
    }

    #[test]
    fn zone_mode_drives_insertion_and_survives_resize() {
        let mut ws = two_zones();
        ws.set_zone_mode(1, ZoneMode::Stack, None);
        ws.insert(1, Some(1), None);
        ws.insert(2, Some(1), None);
        ws.insert(3, Some(0), None);
        // Zone 2 is a stack: both windows fill it.
        assert_eq!(ws.rect_of(1), Some(RIGHT));
        assert_eq!(ws.rect_of(2), Some(RIGHT));
        // Same zone count (e.g. taskbar moved): mode stays.
        ws.set_zones(&[LEFT, RIGHT], 10);
        assert_eq!(ws.zones()[1].mode, ZoneMode::Stack);
        // Switching rearranges.
        ws.set_zone_mode(1, ZoneMode::Rows, Some(1));
        assert_eq!(ws.rect_of(1), Some(Rect::new(500, 0, 500, 295)));

        // Apply saved modes only if the zone count matches.
        let mut fresh = two_zones();
        fresh.restore_modes(&[ZoneMode::Auto]);
        assert_eq!(fresh.zones()[1].mode, ZoneMode::Auto);
        fresh.restore_modes(&[ZoneMode::Columns, ZoneMode::Stack]);
        assert_eq!(fresh.zones()[1].mode, ZoneMode::Stack);
    }

    #[test]
    fn the_main_window_goes_and_comes_back() {
        let mut ws = Workspace::new("single", &[AREA], 10);
        ws.set_zone_mode(0, ZoneMode::Master, None);
        for id in 1..=3 {
            ws.insert(id, Some(0), Some(id.max(2) - 1));
        }
        let main = ws.rect_of(1).unwrap();
        // Minimized and back: the same place.
        assert_eq!(ws.take_out(1), Some(0));
        assert!(ws.put_back(1, 0));
        assert_eq!(ws.rect_of(1), Some(main));
        assert_eq!(ws.zones()[0].tree.master(ZoneMode::Master), Some(1));
        // Closed: the next one follows it.
        assert!(ws.remove(1));
        assert_eq!(ws.rect_of(2), Some(main));
        assert!(ws.promote(3));
        assert_eq!(ws.rect_of(3), Some(main));
        assert!(!ws.change_masters(3, false));
        assert!(!ws.promote(99));
    }

    /// A `master` zone with window 9 that needs 600×400: the main window 1,
    /// the others 9, 2, 3 above each other.
    fn master_with_a_big_window(big: MinSize) -> Workspace {
        let mut ws = Workspace::new("single", &[Rect::new(0, 0, 1000, 1000)], 10);
        ws.set_fit(Fit {
            tile: MinSize::new(100, 100),
            windows: HashMap::from([(9, big)]),
            ..Fit::default()
        });
        ws.set_zone_mode(0, ZoneMode::Master, None);
        for (id, focus) in [(1, None), (9, Some(1)), (2, Some(9)), (3, Some(2))] {
            ws.insert(id, Some(0), focus);
        }
        ws
    }

    /// Every window has at least the room its program requires.
    fn assert_roomy(ws: &Workspace, what: &str) {
        for p in ws.placements() {
            if let Some(min) = ws.fit.windows.get(&p.id) {
                assert!(
                    p.rect.width >= min.width && p.rect.height >= min.height,
                    "{what}: window {} has {:?}, needs {min:?}",
                    p.id,
                    p.rect
                );
            }
        }
    }

    /// Windows that change places get the room they need where they land:
    /// a large window that becomes the main window, joins the main column
    /// or follows a main window that closed.
    #[test]
    fn windows_that_change_places_keep_their_minimum_size() {
        let big = MinSize::new(600, 400);
        let ws = master_with_a_big_window(big);
        assert_roomy(&ws, "set up");
        assert_eq!(ws.zones()[0].tree.master(ZoneMode::Master), Some(1));

        let mut promoted = ws.clone();
        assert!(promoted.promote(9));
        assert_eq!(promoted.zones()[0].tree.master(ZoneMode::Master), Some(9));
        assert_roomy(&promoted, "promote");

        let mut more = ws.clone();
        assert!(more.change_masters(1, true));
        assert_roomy(&more, "master-count more");

        let mut swapped = ws.clone();
        assert!(swapped.swap(9, 1));
        assert_roomy(&swapped, "swap");

        let mut closed = ws.clone();
        assert!(closed.remove(1));
        assert_eq!(closed.zones()[0].tree.master(ZoneMode::Master), Some(9));
        assert_roomy(&closed, "main window closed");
    }

    /// A window that the room of a larger one would leave with a sliver
    /// joins an overflow stack instead.
    #[test]
    fn a_window_squeezed_below_the_smallest_tile_joins_a_stack() {
        let mut ws = Workspace::new("single", &[Rect::new(0, 0, 1000, 1000)], 10);
        let fit = Fit {
            tile: MinSize::new(100, 400),
            windows: HashMap::from([(9, MinSize::new(300, 850))]),
            ..Fit::default()
        };
        ws.set_fit(fit.clone());
        ws.set_zone_mode(0, ZoneMode::Master, None);
        for (id, focus) in [(9, None), (2, Some(9)), (3, Some(2))] {
            ws.insert(id, Some(0), focus);
        }
        assert!(ws.swap(9, 2));
        assert_roomy(&ws, "swap");
        for p in ws.placements().iter().filter(|p| p.visible && !p.stacked) {
            assert!(p.rect.height >= fit.tile.height / 2, "sliver: {p:?}");
        }
        assert_eq!(ws.zones()[0].tree.windows().len(), 3);
    }

    /// A minimum size that comes after the window was tiled gets its room.
    #[test]
    fn a_later_minimum_size_gets_its_room() {
        let mut ws = Workspace::new("single", &[Rect::new(0, 0, 1920, 1040)], 10);
        ws.set_fit(Fit {
            tile: MinSize::new(100, 100),
            ..Fit::default()
        });
        for (id, focus) in [(1, None), (2, Some(1))] {
            ws.insert(id, Some(0), focus);
        }
        let width = |ws: &Workspace, id| {
            ws.placements()
                .into_iter()
                .find(|p| p.id == id)
                .map(|p| p.rect.width)
        };
        assert!(width(&ws, 1).unwrap() < 1000, "{:?}", ws.placements());
        ws.set_fit(Fit {
            tile: MinSize::new(100, 100),
            windows: HashMap::from([(1, MinSize::new(1147, 600))]),
            ..Fit::default()
        });
        assert!(ws.refit_window(1));
        assert!(width(&ws, 1).unwrap() >= 1147, "{:?}", ws.placements());
        let placements = ws.placements();
        let (a, b) = (placements[0].rect, placements[1].rect);
        assert!(
            a.x + a.width <= b.x || b.x + b.width <= a.x,
            "overlap: {placements:?}"
        );
        assert!(!ws.refit_window(7));
    }

    /// A sliver that the move itself leaves (no program minimum involved)
    /// joins a stack too.
    #[test]
    fn a_sliver_left_by_a_promote_joins_a_stack() {
        let mut ws = Workspace::new("single", &[Rect::new(0, 0, 1000, 1000)], 10);
        ws.set_fit(Fit {
            tile: MinSize::new(100, 300),
            ..Fit::default()
        });
        ws.set_zone_mode(0, ZoneMode::Master, None);
        for (id, focus) in [(1, None), (2, Some(1)), (3, Some(2)), (4, Some(3))] {
            ws.insert(id, Some(0), focus);
        }
        ws.with_tree(4, |t, _, _| {
            t.resize(4, -0.25);
        });
        let thin = |ws: &Workspace| {
            ws.placements()
                .into_iter()
                .filter(|p| p.visible && !p.stacked && p.rect.height < 150)
                .count()
        };
        assert_eq!(thin(&ws), 1, "set up: {:?}", ws.placements());
        assert!(ws.promote(2));
        assert_eq!(thin(&ws), 0, "{:?}", ws.placements());
        assert_eq!(ws.zones()[0].tree.windows().len(), 4);
    }

    /// Tiles narrower than the smallest tile but still usable keep their
    /// windows: the column beside a wide main window stays a column.
    #[test]
    fn a_narrow_column_beside_a_wide_main_window_stays() {
        let mut ws = Workspace::new("single", &[Rect::new(0, 0, 1000, 1000)], 10);
        ws.set_fit(Fit {
            tile: MinSize::new(400, 100),
            windows: HashMap::from([(9, MinSize::new(600, 100))]),
            ..Fit::default()
        });
        ws.set_zone_mode(0, ZoneMode::Master, None);
        // 9 finds no row of its own and joins 3 in a stack; the side
        // column takes the 600 pixels 9 needs, the main column the rest.
        for (id, focus) in [(1, None), (2, Some(1)), (3, Some(2)), (9, Some(3))] {
            ws.insert(id, Some(0), focus);
        }
        let tiled = |ws: &Workspace| {
            ws.placements()
                .iter()
                .filter(|p| p.visible && !p.stacked)
                .count()
        };
        let before = tiled(&ws);
        assert!(ws.promote(9));
        assert_eq!(ws.zones()[0].tree.master(ZoneMode::Master), Some(9));
        assert_roomy(&ws, "promote");
        assert_eq!(tiled(&ws), before, "{:?}", ws.placements());
        // A second main window joins the main column and stays there.
        let tree = ws.zones()[0].tree.clone();
        assert!(ws.change_masters(9, true));
        assert_ne!(ws.zones()[0].tree, tree);
        assert_roomy(&ws, "master-count");
        assert_eq!(tiled(&ws), before, "{:?}", ws.placements());
    }

    /// `centered` with two large windows on one side (the live case on a
    /// 1904×1152 panel): promoting a window from the other side moves a
    /// third one beside them. It joins a stack instead of keeping a sliver;
    /// inserted anew, it would push another window into the same corner.
    #[test]
    fn centered_promote_leaves_no_sliver_beside_large_windows() {
        let mut ws = Workspace::new("single", &[Rect::new(0, 0, 1904, 1152)], 8);
        let fit = Fit {
            tile: MinSize::new(400, 300),
            windows: HashMap::from([(1, MinSize::new(801, 601)), (4, MinSize::new(587, 494))]),
            ..Fit::default()
        };
        ws.set_fit(fit.clone());
        ws.insert(1, Some(0), None);
        ws.insert(2, Some(0), Some(1));
        ws.set_zone_mode(0, ZoneMode::Centered, None);
        for id in 3..=7 {
            ws.insert(id, Some(0), Some(id - 1));
        }
        for id in [4, 1, 2] {
            assert!(ws.promote(id));
            assert_roomy(&ws, "promote");
            for p in ws.placements().iter().filter(|p| p.visible && !p.stacked) {
                assert!(p.rect.height >= fit.tile.height / 2, "sliver: {p:?}");
            }
        }
        assert_eq!(ws.zones()[0].tree.master(ZoneMode::Centered), Some(2));
        assert_eq!(ws.zones()[0].tree.windows().len(), 7);
        // The main window closes: the first of the right column follows it
        // into the middle, with columns left and right of it.
        assert!(ws.remove(2));
        assert_eq!(ws.zones()[0].tree.master(ZoneMode::Centered), Some(1));
        let main = ws.rect_of(1).unwrap();
        let placements = ws.placements();
        assert!(
            placements.iter().any(|p| p.rect.right() <= main.x),
            "{placements:?}"
        );
        assert!(
            placements.iter().any(|p| p.rect.x >= main.right()),
            "{placements:?}"
        );
        assert_roomy(&ws, "close");
    }

    /// A main window that leaves no room for a column beside it (Spotify,
    /// 801×601, in a 948 pixel zone): the others go below it as in `auto`,
    /// not into one stack behind it. So also when the zone gets the mode.
    #[test]
    fn a_main_window_without_room_beside_it_gets_the_others_below() {
        let fit = Fit {
            tile: MinSize::new(400, 300),
            windows: HashMap::from([(1, MinSize::new(801, 601))]),
            ..Fit::default()
        };
        let in_view = |ws: &Workspace, id: WindowId| {
            ws.placements()
                .into_iter()
                .any(|p| p.id == id && p.visible && !p.stacked)
        };
        for mode in [ZoneMode::Master, ZoneMode::Centered] {
            let mut ws = Workspace::new("single", &[Rect::new(0, 0, 948, 1152)], 8);
            ws.set_fit(fit.clone());
            ws.set_zone_mode(0, mode, None);
            ws.insert(1, Some(0), None);
            ws.insert(2, Some(0), Some(1));
            assert_roomy(&ws, "insert");
            assert!(
                in_view(&ws, 1) && in_view(&ws, 2),
                "{mode:?}: {:?}",
                ws.placements()
            );
            let (main, below) = (ws.rect_of(1).unwrap(), ws.rect_of(2).unwrap());
            assert!(below.y >= main.bottom(), "{mode:?}: {main:?} {below:?}");
            ws.insert(3, Some(0), Some(2));
            assert_eq!(ws.zones()[0].tree.windows().len(), 3);
            assert!(in_view(&ws, 1), "{mode:?}: {:?}", ws.placements());

            // The same windows, the mode set afterwards: none is lost.
            let mut ws = Workspace::new("single", &[Rect::new(0, 0, 948, 1152)], 8);
            ws.set_fit(fit.clone());
            for id in 1..=3 {
                ws.insert(id, Some(0), Some(id.max(2) - 1));
            }
            ws.set_zone_mode(0, mode, None);
            assert_eq!(ws.zones()[0].tree.windows().len(), 3, "{mode:?}");
            assert_roomy(&ws, "mode");
            assert!(
                in_view(&ws, 1) && in_view(&ws, 2),
                "{mode:?}: {:?}",
                ws.placements()
            );
        }
    }

    /// An automatic scene applies the modes its zones have anyway.
    #[test]
    fn restore_modes_leaves_zones_with_that_mode_alone() {
        let mut ws = two_zones();
        ws.insert(1, Some(0), None);
        ws.insert(2, Some(0), Some(1));
        ws.with_tree(1, |t, _, _| {
            t.resize(1, 0.2);
        });
        ws.set_zone_mode(1, ZoneMode::Stack, None);
        for id in [3, 4, 5] {
            ws.insert(id, Some(1), None);
        }
        ws.with_tree(3, |t, _, _| {
            t.activate(3);
        });
        let before = ws.clone();
        ws.restore_modes(&[ZoneMode::Auto, ZoneMode::Stack]);
        assert_eq!(ws, before);
        // Another mode still rearranges the zone.
        ws.restore_modes(&[ZoneMode::Auto, ZoneMode::Rows]);
        assert_eq!(ws.zones()[1].mode, ZoneMode::Rows);
        assert!(ws.zones()[1].tree.stacks().is_empty());
        assert_eq!(ws.zones()[0], before.zones()[0]);
    }

    /// Win+D minimizes all windows of a zone and restores them in an order
    /// of its own.
    #[test]
    fn windows_taken_out_return_to_their_places_in_any_order() {
        let mut ws = Workspace::single(AREA, 10);
        ws.insert(1, None, None);
        ws.insert(2, None, Some(1));
        ws.insert(3, None, Some(2));
        ws.with_tree(1, |t, _, _| {
            t.resize(1, 0.2);
        });
        ws.with_tree(3, |t, _, _| {
            t.resize(3, 0.1);
        });
        let before = ws.clone();
        for id in [1, 2, 3] {
            assert_eq!(ws.take_out(id), Some(0));
        }
        assert!(ws.is_empty());
        for id in [2, 3, 1] {
            assert!(ws.put_back(id, 0), "window {id}");
        }
        assert_eq!(ws, before);
        // A single one as well, and a second time.
        for _ in 0..2 {
            assert_eq!(ws.take_out(2), Some(0));
            assert_ne!(ws, before);
            assert!(ws.put_back(2, 0));
            assert_eq!(ws, before);
        }
    }

    #[test]
    fn a_window_put_back_is_in_front_of_its_stack() {
        let mut ws = Workspace::single(AREA, 10);
        ws.set_zone_mode(0, ZoneMode::Stack, None);
        for id in [1, 2, 3] {
            ws.insert(id, None, None);
        }
        // 3 is in front. 1 leaves and returns: to its old position, and it
        // is the one that was asked for.
        assert_eq!(ws.take_out(1), Some(0));
        assert!(ws.put_back(1, 0));
        let stacks = ws.zones()[0].tree.stacks();
        assert_eq!(stacks.len(), 1);
        assert_eq!(stacks[0].0, [1, 2, 3]);
        assert_eq!(stacks[0].1, 0);
        // The front window of the stack as it is now stays in front when
        // another window returns beside it.
        let mut ws = two_zones();
        ws.insert(1, Some(0), None);
        ws.insert_at(
            2,
            DropTarget {
                zone: 0,
                beside: Some((1, DropSide::Stack)),
            },
        );
        ws.insert_at(
            3,
            DropTarget {
                zone: 0,
                beside: Some((1, DropSide::Edge(Direction::Down))),
            },
        );
        assert_eq!(ws.take_out(3), Some(0));
        ws.with_tree(1, |t, _, _| {
            t.activate(1);
        });
        assert!(ws.put_back(3, 0));
        let stacks = ws.zones()[0].tree.stacks();
        assert_eq!(stacks[0].0[stacks[0].1], 1);
        assert!(ws.contains(3));
    }

    #[test]
    fn put_back_gives_up_when_the_zone_was_rearranged() {
        let mut ws = Workspace::single(AREA, 10);
        ws.insert(1, None, None);
        ws.insert(2, None, Some(1));
        assert_eq!(ws.take_out(2), Some(0));
        // Another window took its room in the meantime.
        ws.insert(3, None, Some(1));
        let rearranged = ws.clone();
        assert!(!ws.put_back(2, 0));
        assert!(!ws.contains(2));
        assert_eq!(ws.zones()[0].tree, rearranged.zones()[0].tree);
        // Never taken out, or a zone that does not exist.
        assert!(!ws.put_back(9, 0));
        assert!(!ws.put_back(2, 5));
        assert_eq!(ws.take_out(9), None);
    }

    #[test]
    fn move_dir_swaps_only_within_the_zone() {
        let mut ws = two_zones();
        // Left 1 above 2 (zone is taller than wide), right 3.
        ws.insert(1, Some(0), None);
        ws.insert(2, Some(0), Some(1));
        ws.insert(3, Some(1), None);
        let (top, bottom) = (ws.rect_of(1).unwrap(), ws.rect_of(2).unwrap());
        assert!(top.y < bottom.y);

        // Neighbor in the same zone → swap.
        assert!(ws.move_dir(1, Direction::Down));
        assert_eq!((ws.rect_of(1), ws.rect_of(2)), (Some(bottom), Some(top)));

        // Next target is another zone → move, 3 is not swapped.
        assert!(ws.move_dir(2, Direction::Right));
        assert_eq!(ws.zone_of(2), Some(1));
        assert_eq!(ws.zone_of(3), Some(1));
        assert_eq!(ws.rect_of(1), Some(LEFT));
        assert_eq!(ws.zones()[1].tree.windows(), vec![3, 2]);

        // Edge of the workspace.
        assert!(!ws.move_dir(1, Direction::Left));
    }

    #[test]
    fn move_to_zone() {
        let mut ws = two_zones();
        ws.insert(1, Some(0), None);
        assert!(ws.move_to_zone(1, 1));
        assert_eq!(ws.rect_of(1), Some(RIGHT));
        assert!(!ws.move_to_zone(1, 1));
        assert!(!ws.move_to_zone(1, 5));
        // New window directly into a zone.
        assert!(ws.move_to_zone(2, 0));
        assert_eq!(ws.rect_of(2), Some(LEFT));
    }

    #[test]
    fn layout_change_redistributes_windows() {
        let mut ws = Workspace::single(AREA, 10);
        for id in 1..=4 {
            ws.insert(id, None, None);
        }
        ws.set_zones(&[LEFT, RIGHT], 10);
        assert_eq!(ws.zones()[0].tree.windows(), vec![1, 2]);
        assert_eq!(ws.zones()[1].tree.windows(), vec![3, 4]);
        // Same zone count: trees stay, only the areas change.
        ws.set_zones(
            &[Rect::new(0, 0, 400, 600), Rect::new(400, 0, 600, 600)],
            10,
        );
        assert_eq!(ws.zones()[1].tree.windows(), vec![3, 4]);
        // More zones than windows: one per zone.
        let thirds = [
            Rect::new(0, 0, 333, 600),
            Rect::new(333, 0, 333, 600),
            Rect::new(666, 0, 334, 600),
        ];
        let mut few = two_zones();
        few.insert(1, Some(0), None);
        few.insert(2, Some(0), None);
        few.set_zones(&thirds, 10);
        assert_eq!(few.zone_of(1), Some(0));
        assert_eq!(few.zone_of(2), Some(1));
    }

    /// Windows of a monitor that went away pass through, the zone modes
    /// change with the setup and back: the earlier copy brings the host's
    /// own arrangement back, splits and the front of its stack included.
    #[test]
    fn the_arrangement_from_before_comes_back_after_guests_left() {
        let mut ws = two_zones();
        ws.insert(1, Some(0), None);
        ws.insert(2, Some(0), Some(1));
        ws.with_tree(1, |tree, _, _| tree.resize(1, 0.2));
        ws.set_zone_mode(1, ZoneMode::Stack, None);
        for id in 3..=5 {
            ws.insert(id, Some(1), None);
        }
        ws.with_tree(4, |tree, _, _| tree.activate(4));
        let before = ws.clone();

        ws.restore_modes(&[ZoneMode::Stack, ZoneMode::Stack]);
        ws.insert(10, Some(1), None);
        ws.insert(11, Some(0), None);
        ws.remove(10);
        ws.remove(11);
        ws.restore_modes(&[ZoneMode::Auto, ZoneMode::Stack]);
        assert_ne!(ws.zones(), before.zones());

        assert!(ws.restore_arrangement(&before));
        assert_eq!(ws.zones(), before.zones());

        // A guest that stays joins by its zone number.
        ws.insert(12, Some(0), None);
        assert!(ws.restore_arrangement(&before));
        assert_eq!(ws.zone_of(12), Some(0));

        // Another layout now: nothing changes.
        let mut other = Workspace::new("other", &[LEFT, RIGHT], 10);
        other.insert(1, Some(0), None);
        assert!(!other.restore_arrangement(&before));
        assert_eq!(other.windows(), vec![1]);
    }

    #[test]
    fn switching_back_to_a_layout_brings_its_arrangement_back() {
        let thirds = [
            Rect::new(0, 0, 333, 600),
            Rect::new(333, 0, 333, 600),
            Rect::new(666, 0, 334, 600),
        ];
        // Auto [1, 2] | Stack [3, 4, 5] with 4 in front and a hand-set split.
        let mut ws = two_zones();
        ws.insert(1, Some(0), None);
        ws.insert(2, Some(0), Some(1));
        ws.set_zone_mode(1, ZoneMode::Stack, None);
        for id in 3..=5 {
            ws.insert(id, Some(1), None);
        }
        ws.with_tree(4, |tree, _, _| tree.activate(4));
        ws.with_tree(1, |tree, _, _| tree.resize(1, 0.2));
        let before = ws.zones().to_vec();

        ws.switch_layout("thirds", &thirds, 10);
        assert_eq!(ws.layout, "thirds");
        assert!(ws.zones().iter().all(|z| z.mode == ZoneMode::Auto));
        ws.switch_layout("columns-2", &[LEFT, RIGHT], 10);
        assert_eq!(ws.layout, "columns-2");
        assert_eq!(ws.zones(), &before[..]);

        // Windows that left meanwhile are gone, those that came join by
        // their zone's number; the other layout is remembered as it was left.
        ws.switch_layout("thirds", &thirds, 10);
        ws.remove(3);
        ws.insert(6, Some(2), None);
        ws.switch_layout("columns-2", &[LEFT, RIGHT], 10);
        assert_eq!(ws.zones()[0].tree.windows(), vec![1, 2]);
        assert_eq!(ws.zones()[1].mode, ZoneMode::Stack);
        // 6 joins the stack like a new window, beside the one in front.
        assert_eq!(ws.zones()[1].tree.windows(), vec![4, 6, 5]);
        assert_eq!(ws.zones()[0].tree, before[0].tree);

        // A layout whose zone count changed meanwhile: distributed anew.
        ws.switch_layout("thirds", &[LEFT, RIGHT], 10);
        assert_eq!(ws.layout, "thirds");
        assert_eq!(ws.windows().len(), 5);
    }

    #[test]
    fn splits_stacks_and_other_layouts_come_back_after_a_restart() {
        use crate::state::SavedWindow;
        let thirds = [
            Rect::new(0, 0, 333, 600),
            Rect::new(333, 0, 333, 600),
            Rect::new(666, 0, 334, 600),
        ];
        // Thirds used before: 1 | 2 | 3. Now Auto [1, 2] with a hand-set
        // split | Stack [3, 4, 5] with 4 in front.
        let mut ws = Workspace::new("thirds", &thirds, 10);
        for id in 1..=3 {
            ws.insert(id, Some(id as usize - 1), None);
        }
        ws.switch_layout("columns-2", &[LEFT, RIGHT], 10);
        ws.set_zone_mode(1, ZoneMode::Stack, None);
        for id in 4..=5 {
            ws.insert(id, Some(1), None);
        }
        ws.with_tree(4, |tree, _, _| tree.activate(4));
        ws.with_tree(1, |tree, _, _| tree.resize(1, 0.2));
        let before = ws.zones().to_vec();

        // Saved as `placement.json` holds it, windows by position.
        let order = ws.windows();
        let windows = order
            .iter()
            .map(|id| SavedWindow {
                exe: format!("p{id}.exe"),
                ..SavedWindow::default()
            })
            .collect();
        let index_of = |id: WindowId| order.iter().position(|w| *w == id);
        let (trees, other_layouts) = ws.saved_trees(index_of);
        let saved = SavedWorkspace {
            layout: ws.layout.clone(),
            zones: ws.zones().iter().map(|z| z.mode).collect(),
            windows,
            trees,
            other_layouts,
            ..SavedWorkspace::default()
        };
        let json = serde_json::to_string(&saved).unwrap();
        let saved: SavedWorkspace = serde_json::from_str(&json).unwrap();

        // Applying it to the workspace it was taken from changes nothing.
        let mut same = ws.clone();
        assert!(same.restore_saved(&saved, |i| order.get(i).copied()));
        assert_eq!(same.zones(), ws.zones());

        // After a restart: new handles (+ 10), the windows in their zones
        // but arranged anew, and 3 is not open.
        let mut after = Workspace::new("columns-2", &[LEFT, RIGHT], 10);
        after.restore_modes(&[ZoneMode::Auto, ZoneMode::Stack]);
        for id in [11, 12, 14, 15] {
            after.insert(id, Some(usize::from(id > 12)), None);
        }
        let new_id = |i: usize| order.get(i).filter(|id| **id != 3).map(|id| id + 10);
        assert!(after.restore_saved(&saved, new_id));
        let renamed = |tree: &Tree| tree.pruned(|id| id != 3).windows();
        assert_eq!(
            after.zones()[0].tree.windows(),
            renamed(&before[0].tree)
                .iter()
                .map(|id| id + 10)
                .collect::<Vec<_>>()
        );
        assert_eq!(after.zones()[1].tree.windows(), vec![14, 15]);
        assert_eq!(after.zones()[1].tree.stacks()[0].1, 0, "4 in front");
        assert_eq!(
            after.zones()[0].tree.to_saved(|id| Some(id as usize)),
            before[0].tree.to_saved(|id| Some(id as usize + 10)),
            "same split"
        );

        // Switching back to thirds: 1 | 2 | (3 is not open); 4 and 5 came
        // after thirds was left and join by their zone's number.
        after.switch_layout("thirds", &thirds, 10);
        assert_eq!(after.zones()[0].tree.windows(), vec![11]);
        assert_eq!(after.zones()[1].tree.windows(), vec![12, 14, 15]);
        assert!(after.zones()[2].tree.is_empty());

        // A damaged entry restores nothing.
        let mut broken = saved.clone();
        broken.trees[1] = SavedTree {
            root: Some(crate::tree::SavedNode::Stack {
                windows: vec![0],
                active: 5,
                overflow: false,
            }),
            monocle: None,
        };
        let mut untouched = ws.clone();
        assert!(!untouched.restore_saved(&broken, |i| order.get(i).copied()));
        assert_eq!(untouched.zones(), ws.zones());
    }

    #[test]
    fn drop_target_sides_and_stack() {
        let mut ws = two_zones();
        ws.insert(1, Some(0), None);
        ws.insert(9, Some(1), None);
        // Empty zone or only the dragged window itself → no neighbor.
        assert_eq!(
            ws.drop_target(750, 300, 9),
            Some(DropTarget {
                zone: 1,
                beside: None
            })
        );
        let at = |x, y| ws.drop_target(x, y, 9).unwrap().beside.unwrap().1;
        assert_eq!(at(250, 300), DropSide::Stack);
        assert_eq!(at(20, 300), DropSide::Edge(Direction::Left));
        assert_eq!(at(480, 300), DropSide::Edge(Direction::Right));
        assert_eq!(at(250, 10), DropSide::Edge(Direction::Up));
        assert_eq!(at(250, 590), DropSide::Edge(Direction::Down));
        assert_eq!(ws.drop_target(2000, 0, 9), None);
    }

    /// Saves the stacks of a workspace the way `state.json` holds them and
    /// brings the windows back in the given order.
    fn restart(before: &Workspace, order: &[WindowId]) -> Workspace {
        use crate::state::{RestoredStacks, SavedStack};
        let saved = |id: WindowId| {
            let zone = before.zone_of(id).unwrap();
            let stacks = before.zones()[zone].tree.stacks();
            let stack = stacks
                .iter()
                .enumerate()
                .find_map(|(group, (windows, active))| {
                    let index = windows.iter().position(|w| *w == id)?;
                    Some(SavedStack {
                        group,
                        index,
                        active: index == *active,
                        overflow: false,
                    })
                });
            (zone, stack)
        };
        let mut after = two_zones();
        for (index, zone) in before.zones().iter().enumerate() {
            after.set_zone_mode(index, zone.mode, None);
        }
        let mut stacks = RestoredStacks::default();
        for &id in order {
            let (zone, stack) = saved(id);
            let place = stack.and_then(|stack| {
                stacks.join((), zone, stack, id, |m| after.zone_of(m) == Some(zone))
            });
            after.insert_restored(id, Some(zone), None, place);
        }
        after
    }

    /// The stacks of zone 0 with their visible window, and the windows
    /// outside of stacks.
    fn shape(ws: &Workspace) -> (Vec<(Vec<WindowId>, WindowId)>, Vec<WindowId>) {
        let tree = &ws.zones()[0].tree;
        let stacks: Vec<(Vec<WindowId>, WindowId)> = tree
            .stacks()
            .into_iter()
            .map(|(windows, active)| (windows.to_vec(), windows[active]))
            .collect();
        let mut plain = tree.windows();
        plain.retain(|id| !stacks.iter().any(|(windows, _)| windows.contains(id)));
        (stacks, plain)
    }

    #[test]
    fn stacks_come_back_whatever_the_order_of_the_windows() {
        // A plain window beside a stack of three, the middle one in front.
        let mut ws = two_zones();
        ws.insert(1, Some(0), None);
        ws.insert(2, Some(0), Some(1));
        ws.insert_at(
            3,
            DropTarget {
                zone: 0,
                beside: Some((2, DropSide::Stack)),
            },
        );
        ws.insert_at(
            4,
            DropTarget {
                zone: 0,
                beside: Some((3, DropSide::Stack)),
            },
        );
        ws.with_tree(3, |tree, _, _| tree.activate(3));
        let wanted = (vec![(vec![2, 3, 4], 3)], vec![1]);
        assert_eq!(shape(&ws), wanted);
        for order in [[1, 2, 3, 4], [2, 3, 4, 1], [4, 3, 2, 1], [3, 1, 4, 2]] {
            assert_eq!(shape(&restart(&ws, &order)), wanted, "order {order:?}");
        }
        // Without the one that was in front, the first one is.
        for order in [[4, 1, 2], [2, 1, 4], [1, 4, 2]] {
            assert_eq!(
                shape(&restart(&ws, &order)),
                (vec![(vec![2, 4], 2)], vec![1]),
                "order {order:?}"
            );
        }
        // A lone member is no stack.
        assert_eq!(shape(&restart(&ws, &[1, 3])), (vec![], vec![1, 3]));
    }

    #[test]
    fn two_stacks_in_a_zone_stay_apart() {
        let mut ws = two_zones();
        ws.insert(1, Some(0), None);
        ws.insert(3, Some(0), Some(1));
        ws.insert_at(
            2,
            DropTarget {
                zone: 0,
                beside: Some((1, DropSide::Stack)),
            },
        );
        ws.insert_at(
            4,
            DropTarget {
                zone: 0,
                beside: Some((3, DropSide::Stack)),
            },
        );
        let wanted = (vec![(vec![1, 2], 2), (vec![3, 4], 4)], vec![]);
        assert_eq!(shape(&ws), wanted);
        for order in [[1, 2, 3, 4], [1, 3, 2, 4], [4, 2, 3, 1]] {
            let (mut stacks, plain) = shape(&restart(&ws, &order));
            // Which stack comes first in the tree follows the order of arrival.
            stacks.sort();
            assert_eq!((stacks, plain), wanted, "order {order:?}");
        }
    }

    #[test]
    fn a_stack_zone_gets_its_order_back() {
        let mut ws = two_zones();
        ws.set_zone_mode(0, ZoneMode::Stack, None);
        for id in [1, 2, 3, 4] {
            ws.insert(id, Some(0), None);
        }
        ws.with_tree(2, |tree, _, _| tree.activate(2));
        let wanted = (vec![(vec![1, 2, 3, 4], 2)], vec![]);
        assert_eq!(shape(&ws), wanted);
        for order in [[4, 3, 2, 1], [2, 4, 1, 3]] {
            assert_eq!(shape(&restart(&ws, &order)), wanted, "order {order:?}");
        }
    }

    #[test]
    fn insert_at_a_place_in_a_stack() {
        let beside = |other, after| DropTarget {
            zone: 1,
            beside: Some((other, DropSide::StackBeside { after })),
        };
        let order = |ws: &Workspace| ws.zones()[1].tree.windows();
        let mut ws = two_zones();
        ws.set_zone_mode(1, ZoneMode::Stack, None);
        for id in [1, 2, 3] {
            ws.insert(id, Some(1), None);
        }
        assert_eq!(order(&ws), [1, 2, 3]);
        // Within the stack: to the front and back again.
        ws.insert_at(3, beside(1, false));
        assert_eq!(order(&ws), [3, 1, 2]);
        ws.insert_at(3, beside(2, true));
        assert_eq!(order(&ws), [1, 2, 3]);
        ws.insert_at(1, beside(2, true));
        assert_eq!(order(&ws), [2, 1, 3]);
        // A stack of two: what is left is a single window for a moment.
        ws.remove(1);
        ws.insert_at(2, beside(3, true));
        assert_eq!(order(&ws), [3, 2]);
        // From another zone.
        ws.insert(7, Some(0), None);
        ws.insert_at(7, beside(3, true));
        assert_eq!(order(&ws), [3, 7, 2]);
        assert_eq!(ws.zone_of(7), Some(1));
        assert_eq!(ws.rect_of(7), ws.rect_of(3));
    }

    #[test]
    fn insert_at_and_preview() {
        let mut ws = two_zones();
        ws.insert(1, Some(0), None);
        ws.insert(9, Some(1), None);
        let target = ws.drop_target(480, 300, 9).unwrap();
        let preview = ws.preview(9, target).unwrap();
        assert_eq!(preview, Rect::new(255, 0, 245, 600));
        // Preview changes nothing.
        assert_eq!(ws.zone_of(9), Some(1));
        ws.insert_at(9, target);
        assert_eq!(ws.rect_of(9), Some(preview));
        assert_eq!(ws.rect_of(1), Some(Rect::new(0, 0, 245, 600)));
        assert!(ws.zones()[1].tree.is_empty());

        let stack = ws.drop_target(120, 300, 2).unwrap();
        ws.insert_at(2, stack);
        assert_eq!(ws.rect_of(2), ws.rect_of(1));
    }

    #[test]
    fn resize_edges_follow_mouse() {
        let mut ws = Workspace::single(AREA, 10);
        ws.insert(1, None, None);
        ws.insert(2, None, Some(1));
        let before = ws.rect_of(1).unwrap();
        // Right edge 100 px to the right, plus 1 px rounding noise on the left.
        let after = Rect::new(before.x + 1, before.y, before.width + 99, before.height);
        assert!(ws.resize_edges(1, before, after));
        assert_eq!(ws.rect_of(1).unwrap().width, 595);
        assert_eq!(ws.rect_of(2).unwrap().x, 605);
        // Only outer edges moved → nothing to do.
        let before = ws.rect_of(1).unwrap();
        let after = Rect::new(before.x - 50, before.y, before.width + 50, before.height);
        assert!(!ws.resize_edges(1, before, after));
    }

    #[test]
    fn remove_clears_last_focus() {
        let mut ws = Workspace::single(AREA, 10);
        ws.insert(1, None, None);
        ws.last_focus = Some(1);
        assert!(ws.remove(1));
        assert_eq!(ws.last_focus, None);
        assert!(ws.is_empty());
    }

    /// 1 4 | 2 / 3 with 5 in an overflow stack with 4 (tiles of at least
    /// 300×250).
    fn crowded() -> Workspace {
        let mut ws = Workspace::single(AREA, 10);
        ws.set_fit(Fit {
            tile: crate::tree::MinSize::new(300, 250),
            ..Fit::default()
        });
        for (id, next_to) in [
            (1, None),
            (2, Some(1)),
            (3, Some(2)),
            (4, Some(3)),
            (5, Some(4)),
        ] {
            ws.insert(id, None, next_to);
        }
        assert!(ws.zones()[0].tree.in_overflow(5));
        ws
    }

    #[test]
    fn minimized_windows_keep_their_room_closed_ones_free_it() {
        let mut ws = crowded();
        let tree = |ws: &Workspace| ws.zones()[0].tree.clone();
        // Minimized: nothing moves, also when the monitors are read again,
        // and it comes back to its place.
        let zone = ws.take_out(2).unwrap();
        assert!(tree(&ws).in_overflow(5));
        ws.set_zones(&[AREA], 10);
        assert!(tree(&ws).in_overflow(5));
        assert!(ws.put_back(2, zone));
        // Closed: a window of the overflow stack takes the room.
        ws.remove(2);
        assert!(tree(&ws).stacks().is_empty());
        assert!(ws.rect_of(5).is_some_and(|r| r.width == 495));
    }

    #[test]
    fn room_freed_while_a_window_is_minimized_is_taken_once_it_is_back() {
        let mut ws = crowded();
        let tree = |ws: &Workspace| ws.zones()[0].tree.clone();
        let zone = ws.take_out(2).unwrap();
        // 3 closes: its room waits, or 2 would not find its place.
        ws.remove(3);
        assert!(tree(&ws).in_overflow(5));
        assert!(ws.put_back(2, zone));
        assert!(tree(&ws).stacks().is_empty());
        assert_eq!(ws.rect_of(2), Some(Rect::new(505, 0, 495, 295)));

        // A minimized window that closes frees its room, too.
        let mut ws = crowded();
        ws.take_out(2).unwrap();
        assert!(!ws.remove(2));
        assert!(tree(&ws).stacks().is_empty());
    }

    #[test]
    fn an_overflow_stack_forms_again_as_one() {
        let mut ws = crowded();
        ws.remove(5);
        assert!(ws.zones()[0].tree.stacks().is_empty());
        ws.insert_restored(
            5,
            Some(0),
            None,
            Some(StackPlace {
                target: 4,
                after: true,
                front: None,
                overflow: true,
            }),
        );
        assert!(ws.zones()[0].tree.in_overflow(5));
    }

    #[test]
    fn a_zone_that_shrinks_keeps_room_for_what_the_programs_need() {
        let mut ws = Workspace::single(AREA, 10);
        let mut fit = Fit::default();
        fit.windows.insert(1, crate::tree::MinSize::new(500, 0));
        ws.set_fit(fit);
        ws.insert(1, None, None);
        ws.insert(2, None, Some(1));
        assert_eq!(ws.rect_of(1).map(|r| r.width), Some(501));
        ws.set_zones(&[Rect::new(0, 0, 800, 600)], 10);
        assert_eq!(ws.rect_of(1).map(|r| r.width), Some(501));
        assert_eq!(ws.rect_of(2).map(|r| r.width), Some(289));
    }
}
