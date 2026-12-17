//! Dropped items (survival, ADR 017): what breaking keeps, lying in the world as
//! small cubes of their material until the player walks up to them.
//!
//! They fall under gravity, rest on solids and powders and roll down steps
//! (slopes are voxel staircases), merge with dropped
//! items of the same material nearby, fly to the player within `pickup_radius`
//! and go into the inventory (what does not fit stays on the ground). They
//! disappear after `drop_lifetime` seconds and are saved with the world.

use glam::DVec3;
use mv_core::WorldPos;
use mv_core::config::SurvivalConfig;
use mv_materials::{MaterialId, MaterialRegistry, MatterState};
use mv_render::{DropInstance, MaterialGpu};
use mv_world::World;
use serde::{Deserialize, Serialize};

use crate::inventory::Inventory;

/// Gravity in voxels per second squared (16 voxels per metre).
const GRAVITY: f64 = 9.81 * 16.0;
/// Items of the same material closer than this (voxels) merge.
const MERGE: f64 = 6.0;
/// Speed at which items fly to the player (voxels per second), and the distance at
/// which they are taken.
const MAGNET_SPEED: f64 = 160.0;
const TAKE: f64 = 10.0;
/// Seconds before a new item can be picked up (it is seen falling first).
const PICKUP_DELAY: f32 = 0.4;
/// Speed (voxels per second) at which an item rolls off a step.
const ROLL: f64 = 25.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Drop {
    /// Centre, in microvoxels.
    pub pos: DVec3,
    vel: DVec3,
    pub material: MaterialId,
    pub count: u32,
    age: f32,
}

impl Drop {
    /// Half the edge of its cube, in voxels: bigger stacks look bigger.
    fn half(&self) -> f64 {
        (0.75 + f64::from(self.count).cbrt() * 0.3).clamp(1.0, 3.0)
    }
}

/// A dropped item in `world.ron`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedDrop {
    pub name: String,
    pub count: u32,
    pub pos: [f64; 3],
    #[serde(default)]
    pub age: f32,
}

#[derive(Debug)]
pub struct Drops {
    list: Vec<Drop>,
    /// Per material: does an item rest on it?
    solid: Vec<bool>,
    /// Per material: colour of its cube (linear).
    colors: Vec<[f32; 4]>,
    lifetime: f32,
    pickup_radius: f64,
    instances: Vec<DropInstance>,
}

impl Drops {
    pub fn new(
        registry: &MaterialRegistry,
        materials: &[MaterialGpu],
        config: &SurvivalConfig,
    ) -> Self {
        let mut d = Self {
            list: Vec::new(),
            solid: Vec::new(),
            colors: Vec::new(),
            lifetime: config.drop_lifetime,
            pickup_radius: config.pickup_radius,
            instances: Vec::new(),
        };
        d.set_materials(registry, materials);
        d
    }

    pub fn set_materials(&mut self, registry: &MaterialRegistry, materials: &[MaterialGpu]) {
        self.solid = registry
            .iter()
            .map(|(_, m)| {
                matches!(m.state, MatterState::Solid | MatterState::Powder) && !m.passable
            })
            .collect();
        self.colors = materials
            .iter()
            .map(|m| [m.color[0], m.color[1], m.color[2], 1.0])
            .collect();
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.list.len()
    }

    /// Drops `count` voxels of `m` around `at` (merging with an item nearby).
    pub fn spawn(&mut self, m: MaterialId, count: u32, at: DVec3) {
        if count == 0 {
            return;
        }
        if let Some(d) = self
            .list
            .iter_mut()
            .find(|d| d.material == m && d.pos.distance(at) < MERGE)
        {
            d.count += count;
            return;
        }
        // A little hop, sideways by where it was in the volume.
        let h = (at.x * 12.9898 + at.z * 78.233).sin() * 43758.5453;
        let side = DVec3::new(h.fract(), 0.0, (h * 1.7).fract()) * 12.0;
        self.list.push(Drop {
            pos: at,
            vel: side + DVec3::Y * 30.0,
            material: m,
            count,
            age: 0.0,
        });
    }

    fn solid_at(&self, world: &World, p: DVec3) -> bool {
        world
            .voxel(WorldPos(p.floor().as_i64vec3()))
            .is_none_or(|m| self.solid.get(m.index()).copied().unwrap_or(true))
    }

