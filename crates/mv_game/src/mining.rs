//! Survival breaking and placing (ADR 017).
//!
//! Holding a button turns the brush volume (a sphere or a cube) into a *job* that
//! advances group by group: breaking pays each voxel's time (its material's
//! hardness, slower without the right tool) and goes from the eye towards the
//! back; placing goes from the back towards the eye at a fixed rate and stops when
//! the inventory runs out. Each broken voxel drops as an item with its material's
//! `drop_chance` (and maybe a `bonus_drop`, such as an apple from leaves); the rest
//! is lost. A bucket takes liquids instead, straight into the inventory.

use glam::{DVec3, I64Vec3};
use mv_core::WorldPos;
use mv_core::config::SurvivalConfig;
use mv_materials::{MaterialId, MaterialRegistry, MatterState, Tool};
use mv_world::World;

/// Voxels in one block (hardness is given per block).
const BLOCK_VOXELS: f32 = 4096.0;

/// Shape of the brush volume.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Shape {
    #[default]
    Sphere,
    Cube,
}

impl Shape {
    pub fn toggled(self) -> Self {
        match self {
            Self::Sphere => Self::Cube,
            Self::Cube => Self::Sphere,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Sphere => "sphere",
            Self::Cube => "cube",
        }
    }

    /// Whether offset `d` from the centre is inside the volume of `radius`.
    pub fn contains(self, d: I64Vec3, radius: f32) -> bool {
        match self {
            Self::Sphere => (d.length_squared() as f32) <= radius * radius,
            Self::Cube => d.abs().max_element() as f32 <= radius.floor(),
        }
    }

    /// Cells of the volume of `radius` around `center`.
    pub fn cells(self, center: I64Vec3, radius: f32) -> Vec<I64Vec3> {
        let r = radius.ceil() as i64;
        let mut out = Vec::new();
        for z in -r..=r {
            for y in -r..=r {
                for x in -r..=r {
                    let d = I64Vec3::new(x, y, z);
                    if self.contains(d, radius) {
                        out.push(center + d);
                    }
                }
            }
        }
        out
    }
}

/// What it takes to break a material.
#[derive(Debug, Clone, Copy)]
struct Props {
    /// Solids and powders can be broken.
    breakable: bool,
    /// Liquids are taken with a bucket.
    liquid: bool,
    /// Seconds per voxel with the right tool.
    seconds: f32,
    tool: Option<Tool>,
    needs_tool: bool,
    drop_chance: f32,
    bonus: Option<(MaterialId, f32)>,
}

/// The tool held while breaking: its kind and its speed (1 for stone tools).
pub type Held = Option<(Tool, f32)>;

/// Breaking rules for every material.
#[derive(Debug, Clone)]
pub struct Rules {
    props: Vec<Props>,
    hand_speed: f32,
    pub group: usize,
    pub place_rate: f32,
}

impl Rules {
    pub fn new(registry: &MaterialRegistry, config: &SurvivalConfig) -> Self {
        Self {
            props: registry
                .iter()
                .map(|(id, m)| Props {
                    breakable: !id.is_air()
                        && matches!(m.state, MatterState::Solid | MatterState::Powder),
                    liquid: m.state == MatterState::Liquid,
                    seconds: m.hardness / BLOCK_VOXELS,
                    tool: m.tool,
                    needs_tool: m.needs_tool,
                    drop_chance: m.drop_chance,
                    bonus: m.bonus_drop.map(|b| (b, m.bonus_chance)),
                })
                .collect(),
            hand_speed: config.hand_speed.max(1e-3),
            group: config.group.max(1) as usize,
            place_rate: config.place_rate,
        }
    }

    /// Seconds to break (or, liquids, scoop) one voxel of `m` holding `held`;
    /// `None` if it cannot: gases, liquids without a bucket, or a material that
    /// needs a tool the player does not hold.
    pub fn seconds(&self, m: MaterialId, held: Held) -> Option<f32> {
        let p = self.props.get(m.index())?;
        let kind = held.map(|h| h.0);
        if p.liquid {
            return (kind == Some(Tool::Bucket)).then_some(p.seconds);
        }
        if !p.breakable {
            return None;
        }
        match p.tool {
            None => Some(p.seconds),
            Some(t) if kind == Some(t) => Some(p.seconds / held.map_or(1.0, |h| h.1.max(1e-3))),
            Some(_) if p.needs_tool => None,
            Some(_) => Some(p.seconds / self.hand_speed),
        }
    }

