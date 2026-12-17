//! Application state and the winit event handler.
//!
//! Each frame: measure elapsed time, run as many fixed simulation ticks as the
//! [`FixedTimestep`] allows, move the camera, apply brush edits, stream the world
//! and upload changes, build the debug UI and render once. Rendering never mutates
//! simulation state.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Context as _;
use mv_core::{Config, FixedTimestep};
use mv_materials::{MaterialRegistry, ReactionSet};
use mv_physics::Physics;
use mv_render::{Camera, GpuContext, Renderer, SurfaceSize, VolumeStats};
use mv_sim::Simulation;
use mv_world::WorldStats;
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalSize};
use winit::event::{
    DeviceEvent, DeviceId, ElementState, KeyEvent, MouseButton, MouseScrollDelta, WindowEvent,
};
use winit::event_loop::ActiveEventLoop;
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::window::{CursorGrabMode, Window, WindowId};

use crate::bench_drop::BenchDrop;
use crate::bench_fly::BenchFly;
use crate::drop_test;
use crate::editor::{BrushAction, Editor};
use crate::fly_camera::FlyController;
use crate::frame_timer::FrameTimer;
use crate::game_world::{self, GameWorld, SyncStats};
use crate::gui::Gui;
use crate::hot_reload::HotReload;
use crate::input::InputState;
use crate::inventory::{self, Inventory, Wheel};
use crate::overlay::{self, OverlayData, Timings};
use crate::player::Player;
use crate::save::{PlayerState, SAVE_VERSION, SaveHeader, SaveSlot};

/// Lighting quality presets cycled with F6.
const LIGHTING_PRESETS: [&str; 4] = ["full", "full + global illumination", "shadows only", "off"];

/// How often the (whole-world) memory statistics are recomputed.
const WORLD_STATS_PERIOD: Duration = Duration::from_millis(500);
/// Seconds between two hits of the player on a creature.
const ATTACK_COOLDOWN: f32 = 0.35;

/// Everything that only exists while a window is open.
struct Running {
    window: Arc<Window>,
    renderer: Renderer,
    gui: Gui,
}

/// Materials, reactions and where they come from (for hot reload).
pub struct Materials {
    pub registry: MaterialRegistry,
    pub reactions: ReactionSet,
    pub assets: PathBuf,
    pub hot_reload: Option<HotReload>,
}

/// Slow-changing statistics shown by the overlay.
#[derive(Debug, Default)]
struct Stats {
    timings: Timings,
    sync: SyncStats,
    world: WorldStats,
    gpu: VolumeStats,
    world_refreshed: Option<Instant>,
}

pub struct App {
    config: Config,
    registry: MaterialRegistry,
    assets: PathBuf,
    hot_reload: Option<HotReload>,
    world: GameWorld,
    sim: Simulation,
    physics: Physics,
    /// Spray, foam and sparks from falling liquids (ADR 015).
    particles: crate::particles::Particles,
    /// Items dropped by breaking the world (survival, ADR 017).
    drops: crate::drops::Drops,
    /// Survival: health, hunger and breath; recipes; per material contact damage
    /// and food value; bite timer; a message shown under the crosshair (ADR 018).
    vitals: Option<crate::vitals::Vitals>,
    recipes: Vec<crate::crafting::Recipe>,
    contact: Vec<f32>,
    food: Vec<f32>,
    eat_timer: f32,
    eating: bool,
    notice: Option<(String, f32)>,
    /// Day and night, and the night creatures (ADR 019). `None`: fixed sun / no
    /// creatures (creative, benchmarks).
    day: Option<crate::daynight::DayCycle>,
    enemies: Option<crate::enemies::Enemies>,
    /// What the creatures drop when they die.
    dust: Option<mv_materials::MaterialId>,
    /// Health the creatures took from the player this frame.
    attacked: f32,
    attack_timer: f32,
    was_night: bool,
    /// Since the start, for animations.
    clock: Instant,
    timestep: FixedTimestep,
    frame_timer: FrameTimer,
    camera: Camera,
    fly: FlyController,
    editor: Editor,
    inventory: Inventory,
    wheel: Wheel,
    inventory_screen: inventory::Screen,
    /// Whether the mouse was captured when the inventory screen opened.
    regrab_after_inventory: bool,
    player: Player,
    /// Where the world is saved (`None`: nothing is saved, e.g. benchmarks).
    save: Option<SaveSlot>,
    since_autosave: Duration,
    /// Last save: when, chunks written.
    last_save: Option<(Instant, usize)>,
    input: InputState,
    cursor_grabbed: bool,
    show_overlay: bool,
    /// Lighting quality preset (F6): 0 full (config), 1 shadows only, 2 off.
    lighting_preset: usize,
    stats: Stats,
    bench: Option<BenchFly>,
    bench_drop: Option<BenchDrop>,
    exit_requested: bool,
    running: Option<Running>,
    /// Fatal error captured inside the event loop, reported after it exits.
    fatal: Option<anyhow::Error>,
}

