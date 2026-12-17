//! Inventory: an 8-slot hotbar, a GTA-style selection wheel (hold `Tab`) and an
//! inventory screen (`Enter`).
//!
//! * The **hotbar** holds what the player uses: materials the brush places and, in
//!   survival, tools (ADR 017); `1`–`8` select a slot.
//! * The **wheel** shows the 8 slots in a ring while `Tab` is held. The direction
//!   of the mouse movement since it opened (from wherever the view was) highlights
//!   a slot; releasing `Tab` (or clicking) picks it.
//! * **Creative:** the screen is a catalogue of every material by category (tabs on
//!   the left, 8×8 pages) above the hotbar row; amounts are unlimited. Drag from
//!   the catalogue onto a slot to put it there, between slots to swap them, out of
//!   the hotbar to clear a slot.
//! * **Survival:** materials come in counted stacks (voxels) gathered by breaking
//!   the world; the screen shows a 24-slot backpack above the hotbar, and items
//!   are dragged between any two slots.

use std::sync::Arc;

use glam::Vec2;
use mv_core::config::SurvivalConfig;
use mv_materials::{MaterialId, MaterialRegistry, Tool};
use serde::{Deserialize, Serialize};

/// Hotbar slots (and wheel sectors).
pub const SLOTS: usize = 8;
/// Backpack slots (survival), after the hotbar in [`Inventory::slots`].
pub const BAG: usize = 24;
pub const TOTAL: usize = SLOTS + BAG;
/// Catalogue page: 8 × 8 items.
const PAGE: usize = 64;
const ALL: &str = "All";

/// What the default creative hotbar holds, by name (missing materials are skipped).
const DEFAULT_HOTBAR: [&str; SLOTS] = [
    "stone", "dirt", "sand", "water", "lava", "wood", "fire", "acid",
];

/// What a tool is made of: wooden tools are slower and wear out sooner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    Wood,
    Stone,
}

impl Tier {
    pub fn key(self) -> &'static str {
        match self {
            Self::Wood => "wood",
            Self::Stone => "stone",
        }
    }

    fn from_key(key: &str) -> Option<Self> {
        match key {
            "wood" => Some(Self::Wood),
            "stone" => Some(Self::Stone),
            _ => None,
        }
    }
}

/// A tool in a slot: its kind, what it is made of and how many voxels it can
/// still break (buckets never wear out).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolItem {
    pub kind: Tool,
    pub tier: Tier,
    pub left: u32,
    /// `left` when new.
    pub max: u32,
}

impl ToolItem {
    /// Its id in recipes and saves: `stone_pickaxe`, `wood_axe`, `bucket`.
    pub fn id(kind: Tool, tier: Tier) -> String {
        match kind {
            Tool::Bucket => "bucket".to_owned(),
            _ => format!("{}_{}", tier.key(), kind.name()),
        }
    }

    /// Parses an id from [`ToolItem::id`] (also the old bare names: stone).
    pub fn parse(id: &str) -> Option<(Tool, Tier)> {
        if let Some((tier, kind)) = id.split_once('_') {
            return Some((Tool::from_name(kind)?, Tier::from_key(tier)?));
        }
        Some((Tool::from_name(id)?, Tier::Stone))
    }

    pub fn name(&self) -> String {
        match self.kind {
            Tool::Bucket => "bucket".to_owned(),
            _ => format!("{} {}", self.tier.key(), self.kind.name()),
        }
    }
}

/// One inventory slot's content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Item {
    /// A material and how many voxels of it (ignored in creative: unlimited).
    Material(MaterialId, u32),
    Tool(ToolItem),
}

impl Item {
    pub fn material(self) -> Option<MaterialId> {
        match self {
            Self::Material(m, _) => Some(m),
            Self::Tool(_) => None,
        }
    }
}

/// An item as saved in `world.ron`: a material name, or `tool:<id>` with the
/// voxels it can still break as `count`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedItem {
    pub name: String,
    #[serde(default)]
    pub count: u32,
}

#[derive(Debug, Clone)]
pub struct Inventory {
    /// The hotbar (`0..SLOTS`) and the backpack (`SLOTS..TOTAL`).
    pub slots: [Option<Item>; TOTAL],
    pub selected: usize,
    /// Survival: counted stacks, tools, a backpack (ADR 017). Creative: unlimited
    /// materials from the catalogue.
    pub survival: bool,
    /// Voxels per stack (survival).
    pub stack: u32,
    /// Voxels a new wooden / stone tool can break.
    durability: [u32; 2],
    /// (name, items), "All" first, then categories in order of first appearance.
    categories: Vec<(String, Vec<MaterialId>)>,
}

impl Inventory {
    /// A creative inventory with the default hotbar.
    pub fn new(registry: &MaterialRegistry) -> Self {
        let mut inv = Self {
            slots: [None; TOTAL],
            selected: 0,
            survival: false,
            stack: 4096,
            durability: [3000, 12000],
            categories: Vec::new(),
        };
        inv.set_materials(registry);
        for (slot, name) in inv.slots.iter_mut().zip(DEFAULT_HOTBAR) {
            *slot = registry.id(name).map(|m| Item::Material(m, 0));
        }
        inv
    }

    /// A survival inventory: wooden pickaxe, shovel and axe, nothing else (better
    /// tools and the bucket are crafted).
    pub fn survival(registry: &MaterialRegistry, config: &SurvivalConfig) -> Self {
        let mut inv = Self::new(registry);
        inv.survival = true;
        inv.stack = config.stack_size.max(1);
        inv.durability = [config.wood_durability, config.stone_durability];
        inv.slots = [None; TOTAL];
        let kit =
            [Tool::Pickaxe, Tool::Shovel, Tool::Axe].map(|k| inv.durability_tool(k, Tier::Wood));
        for (slot, tool) in inv.slots.iter_mut().zip(kit) {
            *slot = Some(Item::Tool(tool));
        }
        inv
    }

