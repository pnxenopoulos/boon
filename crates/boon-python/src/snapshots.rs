use boon_parser::world_position;

use crate::*;

/// Slotted entities in ascending index order, including dormant ones. Seed
/// from signon or a seek, then advance on every tick of a continuous segment.
#[derive(Default)]
pub(super) struct EntitySlots {
    initialized: bool,
    indices: Vec<i32>,
}

impl EntitySlots {
    pub(super) fn advance(&mut self, ctx: &boon_parser::Context, matches: impl Fn(&str) -> bool) {
        use boon_parser::EntityChangeKind::{Created, Deleted, Reactivated, Updated};
        let entities = ctx.entities();
        if !self.initialized {
            self.initialized = true;
            self.indices.extend(
                entities
                    .iter()
                    .filter(|(_, e)| matches(&e.class_name))
                    .map(|(i, _)| i),
            );
            return;
        }
        for change in entities.entity_changes() {
            if change.kind == Updated || !matches(&change.class_name) {
                continue;
            }
            match (change.kind, self.indices.binary_search(&change.index)) {
                (Deleted, Ok(i)) => {
                    self.indices.remove(i);
                }
                (Created | Reactivated, Err(i)) => self.indices.insert(i, change.index),
                _ => {}
            }
        }
    }

    pub(super) fn iter<'a>(
        &'a self,
        ctx: &'a boon_parser::Context,
    ) -> impl Iterator<Item = &'a boon_parser::Entity> {
        self.indices.iter().filter_map(|&i| ctx.entities().get(i))
    }
}

#[derive(Default)]
pub(super) struct PlayerSlots {
    controllers: EntitySlots,
    weapons: EntitySlots,
}

impl PlayerSlots {
    pub(super) fn advance(&mut self, ctx: &boon_parser::Context, ammo: &AmmoKeys) {
        self.controllers
            .advance(ctx, |class| class == "CCitadelPlayerController");
        self.weapons
            .advance(ctx, |class| ammo.0.contains_key(class));
    }
}

/// Transfer primitive buffers into Polars without copying their values.
fn numeric_column<T>(name: &str, values: Vec<T>) -> Column
where
    Series: NamedFromOwned<Vec<T>>,
{
    Series::from_vec(name.into(), values).into_column()
}

// ─────────────────────────── Parallel player_ticks ───────────────────────────
//
// `player_ticks` is a per-tick full snapshot of player pawn + controller state.
// Both classes are re-keyframed at every `DEM_FullPacket`, so the demo can be
// split at those keyframes and each segment decoded on its own thread, then the
// per-segment rows concatenated in order — identical to a single serial pass.
// See `Parser::decode_segment` / `full_packet_offsets`.

/// Get the number of keyframe segments for parallel `player_ticks` decoding.
///
/// The default is the CPU count. `BOON_TICK_SEGMENTS` overrides the default.
/// A value of `1` disables parallel processing. Read the value for each call so
/// that tests can select serial processing.
pub(super) fn parallel_segments() -> usize {
    std::env::var("BOON_TICK_SEGMENTS")
        .ok()
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or_else(|| {
            std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(1)
        })
        .max(1)
}

pub(super) const STAT_VIEWER_SLOTS: usize = 20;

#[derive(Clone, Copy, Default)]
pub(super) struct StatViewerKeys {
    pub(super) value_type: Option<u64>,
    pub(super) value: Option<u64>,
}

pub(super) fn resolve_stat_viewer_keys(
    serializer: Option<&boon_parser::Serializer>,
) -> [StatViewerKeys; STAT_VIEWER_SLOTS] {
    std::array::from_fn(|i| StatViewerKeys {
        value_type: serializer.and_then(|s| {
            s.resolve_field_key(&format!(
                "m_PlayerDataGlobal.m_vecStatViewerModifierValues.{i}.m_eValType"
            ))
        }),
        value: serializer.and_then(|s| {
            s.resolve_field_key(&format!(
                "m_PlayerDataGlobal.m_vecStatViewerModifierValues.{i}.m_flValue"
            ))
        }),
    })
}

/// Split the full-packet offsets into `n` contiguous `(start_offset, end_tick)`
/// segments: segment 0 starts from the signon baseline (`None`), the rest
/// cold-restart at an evenly spaced full packet.
pub(super) fn segment_ranges(offsets: &[(usize, i32)], n: usize) -> Vec<(Option<usize>, i32)> {
    (0..n)
        .map(|i| {
            let start = (i != 0).then(|| offsets[i * offsets.len() / n].0);
            let end_tick = if i == n - 1 {
                i32::MAX
            } else {
                offsets[(i + 1) * offsets.len() / n].1
            };
            (start, end_tick)
        })
        .collect()
}

/// Primary-gun fields, discovered from the replay schema without a class-name list.
#[derive(Default)]
pub(super) struct AmmoKeys(HashMap<String, WeaponAmmoKeys>);

struct WeaponAmmoKeys {
    owner: u64,
    slot: u64,
    fraction: u64,
}

// EAbilitySlots_t::ESlot_Weapon_Primary, a protocol slot rather than a hero ID.
const PRIMARY_WEAPON_SLOT: i64 = 21;

fn is_primary_weapon(value: Option<&boon_parser::FieldValue>) -> bool {
    use boon_parser::FieldValue;
    let slot = match value {
        // pbdems2's fallback decoder retains the unsigned wire varint for this
        // enum. EAbilitySlots_t uses signed (zigzag) encoding, including -1.
        Some(FieldValue::U64(value)) => (value >> 1) as i64 ^ -((value & 1) as i64),
        Some(FieldValue::U32(value)) => i64::from(value >> 1) ^ -i64::from(value & 1),
        Some(FieldValue::I64(value)) => *value,
        Some(FieldValue::I32(value)) => i64::from(*value),
        _ => return false,
    };
    slot == PRIMARY_WEAPON_SLOT
}

impl AmmoKeys {
    pub(super) const PATHS: [&str; 3] = ["m_hOwnerEntity", "m_eAbilitySlot", "m_flAmmoFrac"];

    pub(super) fn resolve(ctx: &boon_parser::Context) -> Self {
        Self(
            ctx.serializers()
                .iter()
                .filter_map(|(name, serializer)| {
                    Some((
                        name.to_string(),
                        WeaponAmmoKeys {
                            owner: serializer.resolve_field_key(Self::PATHS[0])?,
                            slot: serializer.resolve_field_key(Self::PATHS[1])?,
                            fraction: serializer.resolve_field_key(Self::PATHS[2])?,
                        },
                    ))
                })
                .collect(),
        )
    }

