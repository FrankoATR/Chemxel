//! Shades: the night creatures of survival worlds (ADR 019).
//!
//! * **Spawning:** at night, every `spawn_interval` seconds while fewer than
//!   `max` are alive, one appears on open ground (not under a liquid) between
//!   `spawn_distance` metres from the player.
//! * **Behaviour:** closer than `sight` they chase the player, jumping when a wall
//!   stops them and swimming up towards it; otherwise they wander. They push each
//!   other apart so they do not stack.
//! * **Attack:** touching the player hits it for `damage` every `attack_interval`
//!   seconds and knocks it back.
//! * **Harm:** the player's hits (and their knock-back), the materials with
//!   `contact_damage` (lava, fire, acid) and, by day, the open sky: under a roof
//!   they survive. When they die they leave `dust` voxels of `shadow_dust`.
//! * **Body:** a box moved by [`mv_world::collide::move_box`] like the player's,
//!   drawn as a dark body and head with two glowing eyes (instances of
//!   `drops.wgsl`). They are not saved.

use glam::DVec3;
use mv_core::WorldPos;
use mv_core::config::{ControlsConfig, EnemyConfig};
use mv_core::consts::VOXELS_PER_BLOCK;
use mv_materials::{MaterialId, MaterialRegistry, MatterState};
use mv_render::DropInstance;
use mv_world::World;
use mv_world::collide::{Probe, move_box};

const M: f64 = VOXELS_PER_BLOCK as f64;
/// Box of a shade, in voxels.
const WIDTH: f64 = 11.0;
const HEIGHT: f64 = 20.0;
/// Height of a jump, metres.
const JUMP: f64 = 1.3;
/// Seconds of the red flash after a hit.
const HURT_TIME: f32 = 0.25;
/// Seconds between checks of the sky above a shade.
const SKY_CHECK: f32 = 0.5;
/// How high above a shade the sky check looks for a roof (voxels).
const SKY_RANGE: i64 = 256;
/// How far a shade reaches beyond its box to hit (voxels).
const ATTACK_REACH: f64 = 5.0;
/// Knock-back of the player when hit, and of a shade when the player hits it
/// (horizontal and upwards, m/s).
const KNOCK: (f64, f64) = (6.0, 4.0);
const KNOCKED: (f64, f64) = (7.0, 3.0);

#[derive(Debug, Clone)]
pub struct Shade {
    /// Bottom centre of its box, in microvoxels.
    pub feet: DVec3,
    vel: DVec3,
    /// Knock-back velocity, fading.
    push: DVec3,
    pub health: f32,
    on_ground: bool,
    blocked: bool,
    cooldown: f32,
    hurt: f32,
    wander: DVec3,
    wander_left: f32,
    facing: DVec3,
    sky_left: f32,
    pub in_sun: bool,
    phase: f32,
}

/// What the shades did this frame.
#[derive(Debug, Default)]
pub struct EnemyOutput {
    /// Health taken from the player.
    pub damage: f32,
    /// Push on the player (voxels per second).
    pub knock: DVec3,
    /// Where shades died (they drop their dust there).
    pub deaths: Vec<DVec3>,
    /// Where they smoke in the sun.
    pub smoke: Vec<DVec3>,
}

#[derive(Debug)]
pub struct Enemies {
    pub list: Vec<Shade>,
    config: EnemyConfig,
    gravity: f64,
    jump_speed: f64,
    step: f64,
    spawn_left: f32,
    rng: u64,
    solid: Vec<bool>,
    liquid: Vec<bool>,
    contact: Vec<f32>,
    apart: Vec<DVec3>,
    instances: Vec<DropInstance>,
}

impl Enemies {
    pub fn new(
        config: &EnemyConfig,
        controls: &ControlsConfig,
        registry: &MaterialRegistry,
    ) -> Self {
        let gravity = f64::from(controls.gravity) * M;
        let mut e = Self {
            list: Vec::new(),
            config: config.clone(),
            gravity,
            jump_speed: (2.0 * gravity * JUMP * M).sqrt(),
            step: (f64::from(controls.step_height) * M).floor(),
            spawn_left: config.spawn_interval,
            rng: 0x2545_F491_4F6C_DD1D,
            solid: Vec::new(),
            liquid: Vec::new(),
            contact: Vec::new(),
            apart: Vec::new(),
            instances: Vec::new(),
        };
        e.set_materials(registry);
        e
    }

