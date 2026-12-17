//! Voxel editing: what the crosshair points at and the brush (a sphere or a cube,
//! toggled with `V`).
//!
//! * **Creative:** each stroke changes the whole volume at once (repeated while
//!   held), with no limit on amounts.
//! * **Survival** (ADR 017): reach is short, and holding a button runs a
//!   [`mining::Job`]: breaking pays each material's hardness group by group from
//!   the eye towards the back (dropping items), placing fills from the back
//!   towards the eye and takes the voxels from the inventory.

use std::time::Duration;

use glam::DVec3;
use mv_core::WorldPos;
use mv_core::config::{EditorConfig, SurvivalConfig};
use mv_materials::{MaterialId, MaterialRegistry, MatterState, Tool};
use mv_render::{BrushPreview, Camera};
use mv_world::World;
use mv_world::edit::{fill_box, fill_sphere};
use mv_world::raycast::{RayHit, raycast};

use crate::inventory::{Inventory, Tier};
use crate::mining::{self, Dice, Job, JobKind, Rules, Shape};

/// What a brush stroke does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrushAction {
    /// Turn voxels into air.
    Remove,
    /// Add the selected material in front of the hit face, without overwriting
    /// solids or powders.
    Place,
}

/// What a brush stroke changed, for the simulation.
#[derive(Debug, Clone, Copy)]
pub struct Edit {
    pub min: WorldPos,
    pub max: WorldPos,
    /// Material placed (None when removing).
    pub placed: Option<MaterialId>,
}

/// What the editor did this frame.
#[derive(Debug, Default)]
pub struct EditorOutput {
    pub edit: Option<Edit>,
    /// Broken voxels kept as items (survival): material, count, where.
    pub drops: Vec<(MaterialId, u32, DVec3)>,
}

/// Brush settings, edited from the UI and the keyboard.
#[derive(Debug, Clone)]
pub struct Brush {
    pub radius: f32,
    pub max_radius: f32,
}

/// Per material: whether `Place` may overwrite it (air, liquids, gases and energy
/// such as fire).
fn overwritable_list(registry: &MaterialRegistry) -> Vec<bool> {
    registry
        .iter()
        .map(|(id, m)| {
            id.is_air()
                || matches!(
                    m.state,
                    MatterState::Liquid | MatterState::Gas | MatterState::Energy
                )
        })
        .collect()
}

fn liquid_list(registry: &MaterialRegistry) -> Vec<bool> {
    registry
        .iter()
        .map(|(_, m)| m.state == MatterState::Liquid)
        .collect()
}

#[derive(Debug)]
pub struct Editor {
    pub brush: Brush,
    pub shape: Shape,
    /// Survival rules: short reach, jobs, inventory amounts.
    survival: Option<SurvivalConfig>,
    reach: f64,
    repeat: Duration,
    /// Per material: may `Place` overwrite it? (air, liquids and gases).
    overwritable: Vec<bool>,
    rules: Rules,
    /// Per material: liquids (for "needs a bucket") and food (eaten, not placed).
    liquid: Vec<bool>,
    food: Vec<f32>,
    job: Option<Job>,
    dice: Dice,
    /// What the survival job is doing, for the HUD.
    status: Option<String>,
    target: Option<RayHit>,
    held: Option<BrushAction>,
    since_last_stroke: Duration,
}

impl Editor {
    pub fn new(
        config: &EditorConfig,
        survival: Option<&SurvivalConfig>,
        registry: &MaterialRegistry,
    ) -> Self {
        let max_radius = survival.map_or(config.max_brush_radius, |s| s.max_radius);
        let default = SurvivalConfig::default();
        Self {
            brush: Brush {
                radius: config.brush_radius.min(max_radius),
                max_radius,
            },
            shape: Shape::Sphere,
            survival: survival.cloned(),
            reach: survival.map_or(config.reach, |s| s.reach),
            repeat: Duration::from_secs_f32(1.0 / config.repeat_hz),
            overwritable: overwritable_list(registry),
            liquid: liquid_list(registry),
            food: registry.iter().map(|(_, m)| m.food).collect(),
            rules: Rules::new(registry, survival.unwrap_or(&default)),
            job: None,
            dice: Dice::new(0x5eed_d1ce),
            status: None,
            target: None,
            held: None,
            since_last_stroke: Duration::ZERO,
        }
    }