    pub(super) fn classes(&self) -> impl Iterator<Item = &str> {
        self.0.keys().map(String::as_str)
    }

    fn collect<'a>(
        &self,
        weapons: impl Iterator<Item = &'a boon_parser::Entity>,
        by_owner: &mut HashMap<u32, Option<f32>>,
    ) {
        by_owner.clear();
        for entity in weapons {
            let Some(keys) = self.0.get(entity.class_name.as_ref()) else {
                continue;
            };
            if !is_primary_weapon(entity.fields.get(&keys.slot)) {
                continue;
            }
            let Some(owner) = entity.get_handle(Some(keys.owner)) else {
                continue;
            };
            let fraction = match entity.fields.get(&keys.fraction) {
                Some(boon_parser::FieldValue::F32(value)) if value.is_finite() && *value >= 0.0 => {
                    Some(*value)
                }
                _ => None,
            };
            // Preserve the full owner handle (including its serial). Ambiguous
            // primary weapons must not silently select an arbitrary fraction.
            by_owner
                .entry(owner)
                .and_modify(|value| *value = None)
                .or_insert(fraction);
        }
    }
}

/// Field keys for the `player_ticks` snapshot, resolved once from the send-table
/// serializers. `p_*` fields live on `CCitadelPlayerPawn`, `c_*` on
/// `CCitadelPlayerController`.
#[derive(Clone, Copy, Default)]
pub(super) struct PtKeys {
    pub(super) steam_id: Option<u64>,
    pub(super) hero_id: Option<u64>,
    pub(super) vec_x: Option<u64>,
    pub(super) vec_y: Option<u64>,
    pub(super) vec_z: Option<u64>,
    pub(super) cell_x: Option<u64>,
    pub(super) cell_y: Option<u64>,
    pub(super) cell_z: Option<u64>,
    pub(super) camera: Option<u64>,
    pub(super) in_regen: Option<u64>,
    pub(super) in_item_shop: Option<u64>,
    pub(super) death_time: Option<u64>,
    pub(super) last_spawn: Option<u64>,
    pub(super) respawn: Option<u64>,
    pub(super) health: Option<u64>,
    pub(super) max_health: Option<u64>,
    pub(super) lifestate: Option<u64>,
    pub(super) souls: Option<u64>,
    pub(super) spent_souls: Option<u64>,
    pub(super) combat_end: Option<u64>,
    pub(super) combat_last_dmg: Option<u64>,
    pub(super) combat_start: Option<u64>,
    pub(super) dmg_dealt_end: Option<u64>,
    pub(super) dmg_dealt_last: Option<u64>,
    pub(super) dmg_dealt_start: Option<u64>,
    pub(super) dmg_taken_end: Option<u64>,
    pub(super) dmg_taken_last: Option<u64>,
    pub(super) dmg_taken_start: Option<u64>,
    pub(super) time_revealed: Option<u64>,
    pub(super) build_id: Option<u64>,
    pawn_handles: [Option<u64>; 2],
    pub(super) health_max: Option<u64>,
    pub(super) alive: Option<u64>,
    pub(super) rebirth: Option<u64>,
    pub(super) rejuvenator: Option<u64>,
    pub(super) ultimate: Option<u64>,
    pub(super) health_regen: Option<u64>,
    pub(super) ult_cd_end: Option<u64>,
    pub(super) ult_cd_start: Option<u64>,
    pub(super) ap_nw: Option<u64>,
    pub(super) gold_nw: Option<u64>,
    pub(super) denies: Option<u64>,
    pub(super) hero_damage: Option<u64>,
    pub(super) hero_healing: Option<u64>,
    pub(super) obj_damage: Option<u64>,
    pub(super) self_healing: Option<u64>,
    pub(super) kill_streak: Option<u64>,
    pub(super) last_hits: Option<u64>,
    pub(super) level: Option<u64>,
    pub(super) kills: Option<u64>,
    pub(super) deaths: Option<u64>,
    pub(super) assists: Option<u64>,
    pub(super) boon_count: Option<u64>,
}

pub(super) const HERO_ID_PATH: &str = "m_CCitadelHeroComponent.m_spawnedHero.m_nHeroID";
pub(super) const PAWN_HANDLE_PATHS: [&str; 2] = ["m_hHeroPawn", "m_hPawn"];
pub(super) const POSITION_PAWN_PATHS: [&str; 7] = [
    HERO_ID_PATH,
    "CBodyComponent.m_skeletonInstance.m_vecOrigin.m_vecX",
    "CBodyComponent.m_skeletonInstance.m_vecOrigin.m_vecY",
    "CBodyComponent.m_skeletonInstance.m_vecOrigin.m_vecZ",
    "CBodyComponent.m_skeletonInstance.m_vecOrigin.m_cellX",
    "CBodyComponent.m_skeletonInstance.m_vecOrigin.m_cellY",
    "CBodyComponent.m_skeletonInstance.m_vecOrigin.m_cellZ",
];