    /// Updates the material tables (also after a hot reload).
    pub fn set_materials(&mut self, registry: &MaterialRegistry) {
        self.solid = registry
            .iter()
            .map(|(_, m)| {
                matches!(m.state, MatterState::Solid | MatterState::Powder) && !m.passable
            })
            .collect();
        self.liquid = registry
            .iter()
            .map(|(_, m)| m.state == MatterState::Liquid)
            .collect();
        self.contact = registry.iter().map(|(_, m)| m.contact_damage).collect();
    }

    pub fn len(&self) -> usize {
        self.list.len()
    }

    fn random(&mut self) -> f64 {
        // xorshift64*
        self.rng ^= self.rng >> 12;
        self.rng ^= self.rng << 25;
        self.rng ^= self.rng >> 27;
        (self.rng.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11) as f64 / (1u64 << 53) as f64
    }

    fn solid(&self, m: MaterialId) -> bool {
        self.solid.get(m.index()).copied().unwrap_or(true)
    }

    fn liquid(&self, m: MaterialId) -> bool {
        self.liquid.get(m.index()).copied().unwrap_or(false)
    }

    /// A shade standing at `feet`.
    pub fn spawn_at(&mut self, feet: DVec3) {
        let wander_left = 1.0 + 3.0 * self.random() as f32;
        self.list.push(Shade {
            feet,
            vel: DVec3::ZERO,
            push: DVec3::ZERO,
            health: self.config.health,
            on_ground: false,
            blocked: false,
            cooldown: 0.0,
            hurt: 0.0,
            wander: DVec3::ZERO,
            wander_left,
            facing: DVec3::X,
            sky_left: 0.0,
            in_sun: false,
            phase: 0.0,
        });
    }

    /// Ground with room for a shade in column `(x, z)`, going down from `top` to
    /// `bottom`: the first solid voxel with air above it (not a liquid).
    fn ground_at(&self, world: &World, x: i64, z: i64, top: i64, bottom: i64) -> Option<DVec3> {
        let room = HEIGHT as i64 + 2;
        let mut free = 0;
        for y in (bottom..=top).rev() {
            match world.voxel(WorldPos::new(x, y, z)) {
                // Not loaded above: unknown, taken as air.
                None if free >= 0 => free += 1,
                None => return None,
                Some(m) if self.solid(m) => {
                    if free >= room {
                        return Some(DVec3::new(x as f64 + 0.5, (y + 1) as f64, z as f64 + 0.5));
                    }
                    free = 0;
                }
                // Under a liquid: no.
                Some(m) if self.liquid(m) => free = -1_000_000,
                Some(_) => free += 1,
            }
        }
        None
    }

    /// Tries a few random places around the player for a new shade.
    fn try_spawn(&mut self, world: &World, player: DVec3) {
        let [near, far] = self.config.spawn_distance.map(|d| f64::from(d) * M);
        for _ in 0..8 {
            let angle = self.random() * std::f64::consts::TAU;
            let dist = near + (far - near) * self.random();
            let x = (player.x + angle.cos() * dist).floor() as i64;
            let z = (player.z + angle.sin() * dist).floor() as i64;
            let y = player.y.floor() as i64;
            let Some(feet) =
                self.ground_at(world, x, z, y + (16.0 * M) as i64, y - (24.0 * M) as i64)
            else {
                continue;
            };
            let min = feet - DVec3::new(WIDTH * 0.5, 0.0, WIDTH * 0.5);
            let size = DVec3::new(WIDTH, HEIGHT, WIDTH);
            let solid = |m: MaterialId| self.solid(m);
            if !Probe::new(world).box_any(min, min + size, &solid) {
                tracing::debug!("a shade appears at {feet:.0}");
                self.spawn_at(feet);
                return;
            }
        }
    }

    /// Whether nothing solid covers `from` (looking straight up).
    fn open_sky(&self, world: &World, from: DVec3) -> bool {
        let p = from.floor().as_i64vec3();
        for dy in 0..SKY_RANGE {
            match world.voxel(WorldPos::new(p.x, p.y + dy, p.z)) {
                None => return true,
                Some(m) if self.solid(m) => return false,
                Some(_) => {}
            }
        }
        true
    }