    pub fn is_survival(&self) -> bool {
        self.survival.is_some()
    }

    /// Updates the material table after a hot reload.
    pub fn set_materials(&mut self, registry: &MaterialRegistry) {
        self.overwritable = overwritable_list(registry);
        self.liquid = liquid_list(registry);
        self.food = registry.iter().map(|(_, m)| m.food).collect();
        let default = SurvivalConfig::default();
        self.rules = Rules::new(registry, self.survival.as_ref().unwrap_or(&default));
    }

    /// Changes the radius by `steps` (mouse wheel notches).
    pub fn adjust_radius(&mut self, steps: f32) {
        let b = &mut self.brush;
        b.radius = (b.radius + steps).clamp(1.0, b.max_radius);
    }

    /// Switches between a spherical and a cubic brush.
    pub fn toggle_shape(&mut self) {
        self.shape = self.shape.toggled();
        self.job = None;
    }

    pub fn target(&self) -> Option<&RayHit> {
        self.target.as_ref()
    }

    /// What the survival brush is doing ("breaking 40 %", "needs a pickaxe"...).
    pub fn status(&self) -> Option<&str> {
        self.status.as_deref()
    }

    /// Starts (or stops, with `None`) a held stroke. A new stroke applies at once.
    pub fn set_held(&mut self, action: Option<BrushAction>) {
        if action.is_some() && action != self.held {
            self.since_last_stroke = self.repeat;
        }
        if action.is_none() {
            self.job = None;
            self.status = None;
        }
        self.held = action;
    }

    fn raycast(&mut self, world: &World, camera: &Camera) {
        self.target = raycast(
            world,
            camera.position,
            camera.forward().as_dvec3(),
            self.reach,
        );
    }

    /// Updates the target under the crosshair and applies held strokes. Placing
    /// takes from `inv` (survival). Returns what changed.
    pub fn update(
        &mut self,
        world: &mut World,
        camera: &Camera,
        dt: Duration,
        inv: &mut Inventory,
    ) -> EditorOutput {
        let _span = tracing::trace_span!("editor_update").entered();
        self.raycast(world, camera);
        let out = if self.survival.is_some() {
            self.survival_stroke(world, camera, dt, inv)
        } else {
            self.creative_stroke(world, dt, inv)
        };
        if out.edit.is_some() {
            // Refresh the target so the preview follows the edited surface.
            self.raycast(world, camera);
        }
        out
    }

    /// Creative: the whole volume at once, repeated while held.
    fn creative_stroke(
        &mut self,
        world: &mut World,
        dt: Duration,
        inv: &Inventory,
    ) -> EditorOutput {
        let mut out = EditorOutput::default();
        let Some(action) = self.held else {
            return out;
        };
        self.since_last_stroke += dt;
        if self.since_last_stroke < self.repeat {
            return out;
        }
        self.since_last_stroke = Duration::ZERO;
        let Some(hit) = self.target else {
            return out;
        };
        let (center, material) = match action {
            BrushAction::Remove => (hit.voxel, MaterialId::AIR),
            BrushAction::Place => match inv.current_material() {
                Some(m) => (hit.adjacent(), m),
                None => return out,
            },
        };
        let overwritable = &self.overwritable;
        let replace = |m: MaterialId| {
            action == BrushAction::Remove || overwritable.get(m.index()).copied().unwrap_or(false)
        };
        let radius = self.brush.radius;
        let changed = match self.shape {
            Shape::Sphere => fill_sphere(world, center, radius, material, replace),
            Shape::Cube => {
                let r = radius.floor() as i64;
                fill_box(
                    world,
                    WorldPos(center.0 - r),
                    WorldPos(center.0 + r),
                    material,
                    replace,
                )
            }
        };
        let r = radius.ceil() as i64;
        out.edit = (changed > 0).then(|| Edit {
            min: WorldPos(center.0 - r),
            max: WorldPos(center.0 + r),
            placed: (action == BrushAction::Place).then_some(material),
        });
        out
    }