impl PtKeys {
    /// While spectating, m_hPawn follows the camera and m_hHeroPawn still
    /// identifies the dead hero. Try each full handle (including its serial)
    /// so older schemas and missing or stale hero references can fall back.
    fn player_pawn<'a>(
        &self,
        entities: &'a boon_parser::EntityContainer,
        controller: &boon_parser::Entity,
    ) -> Option<(u32, &'a boon_parser::Entity, i64)> {
        self.pawn_handles.into_iter().find_map(|key| {
            let handle = controller.get_handle(key)?;
            let pawn = entities.get_by_handle(handle)?;
            if pawn.class_name.as_ref() != "CCitadelPlayerPawn" {
                return None;
            }
            let hero_id = pawn.get_i64(self.hero_id);
            (hero_id != 0).then_some((handle, pawn, hero_id))
        })
    }

    pub(super) fn resolve(ctx: &boon_parser::Context) -> Self {
        Self::resolve_with_paths(ctx, |_| {}, |_| {})
    }

    /// Record the same paths that produced the keys, including schema-specific
    /// fallbacks. This keeps the parallel query in sync with the full reader.
    pub(super) fn resolve_with_paths(
        ctx: &boon_parser::Context,
        mut pawn_path: impl FnMut(&'static str),
        mut controller_path: impl FnMut(&'static str),
    ) -> Self {
        let pawn = ctx.serializers().get("CCitadelPlayerPawn");
        let ctrl = ctx.serializers().get("CCitadelPlayerController");
        let mut p = |name| {
            pawn_path(name);
            pawn.and_then(|s| s.resolve_field_key(name))
        };
        let mut c = |name| {
            controller_path(name);
            ctrl.and_then(|s| s.resolve_field_key(name))
        };
        let [hero_id, vec_x, vec_y, vec_z, cell_x, cell_y, cell_z] =
            POSITION_PAWN_PATHS.map(&mut p);
        Self {
            steam_id: c("m_steamID"),
            hero_id,
            vec_x,
            vec_y,
            vec_z,
            cell_x,
            cell_y,
            cell_z,
            camera: p("m_angClientCamera"),
            in_regen: p("m_bInRegenerationZone"),
            in_item_shop: p("m_bInItemShopZone"),
            death_time: p("m_flDeathTime"),
            last_spawn: p("m_flLastSpawnTime"),
            respawn: p("m_flRespawnTime"),
            health: p("m_iHealth"),
            max_health: p("m_iMaxHealth"),
            lifestate: p("m_lifeState"),
            souls: p("m_nCurrencies.m_nCurrencies"),
            spent_souls: p("m_nSpentCurrencies.m_nSpentCurrencies"),
            combat_end: p("m_sInCombat.m_flEndTime"),
            combat_last_dmg: p("m_sInCombat.m_flLastDamageTime"),
            combat_start: p("m_sInCombat.m_flStartTime"),
            dmg_dealt_end: p("m_sPlayerDamageDealt.m_flEndTime"),
            dmg_dealt_last: p("m_sPlayerDamageDealt.m_flLastDamageTime"),
            dmg_dealt_start: p("m_sPlayerDamageDealt.m_flStartTime"),
            dmg_taken_end: p("m_sPlayerDamageTaken.m_flEndTime"),
            dmg_taken_last: p("m_sPlayerDamageTaken.m_flLastDamageTime"),
            dmg_taken_start: p("m_sPlayerDamageTaken.m_flStartTime"),
            time_revealed: p("m_timeRevealedOnMinimapByNPC"),
            build_id: p("m_unHeroBuildID"),
            pawn_handles: PAWN_HANDLE_PATHS.map(&mut c),
            health_max: c("m_PlayerDataGlobal.m_iHealthMax"),
            alive: c("m_PlayerDataGlobal.m_bAlive"),
            rebirth: c("m_PlayerDataGlobal.m_bHasRebirth"),
            rejuvenator: c("m_PlayerDataGlobal.m_bHasRejuvenator"),
            ultimate: c("m_PlayerDataGlobal.m_bUltimateTrained"),
            health_regen: c("m_PlayerDataGlobal.m_flHealthRegen"),
            ult_cd_end: c("m_PlayerDataGlobal.m_flUltimateCooldownEnd"),
            ult_cd_start: c("m_PlayerDataGlobal.m_flUltimateCooldownStart"),
            ap_nw: c("m_PlayerDataGlobal.m_iAPNetWorth"),
            gold_nw: c("m_PlayerDataGlobal.m_iGoldNetWorth"),
            denies: c("m_PlayerDataGlobal.m_iDenies"),
            hero_damage: c("m_PlayerDataGlobal.m_iHeroDamage"),
            hero_healing: c("m_PlayerDataGlobal.m_iHeroHealing"),
            obj_damage: c("m_PlayerDataGlobal.m_iObjectiveDamage"),
            self_healing: c("m_PlayerDataGlobal.m_iSelfHealing"),
            kill_streak: c("m_PlayerDataGlobal.m_iKillStreak"),
            last_hits: c("m_PlayerDataGlobal.m_iLastHits"),
            level: c("m_PlayerDataGlobal.m_iLevel"),
            kills: c("m_PlayerDataGlobal.m_iPlayerKills"),
            deaths: c("m_PlayerDataGlobal.m_iDeaths"),
            assists: c("m_PlayerDataGlobal.m_iPlayerAssists"),
            boon_count: c("m_PlayerDataGlobal.m_iBoonCount")
                .or_else(|| c("m_PlayerDataGlobal.m_nBoonCount"))
                .or_else(|| c("m_iBoonCount"))
                .or_else(|| c("m_nBoonCount")),
        }
    }
}

/// Append inventories directly to Arrow; keep no allocation per player row.
struct UpgradeCols {
    reader: Option<boon_parser::replay_inputs::UpgradeReader>,
    builder: ListPrimitiveChunkedBuilder<UInt32Type>,
}

impl Default for UpgradeCols {
    fn default() -> Self {
        Self {
            reader: None,
            builder: ListPrimitiveChunkedBuilder::new("upgrade_ids".into(), 0, 0, DataType::UInt32),
        }
    }
}

impl UpgradeCols {
    fn append(&mut self, ctx: &boon_parser::Context, controller: &boon_parser::Entity) {
        let reader = self.reader.get_or_insert_with(|| {
            boon_parser::replay_inputs::UpgradeReader::new(
                ctx.serializers().get(&controller.class_name),
            )
        });
        match reader.read(controller) {
            Some(ids) => self.builder.append_slice(ids),
            None => self.builder.append_null(),
        }
    }
}

/// Player positions used by analyses that do not need all player-tick columns.
#[derive(Default)]
pub(super) struct PlayerPositionCols {
    pub(super) tick: Vec<i32>,
    pub(super) hero_id: Vec<i64>,
    pub(super) x: Vec<f32>,
    pub(super) y: Vec<f32>,
}

impl PlayerPositionCols {
    pub(super) fn collect_tick(&mut self, ctx: &boon_parser::Context, keys: &PtKeys) {
        for (_, controller) in ctx
            .entities()
            .iter()
            .filter(|(_, entity)| entity.class_name.as_ref() == "CCitadelPlayerController")
        {
            let Some((_, pawn, hero_id)) = keys.player_pawn(ctx.entities(), controller) else {
                continue;
            };
            let [x, y, _] = world_position(
                pawn,
                [keys.cell_x, keys.cell_y, keys.cell_z],
                [keys.vec_x, keys.vec_y, keys.vec_z],
            );
            self.tick.push(ctx.tick());
            self.hero_id.push(hero_id);
            self.x.push(x);
            self.y.push(y);
        }
    }

    pub(super) fn into_dataframe(self) -> PyResult<DataFrame> {
        df_from_columns(vec![
            numeric_column("tick", self.tick),
            numeric_column("hero_id", self.hero_id),
            numeric_column("x", self.x),
            numeric_column("y", self.y),
        ])
        .map_err(|error| {
            InvalidDemoError::new_err(format!("Failed to create position DataFrame: {error}"))
        })
    }
}

/// Live barrier remaining, decoded from each pawn's persistent
/// `modifier_barrier_tracker` entry in the `ActiveModifiers` string table.
/// Deadlock stores barrier capacity in `float1` and the current amount in
/// `float2`; demos without that tracker naturally stay at zero.
pub(super) const BARRIER_TRACKER_MODIFIER_ID: u32 = 4_267_845_006; // modifier_barrier_tracker

/// Recorded barrier changes, independent of entity seeking or segment boundaries.
#[derive(Default)]
pub(super) struct BarrierTimeline {
    values: HashMap<u32, Vec<(i32, f32)>>,
    serials: HashMap<u32, u32>,
    cursor: Option<boon_parser::demo::ModifierCursor>,
}

impl BarrierTimeline {
    pub(super) fn covers(&self, tick: i32) -> bool {
        self.cursor
            .as_ref()
            .is_some_and(|cursor| cursor.covers(tick))
    }

    pub(super) fn extend_through(
        &mut self,
        parser: &boon_parser::Parser,
        tick: i32,
    ) -> boon_parser::Result<()> {
        if self.covers(tick) {
            return Ok(());
        }
        let cursor =
            parser.visit_modifier_changes_through(self.cursor.take(), tick, |at, change| {
                self.apply(at, change);
            });
        match cursor {
            Ok(cursor) => {
                self.cursor = Some(cursor);
                Ok(())
            }
            Err(error) => {
                // A retry must never append to a partially applied packet stream.
                *self = Self::default();
                Err(error)
            }
        }
    }

    pub(super) fn apply(&mut self, tick: i32, change: boon_parser::ModifierChange) {
        let entry = &change.entry;
        let parent = entry
            .parent
            .filter(|&h| boon_parser::protobuf_handle_index(Some(h)).is_some());
        if change.kind == boon_parser::ModifierChangeKind::Removed
            || entry.modifier_subclass != Some(BARRIER_TRACKER_MODIFIER_ID)
            || parent.is_none()
        {
            if let Some(parent) = self.serials.remove(&change.serial) {
                self.record(tick, parent, 0.0);
            }
            return;
        }
        let parent = parent.expect("validated tracker parent");
        if let Some(old_parent) = self.serials.insert(change.serial, parent)
            && old_parent != parent
        {
            self.record(tick, old_parent, 0.0);
        }
        // One pool tracker per pawn. A late removal of a replaced serial must
        // not erase the new tracker's value. Keep one active tracker per pawn.
        self.serials
            .retain(|&serial, owner| serial == change.serial || *owner != parent);
        let remaining = entry
            .float2
            .filter(|value| value.is_finite())
            .unwrap_or_default()
            .max(0.0);
        self.record(tick, parent, remaining);
    }

    fn record(&mut self, tick: i32, parent: u32, remaining: f32) {
        let values = self.values.entry(parent).or_default();
        if let Some(last) = values.last_mut() {
            if last.0 == tick {
                last.1 = remaining;
                return;
            }
            if last.1 == remaining {
                return;
            }
        }
        values.push((tick, remaining));
    }

    pub(super) fn remaining(&self, tick: i32, pawn_handle: u32) -> f32 {
        // Keep the handle's generation: a reused entity index is a new pawn.
        self.values
            .get(&pawn_handle)
            .and_then(|values| {
                let end = values.partition_point(|&(at, _)| at <= tick);
                end.checked_sub(1).map(|index| values[index].1)
            })
            .unwrap_or_default()
    }
}

/// Column vectors accumulated for `player_ticks`. Keep the full pawn handle
/// until the independent modifier scan has finished building the barrier timeline.
#[derive(Default)]
pub(super) struct PtCols {
    pub(super) steam_id: Vec<Option<u64>>,
    pub(super) ammo_fraction: Vec<Option<f32>>,
    pub(super) tick: Vec<i32>,
    pub(super) hero_id: Vec<i64>,
    pub(super) x: Vec<f32>,
    pub(super) y: Vec<f32>,
    pub(super) z: Vec<f32>,
    pub(super) pitch: Vec<f32>,
    pub(super) yaw: Vec<f32>,
    pub(super) roll: Vec<f32>,
    pub(super) in_regen_zone: Vec<bool>,
    pub(super) in_item_shop: Vec<bool>,
    pub(super) death_time: Vec<f32>,
    pub(super) last_spawn_time: Vec<f32>,
    pub(super) respawn_time: Vec<f32>,
    pub(super) health: Vec<i64>,
    pub(super) max_health: Vec<i64>,
    pawn_handles: Vec<u32>,
    pub(super) lifestate: Vec<i64>,
    pub(super) souls: Vec<i64>,
    pub(super) spent_souls: Vec<i64>,
    pub(super) combat_end: Vec<f32>,
    pub(super) combat_last_dmg: Vec<f32>,
    pub(super) combat_start: Vec<f32>,
    pub(super) dmg_dealt_end: Vec<f32>,
    pub(super) dmg_dealt_last: Vec<f32>,
    pub(super) dmg_dealt_start: Vec<f32>,
    pub(super) dmg_taken_end: Vec<f32>,
    pub(super) dmg_taken_last: Vec<f32>,
    pub(super) dmg_taken_start: Vec<f32>,
    pub(super) time_revealed: Vec<f32>,
    pub(super) build_id: Vec<i64>,
    pub(super) is_alive: Vec<bool>,
    pub(super) has_rebirth: Vec<bool>,
    pub(super) has_rejuvenator: Vec<bool>,
    pub(super) has_ultimate: Vec<bool>,
    pub(super) health_regen: Vec<f32>,
    pub(super) ult_cd_start: Vec<f32>,
    pub(super) ult_cd_end: Vec<f32>,
    pub(super) ap_nw: Vec<i64>,
    pub(super) gold_nw: Vec<i64>,
    pub(super) denies: Vec<i64>,
    pub(super) hero_damage: Vec<i64>,
    pub(super) hero_healing: Vec<i64>,
    pub(super) obj_damage: Vec<i64>,
    pub(super) self_healing: Vec<i64>,
    pub(super) kill_streak: Vec<i64>,
    pub(super) last_hits: Vec<i64>,
    pub(super) level: Vec<i64>,
    pub(super) kills: Vec<i64>,
    pub(super) deaths: Vec<i64>,
    pub(super) assists: Vec<i64>,
    pub(super) boon_count: Vec<Option<i64>>,
    upgrade_ids: UpgradeCols,
}

impl PtCols {
    /// Append one snapshot row per resolved hero, including dead heroes.
    pub(super) fn collect_tick(
        &mut self,
        ctx: &boon_parser::Context,
        k: &PtKeys,
        ammo: &HashMap<u32, Option<f32>>,
        controllers: &EntitySlots,
    ) {
        for ctrl in controllers.iter(ctx) {
            let Some((pawn_handle, pawn, hid)) = k.player_pawn(ctx.entities(), ctrl) else {
                continue;
            };
            self.steam_id.push(match ctrl.field_value(k.steam_id) {
                Some(boon_parser::FieldValue::U64(id)) if *id != 0 => Some(*id),
                _ => None,
            });
            self.ammo_fraction
                .push(ammo.get(&pawn_handle).copied().flatten());
            self.tick.push(ctx.tick());
            self.hero_id.push(hid);
            let [x, y, z] = world_position(
                pawn,
                [k.cell_x, k.cell_y, k.cell_z],
                [k.vec_x, k.vec_y, k.vec_z],
            );
            self.x.push(x);
            self.y.push(y);
            self.z.push(z);
            let a = pawn.get_qangle(k.camera);
            self.pitch.push(a[0]);
            self.yaw.push(a[1]);
            self.roll.push(a[2]);
            self.in_regen_zone.push(pawn.get_bool(k.in_regen));
            self.in_item_shop.push(pawn.get_bool(k.in_item_shop));
            self.death_time.push(pawn.get_f32(k.death_time));
            self.last_spawn_time.push(pawn.get_f32(k.last_spawn));
            self.respawn_time.push(pawn.get_f32(k.respawn));
            self.health.push(pawn.get_i64(k.health));
            let eff = ctrl.get_i64(k.health_max);
            self.max_health.push(if eff > 0 {
                eff
            } else {
                pawn.get_i64(k.max_health)
            });
            self.pawn_handles.push(pawn_handle);
            let level = ctrl.get_i64(k.level);
            self.lifestate.push(pawn.get_i64(k.lifestate));
            self.souls.push(pawn.get_i64(k.souls));
            self.spent_souls.push(pawn.get_i64(k.spent_souls));
            self.combat_end.push(pawn.get_f32(k.combat_end));
            self.combat_last_dmg.push(pawn.get_f32(k.combat_last_dmg));
            self.combat_start.push(pawn.get_f32(k.combat_start));
            self.dmg_dealt_end.push(pawn.get_f32(k.dmg_dealt_end));
            self.dmg_dealt_last.push(pawn.get_f32(k.dmg_dealt_last));
            self.dmg_dealt_start.push(pawn.get_f32(k.dmg_dealt_start));
            self.dmg_taken_end.push(pawn.get_f32(k.dmg_taken_end));
            self.dmg_taken_last.push(pawn.get_f32(k.dmg_taken_last));
            self.dmg_taken_start.push(pawn.get_f32(k.dmg_taken_start));
            self.time_revealed.push(pawn.get_f32(k.time_revealed));
            self.build_id.push(pawn.get_i64(k.build_id));
            self.is_alive.push(ctrl.get_bool(k.alive));
            self.has_rebirth.push(ctrl.get_bool(k.rebirth));
            self.has_rejuvenator.push(ctrl.get_bool(k.rejuvenator));
            self.has_ultimate.push(ctrl.get_bool(k.ultimate));
            self.health_regen.push(ctrl.get_f32(k.health_regen));
            // Column start ← field CooldownEnd, column end ← field CooldownStart
            // (kept identical to the serial builder).
            self.ult_cd_start.push(ctrl.get_f32(k.ult_cd_end));
            self.ult_cd_end.push(ctrl.get_f32(k.ult_cd_start));
            self.ap_nw.push(ctrl.get_i64(k.ap_nw));
            self.gold_nw.push(ctrl.get_i64(k.gold_nw));
            self.denies.push(ctrl.get_i64(k.denies));
            self.hero_damage.push(ctrl.get_i64(k.hero_damage));
            self.hero_healing.push(ctrl.get_i64(k.hero_healing));
            self.obj_damage.push(ctrl.get_i64(k.obj_damage));
            self.self_healing.push(ctrl.get_i64(k.self_healing));
            self.kill_streak.push(ctrl.get_i64(k.kill_streak));
            self.last_hits.push(ctrl.get_i64(k.last_hits));
            self.level.push(level);
            self.kills.push(ctrl.get_i64(k.kills));
            self.deaths.push(ctrl.get_i64(k.deaths));
            self.assists.push(ctrl.get_i64(k.assists));
            self.boon_count.push(k.boon_count.and_then(|key| {
                let value = ctrl.field_value(Some(key))?;
                match value {
                    boon_parser::FieldValue::I32(n) => Some(i64::from(*n)),
                    boon_parser::FieldValue::U32(n) => Some(i64::from(*n)),
                    boon_parser::FieldValue::I64(n) => Some(*n),
                    boon_parser::FieldValue::U64(n) => i64::try_from(*n).ok(),
                    _ => None,
                }
            }));
            self.upgrade_ids.append(ctx, ctrl);
        }
    }

    /// Build the `player_ticks` DataFrame. Column order/names must match `load()`.
    pub(super) fn into_dataframe(mut self, barriers: &BarrierTimeline) -> PyResult<DataFrame> {
        let barrier = self
            .pawn_handles
            .into_iter()
            .zip(&self.tick)
            .map(|(handle, &tick)| barriers.remaining(tick, handle))
            .collect();
        let upgrade_ids = self.upgrade_ids.builder.finish();
        df_from_columns(vec![
            numeric_column("tick", self.tick),
            Column::new("steam_id".into(), self.steam_id),
            Column::new("ammo_fraction".into(), self.ammo_fraction),
            numeric_column("hero_id", self.hero_id),
            numeric_column("x", self.x),
            numeric_column("y", self.y),
            numeric_column("z", self.z),
            numeric_column("pitch", self.pitch),
            numeric_column("yaw", self.yaw),
            numeric_column("roll", self.roll),
            Column::new("in_regen_zone".into(), self.in_regen_zone),
            Column::new("in_item_shop".into(), self.in_item_shop),
            numeric_column("death_time", self.death_time),
            numeric_column("last_spawn_time", self.last_spawn_time),
            numeric_column("respawn_time", self.respawn_time),
            numeric_column("health", self.health),
            numeric_column("max_health", self.max_health),
            numeric_column("barrier", barrier),
            numeric_column("lifestate", self.lifestate),
            numeric_column("souls", self.souls),
            numeric_column("spent_souls", self.spent_souls),
            numeric_column("in_combat_end_time", self.combat_end),
            numeric_column("in_combat_last_damage_time", self.combat_last_dmg),
            numeric_column("in_combat_start_time", self.combat_start),
            numeric_column("player_damage_dealt_end_time", self.dmg_dealt_end),
            numeric_column("player_damage_dealt_last_damage_time", self.dmg_dealt_last),
            numeric_column("player_damage_dealt_start_time", self.dmg_dealt_start),
            numeric_column("player_damage_taken_end_time", self.dmg_taken_end),
            numeric_column("player_damage_taken_last_damage_time", self.dmg_taken_last),
            numeric_column("player_damage_taken_start_time", self.dmg_taken_start),
            numeric_column("time_revealed_by_npc", self.time_revealed),
            numeric_column("build_id", self.build_id),
            Column::new("is_alive".into(), self.is_alive),
            Column::new("has_rebirth".into(), self.has_rebirth),
            Column::new("has_rejuvenator".into(), self.has_rejuvenator),
            Column::new("has_ultimate_trained".into(), self.has_ultimate),
            numeric_column("health_regen", self.health_regen),
            numeric_column("ultimate_cooldown_start", self.ult_cd_start),
            numeric_column("ultimate_cooldown_end", self.ult_cd_end),
            numeric_column("ap_net_worth", self.ap_nw),
            numeric_column("gold_net_worth", self.gold_nw),
            numeric_column("denies", self.denies),
            numeric_column("hero_damage", self.hero_damage),
            numeric_column("hero_healing", self.hero_healing),
            numeric_column("objective_damage", self.obj_damage),
            numeric_column("self_healing", self.self_healing),
            numeric_column("kill_streak", self.kill_streak),
            numeric_column("last_hits", self.last_hits),
            numeric_column("level", self.level),
            numeric_column("kills", self.kills),
            numeric_column("deaths", self.deaths),
            numeric_column("assists", self.assists),
            Column::new("boon_count".into(), self.boon_count),
            upgrade_ids.into_column(),
        ])
        .map_err(|e| InvalidDemoError::new_err(format!("Failed to create DataFrame: {e}")))
    }
}

/// `world_ticks` field keys (on `CCitadelGameRulesProxy`).
#[derive(Clone, Copy, Default)]
pub(super) struct WkKeys {
    pub(super) is_paused: Option<u64>,
    pub(super) next_midboss: Option<u64>,
}

impl WkKeys {
    pub(super) fn rules<'a>(
        &self,
        ctx: &'a boon_parser::Context,
    ) -> Option<&'a boon_parser::Entity> {
        ctx.entities()
            .iter()
            .find_map(|(_, e)| (e.class_name.as_ref() == "CCitadelGameRulesProxy").then_some(e))
    }

    pub(super) const PATHS: [&str; 2] = [
        "m_pGameRules.m_bGamePaused",
        "m_pGameRules.m_tNextMidBossSpawnTime",
    ];

    pub(super) fn resolve(ctx: &boon_parser::Context) -> Self {
        let s = ctx.serializers().get("CCitadelGameRulesProxy");
        let [is_paused, next_midboss] =
            Self::PATHS.map(|path| s.and_then(|s| s.resolve_field_key(path)));
        Self {
            is_paused,
            next_midboss,
        }
    }
}