impl App {
    pub fn new(
        config: Config,
        materials: Materials,
        world: GameWorld,
        bench: Option<BenchFly>,
        bench_drop: Option<BenchDrop>,
        save: Option<(SaveSlot, Option<SaveHeader>)>,
    ) -> Self {
        let timestep = FixedTimestep::new(config.sim.tick_rate_hz, config.sim.max_ticks_per_frame);
        let mut camera = Camera::new(
            world.spawn_point(0, 0),
            std::f32::consts::FRAC_PI_4,
            -0.3,
            config.render.fov_y_deg.to_radians(),
        );
        let (save, header) = match save {
            Some((slot, header)) => (Some(slot), header),
            None => (None, None),
        };
        let fly = FlyController::new(&config.controls);
        let Materials {
            registry,
            reactions,
            assets,
            hot_reload,
        } = materials;
        let survival = config.survival.enabled.then_some(&config.survival);
        let editor = Editor::new(&config.editor, survival, &registry);
        let mut inventory = match survival {
            Some(s) => Inventory::survival(&registry, s),
            None => Inventory::new(&registry),
        };
        let mut drops = crate::drops::Drops::new(
            &registry,
            &game_world::gpu_materials(&registry),
            &config.survival,
        );
        if let Some(h) = &header {
            if !h.items.is_empty() {
                inventory.load_saved(&h.items, h.selected_slot, &registry);
            } else if !h.hotbar.is_empty() && survival.is_none() {
                inventory.load_names(&h.hotbar, h.selected_slot, &registry);
            }
            drops.load_saved(&h.drops, &registry);
        }
        let mut vitals = survival.map(crate::vitals::Vitals::new);
        if let (Some(v), Some(h)) = (vitals.as_mut(), &header) {
            v.health = h.player.health.unwrap_or(v.health);
            v.hunger = h.player.hunger.unwrap_or(v.hunger);
        }
        let recipes = crate::crafting::load(&assets, &registry).unwrap_or_else(|e| {
            tracing::error!("{e:#}");
            Vec::new()
        });
        let contact = registry.iter().map(|(_, m)| m.contact_damage).collect();
        let day = config.day.enabled.then(|| {
            crate::daynight::DayCycle::new(&config.day, header.as_ref().and_then(|h| h.day_time))
        });
        let enemies = (survival.is_some() && config.enemies.enabled)
            .then(|| crate::enemies::Enemies::new(&config.enemies, &config.controls, &registry));
        let dust = registry.id("shadow_dust");
        let was_night = day
            .as_ref()
            .is_some_and(crate::daynight::DayCycle::is_night);
        let food = registry.iter().map(|(_, m)| m.food).collect();
        // Spawn: where the save left the player, or a few metres above the terrain.
        let mut player = Player::new(&config.controls, &registry, glam::DVec3::ZERO);
        match &header {
            Some(h) => {
                player.feet = glam::DVec3::from_array(h.player.feet);
                player.walking = h.player.walking;
                camera.yaw = h.player.yaw;
                camera.pitch = h.player.pitch;
                camera.position = player.eye_position();
            }
            None => player.set_eye_position(camera.position),
        }
        // Benchmarks drive the camera themselves.
        if bench.is_some() || bench_drop.is_some() {
            player.walking = false;
        }
        let mut sim = Simulation::new(&registry, &reactions, &config.sim);
        sim.set_anchor(Some(world.anchor(config.world.anchor_depth)));
        let physics = Physics::new(
            &registry,
            &config.physics,
            (1.0 / config.sim.tick_rate_hz) as f32,
        );
        let particles = crate::particles::Particles::new(
            config.render.max_particles,
            &game_world::gpu_materials(&registry),
        );
        Self {
            config,
            registry,
            assets,
            hot_reload,
            world,
            sim,
            physics,
            particles,
            drops,
            vitals,
            recipes,
            contact,
            food,
            eat_timer: 0.0,
            eating: false,
            notice: None,
            day,
            enemies,
            dust,
            attacked: 0.0,
            attack_timer: 0.0,
            was_night,
            clock: Instant::now(),
            timestep,
            frame_timer: FrameTimer::new(),
            camera,
            fly,
            editor,
            inventory,
            wheel: Wheel::default(),
            inventory_screen: inventory::Screen::default(),
            regrab_after_inventory: false,
            player,
            save,
            since_autosave: Duration::ZERO,
            last_save: None,
            input: InputState::default(),
            cursor_grabbed: false,
            show_overlay: true,
            lighting_preset: 0,
            stats: Stats::default(),
            bench,
            bench_drop,
            exit_requested: false,
            running: None,
            fatal: None,
        }
    }