    /// A new tool with full durability.
    pub fn new_tool(&self, kind: Tool, tier: Tier) -> ToolItem {
        self.durability_tool(kind, tier)
    }

    fn durability_tool(&self, kind: Tool, tier: Tier) -> ToolItem {
        let left = match (kind, tier) {
            (Tool::Bucket, _) => u32::MAX,
            (_, Tier::Wood) => self.durability[0],
            (_, Tier::Stone) => self.durability[1],
        };
        ToolItem {
            kind,
            tier,
            left,
            max: left,
        }
    }

    /// Wears the selected tool by `voxels` broken. Returns the tool if it broke
    /// (and left its slot).
    pub fn wear(&mut self, voxels: u32) -> Option<ToolItem> {
        let slot = &mut self.slots[self.selected];
        let Some(Item::Tool(t)) = slot else {
            return None;
        };
        if t.kind == Tool::Bucket {
            return None;
        }
        t.left = t.left.saturating_sub(voxels);
        if t.left == 0 {
            let broken = *t;
            *slot = None;
            return Some(broken);
        }
        None
    }

    /// Voxels of `m` in all slots.
    pub fn count(&self, m: MaterialId) -> u32 {
        self.slots
            .iter()
            .map(|s| match s {
                Some(Item::Material(sm, n)) if *sm == m => *n,
                _ => 0,
            })
            .sum()
    }

    /// Takes `n` voxels of `m` from anywhere (the backpack first), if there are
    /// that many. Returns whether it did.
    pub fn remove(&mut self, m: MaterialId, n: u32) -> bool {
        if self.count(m) < n {
            return false;
        }
        let mut left = n;
        for slot in self.slots.iter_mut().rev() {
            if let Some(Item::Material(sm, c)) = slot
                && *sm == m
            {
                let take = left.min(*c);
                *c -= take;
                left -= take;
                if *c == 0 {
                    *slot = None;
                }
                if left == 0 {
                    break;
                }
            }
        }
        true
    }

    /// Puts `item` in the first empty slot. Returns whether there was room.
    pub fn add_item(&mut self, item: Item) -> bool {
        match self.slots.iter_mut().find(|s| s.is_none()) {
            Some(slot) => {
                *slot = Some(item);
                true
            }
            None => false,
        }
    }

    /// Rebuilds the catalogue (after a hot reload). Items that no longer exist are
    /// cleared.
    pub fn set_materials(&mut self, registry: &MaterialRegistry) {
        let mut categories: Vec<(String, Vec<MaterialId>)> = vec![(ALL.to_owned(), Vec::new())];
        for (id, m) in registry.iter() {
            if id.is_air() {
                continue;
            }
            categories[0].1.push(id);
            match categories.iter_mut().find(|(c, _)| *c == m.category) {
                Some((_, items)) => items.push(id),
                None => categories.push((m.category.clone(), vec![id])),
            }
        }
        self.categories = categories;
        for slot in &mut self.slots {
            if slot
                .and_then(Item::material)
                .is_some_and(|m| m.index() >= registry.len())
            {
                *slot = None;
            }
        }
    }

    pub fn categories(&self) -> &[(String, Vec<MaterialId>)] {
        &self.categories
    }

    /// What the selected slot holds.
    pub fn current(&self) -> Option<Item> {
        self.slots[self.selected]
    }

    /// The material in the selected slot, if any.
    pub fn current_material(&self) -> Option<MaterialId> {
        self.current().and_then(Item::material)
    }

    /// The tool in the selected slot, if any.
    pub fn current_tool(&self) -> Option<ToolItem> {
        match self.current() {
            Some(Item::Tool(t)) => Some(t),
            _ => None,
        }
    }

    /// Voxels the selected slot can place (creative: unlimited).
    pub fn available(&self) -> u32 {
        match self.current() {
            Some(Item::Material(_, n)) if self.survival => n,
            Some(Item::Material(..)) => u32::MAX,
            _ => 0,
        }
    }

    /// Takes up to `n` voxels from the selected slot (survival; creative takes
    /// nothing away). Returns how many were taken.
    pub fn take(&mut self, n: u32) -> u32 {
        let survival = self.survival;
        let slot = &mut self.slots[self.selected];
        match slot {
            Some(Item::Material(_, count)) if survival => {
                let taken = n.min(*count);
                *count -= taken;
                if *count == 0 {
                    *slot = None;
                }
                taken
            }
            Some(Item::Material(..)) => n,
            _ => 0,
        }
    }

    /// Adds `count` voxels of `m` (survival): first onto stacks of it, then into
    /// empty slots, hotbar first. Returns what did not fit.
    pub fn add(&mut self, m: MaterialId, mut count: u32) -> u32 {
        let stack = self.stack;
        for slot in self.slots.iter_mut() {
            if let Some(Item::Material(sm, n)) = slot
                && *sm == m
                && *n < stack
            {
                let put = count.min(stack - *n);
                *n += put;
                count -= put;
                if count == 0 {
                    return 0;
                }
            }
        }
        for slot in self.slots.iter_mut() {
            if slot.is_none() {
                let put = count.min(stack);
                *slot = Some(Item::Material(m, put));
                count -= put;
                if count == 0 {
                    return 0;
                }
            }
        }
        count
    }