/// `world_ticks` column vectors (one row per tick).
#[derive(Default)]
pub(super) struct WtCols {
    pub(super) tick: Vec<i32>,
    pub(super) is_paused: Vec<bool>,
    pub(super) next_midboss: Vec<f32>,
}

impl WtCols {
    pub(super) fn collect_tick(&mut self, ctx: &boon_parser::Context, k: &WkKeys) {
        if let Some(e) = k.rules(ctx) {
            self.tick.push(ctx.tick());
            self.is_paused.push(e.get_bool(k.is_paused));
            self.next_midboss.push(e.get_f32(k.next_midboss));
        }
    }

    pub(super) fn into_dataframe(self) -> PyResult<DataFrame> {
        df_from_columns(vec![
            numeric_column("tick", self.tick),
            Column::new("is_paused".into(), self.is_paused),
            numeric_column("next_midboss", self.next_midboss),
        ])
        .map_err(|e| InvalidDemoError::new_err(format!("Failed to create DataFrame: {e}")))
    }
}

/// `troopers` field keys (on `CNPC_Trooper` / `CNPC_TrooperBoss`).
#[derive(Clone, Copy, Default, PartialEq)]
pub(super) struct TkKeys {
    pub(super) health: Option<u64>,
    pub(super) max_health: Option<u64>,
    pub(super) team_num: Option<u64>,
    pub(super) lane: Option<u64>,
    pub(super) lifestate: Option<u64>,
    pub(super) vec_x: Option<u64>,
    pub(super) vec_y: Option<u64>,
    pub(super) vec_z: Option<u64>,
    pub(super) cell_x: Option<u64>,
    pub(super) cell_y: Option<u64>,
    pub(super) cell_z: Option<u64>,
}