    /// Moves the items `dt` seconds; those near `player` (its centre, survival
    /// only) fly to it and go into `inv`. Returns the voxels picked up.
    pub fn update(
        &mut self,
        dt: f32,
        world: &World,
        player: Option<DVec3>,
        inv: &mut Inventory,
    ) -> u32 {
        let _span = tracing::trace_span!("drops", n = self.list.len()).entered();
        let dt64 = f64::from(dt);
        let mut picked = 0;
        let mut i = 0;
        while i < self.list.len() {
            let mut d = self.list[i];
            d.age += dt;
            let near =
                player.filter(|p| d.age > PICKUP_DELAY && d.pos.distance(*p) < self.pickup_radius);
            if let Some(p) = near {
                let to = p - d.pos;
                if to.length() < TAKE {
                    let left = inv.add(d.material, d.count);
                    picked += d.count - left;
                    d.count = left;
                } else {
                    d.pos += to.normalize() * (MAGNET_SPEED * dt64).min(to.length());
                }
                d.vel = DVec3::ZERO;
            } else {
                // Fall and rest on what is below the bottom of the cube.
                d.vel.y -= GRAVITY * dt64;
                d.vel.x *= (1.0 - 3.0 * dt64).max(0.0);
                d.vel.z *= (1.0 - 3.0 * dt64).max(0.0);
                let half = d.half();
                let next = d.pos + d.vel * dt64;
                if self.solid_at(world, next - DVec3::Y * half) {
                    // Land on top of the voxel it reached (or stay, if inside a wall).
                    d.vel = DVec3::ZERO;
                    let floor = (next.y - half).floor() + 1.0;
                    if !self.solid_at(world, DVec3::new(next.x, floor + half, next.z)) {
                        d.pos = DVec3::new(next.x, floor + half, next.z);
                        // Roll towards a lower step beside it, if there is one.
                        for dir in [DVec3::X, DVec3::NEG_X, DVec3::Z, DVec3::NEG_Z] {
                            let side =
                                DVec3::new(d.pos.x, floor + 0.01, d.pos.z) + dir * (half + 0.6);
                            if !self.solid_at(world, side) && !self.solid_at(world, side - DVec3::Y)
                            {
                                d.vel = dir * ROLL;
                                break;
                            }
                        }
                    }
                } else if self.solid_at(world, next) {
                    d.vel = DVec3::new(0.0, d.vel.y.min(0.0), 0.0);
                    d.pos.y = next.y;
                } else {
                    d.pos = next;
                }
            }
            if d.count == 0 || d.age > self.lifetime || d.pos.y < -100_000.0 {
                self.list.swap_remove(i);
            } else {
                self.list[i] = d;
                i += 1;
            }
        }
        picked
    }

    /// The items to draw.
    pub fn instances(&mut self) -> &[DropInstance] {
        self.instances.clear();
        let colors = &self.colors;
        self.instances
            .extend(self.list.iter().map(|d| DropInstance {
                position: d.pos,
                half: d.half() as f32,
                color: colors.get(d.material.index()).copied().unwrap_or([1.0; 4]),
            }));
        &self.instances
    }

    pub fn to_saved(&self, registry: &MaterialRegistry) -> Vec<SavedDrop> {
        self.list
            .iter()
            .map(|d| SavedDrop {
                name: registry.get(d.material).name.clone(),
                count: d.count,
                pos: d.pos.to_array(),
                age: d.age,
            })
            .collect()
    }

    pub fn load_saved(&mut self, saved: &[SavedDrop], registry: &MaterialRegistry) {
        self.list = saved
            .iter()
            .filter_map(|s| {
                Some(Drop {
                    pos: DVec3::from_array(s.pos),
                    vel: DVec3::ZERO,
                    material: registry.id(&s.name)?,
                    count: s.count,
                    age: s.age,
                })
            })
            .collect();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mv_core::ChunkPos;
    use mv_world::Chunk;

    fn setup() -> (MaterialRegistry, World, Drops) {
        let registry = MaterialRegistry::from_sources([(
            "m.ron",
            r#"[
                Material(name: "air",   state: Gas,   density: 1.2,  color: (0, 0, 0, 0)),
                Material(name: "stone", state: Solid, density: 2600, color: (1, 1, 1, 255)),
            ]"#,
        )])
        .unwrap();
        let mut world = World::new();
        world.insert(ChunkPos::new(0, 0, 0), Chunk::uniform(MaterialId::AIR));
        let stone = registry.id("stone").unwrap();
        mv_world::edit::fill_box(
            &mut world,
            WorldPos::new(0, 0, 0),
            WorldPos::new(63, 9, 63),
            stone,
            |_| true,
        );
        let materials: Vec<MaterialGpu> = registry
            .iter()
            .map(|(_, m)| MaterialGpu::from_srgba(m.color, 0.0))
            .collect();
        let drops = Drops::new(&registry, &materials, &SurvivalConfig::default());
        (registry, world, drops)
    }