    pub fn select(&mut self, slot: usize) {
        if slot < SLOTS {
            self.selected = slot;
        }
    }

    /// Puts material `m` in `slot` (creative catalogue).
    pub fn assign(&mut self, slot: usize, m: MaterialId) {
        if slot < TOTAL {
            self.slots[slot] = Some(Item::Material(m, 0));
        }
    }

    /// Moves slot `from` to `to`, swapping their contents.
    pub fn swap(&mut self, from: usize, to: usize) {
        if from < TOTAL && to < TOTAL {
            self.slots.swap(from, to);
        }
    }

    pub fn clear(&mut self, slot: usize) {
        if slot < TOTAL {
            self.slots[slot] = None;
        }
    }

    /// All slots, for the save file.
    pub fn to_saved(&self, registry: &MaterialRegistry) -> Vec<Option<SavedItem>> {
        self.slots
            .iter()
            .map(|s| {
                s.map(|item| match item {
                    Item::Material(m, count) => SavedItem {
                        name: registry.get(m).name.clone(),
                        count,
                    },
                    Item::Tool(t) => SavedItem {
                        name: format!("tool:{}", ToolItem::id(t.kind, t.tier)),
                        count: t.left,
                    },
                })
            })
            .collect()
    }

    /// Restores saved slots (unknown names become empty slots).
    pub fn load_saved(
        &mut self,
        items: &[Option<SavedItem>],
        selected: usize,
        registry: &MaterialRegistry,
    ) {
        self.slots = [None; TOTAL];
        let fresh = |kind, tier| self.durability_tool(kind, tier);
        let loaded: Vec<Option<Item>> = items
            .iter()
            .map(|saved| {
                saved
                    .as_ref()
                    .and_then(|s| match s.name.strip_prefix("tool:") {
                        Some(id) => ToolItem::parse(id).map(|(kind, tier)| {
                            let mut t = fresh(kind, tier);
                            // Saves from before wear (count 1) get a fresh tool.
                            if s.count > 1 {
                                t.left = s.count;
                            }
                            Item::Tool(t)
                        }),
                        None => registry.id(&s.name).map(|m| Item::Material(m, s.count)),
                    })
            })
            .collect();
        for (slot, item) in self.slots.iter_mut().zip(loaded) {
            *slot = item;
        }
        self.select(selected.min(SLOTS - 1));
    }

    /// Restores a hotbar saved by name before counts existed (creative saves).
    pub fn load_names(
        &mut self,
        names: &[Option<String>],
        selected: usize,
        registry: &MaterialRegistry,
    ) {
        for (slot, name) in self.slots.iter_mut().zip(names) {
            *slot = name
                .as_deref()
                .and_then(|n| registry.id(n))
                .map(|m| Item::Material(m, 0));
        }
        self.select(selected.min(SLOTS - 1));
    }
}

/// State of the selection wheel while `Tab` is held.
#[derive(Debug, Clone, Copy, Default)]
pub struct Wheel {
    pub open: bool,
    /// Accumulated mouse motion since opening, clamped to [`Wheel::REACH`].
    aim: Vec2,
}

impl Wheel {
    /// Pixels of mouse motion before a direction counts.
    const DEAD_ZONE: f32 = 24.0;
    /// The aim vector is clamped to this length, so a new direction takes over
    /// after a short movement.
    const REACH: f32 = 90.0;

    pub fn open(&mut self) {
        *self = Self {
            open: true,
            aim: Vec2::ZERO,
        };
    }

    /// Adds raw mouse motion (screen pixels, y down).
    pub fn add_motion(&mut self, delta: Vec2) {
        self.aim = (self.aim + delta).clamp_length_max(Self::REACH);
    }

    /// The sector the mouse points at: 0 at the top, then clockwise.
    pub fn highlighted(&self) -> Option<usize> {
        sector(self.aim, Self::DEAD_ZONE)
    }

    /// Closes the wheel; returns the slot it pointed at, if any.
    pub fn close(&mut self) -> Option<usize> {
        let pick = self.highlighted();
        *self = Self::default();
        pick
    }

    /// Closes without picking.
    pub fn cancel(&mut self) {
        *self = Self::default();
    }
}

/// Sector of direction `v` (screen space, y down) among [`SLOTS`]: 0 points up,
/// indices grow clockwise. `None` inside the dead zone.
pub fn sector(v: Vec2, dead_zone: f32) -> Option<usize> {
    if v.length() < dead_zone {
        return None;
    }
    let angle = v.x.atan2(-v.y).rem_euclid(std::f32::consts::TAU);
    let step = std::f32::consts::TAU / SLOTS as f32;
    Some(((angle / step).round() as usize) % SLOTS)
}

/// UI state of the inventory screen.
#[derive(Debug, Clone, Copy, Default)]
pub struct Screen {
    pub open: bool,
    tab: usize,
    page: usize,
}

impl Screen {
    pub fn toggle(&mut self) {
        self.open = !self.open;
    }
}

/// Something being dragged in the inventory screen.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Drag {
    Catalogue(MaterialId),
    Slot(usize),
}

fn color(registry: &MaterialRegistry, m: MaterialId) -> egui::Color32 {
    let [r, g, b, _] = registry.get(m).color;
    egui::Color32::from_rgb(r, g, b)
}

fn item_name(registry: &MaterialRegistry, item: Item) -> String {
    match item {
        Item::Material(m, _) => registry.get(m).name.clone(),
        Item::Tool(t) => t.name(),
    }
}