    /// The strongest contact damage at 27 points of a box (corners, edges, faces
    /// and centre): enough for lava, fire and acid, at a fraction of the cost of
    /// every voxel.
    fn touching(&self, world: &World, min: DVec3, size: DVec3) -> f32 {
        let mut best = 0.0f32;
        for k in 0..27 {
            let f = DVec3::new(f64::from(k % 3), f64::from(k / 3 % 3), f64::from(k / 9)) * 0.5;
            let p = (min + size * f).floor().as_i64vec3();
            let p = p.min((min + size).ceil().as_i64vec3() - 1);
            if let Some(m) = world.voxel(WorldPos(p)) {
                best = best.max(self.contact.get(m.index()).copied().unwrap_or(0.0));
            }
        }
        best
    }

    /// Advances `dt` seconds. `player` is the player's box (min, max); `night`
    /// lets new shades appear and `daylight` (0..1) burns those under the sky.
    pub fn update(
        &mut self,
        dt: f32,
        world: &World,
        player: (DVec3, DVec3),
        night: bool,
        daylight: f32,
    ) -> EnemyOutput {
        let _span = tracing::trace_span!("enemies", n = self.list.len()).entered();
        let mut out = EnemyOutput::default();
        let dt = dt.min(0.1);
        let dtf = f64::from(dt);
        let (pmin, pmax) = player;
        let pfeet = DVec3::new((pmin.x + pmax.x) * 0.5, pmin.y, (pmin.z + pmax.z) * 0.5);
        if night && self.config.enabled && (self.list.len() as u32) < self.config.max {
            self.spawn_left -= dt;
            if self.spawn_left <= 0.0 {
                self.spawn_left = self.config.spawn_interval;
                self.try_spawn(world, pfeet);
            }
        }
        // Keep apart: a push between shades closer than a little more than their
        // width.
        let n = self.list.len();
        self.apart.clear();
        self.apart.resize(n, DVec3::ZERO);
        let gap = WIDTH * 1.2;
        for i in 0..n {
            for j in i + 1..n {
                let d = self.list[i].feet - self.list[j].feet;
                let flat = DVec3::new(d.x, 0.0, d.z);
                let len = flat.length();
                if len < gap {
                    let dir = if len > 1e-3 { flat / len } else { DVec3::X };
                    let push = dir * (gap - len) * 4.0;
                    self.apart[i] += push;
                    self.apart[j] -= push;
                }
            }
        }
        let speed = f64::from(self.config.speed) * M;
        let sight = f64::from(self.config.sight) * M;
        let size = DVec3::new(WIDTH, HEIGHT, WIDTH);
        let fade = (-6.0 * dtf).exp();
        for i in 0..n {
            let mut s = self.list[i].clone();
            // Wait while the ground under it is not loaded.
            if !world.contains(WorldPos(s.feet.floor().as_i64vec3()).chunk()) {
                continue;
            }
            s.phase += dt;
            s.cooldown -= dt;
            s.hurt -= dt;
            let min = s.feet - DVec3::new(WIDTH * 0.5, 0.0, WIDTH * 0.5);
            let to = pfeet - s.feet;
            let flat = DVec3::new(to.x, 0.0, to.z);
            let dist = flat.length();
            let liquid = |m: MaterialId| self.liquid(m);
            let swimming = Probe::new(world).box_any(min, min + size, &liquid);
            let chasing = dist < sight;
            let wish = if chasing {
                if dist > 1e-6 {
                    flat / dist * speed
                } else {
                    DVec3::ZERO
                }
            } else {
                s.wander_left -= dt;
                if s.wander_left <= 0.0 {
                    s.wander_left = 2.0 + 3.0 * self.random() as f32;
                    let angle = self.random() * std::f64::consts::TAU;
                    s.wander = if self.random() < 0.3 {
                        DVec3::ZERO
                    } else {
                        DVec3::new(angle.cos(), 0.0, angle.sin())
                    };
                }
                s.wander * speed * 0.4
            };
            if wish.length_squared() > 0.0 {
                s.facing = wish.normalize();
            }
            s.push *= fade;
            s.vel.x = wish.x + s.push.x + self.apart[i].x;
            s.vel.z = wish.z + s.push.z + self.apart[i].z;
            if swimming {
                s.vel.y -= self.gravity * 0.25 * dtf;
                if chasing && to.y > 0.0 {
                    s.vel.y = 0.25 * self.jump_speed;
                }
                s.vel.y = s.vel.y.max(-0.15 * self.jump_speed);
            } else {
                if s.on_ground && s.blocked && wish != DVec3::ZERO {
                    s.vel.y = self.jump_speed;
                }
                s.vel.y -= self.gravity * dtf;
            }
            let step = if s.on_ground || swimming {
                self.step
            } else {
                0.0
            };
            let solid = |m: MaterialId| self.solid(m);
            let moved = move_box(world, min, size, s.vel * dtf, step, &solid);
            s.feet += moved.min - min;
            if moved.blocked.y {
                s.vel.y = 0.0;
            }
            s.blocked = moved.blocked.x || moved.blocked.z;
            s.on_ground = moved.on_ground;
            let min = moved.min;
            s.health -= self.touching(world, min, size) * dt;
            // Sunlight burns it unless something covers it.
            s.sky_left -= dt;
            if s.sky_left <= 0.0 {
                s.sky_left = SKY_CHECK;
                s.in_sun = daylight > 0.3 && self.open_sky(world, s.feet + DVec3::Y * HEIGHT);
                if s.in_sun {
                    out.smoke.push(s.feet + DVec3::Y * HEIGHT);
                }
            }
            if s.in_sun {
                s.health -= self.config.sun_damage * daylight * dt;
            }
            // Hit the player when touching it.
            let reach = DVec3::new(ATTACK_REACH, 0.0, ATTACK_REACH);
            let (amin, amax) = (min - reach, min + size + reach);
            let touches = amin.cmplt(pmax).all() && pmin.cmplt(amax).all();
            if touches && s.cooldown <= 0.0 {
                s.cooldown = self.config.attack_interval;
                out.damage += self.config.damage;
                let dir = flat.try_normalize().unwrap_or(s.facing);
                out.knock = dir * KNOCK.0 * M + DVec3::Y * KNOCK.1 * M;
            }
            self.list[i] = s;
        }
        let despawn = f64::from(self.config.despawn_distance) * M;
        self.list.retain(|s| {
            if s.health <= 0.0 {
                out.deaths.push(s.feet + DVec3::Y * HEIGHT * 0.5);
                return false;
            }
            let d = s.feet - pfeet;
            DVec3::new(d.x, 0.0, d.z).length() <= despawn
        });
        out
    }