    /// Whether breaking `m` with `held` wears the tool (its own tool kind).
    fn wears(&self, m: MaterialId, held: Held) -> bool {
        let p = self.props.get(m.index());
        held.is_some_and(|h| h.0 != Tool::Bucket && p.is_some_and(|p| p.tool == Some(h.0)))
    }

    fn is_liquid(&self, m: MaterialId) -> bool {
        self.props.get(m.index()).is_some_and(|p| p.liquid)
    }

    pub fn drop_chance(&self, m: MaterialId) -> f32 {
        self.props.get(m.index()).map_or(0.0, |p| p.drop_chance)
    }

    /// The tool that breaks `m` (for the HUD's "needs a pickaxe").
    pub fn tool(&self, m: MaterialId) -> Option<Tool> {
        self.props.get(m.index()).and_then(|p| p.tool)
    }
}

/// Whether a job breaks or places.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobKind {
    Break,
    Place,
}

/// A volume being broken or filled, group by group.
#[derive(Debug, Clone)]
pub struct Job {
    pub kind: JobKind,
    pub center: I64Vec3,
    pub shape: Shape,
    pub radius: f32,
    /// In the order they are processed.
    cells: Vec<I64Vec3>,
    next: usize,
    /// Breaking: seconds of work paid; placing: voxels allowed so far.
    budget: f32,
    /// Breaking: voxels skipped because the held tool cannot break them.
    pub blocked: Option<MaterialId>,
    /// Breaking: the group being paid for, and its cost (for the cracks).
    pending: Vec<I64Vec3>,
    pending_cost: f32,
    /// Liquid scooped but not yet a whole voxel (fill levels add up).
    scooped: Vec<(MaterialId, u32)>,
}

impl Job {
    /// Breaking the volume: nearest to the eye first.
    pub fn breaking(center: I64Vec3, shape: Shape, radius: f32, eye: DVec3) -> Self {
        Self::new(JobKind::Break, center, shape, radius, eye)
    }

    /// Filling the volume: farthest from the eye first.
    pub fn placing(center: I64Vec3, shape: Shape, radius: f32, eye: DVec3) -> Self {
        let mut job = Self::new(JobKind::Place, center, shape, radius, eye);
        job.cells.reverse();
        job
    }

    fn new(kind: JobKind, center: I64Vec3, shape: Shape, radius: f32, eye: DVec3) -> Self {
        let mut cells = shape.cells(center, radius);
        let dist = |p: &I64Vec3| (p.as_dvec3() + DVec3::splat(0.5) - eye).length_squared();
        cells.sort_by(|a, b| dist(a).total_cmp(&dist(b)));
        Self {
            kind,
            center,
            shape,
            radius,
            cells,
            next: 0,
            budget: 0.0,
            blocked: None,
            pending: Vec::new(),
            pending_cost: 0.0,
            scooped: Vec::new(),
        }
    }

    /// The voxels about to break and how far along they are (0..1), for drawing
    /// cracks on them.
    pub fn cracks(&self) -> (&[I64Vec3], f32) {
        if self.kind != JobKind::Break || self.pending_cost <= 0.0 {
            return (&[], 0.0);
        }
        (
            &self.pending,
            (self.budget / self.pending_cost).clamp(0.0, 1.0),
        )
    }

    pub fn contains(&self, p: I64Vec3) -> bool {
        self.shape.contains(p - self.center, self.radius)
    }

    pub fn finished(&self) -> bool {
        self.next >= self.cells.len()
    }

    /// Share of the volume gone through, 0..1.
    pub fn progress(&self) -> f32 {
        self.next as f32 / self.cells.len().max(1) as f32
    }
}