/// A short amount: 950, 4.1k.
fn amount(n: u32) -> String {
    if n >= 1000 {
        format!("{:.1}k", n as f32 / 1000.0)
    } else {
        n.to_string()
    }
}

/// Draws a tool icon (a handle and a head, the head coloured by its tier) in
/// `rect`.
fn paint_tool(painter: &egui::Painter, rect: egui::Rect, item: ToolItem) {
    let tool = item.kind;
    let c = rect.center();
    let s = rect.width() * 0.32;
    let wood = egui::Stroke::new(rect.width() * 0.07, egui::Color32::from_rgb(150, 105, 60));
    let head = match item.tier {
        Tier::Wood => egui::Color32::from_rgb(185, 135, 80),
        Tier::Stone => egui::Color32::from_rgb(200, 205, 215),
    };
    let metal = egui::Stroke::new(rect.width() * 0.09, head);
    // Diagonal handle.
    painter.line_segment(
        [c + egui::vec2(-s, s), c + egui::vec2(s * 0.6, -s * 0.6)],
        wood,
    );
    let tip = c + egui::vec2(s * 0.6, -s * 0.6);
    if tool == Tool::Bucket {
        // A pail: trapezoid body under a handle arc.
        let body = vec![
            c + egui::vec2(-s * 0.9, -s * 0.3),
            c + egui::vec2(s * 0.9, -s * 0.3),
            c + egui::vec2(s * 0.6, s),
            c + egui::vec2(-s * 0.6, s),
        ];
        painter.add(egui::Shape::convex_polygon(
            body,
            egui::Color32::from_rgb(170, 175, 185),
            egui::Stroke::NONE,
        ));
        painter.circle_stroke(c + egui::vec2(0.0, -s * 0.3), s * 0.8, metal);
        return;
    }
    match tool {
        Tool::Pickaxe => {
            painter.line_segment(
                [
                    tip + egui::vec2(-s * 0.8, -s * 0.3),
                    tip + egui::vec2(s * 0.3, s * 0.8),
                ],
                metal,
            );
        }
        Tool::Shovel => {
            painter.circle_filled(tip + egui::vec2(s * 0.15, -s * 0.15), s * 0.38, head);
        }
        Tool::Axe => {
            let blade = [
                tip + egui::vec2(-s * 0.2, -s * 0.4),
                tip + egui::vec2(s * 0.5, -s * 0.2),
                tip + egui::vec2(s * 0.2, s * 0.5),
            ];
            painter.add(egui::Shape::convex_polygon(
                blade.to_vec(),
                head,
                egui::Stroke::NONE,
            ));
        }
        Tool::Bucket => {}
    }
}

/// Paints one slot (empty or with an item) in `rect`. `counted`: show amounts
/// (survival).
fn paint_slot(
    painter: &egui::Painter,
    rect: egui::Rect,
    item: Option<Item>,
    registry: &MaterialRegistry,
    highlight: bool,
    label: Option<&str>,
    counted: bool,
) {
    let bg = if highlight {
        egui::Color32::from_rgba_unmultiplied(255, 230, 140, 90)
    } else {
        egui::Color32::from_black_alpha(150)
    };
    let stroke = if highlight {
        egui::Stroke::new(2.0, egui::Color32::from_rgb(255, 220, 120))
    } else {
        egui::Stroke::new(1.0, egui::Color32::from_white_alpha(60))
    };
    painter.rect(rect, 6.0, bg, stroke, egui::StrokeKind::Inside);
    let font = egui::FontId::proportional((rect.width() * 0.2).clamp(9.0, 13.0));
    match item {
        Some(Item::Material(m, n)) => {
            let swatch = rect.shrink(rect.width() * 0.2);
            painter.rect_filled(
                swatch.translate(egui::vec2(0.0, -rect.height() * 0.06)),
                4.0,
                color(registry, m),
            );
            painter.text(
                rect.center_bottom() - egui::vec2(0.0, 2.0),
                egui::Align2::CENTER_BOTTOM,
                &registry.get(m).name,
                font,
                egui::Color32::WHITE,
            );
            if counted {
                painter.text(
                    rect.right_top() + egui::vec2(-4.0, 2.0),
                    egui::Align2::RIGHT_TOP,
                    amount(n),
                    egui::FontId::monospace(11.0),
                    egui::Color32::from_rgb(255, 240, 180),
                );
            }
        }
        Some(Item::Tool(t)) => {
            paint_tool(
                painter,
                rect.shrink(rect.width() * 0.1)
                    .translate(egui::vec2(0.0, -rect.height() * 0.06)),
                t,
            );
            // Durability bar (not for buckets, which do not wear).
            if t.kind != Tool::Bucket && t.left < t.max {
                let f = t.left as f32 / t.max.max(1) as f32;
                let bar = egui::Rect::from_min_size(
                    rect.left_bottom() + egui::vec2(5.0, -15.0),
                    egui::vec2((rect.width() - 10.0) * f, 3.0),
                );
                let color =
                    egui::Color32::from_rgb((255.0 * (1.0 - f)) as u8, (220.0 * f) as u8, 60);
                painter.rect_filled(bar, 1.0, color);
            }
            painter.text(
                rect.center_bottom() - egui::vec2(0.0, 2.0),
                egui::Align2::CENTER_BOTTOM,
                t.name(),
                font,
                egui::Color32::WHITE,
            );
        }
        None => {}
    }
    if let Some(label) = label {
        painter.text(
            rect.left_top() + egui::vec2(4.0, 2.0),
            egui::Align2::LEFT_TOP,
            label,
            egui::FontId::monospace(11.0),
            egui::Color32::from_white_alpha(200),
        );
    }
}

