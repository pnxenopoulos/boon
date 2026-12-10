//! Column buffers for replay datasets, in their public DataFrame column order.
use super::*;

macro_rules! columns {
    ($($dataset:ident { $($field:ident: $ty:ty),+ $(,)? }
     $(with list $list:ident: $element:ident, $dtype:expr)?);+ $(;)?) => {$(
        pub(super) struct $dataset {
            $(pub(super) $field: Vec<$ty>,)+
            $(pub(super) $list: ListPrimitiveChunkedBuilder<$element>,)?
        }

        impl $dataset {
            pub(super) fn with_capacity(rows: usize) -> Self {
                Self {
                    $($field: Vec::with_capacity(rows),)+
                    $($list: ListPrimitiveChunkedBuilder::new(stringify!($list).into(), rows, 4, $dtype),)?
                }
            }

            pub(super) fn store(self, cache: &mut DatasetCache) -> PyResult<()> {
                $(let mut $list = self.$list;)?
                let frame = df_from_columns(vec![
                    $(Column::new(stringify!($field).into(), self.$field),)+
                    $($list.finish().into_column(),)?
                ]).map_err(|e| InvalidDemoError::new_err(format!("Failed to create DataFrame: {e}")))?;
                cache[Dataset::$dataset] = Some(frame);
                Ok(())
            }
        }

        impl Default for $dataset {
            fn default() -> Self {
                Self::with_capacity(0)
            }
        }
    )+};
}

columns! {
    Kills {
        tick: i32,
        victim_hero_id: i64,
        attacker_hero_id: i64,
    } with list assister_hero_ids: Int64Type, DataType::Int64;
    Damage {
        tick: i32,
        damage: i32,
        pre_damage: f32,
        victim_hero_id: i64,
        attacker_hero_id: i64,
        victim_health_new: i32,
        hitgroup_id: i32,
        crit_damage: f32,
        attacker_class: u32,
        victim_class: u32,
        victim_entity_id: i32,
        ability_id: u32,
        damage_type: i32,
        citadel_type: i32,
        damage_flags: u64,
        is_melee: bool,
        melee_type: Option<&'static str>,
        damage_absorbed: Option<f32>,
        victim_shield_new: Option<i32>,
        victim_shield_max: Option<i32>,
        server_tick: Option<i32>,
    };
    Abilities { tick: i32, hero_id: i64, ability: String };
    FlexSlots { tick: i32, team_num: i32 };
    AbilityUpgrades { tick: i32, hero_id: i64, ability_id: u32, tier: i32 };
    ItemPurchases {
        tick: i32,
        steam_id: Option<u64>,
        hero_id: i64,
        ability_id: u32,
        change: String,
    };
    Chat { tick: i32, hero_id: i64, text: String, chat_type: String };
    Objectives {
        tick: i32,
        objective_type: String,
        team_num: i64,
        lane: i64,
        health: i64,
        max_health: i64,
        phase: i64,
        x: f32,
        y: f32,
        z: f32,
        entity_id: i32,
        entity_serial: u32,
    };
    MidBoss { tick: i32, team_num: i32, event: String };
    Neutrals {
        tick: i32,
        team_num: i64,
        health: i64,
        max_health: i64,
        x: f32,
        y: f32,
        z: f32,
        entity_id: i32,
    };
    Breakables {
        tick: i32,
        event: &'static str,
        entity_id: i32,
        entity_serial: u32,
        subclass_id: u32,
        subclass_name: String,
        team_num: i64,
        x: f32,
        y: f32,
        z: f32,
    };
    SinnersSacrifice {
        tick: i32,
        event: &'static str,
        entity_id: i32,
        entity_serial: u32,
        attacker_hero_id: i64,
        damage: i32,
        health: i64,
        max_health: i64,
        team_num: i64,
        x: f32,
        y: f32,
        z: f32,
    };
    StatModifierEvents { tick: i32, hero_id: i64, stat_type: String, amount: f32 };
    ActiveModifiers {
        tick: i32,
        hero_id: i64,
        event: String,
        serial: u32,
        modifier_id: u32,
        ability_id: u32,
        duration: f32,
        caster_hero_id: i64,
        stacks: i32,
    };
    MeleeAttacks {
        tick: i32,
        hero_id: i64,
        ability_id: u32,
        melee_type: Option<&'static str>,
    };
    Parries {
        tick: i32,
        defender_hero_id: i64,
        attacker_hero_id: i64,
        attacker_ability_id: u32,
        defender_ability_id: u32,
    };
    AbilityUsages {
        usage_id: u64,
        tick: i32,
        hero_id: i64,
        ability_id: u32,
        usage_kind: &'static str,
    };
    AbilityTicks {
        tick: i32,
        hero_id: i64,
        ability_id: u32,
        slot: i32,
        cooldown_start: f32,
        cooldown_end: f32,
        remaining_charges: i32,
        charge_recharge_start: f32,
        charge_recharge_end: f32,
    };
    Urn {
        tick: i32,
        event: String,
        hero_id: i64,
        team_num: i64,
        x: f32,
        y: f32,
        z: f32,
    };
    StreetBrawlTicks {
        tick: i32,
        round: i32,
        state: i32,
        amber_score: i32,
        sapphire_score: i32,
        buy_countdown: i32,
        next_state_time: f32,
        state_start_time: f32,
        non_combat_time: f32,
    };
    StreetBrawlRounds {
        round: i32,
        tick: i32,
        scoring_team: i32,
        amber_score: i32,
        sapphire_score: i32,
    };
    Rift {
        rift_num: i32,
        announce_tick: Option<i32>,
        active_tick: i32,
        capture_tick: Option<i32>,
        expire_tick: Option<i32>,
        winning_team: Option<i32>,
        lane: i64,
        x: f32,
        y: f32,
        z: f32,
    };
}
