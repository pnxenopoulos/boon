//! Permanent pickup totals from the controller's recorded source modifiers.
use super::*;

/// Cumulative bonus from all observed tiers of one pickup stat.
#[derive(Clone, Copy, Debug)]
pub struct PickupBonus {
    pub amount: f64,
    /// Unknown if any tier lacks a usable per-pickup amount.
    pub count: Option<u32>,
}

fn inferred_count(total: f64, unit: Option<f64>) -> Option<u32> {
    let ratio = total / unit.filter(|&unit| unit > 0.0)?;
    (ratio >= 0.0 && ratio <= f64::from(u32::MAX) && (ratio - ratio.round()).abs() < 0.001)
        .then(|| ratio.round() as u32)
}

impl StatCatalog {
    /// Collect identified permanent bonuses at the current replay tick.
    /// Use the qualified source, since numeric stat enums vary between builds.
    /// Ignore ambiguous sources and effects other than single-stat pickups.
    pub fn pickup_bonuses(
        &self,
        ctx: &Context,
        controller: &Entity,
    ) -> BTreeMap<&'static str, PickupBonus> {
        let mut totals = BTreeMap::new();
        let vector = "m_PlayerDataGlobal.m_vecStatViewerModifierValues";
        for i in 0..count(ctx, controller, vector).unwrap_or_default() {
            let prefix = format!("{vector}.{i}");
            let Ok(source) = id(ctx, controller, &format!("{prefix}.m_SourceModifierID")) else {
                continue;
            };
            let Ok(record) = self.modifier(source, None) else {
                continue;
            };
            if record.qualified_modifier_id != Some(source)
                || !record
                    .misc_id
                    .and_then(|id| self.misc.get(&id))
                    .is_some_and(|misc| misc.definition["m_bIsPermanentPickup"] == true)
            {
                continue;
            }
            let [change] = record.stat_changes.as_slice() else {
                continue;
            };
            let Some(stat) = change["stat"].as_str() else {
                continue;
            };
            let name = match stat {
                "MODIFIER_VALUE_HEALTH_MAX" => "health",
                "MODIFIER_VALUE_BULLET_ARMOR_DAMAGE_RESIST" => "bullet_resist",
                PERCENT => "ammo",
                SPIRIT => "spirit_power",
                "MODIFIER_VALUE_TECH_RESIST" => "spirit_resist",
                "MODIFIER_VALUE_COOLDOWN_REDUCTION_PERCENTAGE" => "cooldown_reduction",
                "MODIFIER_VALUE_FIRE_RATE" => "fire_rate",
                MOVE_SPEED => "move_speed",
                WEAPON_DAMAGE => "weapon_damage",
                _ => continue,
            };
            let Some(value) = field(ctx, controller, &format!("{prefix}.m_flValue")) else {
                continue;
            };
            let bonus = totals.entry(name).or_insert(PickupBonus {
                amount: 0.,
                count: Some(0),
            });
            bonus.amount += modifier_units(stat, value);
            // Tiers grant different amounts. Infer each count before combining.
            bonus.count = bonus
                .count
                .zip(inferred_count(value, number(&change["value"])))
                .and_then(|(a, b)| a.checked_add(b));
        }
        totals
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_require_integral_tier_multiples() {
        assert_eq!(inferred_count(2., Some(0.5)), Some(4));
        assert_eq!(inferred_count(0.299999, Some(0.1)), Some(3));
        assert_eq!(inferred_count(2., Some(1.5)), None);
        assert_eq!(inferred_count(2., None), None);
        assert_eq!(inferred_count(2., Some(0.)), None);
    }
}