    /// The nearest shade along a ray within `reach` (microvoxels): its index and
    /// distance.
    pub fn hit_ray(&self, origin: DVec3, dir: DVec3, reach: f64) -> Option<(usize, f64)> {
        let inv = dir.recip();
        let mut best: Option<(usize, f64)> = None;
        for (i, s) in self.list.iter().enumerate() {
            let min = s.feet - DVec3::new(WIDTH * 0.5, 0.0, WIDTH * 0.5);
            let max = min + DVec3::new(WIDTH, HEIGHT, WIDTH);
            let t1 = (min - origin) * inv;
            let t2 = (max - origin) * inv;
            let near = t1.min(t2).max_element().max(0.0);
            let far = t1.max(t2).min_element();
            if near <= far && near <= reach && best.is_none_or(|(_, b)| near < b) {
                best = Some((i, near));
            }
        }
        best
    }

    /// The player hits shade `i` for `damage`, pushing it along `dir`.
    pub fn strike(&mut self, i: usize, damage: f32, dir: DVec3) {
        let Some(s) = self.list.get_mut(i) else {
            return;
        };
        s.health -= damage;
        s.hurt = HURT_TIME;
        let flat = DVec3::new(dir.x, 0.0, dir.z).normalize_or_zero();
        s.push = flat * KNOCKED.0 * M;
        s.vel.y = s.vel.y.max(KNOCKED.1 * M);
        s.on_ground = false;
    }

