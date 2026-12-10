//! Observed non-melee cast completions and Counterspell activations.
use std::collections::HashMap;

use crate::melee_attacks::MELEE_CLASS;
use crate::{
    Context, EntityChangeKind, EntityId, ModifierChange, ModifierChangeKind, SerializerContainer,
};

const COUNTERSPELL: u32 = 1_414_025_773;
pub const USAGE_PROPERTIES: [&str; 4] = [
    "m_flCastCompletedTime",
    "m_flCooldownStart",
    "m_hOwnerEntity",
    "m_nSubclassID",
];

#[derive(Default)]
pub struct UsageTracker {
    keys: HashMap<String, [Option<u64>; USAGE_PROPERTIES.len()]>,
    previous: HashMap<EntityId, (u32, Option<u32>, f32)>,
}

impl UsageTracker {
    pub fn from_serializers(serializers: &SerializerContainer) -> Self {
        let mut tracker = Self::default();
        for (name, serializer) in serializers.iter() {
            if name == MELEE_CLASS {
                continue;
            }
            let keys = USAGE_PROPERTIES.map(|field| serializer.resolve_field_key(field));
            if matches!(keys, [Some(_), _, Some(_), Some(_)]) {
                tracker.keys.insert(name.to_owned(), keys);
            }
        }
        tracker
    }

    pub fn classes(&self) -> impl Iterator<Item = &str> {
        self.keys.keys().map(String::as_str)
    }

    pub fn update(
        &mut self,
        ctx: &Context,
        hero_key: Option<u64>,
        modifiers: &[ModifierChange],
        mut emit: impl FnMut(i64, u32, &'static str),
    ) {
        let entities = ctx.entities();
        for change in entities.entity_changes() {
            if matches!(
                change.kind,
                EntityChangeKind::Deleted | EntityChangeKind::LeftPvs
            ) {
                self.previous.remove(&change.id());
            }
        }
        for &index in entities.updated_indices() {
            let Some(entity) = entities.get(index).filter(|entity| entity.active) else {
                continue;
            };
            let Some(&[cast, cooldown, owner, ability]) = self.keys.get(entity.class_name.as_ref())
            else {
                continue;
            };
            let ability_id = entity.get_u32(ability);
            let time = entity.get_f32(if ability_id == COUNTERSPELL {
                cooldown
            } else {
                cast
            });
            let owner = entity.get_handle(owner);
            let Some((last_ability, last_owner, last_time)) =
                self.previous.insert(entity.id(), (ability_id, owner, time))
            else {
                continue; // The first observation can already contain a past cast.
            };
            if last_ability != ability_id
                || last_owner != owner
                || !time.is_finite()
                || time <= 0.0
                || time <= last_time
            {
                continue;
            }
            let Some(handle) = owner else {
                continue;
            };
            let Some(hero) = entities
                .get_by_handle(handle)
                .filter(|pawn| pawn.class_name.as_ref() == "CCitadelPlayerPawn")
            else {
                continue;
            };
            let hero_id = hero.get_i64(hero_key);
            if hero_id == 0 || ability_id == 0 {
                continue;
            }
            if ability_id == COUNTERSPELL {
                // The item also grants a permanent modifier when bought. Only a proc
                // starts the item's cooldown and applies a timed buff to its owner.
                if modifiers.iter().any(|change| {
                    let entry = &change.entry;
                    change.kind == ModifierChangeKind::Applied
                        && entry.ability_subclass == Some(COUNTERSPELL)
                        && entry.parent == Some(handle)
                        && entry.caster == Some(handle)
                        && entry.duration.is_some_and(|duration| duration > 0.0)
                }) {
                    emit(hero_id, ability_id, "proc");
                }
            } else {
                emit(hero_id, ability_id, "cast");
            }
        }
    }
}