pub(super) const TROOPER_CLASSES: [&str; 2] = ["CNPC_Trooper", "CNPC_TrooperBoss"];
pub(super) const TROOPER_PATHS: [&str; 11] = [
    "m_iHealth",
    "m_iMaxHealth",
    "m_iTeamNum",
    "m_iLane",
    "m_lifeState",
    POSITION_PAWN_PATHS[1],
    POSITION_PAWN_PATHS[2],
    POSITION_PAWN_PATHS[3],
    POSITION_PAWN_PATHS[4],
    POSITION_PAWN_PATHS[5],
    POSITION_PAWN_PATHS[6],
];

impl TkKeys {
    pub(super) fn resolve(ctx: &boon_parser::Context) -> Self {
        TROOPER_CLASSES
            .iter()
            .find_map(|name| ctx.serializers().get(name))
            .map(Self::from_serializer)
            .unwrap_or_default()
    }

    pub(super) fn from_serializer(s: &boon_parser::Serializer) -> Self {
        let [
            health,
            max_health,
            team_num,
            lane,
            lifestate,
            vec_x,
            vec_y,
            vec_z,
            cell_x,
            cell_y,
            cell_z,
        ] = TROOPER_PATHS.map(|path| s.resolve_field_key(path));
        Self {
            health,
            max_health,
            team_num,
            lane,
            lifestate,
            vec_x,
            vec_y,
            vec_z,
            cell_x,
            cell_y,
            cell_z,
        }
    }
}

