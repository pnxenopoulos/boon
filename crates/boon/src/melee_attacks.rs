//! Triggered swings from player-owned Deadlock melee abilities.
use std::collections::HashMap;

use crate::{Context, EntityChangeKind, EntityId};

pub const MELEE_CLASS: &str = "CCitadel_Ability_HoldMelee";
pub const MELEE_PROPERTIES: [&str; 4] = [
    "m_flAttackTriggeredTime",
    "m_eCurrentAttackType",
    "m_hOwnerEntity",
    "m_nSubclassID",
];

/// One swing observed during continuous replay, including misses and parries.
pub struct MeleeAttack {
    pub hero_id: i64,
    pub ability_id: u32,
    pub melee_type: Option<&'static str>,
}

#[derive(Default)]
pub struct MeleeTracker {
    keys: Option<[Option<u64>; MELEE_PROPERTIES.len()]>,
    trigger_times: HashMap<EntityId, f32>,
}

impl MeleeTracker {
    /// The first observation establishes a baseline, including at a replay keyframe.
    fn triggered(&mut self, id: EntityId, time: f32) -> bool {
        let previous = self.trigger_times.insert(id, time);
        time > 0.0 && previous.is_some_and(|old| old != time)
    }

    /// Emit on a change to the trigger timestamp, even if the swing ends on this tick.
    pub fn update(
        &mut self,
        ctx: &Context,
        hero_key: Option<u64>,
        mut emit: impl FnMut(MeleeAttack),
    ) {
        let entities = ctx.entities();
        for change in entities.entity_changes() {
            if change.class_name.as_ref() == MELEE_CLASS
                && matches!(
                    change.kind,
                    EntityChangeKind::Deleted | EntityChangeKind::LeftPvs
                )
            {
                self.trigger_times.remove(&change.id());
            }
        }
        for &index in entities.updated_indices() {
            let Some(entity) = entities.get(index) else {
                continue;
            };
            if entity.class_name.as_ref() != MELEE_CLASS {
                continue;
            }
            let [trigger, attack_type, owner, ability] = *self.keys.get_or_insert_with(|| {
                let serializer = ctx.serializers().get(MELEE_CLASS);
                MELEE_PROPERTIES.map(|name| serializer.and_then(|s| s.resolve_field_key(name)))
            });
            if !self.triggered(entity.id(), entity.get_f32(trigger)) {
                continue;
            }
            let Some(pawn) = entity
                .get_handle(owner)
                .and_then(|h| entities.get_by_handle(h))
            else {
                continue;
            };
            let hero_id = pawn.get_i64(hero_key);
            if pawn.class_name.as_ref() == "CCitadelPlayerPawn" && hero_id != 0 {
                // EMeleeHold_AttackType at the trigger tick.
                let melee_type = match entity.get_u32(attack_type) {
                    1 => Some("light"),
                    2 => Some("heavy"),
                    3 => Some("heavy_air"),
                    4 => Some("slide"),
                    _ => None,
                };
                emit(MeleeAttack {
                    hero_id,
                    ability_id: entity.get_u32(ability),
                    melee_type,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emits_new_triggers_once_per_entity_lifetime() {
        let mut tracker = MeleeTracker::default();
        let id = EntityId::new(7, 1);
        assert!(!tracker.triggered(id, 12.0)); // first seen in a snapshot
        assert!(!tracker.triggered(id, 12.0));
        assert!(!tracker.triggered(id, 0.0)); // windup
        assert!(tracker.triggered(id, 13.0));
        assert!(!tracker.triggered(id, 13.0)); // restamped state
        assert!(tracker.triggered(id, 14.0));
        assert!(!tracker.triggered(EntityId::new(7, 2), 15.0));
    }
}
