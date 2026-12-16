//! Accumulate roster and heatmap statistics from consecutive unpaused samples.
//! One sample represents one active game tick. Keep player order stable across ticks.

use crate::rulesets::METERS_PER_SOURCE_UNIT;

/// Observed state of one player. Coordinates are in Source units.
#[derive(Clone, Copy, Debug)]
pub struct Player {
    pub team: i64,
    pub position: [f64; 3],
    pub alive: bool,
}

/// Axis from a team's Patron to the opposing Patron.
#[derive(Clone, Copy, Debug)]
pub struct MapAxis {
    origin: [f64; 2],
    delta: [f64; 2],
    length_squared: f64,
}

impl MapAxis {
    /// A missing or degenerate axis leaves base-relative metrics unavailable.
    pub fn new(own: [f64; 2], enemy: [f64; 2]) -> Option<Self> {
        let delta = [enemy[0] - own[0], enemy[1] - own[1]];
        let length_squared = delta[0].powi(2) + delta[1].powi(2);
        (length_squared.is_finite() && length_squared > 0.0).then_some(Self {
            origin: own,
            delta,
            length_squared,
        })
    }
}

/// Per-player movement history, excluding death-to-respawn jumps.
#[derive(Default)]
pub struct Positioning {
    previous: Option<[f64; 3]>,
    missing: bool,
    alive: u64,
    distance: f64,
    enemy_half: u64,
    zones: [u64; 3],
    depth: f64,
    patron_distance: f64,
}

impl Positioning {
    /// Include one active tick. Pass `None` for a missing roster member.
    pub fn record(&mut self, player: Option<Player>, axis: Option<MapAxis>) {
        self.missing |= player.is_none();
        let Some(player) = player.filter(|p| p.alive) else {
            self.previous = None;
            return;
        };
        self.alive += 1;
        let [x, y, _] = player.position;
        if let Some([px, py, _]) = self.previous.replace(player.position) {
            self.distance += (x - px).hypot(y - py);
        }
        if let Some(axis) = axis {
            let dx = x - axis.origin[0];
            let dy = y - axis.origin[1];
            let depth =
                ((dx * axis.delta[0] + dy * axis.delta[1]) / axis.length_squared).clamp(0.0, 1.0);
            self.depth += depth;
            self.patron_distance += dx.hypot(dy) / axis.length_squared.sqrt();
            self.enemy_half += u64::from(depth > 0.5);
            let zone = if depth < 0.42 {
                0
            } else if depth > 0.58 {
                2
            } else {
                1
            };
            self.zones[zone] += 1;
        }
    }

    /// Living ticks with complete coverage.
    pub fn alive_ticks(&self) -> Option<u64> {
        (!self.missing).then_some(self.alive)
    }

    /// Horizontal path length in Source units.
    pub fn distance(&self) -> Option<f64> {
        (!self.missing).then_some(self.distance)
    }

    /// Percentages over alive ticks with both Patron locations available.
    pub fn territory(&self) -> Option<Territory> {
        if self.alive_ticks()? == 0 || self.zones.iter().sum::<u64>() != self.alive {
            return None;
        }
        let scale = 100.0 / self.alive as f64;
        Some(Territory {
            enemy_half: self.enemy_half as f64 * scale,
            zones: self.zones.map(|n| n as f64 * scale),
            depth: self.depth * scale,
            patron_distance: self.patron_distance * scale,
        })
    }
}

/// Position on the map as percentages of alive time or Patron separation.
#[derive(Clone, Copy, Debug)]
pub struct Territory {
    pub enemy_half: f64,
    /// Own, middle (42% through 58% inclusive), enemy.
    pub zones: [f64; 3],
    pub depth: f64,
    pub patron_distance: f64,
}

/// Combat totals. Missing evidence propagates separately for each metric.
pub struct Combat {
    pub in_combat_ticks: Option<u64>,
    pub outnumbered_ticks: Option<u64>,
    radius_squared: f64,
}

impl Combat {
    /// Count proximity in three dimensions with a radius in metres.
    pub fn new(radius_meters: f64) -> Self {
        Self {
            in_combat_ticks: Some(0),
            outnumbered_ticks: Some(0),
            radius_squared: (radius_meters / METERS_PER_SOURCE_UNIT).powi(2),
        }
    }

    /// Include a complete roster slot for every player, including the subject.
    /// Pass the recorded predicted-state flag, independent of damage timers.
    pub fn record(&mut self, roster: &[Option<Player>], index: usize, in_combat: Option<bool>) {
        self.in_combat_ticks = self
            .in_combat_ticks
            .zip(in_combat)
            .map(|(ticks, active)| ticks + u64::from(active));
        self.outnumbered_ticks = self.outnumbered_ticks.and_then(|ticks| {
            let subject = roster.get(index).copied().flatten()?;
            if !subject.alive || !in_combat? {
                return Some(ticks);
            }
            let mut balance = 0;
            for other in roster {
                let other = (*other)?;
                if !other.alive {
                    continue;
                }
                let [x, y, z] = subject.position;
                let [ox, oy, oz] = other.position;
                if (ox - x).powi(2) + (oy - y).powi(2) + (oz - z).powi(2) <= self.radius_squared {
                    balance += if other.team == subject.team { 1 } else { -1 };
                }
            }
            Some(ticks + u64::from(balance < 0))
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn player(team: i64, x: f64, z: f64, alive: bool) -> Option<Player> {
        Some(Player {
            team,
            position: [x, 0., z],
            alive,
        })
    }

    #[test]
    fn distinguishes_midfield_from_middle_band_and_excludes_respawns() {
        let axis = MapAxis::new([0., 0.], [100., 0.]);
        let mut stats = Positioning::default();
        for x in [0., 42., 58.] {
            stats.record(player(2, x, 0., true), axis);
        }
        stats.record(player(2, 0., 0., false), axis);
        stats.record(player(2, 100., 50., true), axis);
        assert_eq!(stats.alive_ticks(), Some(4));
        assert_eq!(stats.distance(), Some(58.));
        let territory = stats.territory().unwrap();
        assert_eq!(territory.zones, [25., 50., 25.]);
        assert_eq!(territory.enemy_half, 50.);
        assert_eq!(territory.depth, 50.);
        assert_eq!(territory.patron_distance, 50.);
        assert!(MapAxis::new([0., 0.], [0., 0.]).is_none());
        stats.record(None, axis);
        assert!(stats.territory().is_none());
    }

    #[test]
    fn counts_self_only_living_neighbors_and_vertical_distance() {
        let mut stats = Combat::new(30.);
        let mut frame = [
            player(2, 0., 0., true),
            player(3, 1., 0., true),
            player(3, 0., 1300., true),
            player(2, 0., 0., false),
        ];
        stats.record(&frame, 0, Some(true));
        assert_eq!(stats.outnumbered_ticks, Some(0));
        frame[2] = player(3, 0., 300., true);
        stats.record(&frame, 0, Some(true));
        stats.record(&frame, 0, Some(false));
        assert_eq!(stats.outnumbered_ticks, Some(1));
        frame[2] = None;
        stats.record(&frame, 0, Some(true));
        assert_eq!(stats.outnumbered_ticks, None);
        assert_eq!(stats.in_combat_ticks, Some(3));
        stats.record(&frame, 0, None);
        assert_eq!(stats.in_combat_ticks, None);
    }
}