/// `troopers` column vectors (one row per alive lane trooper per tick).
#[derive(Default)]
pub(super) struct TrCols {
    pub(super) tick: Vec<i32>,
    pub(super) ttype: Vec<&'static str>,
    pub(super) team_num: Vec<i64>,
    pub(super) lane: Vec<i64>,
    pub(super) health: Vec<i64>,
    pub(super) max_health: Vec<i64>,
    pub(super) x: Vec<f32>,
    pub(super) y: Vec<f32>,
    pub(super) z: Vec<f32>,
    pub(super) entity_id: Vec<i32>,
}

impl TrCols {
    pub(super) fn collect_tick(&mut self, ctx: &boon_parser::Context, k: &TkKeys) {
        for (_, entity) in ctx.entities().iter() {
            if entity.active {
                self.collect_entity(ctx.tick(), entity, k);
            }
        }
    }

    pub(super) fn collect_entity(&mut self, tick: i32, e: &boon_parser::Entity, k: &TkKeys) {
        let ttype = match e.class_name.as_ref() {
            "CNPC_Trooper" => "trooper",
            "CNPC_TrooperBoss" => "trooper_boss",
            _ => return,
        };
        let max_hp = e.get_i64(k.max_health);
        if max_hp == 0 {
            return;
        }
        if e.get_i64(k.lifestate) != 0 {
            return;
        }
        self.tick.push(tick);
        self.ttype.push(ttype);
        self.team_num.push(e.get_i64(k.team_num));
        self.lane.push(e.get_i64(k.lane));
        self.health.push(e.get_i64(k.health));
        self.max_health.push(max_hp);
        let [x, y, z] = world_position(
            e,
            [k.cell_x, k.cell_y, k.cell_z],
            [k.vec_x, k.vec_y, k.vec_z],
        );
        self.x.push(x);
        self.y.push(y);
        self.z.push(z);
        self.entity_id.push(e.index);
    }

