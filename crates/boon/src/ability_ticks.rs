//! Track changes to the ownership, cooldowns and charges of ability entities.
use std::collections::HashMap;
use std::sync::Arc;

use crate::{Context, EntityChangeKind, EntityId};

/// Network fields required for projected replay of an ability class.
pub const ABILITY_PROPERTIES: [&str; 8] = [
    "m_nSubclassID",
    "m_eAbilitySlot",
    "m_flCooldownStart",
    "m_flCooldownEnd",
    "m_iRemainingCharges",
    "m_flChargeRechargeStart",
    "m_flChargeRechargeEnd",
    "m_hOwnerEntity",
];

/// Identity, cooldown, and charge state for change detection.
#[derive(PartialEq)]
pub struct AbilityState {
    owner: u32,
    pub hero_id: i64,
    pub ability_id: u32,
    pub slot: i32,
    pub cooldown_start: f32,
    pub cooldown_end: f32,
    pub remaining_charges: i32,
    pub recharge_start: f32,
    pub recharge_end: f32,
}

/// Change history for a single continuous replay.
#[derive(Default)]
pub struct AbilityTracker {
    keys: HashMap<Arc<str>, [Option<u64>; ABILITY_PROPERTIES.len()]>,
    previous: HashMap<EntityId, AbilityState>,
}

impl AbilityTracker {
    /// Emit only changed abilities whose full owner handle resolves to a hero pawn.
    pub fn update(
        &mut self,
        ctx: &Context,
        hero_key: Option<u64>,
        mut emit: impl FnMut(&AbilityState),
    ) {
        let entities = ctx.entities();
        for change in entities.entity_changes() {
            if change.kind == EntityChangeKind::Deleted {
                self.previous.remove(&change.id());
            }
        }
        for &index in entities.updated_indices() {
            let Some(entity) = entities.get(index) else {
                continue;
            };
            if !entity.class_name.contains("Ability") {
                continue;
            }
            let keys = match self.keys.get(entity.class_name.as_ref()) {
                Some(keys) => *keys,
                None => {
                    let serializer = ctx.serializers().get(&entity.class_name);
                    let keys = ABILITY_PROPERTIES
                        .map(|path| serializer.and_then(|s| s.resolve_field_key(path)));
                    self.keys.insert(Arc::clone(&entity.class_name), keys);
                    keys
                }
            };
            let [
                id,
                slot,
                start,
                end,
                charges,
                recharge_start,
                recharge_end,
                owner,
            ] = keys;
            if end.is_none() || charges.is_none() {
                continue;
            }
            let Some(owner) = entity.get_handle(owner) else {
                continue;
            };
            let hero_id = entities
                .get_by_handle(owner)
                .filter(|pawn| pawn.class_name.as_ref() == "CCitadelPlayerPawn")
                .map_or(0, |pawn| pawn.get_i64(hero_key));
            if hero_id == 0 {
                continue;
            }
            let state = AbilityState {
                owner,
                hero_id,
                ability_id: entity.get_u32(id),
                slot: entity.get_i64(slot) as i32,
                cooldown_start: entity.get_f32(start),
                cooldown_end: entity.get_f32(end),
                remaining_charges: entity.get_i64(charges) as i32,
                recharge_start: entity.get_f32(recharge_start),
                recharge_end: entity.get_f32(recharge_end),
            };
            if self.previous.get(&entity.id()) != Some(&state) {
                emit(&state);
                self.previous.insert(entity.id(), state);
            }
        }
    }
}