    /// Cubes to draw: a dark body and head, two glowing eyes on the side it
    /// faces; red when hurt, flickering orange in the sun.
    pub fn instances(&mut self) -> &[DropInstance] {
        self.instances.clear();
        for s in &self.list {
            let moving = DVec3::new(s.vel.x, 0.0, s.vel.z).length() > 1.0;
            let bob = if moving {
                f64::from((s.phase * 9.0).sin()) * 0.6
            } else {
                f64::from((s.phase * 2.0).sin()) * 0.3
            };
            let mut color = [0.06, 0.03, 0.09];
            if s.in_sun {
                let flicker = 0.5 + 0.5 * (s.phase * 30.0).sin();
                color = [0.3 + 0.3 * flicker, 0.12 + 0.1 * flicker, 0.03];
            }
            if s.hurt > 0.0 {
                color = [0.7, 0.08, 0.08];
            }
            let body = s.feet + DVec3::Y * 5.5;
            let head = s.feet + DVec3::Y * (15.0 + bob);
            for (at, half) in [(body, 5.5), (head, 4.0)] {
                self.instances.push(DropInstance {
                    position: at,
                    half,
                    color: [color[0], color[1], color[2], 2.0],
                });
            }
            // Eyes on the head face that looks most towards `facing`.
            let f = s.facing;
            let (normal, side) = if f.x.abs() >= f.z.abs() {
                (DVec3::X * f.x.signum(), DVec3::Z)
            } else {
                (DVec3::Z * f.z.signum(), DVec3::X)
            };
            for k in [-1.0, 1.0] {
                self.instances.push(DropInstance {
                    position: head + normal * 3.6 + side * (1.8 * k) + DVec3::Y * 0.8,
                    half: 0.9,
                    color: [1.3, 1.7, 2.0, 3.0],
                });
            }
        }
        &self.instances
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mv_core::ChunkPos;
    use mv_world::Chunk;

    const PLAYER: DVec3 = DVec3::new(9.6, 28.8, 9.6);

    fn setup(config: EnemyConfig) -> (MaterialRegistry, World, Enemies) {
        let registry = MaterialRegistry::from_sources([(
            "m.ron",
            r#"[
                Material(name: "air",   state: Gas,   density: 1.2,  color: (0, 0, 0, 0)),
                Material(name: "stone", state: Solid, density: 2600, color: (1, 1, 1, 255)),
                Material(name: "lava",  state: Liquid, density: 3100, color: (1, 1, 1, 255),
                         contact_damage: 40),
            ]"#,
        )])
        .unwrap();
        let mut world = World::new();
        for x in -1..=1 {
            for z in -1..=1 {
                world.insert(ChunkPos::new(x, 0, z), Chunk::uniform(MaterialId::AIR));
            }
        }
        let stone = registry.id("stone").unwrap();
        mv_world::edit::fill_box(
            &mut world,
            WorldPos::new(-64, 0, -64),
            WorldPos::new(127, 9, 127),
            stone,
            |_| true,
        );
        let enemies = Enemies::new(&config, &ControlsConfig::default(), &registry);
        (registry, world, enemies)
    }

    fn player_at(feet: DVec3) -> (DVec3, DVec3) {
        let min = feet - DVec3::new(PLAYER.x * 0.5, 0.0, PLAYER.z * 0.5);
        (min, min + PLAYER)
    }

    #[test]
    fn shades_appear_only_at_night_on_the_ground() {
        let (_, world, mut e) = setup(EnemyConfig {
            spawn_distance: [1.0, 1.5],
            spawn_interval: 1.0,
            ..EnemyConfig::default()
        });
        let player = player_at(DVec3::new(32.0, 10.0, 32.0));
        for _ in 0..300 {
            e.update(1.0 / 60.0, &world, player, false, 1.0);
        }
        assert_eq!(e.len(), 0, "not by day");
        let mut frames = 0;
        while e.len() == 0 && frames < 90 {
            e.update(1.0 / 60.0, &world, player, true, 0.0);
            frames += 1;
        }
        assert!(
            e.len() == 1 && frames > 55,
            "one at night, after spawn_interval"
        );
        let s = &e.list[0];
        let d = (s.feet - DVec3::new(32.0, 10.0, 32.0)).length();
        assert!((10.0..40.0).contains(&d), "near the player: {d}");
        assert!((s.feet.y - 10.0).abs() < 0.5, "on the floor: {}", s.feet.y);
        for _ in 0..6000 {
            e.update(1.0 / 60.0, &world, player, true, 0.0);
        }
        assert_eq!(e.len(), 6, "no more than `max`");
    }

    #[test]
    fn shades_chase_hit_and_knock_the_player_back() {
        let (_, world, mut e) = setup(EnemyConfig::default());
        e.spawn_at(DVec3::new(5.0, 10.0, 30.0));
        let player = player_at(DVec3::new(50.0, 10.0, 30.0));
        let mut hit = None;
        for frame in 0..300 {
            let out = e.update(1.0 / 60.0, &world, player, true, 0.0);
            if out.damage > 0.0 {
                hit = Some((frame, out));
                break;
            }
        }
        let (frame, out) = hit.expect("it reached the player");
        assert!(frame > 30, "it had to walk there first");
        assert_eq!(out.damage, 12.0);
        assert!(out.knock.x > 0.0 && out.knock.y > 0.0, "pushed away and up");
        // The next hit waits for `attack_interval`.
        let out = e.update(1.0 / 60.0, &world, player, true, 0.0);
        assert_eq!(out.damage, 0.0);
    }