    pub(super) fn into_dataframe(self) -> PyResult<DataFrame> {
        df_from_columns(vec![
            numeric_column("tick", self.tick),
            Column::new("trooper_type".into(), self.ttype),
            numeric_column("team_num", self.team_num),
            numeric_column("lane", self.lane),
            numeric_column("health", self.health),
            numeric_column("max_health", self.max_health),
            numeric_column("x", self.x),
            numeric_column("y", self.y),
            numeric_column("z", self.z),
            numeric_column("entity_id", self.entity_id),
        ])
        .map_err(|e| InvalidDemoError::new_err(format!("Failed to create DataFrame: {e}")))
    }
}

/// Which snapshot datasets a parallel pass should collect.
#[derive(Clone, Copy, Default)]
pub(super) struct SnapWants {
    pub(super) player_ticks: bool,
    pub(super) world_ticks: bool,
    pub(super) troopers: bool,
}

impl SnapWants {
    pub(super) fn any(self) -> bool {
        self.player_ticks || self.world_ticks || self.troopers
    }
}

/// All snapshot field keys, resolved once from the send tables.
pub(super) struct SnapKeys {
    pub(super) ammo: AmmoKeys,
    pub(super) pt: PtKeys,
    pub(super) wk: WkKeys,
    pub(super) tk: TkKeys,
}

pub(super) type SnapshotFrames = (Option<DataFrame>, Option<DataFrame>, Option<DataFrame>);

/// One segment's accumulated snapshot columns.
#[derive(Default)]
pub(super) struct SegSnap {
    ammo_by_owner: HashMap<u32, Option<f32>>,
    pub(super) pt: PtCols,
    pub(super) wt: WtCols,
    pub(super) tr: TrCols,
}

impl SegSnap {
    pub(super) fn into_frames(
        self,
        wants: SnapWants,
        barriers: Option<&BarrierTimeline>,
    ) -> PyResult<SnapshotFrames> {
        Ok((
            wants
                .player_ticks
                .then(|| {
                    self.pt
                        .into_dataframe(barriers.expect("player snapshots have a barrier timeline"))
                })
                .transpose()?,
            wants
                .world_ticks
                .then(|| self.wt.into_dataframe())
                .transpose()?,
            wants
                .troopers
                .then(|| self.tr.into_dataframe())
                .transpose()?,
        ))
    }

    pub(super) fn collect_tick(
        &mut self,
        ctx: &boon_parser::Context,
        keys: &SnapKeys,
        wants: SnapWants,
        slots: &PlayerSlots,
    ) {
        if wants.player_ticks {
            keys.ammo
                .collect(slots.weapons.iter(ctx), &mut self.ammo_by_owner);
            self.pt
                .collect_tick(ctx, &keys.pt, &self.ammo_by_owner, &slots.controllers);
        }
        if wants.world_ticks {
            self.wt.collect_tick(ctx, &keys.wk);
        }
        if wants.troopers {
            self.tr.collect_tick(ctx, &keys.tk);
        }
    }
}

/// Which ticks a snapshot pass collects rows at. Resolved up front so it is
/// independent of how the demo is split into parallel segments.
pub(super) enum TickPredicate {
    /// Every tick.
    All,
    /// Every tick within `[start, end]`.
    Window { start: i32, end: i32 },
    /// The explicit tick set, within `[start, end]`.
    Set {
        ticks: std::collections::HashSet<i32>,
        start: i32,
        end: i32,
    },
}

impl TickPredicate {
    /// The requested interval, including any explicit window around a tick set.
    pub(super) fn bounds(&self) -> Option<(i32, i32)> {
        match self {
            Self::All => Some((i32::MIN, i32::MAX)),
            Self::Window { start, end } => (start <= end).then_some((*start, *end)),
            Self::Set { ticks, start, end } => {
                let mut selected = ticks.iter().copied().filter(|t| t >= start && t <= end);
                let first = selected.next()?;
                Some(selected.fold((first, first), |(lo, hi), t| (lo.min(t), hi.max(t))))
            }
        }
    }

    /// Full snapshot frames are appended in tick order, including across chunks.
    /// Slice windows without copying wide player/inventory columns.
    pub(super) fn select(&self, frame: &DataFrame) -> PyResult<DataFrame> {
        let Some((first, last)) = self.bounds() else {
            return Ok(frame.slice(0, 0));
        };
        let ticks = frame
            .column("tick")
            .and_then(|col| col.i32())
            .map_err(to_py_err_frame)?;
        let lower_bound = |tick: i32, inclusive: bool| {
            let (mut lo, mut hi) = (0, ticks.len());
            while lo < hi {
                let mid = lo + (hi - lo) / 2;
                let value = ticks.get(mid).expect("snapshot ticks are non-null");
                if value < tick || (inclusive && value == tick) {
                    lo = mid + 1;
                } else {
                    hi = mid;
                }
            }
            lo
        };
        let start = lower_bound(first, false);
        let len = lower_bound(last, true) - start;
        let slice = frame.slice(start as i64, len);
        if !matches!(self, Self::Set { .. }) || first == last || len == 0 {
            return Ok(slice);
        }
        // Check the tick set once per tick, not once per player or trooper.
        let mut previous = None;
        let mut keep = false;
        let mask = BooleanChunked::from_iter_values(
            PlSmallStr::EMPTY,
            ticks.slice(start as i64, len).into_no_null_iter().map(|t| {
                if previous != Some(t) {
                    previous = Some(t);
                    keep = self.matches(t);
                }
                keep
            }),
        );
        slice.filter(&mask).map_err(to_py_err_frame)
    }

