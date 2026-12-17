//! Day and night (ADR 019).
//!
//! The time of day turns the sun around the world, east to west with a slight
//! tilt, and sets the colours of the sky: blue by day, orange around sunrise and
//! sunset, dark blue with stars at night. At night the moon, opposite the sun,
//! casts the shadows with a faint blue light. The time is saved with the world.

use glam::Vec3;
use mv_core::config::DayConfig;
use mv_render::Sky;

const DAY_ZENITH: Vec3 = Vec3::new(0.18, 0.36, 0.72);
const DAY_HORIZON: Vec3 = Vec3::new(0.62, 0.74, 0.88);
const DUSK_ZENITH: Vec3 = Vec3::new(0.22, 0.24, 0.45);
const DUSK_HORIZON: Vec3 = Vec3::new(0.95, 0.5, 0.25);
const NIGHT_ZENITH: Vec3 = Vec3::new(0.008, 0.012, 0.035);
const NIGHT_HORIZON: Vec3 = Vec3::new(0.03, 0.04, 0.08);
const SUN: Vec3 = Vec3::new(1.0, 0.92, 0.78);
const SUN_LOW: Vec3 = Vec3::new(1.0, 0.45, 0.2);
const MOON: Vec3 = Vec3::new(0.14, 0.17, 0.26);
/// Ambient sky light at night, relative to the day.
const NIGHT_AMBIENT: f32 = 0.12;

#[derive(Debug, Clone)]
pub struct DayCycle {
    /// Days since the world began; the fraction is the time of day.
    pub time: f64,
    length: f64,
    /// Whether time passes (the overlay can stop it).
    pub running: bool,
}

fn smoothstep(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

impl DayCycle {
    /// The cycle of a world: `saved` is the time stored with it, if any.
    pub fn new(config: &DayConfig, saved: Option<f64>) -> Self {
        Self {
            time: saved.unwrap_or(f64::from(config.start)),
            length: f64::from(config.length),
            running: true,
        }
    }

    pub fn advance(&mut self, dt: f32) {
        if self.running {
            self.time += f64::from(dt) / self.length;
        }
    }

    /// 0..1: 0 midnight, 0.25 sunrise, 0.5 noon, 0.75 sunset.
    pub fn time_of_day(&self) -> f32 {
        self.time.rem_euclid(1.0) as f32
    }

    pub fn set_time_of_day(&mut self, t: f32) {
        self.time = self.time.floor() + f64::from(t.clamp(0.0, 0.9999));
    }

    /// Day number, from 1.
    pub fn day(&self) -> u64 {
        self.time.max(0.0).floor() as u64 + 1
    }

    /// Direction towards the sun (below the horizon at night).
    pub fn sun_dir(&self) -> Vec3 {
        let angle = (self.time_of_day() - 0.25) * std::f32::consts::TAU;
        Vec3::new(angle.cos(), angle.sin(), 0.35).normalize()
    }

    /// 1 by day, 0 at night, smooth around sunrise and sunset.
    pub fn daylight(&self) -> f32 {
        smoothstep(-0.05, 0.12, self.sun_dir().y)
    }

    /// Whether it is dark enough for the night creatures.
    pub fn is_night(&self) -> bool {
        self.sun_dir().y < -0.05
    }

    /// The sky and the light of this moment.
    pub fn sky(&self) -> Sky {
        let sun = self.sun_dir();
        let e = sun.y;
        let day = self.daylight();
        let dusk = 1.0 - smoothstep(0.0, 0.3, e.abs());
        let zenith = NIGHT_ZENITH
            .lerp(DAY_ZENITH, day)
            .lerp(DUSK_ZENITH, dusk * 0.5);
        let horizon = NIGHT_HORIZON
            .lerp(DAY_HORIZON, day)
            .lerp(DUSK_HORIZON, dusk * 0.6 * smoothstep(-0.15, 0.0, e));
        // The sun fades out at the horizon and the moon fades in below it, so the
        // light changes direction while it is dark.
        let (light_dir, light_color, is_sun) = if e >= 0.0 {
            let color = SUN_LOW.lerp(SUN, smoothstep(0.0, 0.35, e)) * smoothstep(0.0, 0.08, e);
            (sun, color, true)
        } else {
            (-sun, MOON * smoothstep(0.0, 0.08, -e), false)
        };
        Sky {
            light_dir,
            light_color,
            sun: is_sun,
            zenith,
            horizon,
            ambient: NIGHT_AMBIENT + (1.0 - NIGHT_AMBIENT) * day,
            night: 1.0 - smoothstep(-0.2, 0.0, e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(t: f32) -> DayCycle {
        let mut c = DayCycle::new(&DayConfig::default(), Some(0.0));
        c.set_time_of_day(t);
        c
    }

    #[test]
    fn the_sun_rises_peaks_and_sets() {
        let noon = at(0.5);
        assert!(noon.sun_dir().y > 0.9 && !noon.is_night());
        let sky = noon.sky();
        assert!(sky.sun && sky.ambient > 0.99 && sky.night == 0.0);
        let midnight = at(0.0).sky();
        assert!(!midnight.sun, "the moon lights the night");
        assert!(midnight.light_dir.y > 0.9, "high in the sky");
        assert!(midnight.light_color.x < 0.2 && midnight.ambient < 0.2);
        assert_eq!(midnight.night, 1.0);
        assert!(at(0.0).is_night() && !at(0.3).is_night() && at(0.8).is_night());
        // Sunset is orange near the horizon.
        let dusk = at(0.74).sky();
        assert!(dusk.horizon.x > dusk.horizon.z);
    }

    #[test]
    fn the_light_changes_smoothly_through_the_day() {
        let mut prev = at(0.0).sky();
        for i in 1..=8000 {
            let sky = at(i as f32 / 8000.0).sky();
            let jump = (sky.light_color - prev.light_color).length()
                + (sky.zenith - prev.zenith).length()
                + (sky.horizon - prev.horizon).length()
                + (sky.ambient - prev.ambient).abs();
            assert!(jump < 0.04, "a jump of {jump} at {i}");
            prev = sky;
        }
    }

    #[test]
    fn time_passes_and_counts_days() {
        let mut c = DayCycle::new(
            &DayConfig {
                length: 100.0,
                ..DayConfig::default()
            },
            None,
        );
        assert_eq!(c.day(), 1);
        c.advance(80.0);
        assert_eq!(c.day(), 2, "started at 0.3, now 1.1");
        assert!((c.time_of_day() - 0.1).abs() < 1e-4);
        c.running = false;
        c.advance(50.0);
        assert!((c.time_of_day() - 0.1).abs() < 1e-4);
    }
}