    #[test]
    fn shades_jump_up_a_ledge_to_reach_the_player() {
        let (reg, mut world, mut e) = setup(EnemyConfig::default());
        // A 1 m ledge: too high to step, low enough to jump.
        mv_world::edit::fill_box(
            &mut world,
            WorldPos::new(30, 10, 0),
            WorldPos::new(63, 25, 63),
            reg.id("stone").unwrap(),
            |_| true,
        );
        e.spawn_at(DVec3::new(10.0, 10.0, 30.0));
        let player = player_at(DVec3::new(50.0, 26.0, 30.0));
        for _ in 0..300 {
            e.update(1.0 / 60.0, &world, player, true, 0.0);
        }
        let s = &e.list[0];
        assert!(
            s.feet.y >= 26.0 && s.feet.x > 30.0,
            "on the ledge: {:?}",
            s.feet
        );
    }

    #[test]
    fn the_sun_burns_shades_in_the_open_but_not_under_a_roof() {
        let (reg, mut world, mut e) = setup(EnemyConfig {
            sight: 0.0,
            speed: 0.01,
            ..EnemyConfig::default()
        });
        mv_world::edit::fill_box(
            &mut world,
            WorldPos::new(-40, 40, -40),
            WorldPos::new(-10, 42, -10),
            reg.id("stone").unwrap(),
            |_| true,
        );
        e.spawn_at(DVec3::new(40.0, 10.0, 40.0));
        e.spawn_at(DVec3::new(-25.0, 10.0, -25.0));
        let player = player_at(DVec3::new(100.0, 10.0, 100.0));
        let mut deaths = Vec::new();
        let mut smoked = false;
        for _ in 0..600 {
            let out = e.update(1.0 / 60.0, &world, player, false, 1.0);
            deaths.extend(out.deaths);
            smoked |= !out.smoke.is_empty();
        }
        assert!(smoked);
        assert_eq!(deaths.len(), 1, "the one in the open burned in 4 s");
        assert!(deaths[0].x > 30.0);
        assert_eq!(e.len(), 1, "the one under the roof is fine");
        assert!(!e.list[0].in_sun);
    }

    #[test]
    fn lava_hurts_them_too() {
        let (reg, mut world, mut e) = setup(EnemyConfig {
            sight: 0.0,
            speed: 0.01,
            ..EnemyConfig::default()
        });
        mv_world::edit::fill_box(
            &mut world,
            WorldPos::new(20, 10, 20),
            WorldPos::new(40, 12, 40),
            reg.id("lava").unwrap(),
            |_| true,
        );
        e.spawn_at(DVec3::new(30.0, 10.0, 30.0));
        let player = player_at(DVec3::new(100.0, 10.0, 100.0));
        let mut died = false;
        for _ in 0..120 {
            died |= !e
                .update(1.0 / 60.0, &world, player, true, 0.0)
                .deaths
                .is_empty();
        }
        assert!(died, "40 per second kills 20 health in half a second");
    }

    #[test]
    fn hits_find_hurt_push_and_kill_them() {
        let (_, world, mut e) = setup(EnemyConfig::default());
        e.spawn_at(DVec3::new(30.0, 10.0, 30.0));
        let eye = DVec3::new(0.0, 25.0, 30.0);
        assert!(e.hit_ray(eye, DVec3::X, 20.0).is_none(), "out of reach");
        let (i, t) = e.hit_ray(eye, DVec3::X, 64.0).expect("in reach");
        assert!((t - 24.5).abs() < 1e-6, "the near face of its box: {t}");
        assert!(e.hit_ray(eye, -DVec3::X, 64.0).is_none(), "behind");
        e.strike(i, 7.0, DVec3::X);
        assert_eq!(e.list[0].health, 13.0);
        assert!(e.instances()[0].color[0] > 0.5, "flashes red");
        let player = player_at(DVec3::new(-100.0, 10.0, 30.0));
        for _ in 0..10 {
            e.update(1.0 / 60.0, &world, player, true, 0.0);
        }
        assert!(e.list[0].feet.x > 30.0, "knocked back");
        e.strike(0, 7.0, DVec3::X);
        e.strike(0, 7.0, DVec3::X);
        let out = e.update(1.0 / 60.0, &world, player, true, 0.0);
        assert_eq!(out.deaths.len(), 1);
        assert_eq!(e.len(), 0);
    }
}
