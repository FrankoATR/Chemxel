//! Chemxel entry point.

mod app;
mod bench_drop;
mod bench_fly;
mod crafting;
mod daynight;
mod drop_test;
mod drops;
mod editor;
mod enemies;
mod fly_camera;
mod frame_timer;
mod game_world;
mod gui;
mod hot_reload;
mod input;
mod inventory;
mod logging;
mod mining;
mod overlay;
mod particles;
mod player;
mod save;
mod vitals;

use std::path::Path;

use anyhow::Context as _;
use mv_materials::{MaterialRegistry, ReactionSet};
use winit::event_loop::{ControlFlow, EventLoop};

fn main() -> anyhow::Result<()> {
    logging::init();
    let result = run();
    if let Err(e) = &result {
        // Opened by double-click, the console closes with the process: leave the
        // reason in a file next to the executable.
        let message = format!(
            "Chemxel could not start or stopped with an error:

{e:#}
"
        );
        if let Some(dir) = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_owned))
        {
            let path = dir.join("chemxel-error.log");
            if std::fs::write(&path, &message).is_ok() {
                eprintln!("(written to {})", path.display());
            }
        }
    }
    result
}

fn run() -> anyhow::Result<()> {
    let assets = mv_core::paths::assets_dir().context(
        "assets directory not found (run from the repository root or set CHEMXEL_ASSETS_DIR)",
    )?;
    tracing::info!("assets directory: {}", assets.display());
    let mut config = mv_core::Config::load(Some(&assets)).context("loading configuration")?;
    let registry =
        MaterialRegistry::load_dir(&assets.join("materials")).context("loading materials")?;
    let reactions =
        ReactionSet::load_dir(&assets.join("reactions"), &registry).context("loading reactions")?;
    // Debug builds reload the RON files when they change; release builds on request.
    let hot_reload = (cfg!(debug_assertions) || std::env::args().any(|a| a == "--hot-reload"))
        .then(|| {
            tracing::info!("hot reload of materials and reactions enabled");
            hot_reload::HotReload::new(vec![assets.join("materials"), assets.join("reactions")])
        });

    let secs = std::time::Duration::from_secs_f64;
    let bench_drop = seconds_arg("--bench-drop")
        .map(|s| bench_drop::BenchDrop::new(drop_test::Scenario::SandAndWater, secs(s)))
        .or_else(|| {
            seconds_arg("--bench-heat")
                .map(|s| bench_drop::BenchDrop::new(drop_test::Scenario::LavaOnIce, secs(s)))
        })
        .or_else(|| {
            seconds_arg("--bench-fire")
                .map(|s| bench_drop::BenchDrop::new(drop_test::Scenario::ForestFire, secs(s)))
        })
        .or_else(|| {
            seconds_arg("--bench-tower")
                .map(|s| bench_drop::BenchDrop::new(drop_test::Scenario::TowerCollapse, secs(s)))
        });
    // `--lighting=full|gi|shadows|off` starts with that preset (handy for
    // --bench-fly).
    let lighting_preset = std::env::args()
        .find_map(|a| a.strip_prefix("--lighting=").map(str::to_owned))
        .map_or(0, |p| match p.as_str() {
            "gi" => 1,
            "shadows" => 2,
            "off" => 3,
            _ => 0,
        });
    let bench = seconds_arg("--bench-fly").map(|seconds| {
        let c = &config.controls;
        let speed = c.fly_speed * c.fast_multiplier * mv_core::consts::VOXELS_PER_BLOCK as f32;
        bench_fly::BenchFly::new(
            f64::from(speed),
            std::time::Duration::from_secs_f64(seconds),
        )
    });

    // Saving: `--world=NAME` picks the save (default "default"), `--no-save` turns it
    // off. Benchmarks do not save unless a world is named explicitly.
    let named_world = std::env::args().find_map(|a| a.strip_prefix("--world=").map(str::to_owned));
    let benchmark = bench.is_some() || bench_drop.is_some();
    let saving =
        !std::env::args().any(|a| a == "--no-save") && (!benchmark || named_world.is_some());
    let save = if saving {
        let name = named_world.unwrap_or_else(|| "default".to_owned());
        let slot = save::SaveSlot::open(&mv_core::paths::saves_dir(&assets), &name, &registry)?;
        let header = slot.load_header()?;
        if let Some(h) = &header {
            // The saved chunks were made with this terrain: keep it.
            if h.seed != config.sim.seed || h.world != config.world {
                tracing::info!("world \"{name}\": using its saved seed and terrain settings");
            }
            config.sim.seed = h.seed;
            config.world = h.world.clone();
            // The world keeps its mode; saves from before survival are creative.
            config.survival.enabled = h.survival.unwrap_or(false);
        }
        tracing::info!(
            "world \"{name}\" in {} ({} saved chunks)",
            slot.dir().display(),
            slot.store.len()
        );
        Some((slot, header))
    } else {
        tracing::info!("not saving this session");
        None
    };
    // `--creative` plays this session in creative (unlimited materials, long reach).
    if std::env::args().any(|a| a == "--creative") || benchmark {
        config.survival.enabled = false;
    }
    // Benchmarks measure under the fixed sun of `render.sun_direction`.
    if benchmark {
        config.day.enabled = false;
    }
    tracing::info!(
        "mode: {}",
        if config.survival.enabled {
            "survival"
        } else {
            "creative"
        }
    );
    let mut world = game_world::GameWorld::new(&config, &registry)?;
    if let Some((slot, _)) = &save {
        world.set_store(std::sync::Arc::clone(&slot.store));
    }

    let event_loop = EventLoop::new().context("creating the event loop")?;
    // Games redraw continuously; the frame rate is limited by vsync (if enabled).
    event_loop.set_control_flow(ControlFlow::Poll);

    let materials = app::Materials {
        registry,
        reactions,
        assets,
        hot_reload,
    };
    let mut app = app::App::new(config, materials, world, bench, bench_drop, save);
    app.set_lighting_preset(lighting_preset);
    // `--spawn=X,Z` starts above that world column (microvoxels), e.g. to look at a
    // place of a new world.
    if let Some(spawn) =
        std::env::args().find_map(|a| a.strip_prefix("--spawn=").map(str::to_owned))
    {
        match spawn
            .split_once(',')
            .map(|(x, z)| (x.trim().parse(), z.trim().parse()))
        {
            Some((Ok(x), Ok(z))) => app.spawn_at(x, z),
            _ => tracing::warn!("--spawn={spawn}: expected X,Z in microvoxels"),
        }
    }
    // `--time=T` sets the time of day (0 midnight, 0.25 sunrise, 0.5 noon, 0.75
    // sunset).
    if let Some(time) = std::env::args().find_map(|a| a.strip_prefix("--time=").map(str::to_owned))
    {
        match time.parse::<f32>() {
            Ok(t) if (0.0..=1.0).contains(&t) => app.set_time_of_day(t),
            _ => tracing::warn!("--time={time}: expected a number in 0..=1"),
        }
    }
    // `--ui=wheel|inventory` opens that screen at start (for screenshots and tests).
    if let Some(ui) = std::env::args().find_map(|a| a.strip_prefix("--ui=").map(str::to_owned)) {
        app.preview_ui(&ui);
    }
    event_loop
        .run_app(&mut app)
        .context("running the event loop")?;
    app.into_result()
}

/// `--NAME[=SECONDS]` (default 20 s).
fn seconds_arg(name: &str) -> Option<f64> {
    std::env::args().find_map(|arg| {
        let rest = arg.strip_prefix(name)?;
        match rest.strip_prefix('=') {
            Some(secs) => secs.parse().ok(),
            None if rest.is_empty() => Some(20.0),
            None => None,
        }
    })
}