/// What a step of a job changed this frame.
#[derive(Debug, Clone, Default)]
pub struct Changed {
    /// Box of the changed voxels (for the simulation), if any changed.
    pub bounds: Option<(I64Vec3, I64Vec3)>,
    pub count: u32,
    /// Broken voxels kept as items: (material, count, centre of where they were).
    pub drops: Vec<(MaterialId, u32, DVec3)>,
    /// Liquid scooped with a bucket (whole voxels), for the inventory.
    pub liquid: Vec<(MaterialId, u32)>,
    /// Voxels broken with their own tool (they wear it).
    pub tool_uses: u32,
}

impl Changed {
    fn include(&mut self, p: I64Vec3) {
        self.count += 1;
        self.bounds = Some(match self.bounds {
            None => (p, p),
            Some((lo, hi)) => (lo.min(p), hi.max(p)),
        });
    }
}

/// Small deterministic random stream for drop rolls.
#[derive(Debug, Clone)]
pub struct Dice(u64);

impl Dice {
    pub fn new(seed: u64) -> Self {
        Self(seed | 1)
    }

    fn roll(&mut self) -> f32 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 40) as f32 / 16_777_216.0
    }
}

/// Advances a breaking job by `dt` seconds of work with `held`: removes whole
/// groups of up to `rules.group` voxels as the work paid covers them. Voxels the
/// tool cannot break are skipped (and reported in `job.blocked`).
pub fn step_break(
    job: &mut Job,
    rules: &Rules,
    world: &mut World,
    held: Held,
    dt: f32,
    dice: &mut Dice,
) -> Changed {
    let tool = held;
    let mut out = Changed::default();
    job.budget += dt;
    // Kept voxels per material: (count, sum of positions).
    let mut kept: Vec<(MaterialId, u32, DVec3)> = Vec::new();
    let keep = |kept: &mut Vec<(MaterialId, u32, DVec3)>, m: MaterialId, at: DVec3| match kept
        .iter_mut()
        .find(|k| k.0 == m)
    {
        Some(k) => {
            k.1 += 1;
            k.2 += at;
        }
        None => kept.push((m, 1, at)),
    };
    loop {
        let mut group: Vec<(I64Vec3, MaterialId)> = Vec::with_capacity(rules.group);
        let mut cost = 0.0;
        let mut i = job.next;
        while group.len() < rules.group && i < job.cells.len() {
            let p = job.cells[i];
            i += 1;
            let Some(m) = world.voxel(WorldPos(p)) else {
                continue;
            };
            if m.is_air() {
                continue;
            }
            match rules.seconds(m, tool) {
                Some(s) => {
                    group.push((p, m));
                    cost += s;
                }
                None => {
                    if rules.props.get(m.index()).is_some_and(|p| p.breakable) {
                        job.blocked = Some(m);
                    }
                }
            }
        }
        if group.is_empty() {
            job.next = job.cells.len();
            job.budget = 0.0;
            job.pending.clear();
            job.pending_cost = 0.0;
            break;
        }
        if job.budget < cost {
            job.pending = group.iter().map(|g| g.0).collect();
            job.pending_cost = cost;
            break;
        }
        job.budget -= cost;
        job.next = i;
        job.pending.clear();
        job.pending_cost = 0.0;
        for (p, m) in group {
            if rules.is_liquid(m) {
                // Fill levels add up to whole voxels in the bucket.
                let level = u32::from(world.level(WorldPos(p)).unwrap_or(mv_world::LEVELS));
                world.set_voxel(WorldPos(p), MaterialId::AIR);
                out.include(p);
                match job.scooped.iter_mut().find(|s| s.0 == m) {
                    Some(s) => s.1 += level,
                    None => job.scooped.push((m, level)),
                }
                continue;
            }
            world.set_voxel(WorldPos(p), MaterialId::AIR);
            out.include(p);
            if rules.wears(m, tool) {
                out.tool_uses += 1;
            }
            let at = p.as_dvec3() + DVec3::splat(0.5);
            if dice.roll() < rules.drop_chance(m) {
                keep(&mut kept, m, at);
            }
            if let Some((bonus, chance)) = rules.props.get(m.index()).and_then(|p| p.bonus)
                && dice.roll() < chance
            {
                keep(&mut kept, bonus, at);
            }
        }
    }
    for s in &mut job.scooped {
        let whole = s.1 / u32::from(mv_world::LEVELS);
        if whole > 0 {
            out.liquid.push((s.0, whole));
            s.1 -= whole * u32::from(mv_world::LEVELS);
        }
    }
    out.drops = kept
        .into_iter()
        .map(|(m, n, sum)| (m, n, sum / f64::from(n)))
        .collect();
    out
}

