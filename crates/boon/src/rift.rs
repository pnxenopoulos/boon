//! Rift lane identification from observed map locations.

use std::collections::HashSet;

use crate::Context;

/// Known Rift ("Koth") cash-in sites in the form `([x, y], lane)`.
///
/// Rift entities do not contain `m_iLane`. Boon gets the lane from the cash-in
/// location. We compared each site with the lane of the buffed troopers that
/// spawn after a capture. We observed only these two sites. Other locations
/// resolve to lane `0`.
const RIFT_LANE_SITES: &[([f32; 2], i64)] = &[([-7560.0, 0.0], 1), ([7612.0, 0.0], 6)];

/// Match radius, in Hammer units, for a known Rift site.
/// The two sites are approximately 15,000 units apart.
/// This radius permits location variation but cannot match both sites.
const RIFT_LANE_TOLERANCE: f32 = 1024.0;

/// Maximum valid map coordinate in Hammer units.
///
/// After a Rift ends, the game sets `m_vKothCashInCurrentLocation` to
/// `FLT_MAX`. This value is finite. Therefore, `is_finite` does not reject it.
/// This maximum rejects the value.
pub const RIFT_COORD_SANITY: f32 = 1.0e6;

/// The lane for a Rift cash-in location, or `0` when the location is not a
/// known Rift site (see the observed sites above).
pub fn rift_lane_for(x: f32, y: f32) -> i64 {
    if !x.is_finite() || !y.is_finite() {
        return 0;
    }
    for ([sx, sy], lane) in RIFT_LANE_SITES {
        if (x - sx).abs() <= RIFT_LANE_TOLERANCE && (y - sy).abs() <= RIFT_LANE_TOLERANCE {
            return *lane;
        }
    }
    0
}

/// One completed Rift.
#[derive(Default, serde::Serialize)]
pub struct Rift {
    pub rift_num: i32,
    pub announce_tick: Option<i32>,
    pub active_tick: i32,
    pub capture_tick: Option<i32>,
    pub expire_tick: Option<i32>,
    pub winning_team: Option<i32>,
    pub lane: i64,
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

/// Tracks completed cash-ins and their preceding spawner announcements.
#[derive(Default)]
pub struct RiftTracker {
    cashin_started: Option<u64>,
    scoring_team: Option<u64>,
    location: Option<u64>,
    spawners: HashSet<i32>,
    next_spawners: HashSet<i32>,
    pending_announce: Option<i32>,
    current: Option<Rift>,
    seen_contested: bool,
    completed: i32,
}

impl RiftTracker {
    /// Resolve the game-rules fields when the serializer becomes available.
    pub fn resolve_keys(&mut self, ctx: &Context) -> bool {
        let Some(s) = ctx.serializers().get("CCitadelGameRulesProxy") else {
            return false;
        };
        self.cashin_started = s.resolve_field_key("m_pGameRules.m_timeKothCashInStarted");
        self.scoring_team = s.resolve_field_key("m_pGameRules.m_nKothScoringTeam");
        self.location = s.resolve_field_key("m_pGameRules.m_vKothCashInCurrentLocation");
        true
    }

    /// Observe one completed tick and return a row when a live Rift closes.
    pub fn update(&mut self, ctx: &Context) -> Option<Rift> {
        let spawners = ctx
            .entities()
            .iter()
            .filter(|(_, e)| e.class_name.as_ref() == "CCitadelItemKothSpawner")
            .map(|(i, _)| i);
        self.update_from_spawners(ctx, spawners)
    }

    /// Observe a tick using the current slots of all Koth spawners.
    pub fn update_from_spawners(
        &mut self,
        ctx: &Context,
        spawners: impl Iterator<Item = i32>,
    ) -> Option<Rift> {
        for index in spawners {
            self.next_spawners.insert(index);
            if !self.spawners.contains(&index) && self.current.is_none() {
                self.pending_announce = Some(ctx.tick());
            }
        }
        std::mem::swap(&mut self.spawners, &mut self.next_spawners);
        self.next_spawners.clear();

        let (_, rules) = ctx
            .entities()
            .iter()
            .find(|(_, e)| e.class_name.as_ref() == "CCitadelGameRulesProxy")?;
        let started = rules.get_f32(self.cashin_started);
        let live = started > 0.0 && started.is_finite();
        let team = rules.get_i64(self.scoring_team) as i32;
        if live && self.current.is_none() {
            self.current = Some(Rift {
                active_tick: ctx.tick(),
                announce_tick: self.pending_announce.take(),
                ..Default::default()
            });
            self.seen_contested = false;
        }
        let rift = self.current.as_mut()?;
        // The previous winner remains in this field until the new Rift is contested.
        if team <= 0 {
            self.seen_contested = true;
        } else if self.seen_contested && rift.capture_tick.is_none() {
            rift.capture_tick = Some(ctx.tick());
            rift.winning_team = Some(team);
        }
        if live {
            let loc = rules.get_vector3(self.location);
            if loc != [0.0; 3] && loc.iter().all(|c| c.abs() < RIFT_COORD_SANITY) {
                [rift.x, rift.y, rift.z] = loc;
            }
            return None;
        }
        self.completed += 1;
        rift.rift_num = self.completed;
        rift.expire_tick = rift.capture_tick.is_none().then_some(ctx.tick());
        rift.lane = rift_lane_for(rift.x, rift.y);
        self.current.take()
    }
}

#[cfg(test)]
mod tests {
    use super::rift_lane_for;

    #[test]
    fn identifies_observed_sites_and_rejects_unknown_locations() {
        assert_eq!(rift_lane_for(-7560.0, 0.0), 1);
        assert_eq!(rift_lane_for(7612.0, 0.0), 6);
        assert_eq!(rift_lane_for(-6536.0, 1024.0), 1);
        assert_eq!(rift_lane_for(-6535.0, 1024.0), 0);
        assert_eq!(rift_lane_for(0.0, 0.0), 0);
        assert_eq!(rift_lane_for(f32::MAX, 0.0), 0);
        assert_eq!(rift_lane_for(f32::NAN, 0.0), 0);
        assert_eq!(rift_lane_for(0.0, f32::INFINITY), 0);
    }
}