/// Recipes with their inputs (green when there is enough) and a craft button.
fn crafting_panel(
    ui: &mut egui::Ui,
    inv: &mut Inventory,
    registry: &MaterialRegistry,
    recipes: &[crate::crafting::Recipe],
) {
    ui.vertical(|ui| {
        ui.set_width(250.0);
        ui.label("Crafting");
        if recipes.is_empty() {
            ui.small("no recipes (assets/recipes.ron)");
        }
        egui::ScrollArea::vertical()
            .max_height(320.0)
            .show(ui, |ui| {
                for recipe in recipes {
                    let can = crate::crafting::can_craft(inv, recipe);
                    ui.horizontal(|ui| {
                        if ui.add_enabled(can, egui::Button::new("Craft")).clicked() {
                            crate::crafting::craft(inv, recipe);
                        }
                        ui.label(egui::RichText::new(&recipe.name).strong());
                    });
                    ui.horizontal_wrapped(|ui| {
                        for &(m, n) in &recipe.inputs {
                            let have = inv.count(m);
                            let color = if have >= n {
                                egui::Color32::from_rgb(140, 220, 140)
                            } else {
                                egui::Color32::from_rgb(230, 140, 120)
                            };
                            ui.small(
                                egui::RichText::new(format!(
                                    "{} {}/{}",
                                    registry.get(m).name,
                                    amount(have),
                                    amount(n)
                                ))
                                .color(color),
                            );
                        }
                    });
                    ui.add_space(2.0);
                }
            });
    });
}

/// Health, hunger and (under a liquid) breath, above the hotbar.
pub fn vitals(ctx: &egui::Context, v: &crate::vitals::Vitals) {
    let painter = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Foreground,
        egui::Id::unique("vitals"),
    ));
    let width = SLOTS as f32 * 50.0 - 4.0;
    let screen = ctx.content_rect();
    let left = screen.center().x - width * 0.5;
    let y = screen.bottom() - 46.0 - 14.0 - 14.0;
    let bar = |row: f32, x: f32, w: f32, f: f32, color: egui::Color32, label: &str| {
        let r = egui::Rect::from_min_size(egui::pos2(x, y - row * 12.0), egui::vec2(w, 8.0));
        painter.rect_filled(r, 3.0, egui::Color32::from_black_alpha(150));
        let fill = egui::Rect::from_min_size(r.min, egui::vec2(w * f.clamp(0.0, 1.0), 8.0));
        painter.rect_filled(fill, 3.0, color);
        painter.text(
            r.left_center() - egui::vec2(4.0, 0.0),
            egui::Align2::RIGHT_CENTER,
            label,
            egui::FontId::proportional(11.0),
            egui::Color32::WHITE,
        );
    };
    let half = width * 0.5 - 4.0;
    bar(
        0.0,
        left,
        half,
        v.health / v.max_health,
        egui::Color32::from_rgb(220, 60, 60),
        "♥",
    );
    bar(
        0.0,
        left + half + 8.0,
        half,
        v.hunger / crate::vitals::FULL,
        egui::Color32::from_rgb(230, 160, 60),
        "",
    );
    if v.breath < v.max_breath {
        bar(
            1.0,
            left + half + 8.0,
            half,
            v.breath / v.max_breath,
            egui::Color32::from_rgb(90, 160, 240),
            "",
        );
    }
}

/// The hotbar at the bottom of the screen.
pub fn hud(ctx: &egui::Context, inv: &Inventory, registry: &MaterialRegistry) {
    let size = 46.0;
    let gap = 4.0;
    let width = SLOTS as f32 * (size + gap) - gap;
    let screen = ctx.content_rect();
    let origin = egui::pos2(
        screen.center().x - width * 0.5,
        screen.bottom() - size - 14.0,
    );
    let painter = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Foreground,
        egui::Id::unique("hotbar"),
    ));
    for i in 0..SLOTS {
        let rect = egui::Rect::from_min_size(
            origin + egui::vec2(i as f32 * (size + gap), 0.0),
            egui::vec2(size, size),
        );
        paint_slot(
            &painter,
            rect,
            inv.slots[i],
            registry,
            i == inv.selected,
            Some(&(i + 1).to_string()),
            inv.survival,
        );
    }
}