    /// Only player and world queries may restart at arbitrary full packets.
    /// Troopers need their own verified restart strategy. Segment ends are exclusive.
    pub(super) fn ranges(
        &self,
        offsets: &[(usize, i32)],
        segments: usize,
    ) -> Vec<(Option<usize>, i32)> {
        let Some((first, last)) = self.bounds() else {
            return Vec::new();
        };
        let restart = |t| offsets.partition_point(|&(_, tick)| tick <= t);
        let offset = |index: usize| index.checked_sub(1).map(|i| offsets[i].0);
        // Group sparse requests by keyframe and avoid decoding the gaps.
        if let Self::Set { ticks, .. } = self
            && ticks.len() <= offsets.len()
        {
            let mut selected: Vec<_> = ticks
                .iter()
                .copied()
                .filter(|&tick| first <= tick && tick <= last)
                .collect();
            selected.sort_unstable();
            return selected
                .chunk_by(|&a, &b| restart(a) == restart(b))
                .map(|group| {
                    (
                        offset(restart(group[0])),
                        group[group.len() - 1].saturating_add(1),
                    )
                })
                .collect();
        }
        // Keep the normal segment boundaries inside wider requests.
        let mut ranges = segment_ranges(offsets, segments);
        let stop = last.saturating_add(1);
        let mut start_tick = i32::MIN;
        ranges.retain_mut(|(start, end)| {
            let overlaps = *end > first && start_tick <= last;
            if overlaps && start_tick < first {
                *start = offset(restart(first));
            }
            start_tick = *end;
            *end = (*end).min(stop);
            overlaps
        });
        ranges
    }

    /// Only trade a decode worker for a concurrent barrier scan when the
    /// requested rows cover at most one eighth of the match. The estimate
    /// affects scheduling only, never which ticks are read.
    pub(super) fn is_sparse(&self, total_ticks: i32) -> bool {
        let budget = total_ticks.max(0) as usize / 8;
        match self {
            Self::All => false,
            Self::Window { start, end } => (end.abs_diff(*start) as usize) < budget,
            Self::Set { ticks, .. } => ticks.len() <= budget,
        }
    }

    #[inline]
    pub(super) fn matches(&self, t: i32) -> bool {
        match self {
            TickPredicate::All => true,
            TickPredicate::Window { start, end } => t >= *start && t <= *end,
            TickPredicate::Set { ticks, start, end } => {
                t >= *start && t <= *end && ticks.contains(&t)
            }
        }
    }
}

fn to_py_err_frame(error: PolarsError) -> PyErr {
    InvalidDemoError::new_err(format!("Failed to select cached snapshot rows: {error}"))
}

#[cfg(test)]
mod tests {
    use super::{PtKeys, TickPredicate};
    use boon_parser::{ENTITY_HANDLE_INDEX_MASK, Entity, EntityContainer, FieldValue};

    #[test]
    fn windows_restart_before_the_first_tick_and_include_the_last_tick() {
        let offsets = [(100, 10), (200, 20), (300, 30), (400, 40)];
        let ranges = |start, end| TickPredicate::Window { start, end }.ranges(&offsets, 2);
        assert_eq!(ranges(1, 9), [(None, 10)]);
        assert_eq!(ranges(25, 30), [(Some(200), 30), (Some(300), 31)]);
        assert_eq!(ranges(30, 30), [(Some(300), 31)]);
        assert_eq!(ranges(41, i32::MAX), [(Some(400), i32::MAX)]);
        assert!(ranges(40, 39).is_empty());
    }

    #[test]
    fn sparse_ticks_share_restarts_and_skip_unrequested_packets() {
        let offsets = [(10, 100), (20, 200), (30, 300), (40, 400), (50, 500)];
        let selected = TickPredicate::Set {
            ticks: [9, 107, 102, 402, 599].into(),
            start: 10,
            end: 500,
        };
        assert_eq!(
            selected.ranges(&offsets, 1),
            [(Some(10), 108), (Some(40), 403)]
        );
        assert_eq!(selected.ranges(&[], 1), [(None, 403)]);
    }

    #[test]
    fn prefer_hero_pawn_and_fall_back_only_to_a_valid_player_pawn() {
        let mut keys = PtKeys {
            pawn_handles: [Some(1), Some(2)],
            hero_id: Some(3),
            ..Default::default()
        };
        let mut entities = EntityContainer::new();
        for (index, class, hero) in [
            (10, "CCitadelPlayerPawn", 79),
            (11, "CCitadelPlayerPawn", 52),
            (12, "CCitadelObserverPawn", 79),
            (13, "CCitadelPlayerPawn", 0),
        ] {
            let fields = [(3, FieldValue::I64(hero))].into_iter().collect();
            entities
                .insert(Entity::from_fields(index, 0, 1, class, true, fields).unwrap())
                .unwrap();
        }
        let resolve = |keys: &PtKeys, hero: Option<u32>, generic: u32| {
            let mut controller = Entity::from_fields(
                1,
                0,
                2,
                "CCitadelPlayerController",
                true,
                Default::default(),
            )
            .unwrap();
            if let Some(handle) = hero {
                controller.fields.insert(1, FieldValue::U32(handle));
            }
            controller.fields.insert(2, FieldValue::U32(generic));
            keys.player_pawn(&entities, &controller)
                .map(|(handle, _, id)| (handle, id))
        };

        assert_eq!(resolve(&keys, Some(10), 11), Some((10, 79)));
        assert_eq!(resolve(&keys, Some(10), 12), Some((10, 79)));
        let stale = (ENTITY_HANDLE_INDEX_MASK + 1) | 10;
        for hero in [None, Some(u32::MAX), Some(stale), Some(12), Some(13)] {
            assert_eq!(resolve(&keys, hero, 11), Some((11, 52)));
            assert_eq!(resolve(&keys, hero, 12), None);
        }
        keys.pawn_handles[0] = None;
        assert_eq!(resolve(&keys, Some(10), 11), Some((11, 52)));
    }
}