    /// Consumes the app after the event loop exits, surfacing any fatal error.
    pub fn into_result(self) -> anyhow::Result<()> {
        match self.fatal {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    fn create_running(&mut self, event_loop: &ActiveEventLoop) -> anyhow::Result<Running> {
        let wc = &self.config.window;
        let attributes = Window::default_attributes()
            .with_title(wc.title.clone())
            .with_inner_size(LogicalSize::new(wc.width, wc.height));
        let window = Arc::new(
            event_loop
                .create_window(attributes)
                .context("creating the window")?,
        );

        let size = to_surface_size(window.inner_size());
        let ctx = pollster::block_on(GpuContext::new(
            Arc::clone(&window),
            size,
            self.config.render.vsync,
        ))
        .context("initialising the GPU")?;
        let gui = Gui::new(&window, &ctx);
        let mut renderer = Renderer::new(ctx, &GameWorld::volume_desc(&self.config));
        renderer.set_materials(&game_world::gpu_materials(&self.registry));
        renderer.set_lighting(self.lighting());
        let voxels_per_chunk = mv_core::consts::CHUNK_SIZE as f32;
        renderer
            .set_view_distance(self.config.render.render_distance_chunks as f32 * voxels_per_chunk);
        Ok(Running {
            window,
            renderer,
            gui,
        })
    }

    /// Saves every `world.autosave_seconds`, but never while rigid bodies are flying
    /// (their voxels are out of the grid); it waits for them to land.
    fn autosave(&mut self, dt: Duration) {
        let period = self.config.world.autosave_seconds;
        if self.save.is_none() || period <= 0.0 {
            return;
        }
        self.since_autosave += dt;
        if self.since_autosave.as_secs_f32() >= period && self.physics.stats().bodies == 0 {
            self.save_world(false);
        }
    }

    /// Writes the modified chunks and the header. `final_save` (on exit) first puts
    /// flying rigid bodies back into the grid where they are.
    fn save_world(&mut self, final_save: bool) {
        self.since_autosave = Duration::ZERO;
        if self.save.is_none() {
            return;
        }
        if final_save {
            self.physics
                .settle_all(&mut self.world.world, &mut self.sim);
        }
        let start = Instant::now();
        let result = self.world.save_chunks().and_then(|(chunks, bytes)| {
            let header = SaveHeader {
                version: SAVE_VERSION,
                seed: self.config.sim.seed,
                world: self.config.world.clone(),
                tick: self.sim.tick(),
                player: PlayerState {
                    feet: self.player.feet.to_array(),
                    yaw: self.camera.yaw,
                    pitch: self.camera.pitch,
                    walking: self.player.walking,
                    health: self.vitals.as_ref().map(|v| v.health),
                    hunger: self.vitals.as_ref().map(|v| v.hunger),
                },
                hotbar: Vec::new(),
                selected_slot: self.inventory.selected,
                survival: Some(self.inventory.survival),
                items: self.inventory.to_saved(&self.registry),
                drops: self.drops.to_saved(&self.registry),
                day_time: self.day.as_ref().map(|d| d.time),
            };
            let slot = self
                .save
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("no save slot"))?;
            slot.write_header(&header)?;
            Ok((chunks, bytes, slot.store.len(), slot.dir().to_owned()))
        });
        match result {
            Ok((chunks, bytes, total, dir)) => {
                tracing::info!(
                    "saved {chunks} chunks ({:.1} KiB, {total} in the save) to {} in {:.1} ms",
                    bytes as f64 / 1024.0,
                    dir.display(),
                    start.elapsed().as_secs_f64() * 1000.0
                );
                self.last_save = Some((Instant::now(), chunks));
            }
            Err(e) => tracing::error!("saving failed: {e:#}"),
        }
    }

    /// Moves the camera and the player a few metres above world column `(x, z)`.
    pub fn spawn_at(&mut self, x: i64, z: i64) {
        self.camera.position = self.world.spawn_point(x, z);
        self.player.set_eye_position(self.camera.position);
    }

    /// Day and night for one frame (ADR 019): time passes, and the night creatures
    /// appear, move, attack and die (dropping their dust).
    fn night_frame(&mut self, dt: f32) {
        self.attack_timer -= dt;
        let Some(day) = self.day.as_mut() else {
            return;
        };
        day.advance(dt);
        let (night, daylight) = (day.is_night(), day.daylight());
        if night != self.was_night {
            self.was_night = night;
            if night && self.enemies.is_some() {
                self.notice = Some(("night falls: shades come out in the dark".to_owned(), 5.0));
            }
        }
        let Some(enemies) = self.enemies.as_mut() else {
            return;
        };
        let out = enemies.update(dt, &self.world.world, self.player.bounds(), night, daylight);
        for at in out.deaths {
            if let Some(dust) = self.dust {
                self.drops.spawn(dust, self.config.enemies.dust, at);
            }
            self.particles.puff(at, [0.12, 0.05, 0.2, 0.9], 14, 60.0);
            self.particles.puff(at, [1.3, 1.7, 2.0, 0.9], 6, 80.0);
        }
        for at in out.smoke {
            self.particles.puff(at, [0.35, 0.33, 0.32, 0.6], 3, 20.0);
        }
        if out.damage > 0.0 && self.player.walking {
            self.attacked += out.damage;
            self.player.knock(out.knock);
        }
    }

    /// Left click on a night creature within reach (and before any wall): hits it
    /// with the selected tool, which wears a little. Returns whether the click was
    /// an attack (then it does not break anything).
    fn try_attack(&mut self) -> bool {
        if !self.player.walking {
            return false;
        }
        let Some(enemies) = self.enemies.as_mut() else {
            return false;
        };
        let dir = self.camera.forward().as_dvec3();
        let Some((i, t)) = enemies.hit_ray(self.camera.position, dir, self.config.survival.reach)
        else {
            return false;
        };
        if self.editor.target().is_some_and(|h| h.distance < t) {
            return false;
        }
        if self.attack_timer > 0.0 {
            return true;
        }
        self.attack_timer = ATTACK_COOLDOWN;
        let ec = &self.config.enemies;
        let damage = match self.inventory.current_tool() {
            Some(t) if t.kind != mv_materials::Tool::Bucket => {
                let base = match t.tier {
                    inventory::Tier::Wood => ec.wood_damage,
                    inventory::Tier::Stone => ec.stone_damage,
                };
                if t.kind == mv_materials::Tool::Axe {
                    base * ec.axe_bonus
                } else {
                    base
                }
            }
            _ => ec.hand_damage,
        };
        enemies.strike(i, damage, dir);
        if let Some(broken) = self.inventory.wear(ec.hit_wear) {
            self.notice = Some((format!("your {} broke", broken.name()), 3.0));
        }
        true
    }

    /// Survival upkeep for one frame (ADR 018): eating while the right button is
    /// held with food selected, health, hunger and breath, and death.
    fn survival_frame(&mut self, dt: f32) {
        if let Some((_, left)) = self.notice.as_mut() {
            *left -= dt;
            if *left <= 0.0 {
                self.notice = None;
            }
        }
        let Some(v) = self.vitals.as_mut() else {
            return;
        };
        let landed = self.player.landed.take();
        if !self.player.walking {
            return;
        }
        // Eating: a bite every `eat_interval` while hungry.
        let food = self
            .inventory
            .current_material()
            .and_then(|m| self.food.get(m.index()).copied())
            .unwrap_or(0.0);
        if self.eating && food > 0.0 {
            self.eat_timer += dt;
            if self.eat_timer >= self.config.survival.eat_interval {
                self.eat_timer = 0.0;
                if v.eat(food) {
                    self.inventory.take(1);
                }
            }
        } else {
            self.eat_timer = self.config.survival.eat_interval;
        }
        let contact = &self.contact;
        let exposure = crate::vitals::Exposure {
            contact: self.player.max_touching(&self.world.world, |m| {
                contact.get(m.index()).copied().unwrap_or(0.0)
            }),
            submerged: self.player.head_in_liquid(&self.world.world),
            landed,
            attacked: std::mem::take(&mut self.attacked),
        };
        if let Some(cause) = v.update(dt, exposure) {
            self.die(cause);
        }
    }

    /// The player died: what it carried (but its tools) falls where it was, and it
    /// comes back at the world spawn with full health.
    fn die(&mut self, cause: &str) {
        let at = self.player.feet + glam::DVec3::Y * 8.0;
        for slot in self.inventory.slots.iter_mut() {
            if let Some(inventory::Item::Material(m, n)) = *slot {
                self.drops.spawn(m, n, at);
                *slot = None;
            }
        }
        if let Some(v) = self.vitals.as_mut() {
            v.restore();
        }
        self.camera.position = self.world.spawn_point(0, 0);
        self.player.set_eye_position(self.camera.position);
        self.editor.set_held(None);
        self.notice = Some((
            format!("you died ({cause}) — your things are where you fell"),
            6.0,
        ));
        tracing::info!("player died: {cause}");
    }

    /// Sets the time of day (0..1), if time passes in this session.
    pub fn set_time_of_day(&mut self, t: f32) {
        match self.day.as_mut() {
            Some(day) => {
                day.set_time_of_day(t);
                self.was_night = day.is_night();
            }
            None => tracing::warn!("--time: the day and night cycle is off in this session"),
        }
    }

    /// Opens a UI screen at start: `wheel` (pointing at slot 3) or `inventory`.
    pub fn preview_ui(&mut self, which: &str) {
        match which {
            "wheel" => {
                self.wheel.open();
                self.wheel.add_motion(glam::Vec2::new(60.0, 0.0));
            }
            "inventory" => self.toggle_inventory(),
            other => tracing::warn!("unknown --ui={other} (wheel, inventory)"),
        }
    }

    /// Opens or closes the inventory screen. Opening frees the mouse (to drag
    /// items); closing captures it again if it was captured before.
    fn toggle_inventory(&mut self) {
        self.wheel.cancel();
        self.inventory_screen.toggle();
        if self.inventory_screen.open {
            self.regrab_after_inventory = self.cursor_grabbed;
            self.input.release_all();
            self.set_cursor_grab(false);
        } else if self.regrab_after_inventory {
            self.set_cursor_grab(true);
        }
    }

    /// Starts with lighting preset `index` (0 full, 1 full + global illumination, 2
    /// shadows only, 3 off).
    pub fn set_lighting_preset(&mut self, index: usize) {
        self.lighting_preset = index.min(LIGHTING_PRESETS.len() - 1);
    }

    /// Lighting settings of the current preset (F6).
    fn lighting(&self) -> mv_render::Lighting {
        let rc = &self.config.render;
        // Global illumination is an opt-in preset (ADR 016: +3–4 ms per frame).
        let (shadows, ao, gi) = match self.lighting_preset {
            0 => (rc.shadow_distance, rc.ao_strength, 0.0),
            1 => (rc.shadow_distance, rc.ao_strength, rc.gi_distance),
            2 => (rc.shadow_distance, 0.0, 0.0),
            _ => (0.0, 0.0, 0.0),
        };
        mv_render::Lighting {
            sun_dir: glam::Vec3::from_array(rc.sun_direction),
            shadow_distance: shadows,
            ao_strength: ao,
            smooth_normals: rc.smooth_normals,
            color_noise: rc.color_noise,
            gi_distance: gi,
        }
    }

    fn fail(&mut self, event_loop: &ActiveEventLoop, error: anyhow::Error) {
        tracing::error!("{error:#}");
        self.fatal = Some(error);
        event_loop.exit();
    }

    fn set_cursor_grab(&mut self, grab: bool) {
        let Some(running) = &self.running else {
            return;
        };
        let window = &running.window;
        if grab {
            // Locked is not supported everywhere (e.g. Windows); fall back to Confined.
            let result = window
                .set_cursor_grab(CursorGrabMode::Locked)
                .or_else(|_| window.set_cursor_grab(CursorGrabMode::Confined));
            if let Err(e) = result {
                tracing::warn!("could not grab the cursor: {e}");
                return;
            }
        } else {
            if let Err(e) = window.set_cursor_grab(CursorGrabMode::None) {
                tracing::warn!("could not release the cursor: {e}");
            }
            self.editor.set_held(None);
        }
        window.set_cursor_visible(!grab);
        self.cursor_grabbed = grab;
        self.input.take_mouse_delta();
    }

    /// Reloads materials and reactions after their RON files changed. Invalid files
    /// or renumbered materials are rejected and the current tables kept.
    fn reload_materials(&mut self) {
        let registry = match MaterialRegistry::load_dir(&self.assets.join("materials")) {
            Ok(r) => r,
            Err(e) => {
                tracing::error!("hot reload rejected: {e}");
                return;
            }
        };
        if let Err(name) = registry.keeps_ids_of(&self.registry) {
            tracing::error!(
                "hot reload rejected: material \"{name}\" was removed or moved (materials may only be appended or edited)"
            );
            return;
        }
        let reactions = match ReactionSet::load_dir(&self.assets.join("reactions"), &registry) {
            Ok(r) => r,
            Err(e) => {
                tracing::error!("hot reload rejected: {e}");
                return;
            }
        };
        self.sim
            .set_materials(&registry, &reactions, &self.world.world);
        self.editor.set_materials(&registry);
        self.inventory.set_materials(&registry);
        self.player.set_materials(&registry);
        if let Some(e) = self.enemies.as_mut() {
            e.set_materials(&registry);
        }
        self.dust = registry.id("shadow_dust");
        if let Some(r) = self.running.as_mut() {
            r.renderer
                .set_materials(&game_world::gpu_materials(&registry));
            self.particles
                .set_materials(&game_world::gpu_materials(&registry));
            self.drops
                .set_materials(&registry, &game_world::gpu_materials(&registry));
        }
        tracing::info!(
            "hot reload: {} materials, {} reactions",
            registry.len(),
            reactions.len()
        );
        self.registry = registry;
    }

    fn redraw(&mut self) {
        let (dt, fps) = self.frame_timer.tick();
        self.stats.timings.frame.add(dt.as_secs_f64() * 1000.0);
        if self.hot_reload.as_mut().is_some_and(|h| h.poll(dt)) {
            self.reload_materials();
        }

        let t = Instant::now();
        let ticks = self.timestep.advance(dt);
        for _ in 0..ticks {
            let tick_start = Instant::now();
            self.sim.step(&mut self.world.world);
            self.physics.step(&mut self.world.world, &mut self.sim);
            if let Some(b) = self.bench_drop.as_mut() {
                b.record_tick(
                    tick_start.elapsed(),
                    &self.sim.stats(),
                    self.physics.stats().step_ms,
                );
            }
        }
        // Spray and foam where falling liquid landed (visual only).
        let splashes = self.sim.take_splashes();
        self.particles.spawn(&splashes);
        self.particles.update(dt.as_secs_f32(), &self.world.world);
        let ready = self.world.is_idle();
        let (mut spawn, mut finished) = (None, false);
        if let Some(b) = self.bench_drop.as_mut() {
            if b.should_drop(ready) {
                spawn = Some(b.scenario);
            } else {
                finished = b.advance(dt);
            }
        }
        if let Some(scenario) = spawn {
            let ground = self.ground_below_camera();
            // Look at the scene from the side and a bit above.
            let view = match scenario {
                drop_test::Scenario::ForestFire | drop_test::Scenario::TowerCollapse => {
                    Some(glam::DVec3::new(-110.0, 90.0, -110.0))
                }
                drop_test::Scenario::LavaOnIce => Some(glam::DVec3::new(-45.0, 38.0, -45.0)),
                drop_test::Scenario::SandAndWater => None,
            };
            if let Some(offset) = view {
                self.camera.position = ground.0.as_dvec3() + offset;
                self.camera.yaw = -3.0 * std::f32::consts::FRAC_PI_4; // towards +x, +z
                self.camera.pitch = -0.4;
            }
            self.spawn_scenario(ground, scenario);
        }
        if finished && let Some(b) = self.bench_drop.take() {
            tracing::info!("{}", b.report());
            tracing::info!("{}", b.breakdown());
            self.exit_requested = true;
        }
        if ticks > 0 {
            self.stats
                .timings
                .sim
                .add(t.elapsed().as_secs_f64() * 1000.0 / f64::from(ticks));
        }

        if let Some(bench) = self.bench.as_mut() {
            let ready = self.world.is_idle();
            let world = &self.world;
            let ground = |x: i64, z: i64| world.surface_height(x, z);
            if bench.step(&mut self.camera, dt, ready, &self.stats.sync, &ground) {
                let w = self.world.world.stats();
                let g = &self.stats.gpu;
                tracing::info!(
                    "{}; world: {} chunks ({} uniform), {} dense bricks, {:.0} MiB CPU; GPU: {:.0} MiB bricks, {} chunk slots",
                    bench.report(),
                    w.chunks,
                    w.uniform_chunks,
                    w.dense_bricks,
                    w.heap_bytes as f64 / (1024.0 * 1024.0),
                    g.brick_bytes() as f64 / (1024.0 * 1024.0),
                    g.chunk_slots_in_use
                );
                self.bench = None;
                self.exit_requested = true;
            }
        } else if self.inventory_screen.open {
            // The mouse is free for the inventory; the view and the player stay.
            self.input.take_mouse_delta();
        } else if self.player.walking {
            if self.wheel.open {
                // The mouse aims the wheel instead of turning the view.
                let delta = self.input.take_mouse_delta();
                self.wheel.add_motion(delta);
            }
            self.fly
                .look(&mut self.camera, &mut self.input, self.cursor_grabbed);
            self.player.walk(
                &self.world.world,
                &self.input,
                &self.camera,
                dt.as_secs_f32(),
            );
            self.camera.position = self.player.eye_position();
        } else {
            if self.wheel.open {
                let delta = self.input.take_mouse_delta();
                self.wheel.add_motion(delta);
            }
            self.fly.update(
                &mut self.camera,
                &mut self.input,
                dt.as_secs_f32(),
                self.cursor_grabbed,
            );
            self.player.set_eye_position(self.camera.position);
        }

        let t = Instant::now();
        let editing = !self.wheel.open && !self.inventory_screen.open;
        if !editing {
            self.editor.set_held(None);
        }
        let out = self
            .editor
            .update(&mut self.world.world, &self.camera, dt, &mut self.inventory);
        if let Some(edit) = out.edit {
            self.sim
                .edited(&self.world.world, edit.min, edit.max, edit.placed);
            if edit.placed.is_some() && self.player.walking {
                // Do not bury the player in what they just placed.
                self.player.unstick(&self.world.world);
            }
        }
        // What breaking kept falls as items; the player picks them up (survival).
        for (m, count, at) in out.drops {
            self.drops.spawn(m, count, at);
        }
        let collector = self
            .inventory
            .survival
            .then(|| self.camera.position - glam::DVec3::Y * 10.0);
        self.drops.update(
            dt.as_secs_f32(),
            &self.world.world,
            collector,
            &mut self.inventory,
        );
        self.night_frame(dt.as_secs_f32());
        self.survival_frame(dt.as_secs_f32());
        self.stats
            .timings
            .editor
            .add(t.elapsed().as_secs_f64() * 1000.0);

        let Some(running) = self.running.as_mut() else {
            return;
        };

        let t = Instant::now();
        self.stats.sync = self
            .world
            .update(self.camera.position, &mut running.renderer);
        // Chunks that came back from disk or memory: base temperatures, wake up.
        for pos in self.world.take_restored() {
            self.sim.chunk_restored(&self.world.world, pos);
        }
        self.autosave(dt);
        let Some(running) = self.running.as_mut() else {
            return;
        };
        self.stats
            .timings
            .world
            .add(t.elapsed().as_secs_f64() * 1000.0);
        self.stats.gpu = running.renderer.volume_stats();
        let now = Instant::now();
        if self
            .stats
            .world_refreshed
            .is_none_or(|t| now - t >= WORLD_STATS_PERIOD)
        {
            self.stats.world = self.world.world.stats();
            self.stats.world_refreshed = Some(now);
        }

        let sim_stats = self.sim.stats();
        let mut actions = overlay::OverlayActions::default();
        let gui_frame = {
            let data = OverlayData {
                fps: self.frame_timer.fps(),
                worst_frame_ms: self.frame_timer.worst_frame_ms(),
                timings: &self.stats.timings,
                tick: self.sim.tick(),
                sim: &sim_stats,
                walking: self.player.walking,
                save_status: self.save.as_ref().map(|s| {
                    let ago = self.last_save.map_or_else(
                        || "not saved yet".to_owned(),
                        |(t, n)| format!("saved {n} chunks {:.0} s ago", t.elapsed().as_secs_f32()),
                    );
                    format!("{} ({} chunks on disk), {ago}", s.name, s.store.len())
                }),
                physics: &self.physics.stats(),
                sim_active: self.sim.active_chunks(),
                sim_paused: self.sim.is_paused(),
                heat_view: running.renderer.heat_view(),
                target_temperature: self
                    .editor
                    .target()
                    .map(|hit| self.sim.temperature_at(hit.voxel)),
                camera: self.camera.position,
                sync: &self.stats.sync,
                world: &self.stats.world,
                gpu: &self.stats.gpu,
                registry: &self.registry,
                cursor_grabbed: self.cursor_grabbed,
                day: self
                    .day
                    .as_ref()
                    .map(|d| (d.day(), d.time_of_day(), d.running)),
                enemies: self.enemies.as_ref().map(crate::enemies::Enemies::len),
            };
            let status = self
                .notice
                .as_ref()
                .map(|n| n.0.clone())
                .or_else(|| self.editor.status().map(str::to_owned));
            let vitals = self.vitals.clone();
            let recipes = &self.recipes;
            let editor = &mut self.editor;
            let (show_overlay, grabbed) = (self.show_overlay, self.cursor_grabbed);
            let inv = &mut self.inventory;
            let wheel = &self.wheel;
            let screen = &mut self.inventory_screen;
            let mut screen_closed = false;
            let registry = &self.registry;
            let frame = running.gui.run(&running.window, |ctx| {
                if show_overlay {
                    actions = overlay::draw(ctx, &data, editor);
                }
                inventory::hud(ctx, inv, registry);
                if let Some(v) = &vitals {
                    inventory::vitals(ctx, v);
                }
                if wheel.open {
                    inventory::wheel(ctx, inv, wheel, registry);
                } else if screen.open {
                    screen_closed = !inventory::screen(ctx, inv, screen, registry, recipes);
                } else if grabbed {
                    overlay::crosshair(ctx, status.as_deref());
                }
            });
            actions.close_inventory |= screen_closed;
            frame
        };

        self.apply_overlay_actions(actions);
        let Some(running) = self.running.as_mut() else {
            return;
        };

        let bodies: Vec<mv_render::BodyInstance<'_>> = self
            .physics
            .bodies()
            .iter()
            .map(|b| {
                let pose = self.physics.pose(b);
                let s = b.voxels.size;
                mv_render::BodyInstance {
                    id: b.id,
                    size: [s.x as u32, s.y as u32, s.z as u32],
                    voxels: &b.voxels.voxels,
                    position: pose.position,
                    rotation: pose.rotation,
                }
            })
            .collect();
        running.renderer.set_bodies(&bodies);
        running.renderer.set_particles(self.particles.instances());
        // Dropped items, plus the cracks on the voxels being broken (an instance
        // with a negative alpha, ADR 018).
        let mut drawn = self.drops.instances().to_vec();
        let (cracking, progress) = self.editor.cracks();
        drawn.extend(cracking.iter().map(|p| mv_render::DropInstance {
            position: p.as_dvec3() + glam::DVec3::splat(0.5),
            half: 0.51,
            color: [0.0, 0.0, 0.0, -progress.max(0.01)],
        }));
        // The night creatures are cubes of the same pass (ADR 019).
        if let Some(enemies) = self.enemies.as_mut() {
            drawn.extend_from_slice(enemies.instances());
        }
        running
            .renderer
            .set_drops(&drawn, self.clock.elapsed().as_secs_f32());
        if let Some(day) = &self.day {
            running.renderer.set_sky(day.sky());
        }

        if running.renderer.heat_view() {
            running
                .renderer
                .upload_heat(self.sim.ambient_temperature(), self.sim.thermal_fields());
        }

        let t = Instant::now();
        let gui = &mut running.gui;
        running
            .renderer
            .render(&self.camera, self.editor.preview(), |target, encoder| {
                gui.paint(&gui_frame, target, encoder)
            });
        self.stats
            .timings
            .render
            .add(t.elapsed().as_secs_f64() * 1000.0);

        if let Some(fps) = fps {
            let p = self.camera.position;
            let title = format!(
                "{} — {fps:.0} FPS ({:.2} ms, worst {:.1} ms) — {} chunks — pos ({:.0}, {:.0}, {:.0})",
                self.config.window.title,
                self.frame_timer.frame_ms(),
                self.frame_timer.worst_frame_ms(),
                self.world.world.len(),
                p.x,
                p.y,
                p.z
            );
            running.window.set_title(&title);
            tracing::debug!(
                fps = self.frame_timer.fps(),
                tick = self.sim.tick(),
                dropped = self.timestep.dropped_ticks(),
                chunks = self.world.world.len(),
                bricks = self.stats.gpu.bricks_in_use,
                "frame stats"
            );
        }
    }

    fn apply_overlay_actions(&mut self, actions: overlay::OverlayActions) {
        if actions.close_inventory && self.inventory_screen.open {
            self.toggle_inventory();
        }
        if actions.save_now {
            self.save_world(false);
        }
        if actions.toggle_pause {
            self.sim.set_paused(!self.sim.is_paused());
        }
        if let Some(day) = self.day.as_mut() {
            if let Some(t) = actions.set_time_of_day {
                day.set_time_of_day(t);
            }
            if actions.toggle_time {
                day.running = !day.running;
            }
        }
        let scenario = if actions.drop_test {
            Some(drop_test::Scenario::SandAndWater)
        } else if actions.lava_on_ice {
            Some(drop_test::Scenario::LavaOnIce)
        } else if actions.forest_fire {
            Some(drop_test::Scenario::ForestFire)
        } else if actions.tower {
            Some(drop_test::Scenario::TowerCollapse)
        } else {
            None
        };
        if let Some(scenario) = scenario {
            // On the voxel under the crosshair, or below the camera.
            let ground = self
                .editor
                .target()
                .map_or_else(|| self.ground_below_camera(), |hit| hit.voxel);
            self.spawn_scenario(ground, scenario);
        }
    }

    fn ground_below_camera(&self) -> mv_core::WorldPos {
        mv_core::WorldPos(self.camera.position.floor().as_i64vec3() - glam::I64Vec3::Y * 48)
    }

    fn spawn_scenario(&mut self, ground: mv_core::WorldPos, scenario: drop_test::Scenario) {
        for p in drop_test::spawn(&mut self.world.world, &self.registry, ground, scenario) {
            // Air boxes are removals: reported as such, they trigger integrity.
            let placed = (!p.material.is_air()).then_some(p.material);
            self.sim.edited(&self.world.world, p.min, p.max, placed);
        }
    }

    fn on_key(&mut self, event_loop: &ActiveEventLoop, key: KeyCode, state: ElementState) {
        let pressed = state == ElementState::Pressed;
        // While the inventory screen is open only its keys do something.
        if self.inventory_screen.open {
            if pressed {
                match key {
                    KeyCode::Escape | KeyCode::Enter | KeyCode::NumpadEnter => {
                        self.toggle_inventory();
                    }
                    _ => {
                        if let Some(index) = digit_index(key) {
                            self.inventory.select(index);
                        }
                    }
                }
            } else {
                self.input.set_key(key, false);
            }
            return;
        }
        // The selection wheel: open while Tab is held, pick on release.
        if key == KeyCode::Tab && self.bench.is_none() && self.bench_drop.is_none() {
            if pressed {
                self.wheel.open();
                self.editor.set_held(None);
            } else if self.wheel.open
                && let Some(slot) = self.wheel.close()
            {
                self.inventory.select(slot);
            } else {
                self.wheel.cancel();
            }
            return;
        }
        if pressed {
            match key {
                KeyCode::Enter | KeyCode::NumpadEnter
                    if self.bench.is_none() && self.bench_drop.is_none() =>
                {
                    self.toggle_inventory();
                    return;
                }
                KeyCode::Escape if self.wheel.open => {
                    self.wheel.cancel();
                    return;
                }
                KeyCode::Escape => {
                    if self.cursor_grabbed {
                        self.set_cursor_grab(false);
                    } else {
                        event_loop.exit();
                    }
                    return;
                }
                KeyCode::F3 => self.show_overlay = !self.show_overlay,
                KeyCode::KeyP => self.sim.set_paused(!self.sim.is_paused()),
                KeyCode::KeyV => self.editor.toggle_shape(),
                KeyCode::F5 => {
                    if let Some(r) = self.running.as_mut() {
                        let on = !r.renderer.heat_view();
                        r.renderer.set_heat_view(on);
                    }
                }
                KeyCode::KeyF if self.bench.is_none() && self.bench_drop.is_none() => {
                    self.player.toggle_walking(&self.world.world);
                    if self.player.walking {
                        self.camera.position = self.player.eye_position();
                    }
                    tracing::info!(
                        "{}",
                        if self.player.walking {
                            "walking"
                        } else {
                            "flying"
                        }
                    );
                }
                KeyCode::F6 => {
                    self.lighting_preset = (self.lighting_preset + 1) % LIGHTING_PRESETS.len();
                    let lighting = self.lighting();
                    tracing::info!(
                        "lighting: {} (shadows {} voxels, AO {}, GI {} voxels)",
                        LIGHTING_PRESETS[self.lighting_preset],
                        lighting.shadow_distance,
                        lighting.ao_strength,
                        lighting.gi_distance
                    );
                    if let Some(r) = self.running.as_mut() {
                        r.renderer.set_lighting(lighting);
                    }
                }
                _ => {
                    if let Some(index) = digit_index(key) {
                        self.inventory.select(index);
                        self.wheel.cancel();
                    }
                }
            }
        }
        self.input.set_key(key, pressed);
    }

    fn on_mouse_button(&mut self, button: MouseButton, state: ElementState) {
        let pressed = state == ElementState::Pressed;
        if self.inventory_screen.open {
            // The mouse belongs to the inventory (egui) until it closes.
            return;
        }
        if self.wheel.open {
            if pressed && button == MouseButton::Left {
                if let Some(slot) = self.wheel.close() {
                    self.inventory.select(slot);
                } else {
                    self.wheel.cancel();
                }
            }
            return;
        }
        if !self.cursor_grabbed {
            if pressed && button == MouseButton::Left {
                self.set_cursor_grab(true);
            }
            return;
        }
        let action = match button {
            MouseButton::Left => BrushAction::Remove,
            MouseButton::Right => BrushAction::Place,
            _ => return,
        };
        if action == BrushAction::Place {
            // With food selected the right button eats (survival_frame).
            self.eating = pressed;
        }
        if pressed && action == BrushAction::Remove && self.try_attack() {
            return;
        }
        if pressed {
            self.editor.set_held(Some(action));
        } else {
            self.editor.set_held(None);
        }
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.running.is_some() {
            return;
        }
        match self.create_running(event_loop) {
            Ok(running) => {
                self.running = Some(running);
                self.frame_timer.reset();
            }
            Err(error) => self.fail(event_loop, error),
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        // The UI gets every event first; while the mouse is free it may claim them.
        let ui_consumed = match self.running.as_mut() {
            Some(r) => {
                let consumed = r.gui.on_window_event(&r.window, &event);
                !self.cursor_grabbed && (consumed || r.gui.wants_pointer())
            }
            None => false,
        };

        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::KeyboardInput {
                event:
                    KeyEvent {
                        physical_key: PhysicalKey::Code(key),
                        state,
                        repeat: false,
                        ..
                    },
                ..
            } => {
                // Releases always go through so no key stays stuck, and the
                // inventory keys work even when the UI has the keyboard focus.
                let inventory_key = matches!(
                    key,
                    KeyCode::Tab | KeyCode::Enter | KeyCode::NumpadEnter | KeyCode::Escape
                );
                if !ui_consumed || state == ElementState::Released || inventory_key {
                    self.on_key(event_loop, key, state);
                }
            }
            WindowEvent::MouseInput { state, button, .. } => {
                if !ui_consumed || state == ElementState::Released {
                    self.on_mouse_button(button, state);
                }
            }
            WindowEvent::MouseWheel { delta, .. } if self.cursor_grabbed => {
                let steps = match delta {
                    MouseScrollDelta::LineDelta(_, y) => y,
                    MouseScrollDelta::PixelDelta(p) => p.y as f32 / 40.0,
                };
                self.editor.adjust_radius(steps);
            }
            WindowEvent::Focused(false) => {
                self.input.release_all();
                self.set_cursor_grab(false);
            }
            WindowEvent::Resized(size) => {
                if let Some(running) = self.running.as_mut() {
                    running.renderer.resize(to_surface_size(size));
                }
            }
            WindowEvent::RedrawRequested => self.redraw(),
            _ => {}
        }
    }

    fn device_event(&mut self, _: &ActiveEventLoop, _: DeviceId, event: DeviceEvent) {
        if let DeviceEvent::MouseMotion { delta: (dx, dy) } = event
            && self.cursor_grabbed
        {
            self.input.add_mouse_motion(dx, dy);
        }
    }

    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        // Leaving the game (window closed, Esc, end of a benchmark) saves the world.
        self.save_world(true);
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if self.exit_requested {
            event_loop.exit();
            return;
        }
        if let Some(running) = &self.running {
            running.window.request_redraw();
        }
    }
}

/// `1`..`9` → `0`..`8`.
fn digit_index(key: KeyCode) -> Option<usize> {
    const DIGITS: [KeyCode; 9] = [
        KeyCode::Digit1,
        KeyCode::Digit2,
        KeyCode::Digit3,
        KeyCode::Digit4,
        KeyCode::Digit5,
        KeyCode::Digit6,
        KeyCode::Digit7,
        KeyCode::Digit8,
        KeyCode::Digit9,
    ];
    DIGITS.iter().position(|&k| k == key)
}

fn to_surface_size(size: PhysicalSize<u32>) -> SurfaceSize {
    SurfaceSize::new(size.width, size.height)
}