/// The selection wheel (drawn while `Tab` is held).
pub fn wheel(ctx: &egui::Context, inv: &Inventory, wheel: &Wheel, registry: &MaterialRegistry) {
    let painter = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Foreground,
        egui::Id::unique("wheel"),
    ));
    let screen = ctx.content_rect();
    let center = screen.center();
    let (inner, outer) = (70.0, 190.0);
    painter.rect_filled(screen, 0.0, egui::Color32::from_black_alpha(90));
    let step = std::f32::consts::TAU / SLOTS as f32;
    let highlighted = wheel.highlighted();
    let point = |angle: f32, r: f32| center + egui::vec2(angle.sin(), -angle.cos()) * r;
    for i in 0..SLOTS {
        let mid = i as f32 * step;
        let (a0, a1) = (mid - step * 0.5 + 0.03, mid + step * 0.5 - 0.03);
        // Annular sector as a polygon: outer arc forward, inner arc back.
        let n = 12;
        let mut pts = Vec::with_capacity(2 * (n + 1));
        for k in 0..=n {
            pts.push(point(a0 + (a1 - a0) * k as f32 / n as f32, outer));
        }
        for k in (0..=n).rev() {
            pts.push(point(a0 + (a1 - a0) * k as f32 / n as f32, inner));
        }
        let hot = highlighted == Some(i);
        let fill = if hot {
            egui::Color32::from_rgba_unmultiplied(255, 220, 120, 150)
        } else if i == inv.selected {
            egui::Color32::from_rgba_unmultiplied(255, 255, 255, 60)
        } else {
            egui::Color32::from_black_alpha(160)
        };
        // Sectors are not convex as a whole: draw them as quads per arc step.
        for k in 0..n {
            let quad = vec![
                pts[k],
                pts[k + 1],
                pts[2 * n + 1 - (k + 1)],
                pts[2 * n + 1 - k],
            ];
            painter.add(egui::Shape::convex_polygon(quad, fill, egui::Stroke::NONE));
        }
        let mut outline = pts.clone();
        outline.push(pts[0]);
        painter.add(egui::Shape::line(
            outline,
            egui::Stroke::new(
                if hot { 2.5 } else { 1.0 },
                egui::Color32::from_white_alpha(if hot { 230 } else { 70 }),
            ),
        ));
        let c = point(mid, (inner + outer) * 0.5);
        let item_rect = egui::Rect::from_center_size(c, egui::vec2(58.0, 58.0));
        match inv.slots[i] {
            Some(Item::Material(m, n)) => {
                painter.rect_filled(
                    item_rect.shrink(12.0).translate(egui::vec2(0.0, -6.0)),
                    5.0,
                    color(registry, m),
                );
                let label = if inv.survival {
                    format!("{} ×{}", registry.get(m).name, amount(n))
                } else {
                    registry.get(m).name.clone()
                };
                painter.text(
                    c + egui::vec2(0.0, 24.0),
                    egui::Align2::CENTER_CENTER,
                    label,
                    egui::FontId::proportional(14.0),
                    egui::Color32::WHITE,
                );
            }
            Some(Item::Tool(t)) => {
                paint_tool(
                    &painter,
                    item_rect.shrink(6.0).translate(egui::vec2(0.0, -6.0)),
                    t,
                );
                painter.text(
                    c + egui::vec2(0.0, 24.0),
                    egui::Align2::CENTER_CENTER,
                    t.name(),
                    egui::FontId::proportional(14.0),
                    egui::Color32::WHITE,
                );
            }
            None => {
                painter.text(
                    c,
                    egui::Align2::CENTER_CENTER,
                    "empty",
                    egui::FontId::proportional(13.0),
                    egui::Color32::from_white_alpha(120),
                );
            }
        }
        painter.text(
            point(mid, outer - 14.0),
            egui::Align2::CENTER_CENTER,
            (i + 1).to_string(),
            egui::FontId::monospace(12.0),
            egui::Color32::from_white_alpha(180),
        );
    }
    let pick = highlighted.unwrap_or(inv.selected);
    let name = inv.slots[pick].map_or_else(|| "empty".to_owned(), |item| item_name(registry, item));
    painter.text(
        center,
        egui::Align2::CENTER_CENTER,
        name,
        egui::FontId::proportional(18.0),
        egui::Color32::WHITE,
    );
    painter.text(
        center + egui::vec2(0.0, outer + 22.0),
        egui::Align2::CENTER_CENTER,
        "move the mouse towards a slot · release Tab or click to pick · 1–8",
        egui::FontId::proportional(13.0),
        egui::Color32::from_white_alpha(200),
    );
}

/// Allocates a slot widget; returns its response (click and drag aware).
fn slot_widget(
    ui: &mut egui::Ui,
    size: f32,
    item: Option<Item>,
    registry: &MaterialRegistry,
    highlight: bool,
    label: Option<&str>,
    counted: bool,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::click());
    let hovered = response.hovered();
    paint_slot(
        ui.painter(),
        rect,
        item,
        registry,
        highlight || hovered,
        label,
        counted,
    );
    match item {
        Some(item) => response.on_hover_text(item_name(registry, item)),
        None => response,
    }
}

