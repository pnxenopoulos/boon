//! Triggered swings from player-owned Deadlock melee abilities.
use std::collections::HashMap;

use crate::{Context, EntityChangeKind, EntityId, ModifierChange, ModifierChangeKind};

pub const MELEE_CLASS: &str = "CCitadel_Ability_HoldMelee";
pub const MELEE_PROPERTIES: [&str; 5] = [
    "m_flAttackTriggeredTime",
    "m_eCurrentAttackType",
    "m_hOwnerEntity",
    "m_nSubclassID",
    "m_eCurrentAttackState",
];

const PARRIED: u32 = 2_538_815_426;
const MELEE_PARRY: u32 = 664_285_540;
const ATTACKING: u32 = 4;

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
    swings: HashMap<EntityId, Swing>,
}

struct Swing {
    // A parry can interrupt a swing on its trigger tick, before Attacking replicates.
    trigger_only_tick: Option<i32>,
    owner: u32,
    ability_id: u32,
}

pub struct MeleeParry {
    pub attacker_hero_id: i64,
    pub defender_hero_id: i64,
    pub attacker_ability_id: u32,
    pub defender_ability_id: u32,
}

impl MeleeTracker {
    /// Resolve the two pawn handles on an ordinary parry against an observed swing.
    pub fn parry(
        &self,
        ctx: &Context,
        change: &ModifierChange,
        hero_key: Option<u64>,
    ) -> Option<MeleeParry> {
        let entry = &change.entry;
        if change.kind != ModifierChangeKind::Applied
            || entry.modifier_subclass != Some(PARRIED)
            || entry.ability_subclass != Some(MELEE_PARRY)
        {
            return None;
        }
        let attacker = entry.parent?;
        let defender = entry.caster?;
        let hero = |handle| {
            ctx.entities()
                .get_by_handle(handle)
                .filter(|pawn| pawn.class_name.as_ref() == "CCitadelPlayerPawn")
                .map(|pawn| pawn.get_i64(hero_key))
                .filter(|&id| id != 0)
        };
        let mut candidates = self.swings.values().filter(|swing| {
            swing.owner == attacker
                && swing
                    .trigger_only_tick
                    .is_none_or(|tick| tick == ctx.tick())
        });
        let swing = candidates.next()?;
        if candidates.next().is_some() {
            return None;
        }
        Some(MeleeParry {
            attacker_hero_id: hero(attacker)?,
            defender_hero_id: hero(defender)?,
            attacker_ability_id: swing.ability_id,
            defender_ability_id: MELEE_PARRY,
        })
    }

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
                self.swings.remove(&change.id());
            }
        }
        for &index in entities.updated_indices() {
            let Some(entity) = entities.get(index).filter(|entity| entity.active) else {
                continue;
            };
            if entity.class_name.as_ref() != MELEE_CLASS {
                continue;
            }
            let [trigger, attack_type, owner, ability, state] =
                *self.keys.get_or_insert_with(|| {
                    let serializer = ctx.serializers().get(MELEE_CLASS);
                    MELEE_PROPERTIES.map(|name| serializer.and_then(|s| s.resolve_field_key(name)))
                });
            if !self.triggered(entity.id(), entity.get_f32(trigger)) {
                if self.swings.get(&entity.id()).is_some_and(|swing| {
                    Some(swing.owner) != entity.get_handle(owner)
                        || swing.ability_id != entity.get_u32(ability)
                        || match swing.trigger_only_tick {
                            Some(tick) => tick != ctx.tick(),
                            None => entity.get_u32(state) != ATTACKING,
                        }
                }) {
                    self.swings.remove(&entity.id());
                }
                continue;
            }
            self.swings.remove(&entity.id());
            let Some(handle) = entity.get_handle(owner) else {
                continue;
            };
            let Some(pawn) = entities.get_by_handle(handle) else {
                continue;
            };
            let hero_id = pawn.get_i64(hero_key);
            if pawn.class_name.as_ref() == "CCitadelPlayerPawn" && hero_id != 0 {
                let ability_id = entity.get_u32(ability);
                if ability_id != 0 {
                    self.swings.insert(
                        entity.id(),
                        Swing {
                            trigger_only_tick: (entity.get_u32(state) != ATTACKING)
                                .then_some(ctx.tick()),
                            owner: handle,
                            ability_id,
                        },
                    );
                }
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
                    ability_id,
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