/// Advances a placing job by `dt`: fills up to `rules.place_rate × dt` voxels (in
/// whole groups) with `material`, never more than `available`, into cells
/// `replaceable` allows. Returns what was placed; the caller takes it from the
/// inventory.
pub fn step_place(
    job: &mut Job,
    rules: &Rules,
    world: &mut World,
    material: MaterialId,
    available: u32,
    replaceable: impl Fn(MaterialId) -> bool,
    dt: f32,
) -> Changed {
    let mut out = Changed::default();
    job.budget += rules.place_rate * dt;
    while !job.finished() && out.count < available {
        let remaining = (job.cells.len() - job.next).min(rules.group);
        if job.budget < remaining as f32 {
            break;
        }
        job.budget -= remaining as f32;
        let mut placed_in_group = 0;
        while placed_in_group < rules.group && !job.finished() && out.count < available {
            let p = job.cells[job.next];
            job.next += 1;
            if world.voxel(WorldPos(p)).is_some_and(&replaceable) {
                world.set_voxel(WorldPos(p), material);
                out.include(p);
                placed_in_group += 1;
            }
        }
    }
    if job.finished() {
        job.budget = 0.0;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use mv_core::ChunkPos;
    use mv_world::Chunk;

    const MATERIALS: &str = r#"[
        Material(name: "air",   state: Gas,    density: 1.2,  color: (0, 0, 0, 0)),
        Material(name: "stone", state: Solid,  density: 2600, color: (1, 1, 1, 255),
                 hardness: 4.096, tool: "pickaxe", needs_tool: true, drop_chance: 0.5),
        Material(name: "dirt",  state: Solid,  density: 1500, color: (2, 2, 2, 255),
                 hardness: 0.4096, tool: "shovel"),
        Material(name: "water", state: Liquid, density: 1000, color: (3, 3, 3, 255)),
    ]"#;

    fn setup() -> (MaterialRegistry, Rules, World) {
        let registry = MaterialRegistry::from_sources([("m.ron", MATERIALS)]).unwrap();
        let config = SurvivalConfig {
            group: 10,
            place_rate: 1000.0,
            ..SurvivalConfig::default()
        };
        let rules = Rules::new(&registry, &config);
        let mut world = World::new();
        world.insert(ChunkPos::new(0, 0, 0), Chunk::uniform(MaterialId::AIR));
        (registry, rules, world)
    }

    fn fill(world: &mut World, lo: I64Vec3, hi: I64Vec3, m: MaterialId) {
        mv_world::edit::fill_box(world, WorldPos(lo), WorldPos(hi), m, |_| true);
    }

    #[test]
    fn hardness_and_tools_set_the_time() {
        let (reg, rules, _) = setup();
        let (stone, dirt, water) = (
            reg.id("stone").unwrap(),
            reg.id("dirt").unwrap(),
            reg.id("water").unwrap(),
        );
        // 4.096 s per block = 1 ms per voxel with the pickaxe, impossible without.
        assert_eq!(
            rules.seconds(stone, Some((Tool::Pickaxe, 1.0))),
            Some(0.001)
        );
        assert_eq!(rules.seconds(stone, None), None);
        assert_eq!(rules.seconds(stone, Some((Tool::Shovel, 1.0))), None);
        // Dirt: 0.1 ms with a shovel, four times slower by hand.
        assert_eq!(rules.seconds(dirt, Some((Tool::Shovel, 1.0))), Some(0.0001));
        assert!((rules.seconds(dirt, None).unwrap() - 0.0004).abs() < 1e-9);
        assert_eq!(
            rules.seconds(water, Some((Tool::Shovel, 1.0))),
            None,
            "liquids are not broken"
        );
    }

    #[test]
    fn breaking_goes_by_groups_from_the_eye_and_pays_the_hardness() {
        let (reg, rules, mut world) = setup();
        let stone = reg.id("stone").unwrap();
        fill(
            &mut world,
            I64Vec3::new(10, 10, 10),
            I64Vec3::new(20, 20, 20),
            stone,
        );
        let eye = DVec3::new(15.5, 15.5, 40.0);
        let mut job = Job::breaking(I64Vec3::new(15, 15, 18), Shape::Cube, 2.0, eye);
        let mut dice = Dice::new(7);
        // 125 voxels of 1 ms: 5 ms pays half a group (10 voxels = 10 ms): nothing yet.
        let out = step_break(
            &mut job,
            &rules,
            &mut world,
            Some((Tool::Pickaxe, 1.0)),
            0.005,
            &mut dice,
        );
        assert_eq!(out.count, 0);
        // 30 ms more: three groups (the 5 ms left over carries on).
        let out = step_break(
            &mut job,
            &rules,
            &mut world,
            Some((Tool::Pickaxe, 1.0)),
            0.030,
            &mut dice,
        );
        assert_eq!(out.count, 30);
        // The nearest voxels to the eye (z = 20, the face towards it) went first.
        let (lo, _) = out.bounds.unwrap();
        assert_eq!(lo.z, 19, "only the two nearest layers so far");
        assert_eq!(
            world.voxel(WorldPos::new(15, 15, 20)),
            Some(MaterialId::AIR)
        );
        assert_eq!(world.voxel(WorldPos::new(15, 15, 16)), Some(stone));
        // About half of them drop (drop_chance 0.5), as stone.
        let dropped: u32 = out.drops.iter().map(|d| d.1).sum();
        assert!((5..=25).contains(&dropped), "{dropped} of 30");
        assert!(out.drops.iter().all(|d| d.0 == stone));
        // The rest of the cube.
        let out = step_break(
            &mut job,
            &rules,
            &mut world,
            Some((Tool::Pickaxe, 1.0)),
            1.0,
            &mut dice,
        );
        assert_eq!(out.count, 125 - 30);
        assert!(job.finished());
    }

    #[test]
    fn a_tool_that_cannot_break_it_is_reported_and_stone_stays() {
        let (reg, rules, mut world) = setup();
        let stone = reg.id("stone").unwrap();
        fill(
            &mut world,
            I64Vec3::new(10, 10, 10),
            I64Vec3::new(12, 12, 12),
            stone,
        );
        let mut job = Job::breaking(I64Vec3::new(11, 11, 11), Shape::Sphere, 1.5, DVec3::ZERO);
        let out = step_break(&mut job, &rules, &mut world, None, 10.0, &mut Dice::new(1));
        assert_eq!(out.count, 0);
        assert_eq!(job.blocked, Some(stone));
        assert!(job.finished());
    }

    #[test]
    fn placing_fills_from_the_back_and_stops_when_the_inventory_runs_out() {
        let (reg, rules, mut world) = setup();
        let dirt = reg.id("dirt").unwrap();
        let eye = DVec3::new(15.5, 15.5, 40.0);
        let mut job = Job::placing(I64Vec3::new(15, 15, 15), Shape::Cube, 2.0, eye);
        // 1000 voxels per second: 50 ms allow 50 voxels, but only 37 are available.
        let out = step_place(&mut job, &rules, &mut world, dirt, 37, |m| m.is_air(), 0.05);
        assert_eq!(out.count, 37);
        // The farthest layer from the eye (z = 13) was filled first.
        let (lo, hi) = out.bounds.unwrap();
        assert_eq!(lo.z, 13);
        assert!(hi.z <= 14, "nothing near the eye yet");
        assert_eq!(
            world.voxel(WorldPos::new(15, 15, 17)),
            Some(MaterialId::AIR)
        );
        // More time without more material places nothing.
        let more = step_place(&mut job, &rules, &mut world, dirt, 0, |m| m.is_air(), 1.0);
        assert_eq!(more.count, 0);
        assert!(!job.finished(), "it stopped before filling the volume");
    }

    #[test]
    fn wooden_tools_are_slower_buckets_scoop_liquids_and_leaves_drop_apples() {
        let registry = MaterialRegistry::from_sources([(
            "m.ron",
            r#"[
                Material(name: "air",    state: Gas,    density: 1.2,  color: (0, 0, 0, 0)),
                Material(name: "stone",  state: Solid,  density: 2600, color: (1, 1, 1, 255),
                         hardness: 4.096, tool: "pickaxe", needs_tool: true),
                Material(name: "water",  state: Liquid, density: 1000, color: (3, 3, 3, 255), hardness: 0.4096),
                Material(name: "apple",  state: Solid,  density: 800,  color: (4, 4, 4, 255)),
                Material(name: "leaves", state: Solid,  density: 400,  color: (5, 5, 5, 255),
                         hardness: 0.04096, drop_chance: 0.0, bonus_drop: "apple", bonus_chance: 1.0),
            ]"#,
        )])
        .unwrap();
        let rules = Rules::new(&registry, &SurvivalConfig::default());
        let id = |n| registry.id(n).unwrap();
        // Half speed: twice the time; the pickaxe wears on stone.
        assert_eq!(
            rules.seconds(id("stone"), Some((Tool::Pickaxe, 0.5))),
            Some(0.002)
        );
        assert!(rules.wears(id("stone"), Some((Tool::Pickaxe, 0.5))));
        // Liquids only with a bucket.
        assert_eq!(rules.seconds(id("water"), None), None);
        assert_eq!(
            rules.seconds(id("water"), Some((Tool::Bucket, 1.0))),
            Some(0.0001)
        );

        let mut world = World::new();
        world.insert(ChunkPos::new(0, 0, 0), Chunk::uniform(MaterialId::AIR));
        fill(
            &mut world,
            I64Vec3::new(10, 10, 10),
            I64Vec3::new(12, 12, 12),
            id("water"),
        );
        world.set_voxel_level(WorldPos::new(11, 12, 11), id("water"), 128);
        let mut job = Job::breaking(I64Vec3::new(11, 11, 11), Shape::Cube, 1.0, DVec3::ZERO);
        let out = step_break(
            &mut job,
            &rules,
            &mut world,
            Some((Tool::Bucket, 1.0)),
            1.0,
            &mut Dice::new(3),
        );
        // 26 full voxels and a half one: 26 whole voxels scooped, the half kept.
        assert_eq!(out.count, 27);
        assert_eq!(out.liquid, vec![(id("water"), 26)]);
        assert!(out.drops.is_empty() && out.tool_uses == 0);

        fill(
            &mut world,
            I64Vec3::new(20, 10, 10),
            I64Vec3::new(20, 10, 12),
            id("leaves"),
        );
        let mut job = Job::breaking(I64Vec3::new(20, 10, 11), Shape::Cube, 1.0, DVec3::ZERO);
        let out = step_break(&mut job, &rules, &mut world, None, 1.0, &mut Dice::new(3));
        assert_eq!(out.drops.len(), 1);
        assert_eq!(
            (out.drops[0].0, out.drops[0].1),
            (id("apple"), 3),
            "an apple per leaf"
        );
    }

    #[test]
    fn cracks_show_the_group_being_paid_for() {
        let (reg, rules, mut world) = setup();
        let stone = reg.id("stone").unwrap();
        fill(
            &mut world,
            I64Vec3::new(10, 10, 10),
            I64Vec3::new(20, 20, 20),
            stone,
        );
        let mut job = Job::breaking(
            I64Vec3::new(15, 15, 15),
            Shape::Cube,
            2.0,
            DVec3::new(15.5, 15.5, 40.0),
        );
        step_break(
            &mut job,
            &rules,
            &mut world,
            Some((Tool::Pickaxe, 1.0)),
            0.004,
            &mut Dice::new(1),
        );
        let (cells, progress) = job.cracks();
        assert_eq!(cells.len(), 10, "a group of 10 waits for its 10 ms");
        assert!((progress - 0.4).abs() < 1e-3);
    }

    #[test]
    fn shapes() {
        assert_eq!(Shape::Cube.cells(I64Vec3::ZERO, 1.0).len(), 27);
        assert_eq!(Shape::Sphere.cells(I64Vec3::ZERO, 1.0).len(), 7);
        assert_eq!(Shape::Sphere.toggled(), Shape::Cube);
    }
}