/// The inventory screen (`Enter`): the catalogue in creative, the backpack in
/// survival. Returns false when the user closed it.
pub fn screen(
    ctx: &egui::Context,
    inv: &mut Inventory,
    state: &mut Screen,
    registry: &MaterialRegistry,
    recipes: &[crate::crafting::Recipe],
) -> bool {
    let mut open = true;
    let size = 46.0;
    egui::Window::new("Inventory")
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .open(&mut open)
        .show(ctx, |ui| {
            if inv.survival {
                ui.horizontal_top(|ui| {
                    ui.vertical(|ui| {
                        ui.label("Backpack");
                        slot_rows(ui, inv, registry, size, SLOTS..TOTAL);
                        ui.add_space(6.0);
                        ui.separator();
                        ui.label("Hotbar (Tab wheel · 1–8)");
                        slot_rows(ui, inv, registry, size, 0..SLOTS);
                    });
                    ui.separator();
                    crafting_panel(ui, inv, registry, recipes);
                });
                ui.add_space(4.0);
                ui.small("Drag between slots to move or swap items · click a hotbar slot to select it · Enter/Esc closes");
                return;
            }
            ui.horizontal_top(|ui| {
                // Category tabs.
                ui.vertical(|ui| {
                    ui.set_width(120.0);
                    for (i, (name, items)) in inv.categories().iter().enumerate() {
                        let label = format!("{name} ({})", items.len());
                        if ui.add_sized([116.0, 28.0], egui::Button::selectable(state.tab == i, label)).clicked() {
                            state.tab = i;
                            state.page = 0;
                        }
                    }
                });
                ui.separator();
                ui.vertical(|ui| {
                    let tab = state.tab.min(inv.categories().len().saturating_sub(1));
                    let items: Vec<MaterialId> = inv.categories().get(tab).map(|(_, v)| v.clone()).unwrap_or_default();
                    let pages = items.len().div_ceil(PAGE).max(1);
                    state.page = state.page.min(pages - 1);
                    let page = &items[(state.page * PAGE).min(items.len())..((state.page + 1) * PAGE).min(items.len())];
                    // 8 × 8 catalogue grid; dropping a hotbar slot here clears it.
                    let grid = egui::Frame::new().show(ui, |ui| {
                        egui::Grid::new("catalogue").spacing([4.0, 4.0]).show(ui, |ui| {
                            for row in 0..8 {
                                for col in 0..8 {
                                    let item = page.get(row * 8 + col).copied();
                                    match item {
                                        Some(m) => {
                                            let id = egui::Id::unique(("cat", m.0));
                                            let r = ui.dnd_drag_source(id, Drag::Catalogue(m), |ui| {
                                                slot_widget(ui, size, Some(Item::Material(m, 0)), registry, false, None, false)
                                            });
                                            if r.inner.clicked() {
                                                let s = inv.selected;
                                                inv.assign(s, m);
                                            }
                                        }
                                        None => {
                                            slot_widget(ui, size, None, registry, false, None, false);
                                        }
                                    }
                                }
                                ui.end_row();
                            }
                        });
                    });
                    if let Some(drag) = grid.response.dnd_release_payload::<Drag>()
                        && let Drag::Slot(s) = *drag
                    {
                        inv.clear(s);
                    }
                    if pages > 1 {
                        ui.horizontal(|ui| {
                            if ui.button("◀").clicked() && state.page > 0 {
                                state.page -= 1;
                            }
                            ui.label(format!("page {}/{pages}", state.page + 1));
                            if ui.button("▶").clicked() && state.page + 1 < pages {
                                state.page += 1;
                            }
                        });
                    }
                    ui.add_space(6.0);
                    ui.separator();
                    ui.label("Hotbar (Tab wheel · 1–8)");
                    slot_rows(ui, inv, registry, size, 0..SLOTS);
                });
            });
            ui.add_space(4.0);
            ui.small("Drag an item onto a slot · drag between slots to swap · drag a slot out to clear it · click an item to put it in the selected slot · right-click a slot to clear it · Enter/Esc closes");
        });
    open
}