    /// Survival: advance the job of the held button.
    fn survival_stroke(
        &mut self,
        world: &mut World,
        camera: &Camera,
        dt: Duration,
        inv: &mut Inventory,
    ) -> EditorOutput {
        let mut out = EditorOutput::default();
        let Some(action) = self.held else {
            return out;
        };
        let Some(hit) = self.target else {
            self.status = Some("out of reach".to_owned());
            return out;
        };
        let dt = dt.as_secs_f32();
        let eye = camera.position;
        let changed = match action {
            BrushAction::Remove => {
                // Keep digging the same volume while the crosshair stays in it; a
                // finished volume gives way to the next one under the crosshair.
                let fresh = match &self.job {
                    Some(j) => {
                        j.kind != JobKind::Break
                            || !j.contains(hit.voxel.0)
                            || (j.finished() && j.blocked.is_none())
                    }
                    None => true,
                };
                if fresh {
                    self.job = Some(Job::breaking(
                        hit.voxel.0,
                        self.shape,
                        self.brush.radius,
                        eye,
                    ));
                }
                let Some(job) = self.job.as_mut() else {
                    return out;
                };
                // Wooden tools are slower than stone ones.
                let wood_speed = self.survival.as_ref().map_or(0.5, |s| s.wood_speed);
                let held = inv.current_tool().map(|t| {
                    let speed = match t.tier {
                        Tier::Wood if t.kind != Tool::Bucket => wood_speed,
                        _ => 1.0,
                    };
                    (t.kind, speed)
                });
                let changed = mining::step_break(job, &self.rules, world, held, dt, &mut self.dice);
                self.status = Some(match job.blocked {
                    Some(m) if changed.count == 0 && job.finished() => match self.rules.tool(m) {
                        Some(t) => format!("needs a {}", t.name()),
                        None if self.liquid.get(m.index()).copied().unwrap_or(false) => {
                            "needs a bucket".to_owned()
                        }
                        None => "cannot break this".to_owned(),
                    },
                    _ => format!("breaking {:.0} %", job.progress() * 100.0),
                });
                if let Some(broken) = inv.wear(changed.tool_uses) {
                    self.status = Some(format!("your {} broke", broken.name()));
                }
                // Scooped liquid goes straight into the inventory.
                for &(m, n) in &changed.liquid {
                    inv.add(m, n);
                }
                changed
            }
            BrushAction::Place => {
                let Some(material) = inv.current_material() else {
                    self.status = Some("select a material to place".to_owned());
                    return out;
                };
                // Food is eaten (by the app), not placed.
                if self.food.get(material.index()).copied().unwrap_or(0.0) > 0.0 {
                    self.status = None;
                    return out;
                }
                let available = inv.available();
                if available == 0 {
                    self.status = Some("nothing left to place".to_owned());
                    return out;
                }
                let center = hit.adjacent().0;
                let fresh = match &self.job {
                    Some(j) => j.kind != JobKind::Place || (j.finished() && j.center != center),
                    None => true,
                };
                if fresh {
                    self.job = Some(Job::placing(center, self.shape, self.brush.radius, eye));
                }
                let Some(job) = self.job.as_mut() else {
                    return out;
                };
                let overwritable = &self.overwritable;
                let changed = mining::step_place(
                    job,
                    &self.rules,
                    world,
                    material,
                    available,
                    |m| overwritable.get(m.index()).copied().unwrap_or(false),
                    dt,
                );
                inv.take(changed.count);
                self.status = Some(format!("placing {:.0} %", job.progress() * 100.0));
                changed
            }
        };
        if let Some((lo, hi)) = changed.bounds {
            out.edit = Some(Edit {
                min: WorldPos(lo),
                max: WorldPos(hi),
                placed: match action {
                    BrushAction::Remove => None,
                    BrushAction::Place => inv.current_material().or(self.last_placed(world, lo)),
                },
            });
        }
        out.drops = changed.drops;
        out
    }

    /// The material just placed at `p` (when the slot emptied while placing).
    fn last_placed(&self, world: &World, p: glam::I64Vec3) -> Option<MaterialId> {
        world.voxel(WorldPos(p)).filter(|m| !m.is_air())
    }

    /// The voxels about to break and how far along they are (0..1), for cracks.
    pub fn cracks(&self) -> (&[glam::I64Vec3], f32) {
        match &self.job {
            Some(job) if self.held == Some(BrushAction::Remove) => job.cracks(),
            _ => (&[], 0.0),
        }
    }

    /// The brush volume to highlight in the frame.
    pub fn preview(&self) -> Option<BrushPreview> {
        self.target.map(|hit| BrushPreview {
            center: hit.voxel.0.as_dvec3() + DVec3::splat(0.5),
            radius: self.brush.radius,
            cube: self.shape == Shape::Cube,
        })
    }
}
