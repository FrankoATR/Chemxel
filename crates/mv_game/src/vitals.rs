//! Health, hunger and breath (survival, ADR 018).
//!
//! * **Hunger** empties in `hunger_time` seconds; at zero the player starves
//!   (1 health per second). With a full stomach (over 70) health regenerates, which
//!   costs extra hunger. Eating food (apples) fills it.
//! * **Damage:** touching materials with `contact_damage` (lava, fire, acid),
//!   landing faster than `fall_safe_speed`, and drowning once the breath runs out
//!   with the head under a liquid.
//! * At zero health the player dies: the app drops the inventory and respawns.

use mv_core::config::SurvivalConfig;

/// Regeneration and starvation, per second.
const REGEN: f32 = 1.0;
const STARVE: f32 = 1.0;
/// Hunger over which health regenerates, and what that costs per health point.
const WELL_FED: f32 = 70.0;
const REGEN_COST: f32 = 0.5;
/// Health per second lost while drowning, and per m/s of landing speed over the
/// safe speed.
const DROWN: f32 = 10.0;
const FALL: f32 = 6.0;
/// Breath recovered per second out of the water.
const BREATHE: f32 = 3.0;
pub const FULL: f32 = 100.0;

/// What the player is exposed to this frame.
#[derive(Debug, Clone, Copy, Default)]
pub struct Exposure {
    /// Strongest `contact_damage` (health per second) of what the player touches.
    pub contact: f32,
    /// The head is inside a liquid.
    pub submerged: bool,
    /// Landing speed (m/s) if the player just landed.
    pub landed: Option<f32>,
    /// Health taken by the night creatures this frame (ADR 019).
    pub attacked: f32,
}

#[derive(Debug, Clone)]
pub struct Vitals {
    pub health: f32,
    pub hunger: f32,
    pub breath: f32,
    pub max_health: f32,
    pub max_breath: f32,
    hunger_rate: f32,
    fall_safe: f32,
}

impl Vitals {
    pub fn new(config: &SurvivalConfig) -> Self {
        Self {
            health: config.max_health,
            hunger: FULL,
            breath: config.breath,
            max_health: config.max_health,
            max_breath: config.breath,
            hunger_rate: FULL / config.hunger_time,
            fall_safe: config.fall_safe_speed,
        }
    }

    /// Back to full health, hunger and breath (after respawning).
    pub fn restore(&mut self) {
        self.health = self.max_health;
        self.hunger = FULL;
        self.breath = self.max_breath;
    }

    /// Advances `dt` seconds. Returns what killed the player, if it died.
    pub fn update(&mut self, dt: f32, exposure: Exposure) -> Option<&'static str> {
        let mut cause = None;
        let mut hurt = |amount: f32, why: &'static str, health: &mut f32| {
            if amount > 0.0 {
                *health -= amount;
                cause = Some(why);
            }
        };
        self.hunger = (self.hunger - self.hunger_rate * dt).max(0.0);
        if self.hunger <= 0.0 {
            hurt(STARVE * dt, "starved", &mut self.health);
        } else if self.hunger > WELL_FED && self.health < self.max_health {
            let gained = (REGEN * dt).min(self.max_health - self.health);
            self.health += gained;
            self.hunger = (self.hunger - gained * REGEN_COST).max(0.0);
        }
        hurt(exposure.contact * dt, "burned", &mut self.health);
        hurt(exposure.attacked, "killed by a shade", &mut self.health);
        if exposure.submerged {
            // Only the time past the last breath hurts.
            let drowning = (dt - self.breath).max(0.0);
            self.breath = (self.breath - dt).max(0.0);
            hurt(DROWN * drowning, "drowned", &mut self.health);
        } else {
            self.breath = (self.breath + BREATHE * dt).min(self.max_breath);
        }
        if let Some(speed) = exposure.landed {
            hurt(
                (speed - self.fall_safe).max(0.0) * FALL,
                "fell",
                &mut self.health,
            );
        }
        if self.health <= 0.0 {
            self.health = 0.0;
            return cause.or(Some("died"));
        }
        None
    }

    /// Eats something that restores `food` hunger. Returns false when full.
    pub fn eat(&mut self, food: f32) -> bool {
        if self.hunger >= FULL - 1.0 {
            return false;
        }
        self.hunger = (self.hunger + food).min(FULL);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vitals() -> Vitals {
        Vitals::new(&SurvivalConfig {
            hunger_time: 100.0,
            ..SurvivalConfig::default()
        })
    }

    #[test]
    fn hunger_empties_then_starves_and_food_fills_it() {
        let mut v = vitals();
        assert_eq!(v.update(50.0, Exposure::default()), None);
        assert!((v.hunger - 50.0).abs() < 1e-3);
        assert!(v.eat(25.0));
        assert!((v.hunger - 75.0).abs() < 1e-3);
        // Empty stomach: 1 health per second.
        v.update(75.0, Exposure::default());
        assert_eq!(v.hunger, 0.0);
        let before = v.health;
        v.update(10.0, Exposure::default());
        assert!((before - v.health - 10.0).abs() < 1e-3);
        v.restore();
        assert!(!v.eat(10.0), "full");
    }

    #[test]
    fn lava_falls_and_water_hurt_until_death() {
        let mut v = vitals();
        // A 6 m fall is safe, a hard landing is not.
        assert_eq!(
            v.update(
                0.0,
                Exposure {
                    landed: Some(10.0),
                    ..Exposure::default()
                }
            ),
            None
        );
        assert_eq!(v.health, 100.0);
        v.update(
            0.0,
            Exposure {
                landed: Some(16.0),
                ..Exposure::default()
            },
        );
        assert!((v.health - 70.0).abs() < 1e-3);
        // Breath lasts 15 s under water, then drowning hurts.
        let under = Exposure {
            submerged: true,
            ..Exposure::default()
        };
        v.update(15.0, under);
        // Still breathing (and healing a little: the stomach is full).
        assert!(v.health >= 70.0, "still breathing ({})", v.health);
        assert_eq!(v.update(10.0, under), Some("drowned"));
        // Lava kills.
        v.restore();
        let lava = Exposure {
            contact: 40.0,
            ..Exposure::default()
        };
        assert_eq!(v.update(1.0, lava), None);
        assert_eq!(v.update(2.0, lava), Some("burned"));
    }
}