    #[test]
    fn items_fall_rest_merge_and_are_picked_up() {
        let (reg, world, mut drops) = setup();
        let stone = reg.id("stone").unwrap();
        let mut inv = Inventory::survival(&reg, &SurvivalConfig::default());
        drops.spawn(stone, 10, DVec3::new(30.5, 30.5, 30.5));
        drops.spawn(stone, 5, DVec3::new(32.5, 30.5, 30.5));
        assert_eq!(drops.len(), 1, "nearby items of the same material merge");
        // It falls onto the floor (top at y = 10) and rests there.
        for _ in 0..120 {
            drops.update(1.0 / 60.0, &world, None, &mut inv);
        }
        let d = drops.list[0];
        assert_eq!(d.count, 15);
        assert!(
            (d.pos.y - d.half() - 10.0).abs() < 0.01,
            "resting on the floor: {}",
            d.pos.y
        );
        // Far away: nothing happens. Close: it flies over and is taken.
        assert_eq!(
            drops.update(0.1, &world, Some(DVec3::new(200.0, 20.0, 30.0)), &mut inv),
            0
        );
        let mut picked = 0;
        for _ in 0..60 {
            picked += drops.update(
                1.0 / 60.0,
                &world,
                Some(d.pos + DVec3::new(20.0, 10.0, 0.0)),
                &mut inv,
            );
        }
        assert_eq!(picked, 15);
        assert_eq!(drops.len(), 0);
        assert!(
            inv.slots
                .contains(&Some(crate::inventory::Item::Material(stone, 15)))
        );
    }

    #[test]
    fn items_roll_down_steps() {
        let (reg, mut world, mut drops) = setup();
        let stone = reg.id("stone").unwrap();
        // A slope going down towards +x: steps of one voxel every 2 voxels (a
        // wide flat step holds the item, as it should).
        for k in 0..8 {
            mv_world::edit::fill_box(
                &mut world,
                WorldPos::new(10 + 2 * k, 10, 0),
                WorldPos::new(11 + 2 * k, 18 - k, 63),
                stone,
                |_| true,
            );
        }
        // A wall on the other side, so the only way down is +x.
        mv_world::edit::fill_box(
            &mut world,
            WorldPos::new(0, 10, 0),
            WorldPos::new(9, 40, 63),
            stone,
            |_| true,
        );
        let mut inv = Inventory::survival(&reg, &SurvivalConfig::default());
        drops.spawn(stone, 3, DVec3::new(11.5, 25.0, 30.5));
        for _ in 0..600 {
            drops.update(1.0 / 60.0, &world, None, &mut inv);
        }
        let d = drops.list[0];
        assert!(d.pos.x > 18.0, "it rolled down the steps: x = {}", d.pos.x);
        assert!(d.pos.y < 16.0, "and is lower: y = {}", d.pos.y);
    }

    #[test]
    fn items_are_saved_and_expire() {
        let (reg, world, mut drops) = setup();
        let stone = reg.id("stone").unwrap();
        drops.spawn(stone, 7, DVec3::new(10.5, 20.5, 10.5));
        let saved = drops.to_saved(&reg);
        let (_, _, mut other) = setup();
        other.load_saved(&saved, &reg);
        assert_eq!(other.len(), 1);
        let mut inv = Inventory::survival(&reg, &SurvivalConfig::default());
        other.update(
            SurvivalConfig::default().drop_lifetime + 1.0,
            &world,
            None,
            &mut inv,
        );
        assert_eq!(other.len(), 0, "expired");
    }
}