/// Slots `range` in rows of 8, as drag sources and targets (hotbar slots are also
/// selectable; in creative, right-click clears a slot).
fn slot_rows(
    ui: &mut egui::Ui,
    inv: &mut Inventory,
    registry: &MaterialRegistry,
    size: f32,
    range: std::ops::Range<usize>,
) {
    let mut action: Option<(usize, Arc<Drag>)> = None;
    let counted = inv.survival;
    for row in range.clone().step_by(SLOTS) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            for i in row..(row + SLOTS).min(range.end) {
                let item = inv.slots[i];
                let label = (i < SLOTS).then(|| (i + 1).to_string());
                let selected = i == inv.selected;
                let response = if item.is_some() {
                    let r =
                        ui.dnd_drag_source(egui::Id::unique(("slot", i)), Drag::Slot(i), |ui| {
                            slot_widget(
                                ui,
                                size,
                                item,
                                registry,
                                selected,
                                label.as_deref(),
                                counted,
                            )
                        });
                    if r.inner.clicked() {
                        inv.select(i);
                    }
                    if r.inner.secondary_clicked() && !inv.survival {
                        inv.clear(i);
                    }
                    r.response.union(r.inner)
                } else {
                    let r = slot_widget(
                        ui,
                        size,
                        None,
                        registry,
                        selected,
                        label.as_deref(),
                        counted,
                    );
                    if r.clicked() {
                        inv.select(i);
                    }
                    r
                };
                if let Some(drag) = response.dnd_release_payload::<Drag>() {
                    action = Some((i, drag));
                }
            }
        });
    }
    if let Some((target, drag)) = action {
        match *drag {
            Drag::Catalogue(m) => inv.assign(target, m),
            Drag::Slot(from) => inv.swap(from, target),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn registry() -> MaterialRegistry {
        MaterialRegistry::from_sources([(
            "m.ron",
            r#"[
                Material(name: "air",   state: Gas,    density: 1.2,  color: (0, 0, 0, 0)),
                Material(name: "stone", category: "Terrain", state: Solid, density: 2600, color: (1, 1, 1, 255)),
                Material(name: "sand",  category: "Terrain", state: Powder, density: 1600, color: (2, 2, 2, 255)),
                Material(name: "water", state: Liquid, density: 1000, color: (3, 3, 3, 255)),
                Material(name: "fire",  state: Energy, density: 0.3, color: (4, 4, 4, 255)),
            ]"#,
        )])
        .unwrap()
    }

    #[test]
    fn categories_and_default_hotbar() {
        let reg = registry();
        let inv = Inventory::new(&reg);
        let names: Vec<&str> = inv.categories().iter().map(|(c, _)| c.as_str()).collect();
        assert_eq!(names, ["All", "Terrain", "Liquids", "Energy"]);
        assert_eq!(inv.categories()[0].1.len(), 4, "everything but air");
        assert_eq!(inv.slots[0].and_then(Item::material), reg.id("stone"));
        assert_eq!(inv.slots[1], None, "no dirt in this registry");
        assert_eq!(inv.slots[3].and_then(Item::material), reg.id("water"));
        assert_eq!(inv.current_material(), reg.id("stone"));
        assert_eq!(inv.available(), u32::MAX, "creative: unlimited");
    }

    #[test]
    fn slots_can_be_assigned_swapped_cleared_and_saved() {
        let reg = registry();
        let mut inv = Inventory::new(&reg);
        let sand = reg.id("sand").unwrap();
        inv.assign(1, sand);
        inv.swap(1, 7);
        assert_eq!(inv.slots[7], Some(Item::Material(sand, 0)));
        assert_eq!(
            inv.slots[1], None,
            "swapped with slot 8 (acid is not in this registry)"
        );
        inv.clear(0);
        inv.select(7);
        assert_eq!(inv.current_material(), Some(sand));
        let saved = inv.to_saved(&reg);
        let mut other = Inventory::new(&reg);
        other.load_saved(&saved, 7, &reg);
        assert_eq!(other.slots, inv.slots);
        assert_eq!(other.selected, 7);
    }

    fn config(stack: u32) -> SurvivalConfig {
        SurvivalConfig {
            stack_size: stack,
            wood_durability: 50,
            ..SurvivalConfig::default()
        }
    }

    #[test]
    fn survival_stacks_fill_take_and_save_with_tools() {
        let reg = registry();
        let mut inv = Inventory::survival(&reg, &config(100));
        let pickaxe = inv.current_tool().unwrap();
        assert_eq!(
            (pickaxe.kind, pickaxe.tier, pickaxe.left),
            (Tool::Pickaxe, Tier::Wood, 50)
        );
        assert!(matches!(inv.slots[2], Some(Item::Tool(t)) if t.kind == Tool::Axe));
        let (stone, sand) = (reg.id("stone").unwrap(), reg.id("sand").unwrap());
        // 250 stone: three stacks (100, 100, 50) in the first empty slots.
        assert_eq!(inv.add(stone, 250), 0);
        assert_eq!(inv.slots[3], Some(Item::Material(stone, 100)));
        assert_eq!(inv.slots[5], Some(Item::Material(stone, 50)));
        // More stone tops up the partial stack first.
        assert_eq!(inv.add(stone, 60), 0);
        assert_eq!(inv.slots[5], Some(Item::Material(stone, 100)));
        assert_eq!(inv.slots[6], Some(Item::Material(stone, 10)));
        assert_eq!(inv.count(stone), 310);
        // Placing takes from the selected slot only, and empties it.
        inv.select(6);
        assert_eq!(inv.available(), 10);
        assert_eq!(inv.take(25), 10);
        assert_eq!(inv.slots[6], None);
        assert_eq!(inv.take(5), 0, "nothing left to place");
        // Taking from anywhere: the backpack first, then the hotbar.
        assert!(inv.remove(stone, 150));
        assert_eq!(inv.count(stone), 150);
        assert!(!inv.remove(stone, 151), "not that many");
        // A full inventory returns what does not fit.
        inv.add(stone, 150);
        // 26 empty slots take 2 600; the other 600 do not fit.
        assert_eq!(inv.add(sand, 100 * TOTAL as u32), 600);
        let saved = inv.to_saved(&reg);
        let mut other = Inventory::survival(&reg, &config(100));
        other.load_saved(&saved, 0, &reg);
        assert_eq!(other.slots, inv.slots);
    }

    #[test]
    fn tools_wear_out_and_break() {
        let reg = registry();
        let mut inv = Inventory::survival(&reg, &config(100));
        assert_eq!(inv.wear(30), None);
        assert_eq!(inv.current_tool().unwrap().left, 20);
        let broken = inv.wear(30).expect("it broke");
        assert_eq!(broken.kind, Tool::Pickaxe);
        assert_eq!(inv.current(), None, "the slot is empty");
        // A bucket never wears out, and saves keep what is left of a tool.
        let bucket = inv.new_tool(Tool::Bucket, Tier::Stone);
        inv.slots[0] = Some(Item::Tool(bucket));
        assert_eq!(inv.wear(1_000_000), None);
        inv.select(1);
        inv.wear(7);
        let saved = inv.to_saved(&reg);
        let mut other = Inventory::survival(&reg, &config(100));
        other.load_saved(&saved, 1, &reg);
        assert_eq!(other.current_tool().unwrap().left, 43);
        assert_eq!(ToolItem::parse("stone_axe"), Some((Tool::Axe, Tier::Stone)));
        assert_eq!(
            ToolItem::parse("pickaxe"),
            Some((Tool::Pickaxe, Tier::Stone)),
            "old saves"
        );
    }

    #[test]
    fn wheel_sectors_follow_the_mouse_direction() {
        assert_eq!(sector(Vec2::new(0.0, -50.0), 20.0), Some(0), "up");
        assert_eq!(sector(Vec2::new(50.0, 0.0), 20.0), Some(2), "right");
        assert_eq!(sector(Vec2::new(0.0, 50.0), 20.0), Some(4), "down");
        assert_eq!(sector(Vec2::new(-50.0, 0.0), 20.0), Some(6), "left");
        assert_eq!(sector(Vec2::new(35.0, -35.0), 20.0), Some(1), "up-right");
        assert_eq!(sector(Vec2::new(5.0, 5.0), 20.0), None, "dead zone");

        let mut w = Wheel::default();
        w.open();
        w.add_motion(Vec2::new(0.0, 200.0)); // far down
        assert_eq!(w.highlighted(), Some(4));
        // A short movement the other way takes over (the aim is clamped).
        w.add_motion(Vec2::new(-200.0, -90.0));
        assert_eq!(w.highlighted(), Some(6));
        assert_eq!(w.close(), Some(6));
        assert!(!w.open);
        w.open();
        assert_eq!(w.close(), None, "no movement: keep the current slot");
    }
}
