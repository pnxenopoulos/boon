use boon_parser::ability_ticks::{ABILITY_PROPERTIES, AbilityTracker};
use boon_parser::ability_usages::{USAGE_PROPERTIES, UsageTracker};
use boon_parser::melee_attacks::{MELEE_CLASS, MELEE_PROPERTIES, MeleeTracker};
use boon_parser::rift::RiftTracker;
use boon_parser::world_position;

use crate::*;

mod columns;

const PAWN_HERO_PROPERTIES: &[&str] = &[HERO_ID_PATH];

#[pymethods]
impl Demo {
    /// Load and cache selected Boon datasets using compatible parser passes.
    ///
    /// Args:
    ///     *datasets: One or more names returned by Demo.available_datasets().
    ///
    /// Returns:
    ///     None. Read the cached frames through the matching Demo properties.
    ///
    /// Raises:
    ///     ValueError: A dataset name is unknown.
    ///     NotStreetBrawlError: A Street Brawl dataset is requested for another mode.
    ///     InvalidDemoError: Requested replay state cannot be decoded.
    ///
    /// Notes:
    ///     Compatible events and world ticks can share a replay pass. Player
    ///     and trooper snapshots use parallel segments. Zipline tables share
    ///     a cached history. Previously loaded frames are reused.
    ///
    /// Examples:
    ///     >>> from boon import Demo
    ///     >>> demo = Demo("match.dem", preload=False)
    ///     >>> demo.load("kills", "damage")
    ///     >>> print(demo.kills)
    #[pyo3(signature = (*datasets))]
    pub(crate) fn load(&mut self, py: Python<'_>, datasets: Vec<String>) -> PyResult<()> {
        let datasets: Vec<Dataset> = datasets
            .iter()
            .map(|name| name.parse())
            .collect::<PyResult<_>>()?;
        self.load_datasets(py, &datasets)
    }
}

impl Demo {
    pub(super) fn load_datasets(&mut self, py: Python<'_>, datasets: &[Dataset]) -> PyResult<()> {
        // Check game mode for street brawl datasets
        if datasets.iter().any(|dataset| dataset.is_street_brawl()) && self.game_mode != 4 {
            return Err(NotStreetBrawlError::new_err(
                "Street brawl datasets are only available for street brawl demos (game_mode=4)",
            ));
        }

        if datasets.contains(&Dataset::ZiplineNodes) || datasets.contains(&Dataset::ZiplineChanges)
        {
            py.detach(|| self.ensure_zipline_frames())?;
        }

        let mut pending = [false; Dataset::ALL.len()];
        let mut request = |dataset: Dataset| {
            pending[dataset as usize] = self.cached_datasets[dataset].is_none();
        };
        for &dataset in datasets {
            request(dataset);
        }
        // Each group shares a replay pass, even when the requested member is already cached.
        for group in [
            &[Dataset::Kills, Dataset::Abilities][..],
            &[
                Dataset::AbilityUpgrades,
                Dataset::ItemPurchases,
                Dataset::Chat,
            ],
        ] {
            if group.iter().any(|dataset| datasets.contains(dataset)) {
                for &dataset in group {
                    request(dataset);
                }
            }
        }

        let mut take_snapshot = |dataset: Dataset| std::mem::take(&mut pending[dataset as usize]);
        let mut snapshots = SnapWants {
            player_ticks: take_snapshot(Dataset::PlayerTicks),
            world_ticks: take_snapshot(Dataset::WorldTicks),
            troopers: take_snapshot(Dataset::Troopers),
        };
        // If world state is the only missing snapshot, collect it in the
        // pending serial pass. Otherwise keep the parallel snapshot group.
        let load_world = snapshots.world_ticks
            && !snapshots.player_ticks
            && !snapshots.troopers
            && pending.contains(&true);
        if load_world {
            snapshots.world_ticks = false;
        }
        let needs = |dataset: Dataset| pending[dataset as usize];
        let load_abilities = needs(Dataset::Abilities);
        let load_kills = needs(Dataset::Kills);
        let load_damage = needs(Dataset::Damage);
        let load_flex_slots = needs(Dataset::FlexSlots);
        let load_ability_upgrades = needs(Dataset::AbilityUpgrades);
        let load_item_purchases = needs(Dataset::ItemPurchases);
        let load_chat = needs(Dataset::Chat);
        let load_objectives = needs(Dataset::Objectives);
        let load_mid_boss = needs(Dataset::MidBoss);
        let load_neutrals = needs(Dataset::Neutrals);
        let load_breakables = needs(Dataset::Breakables);
        let load_sinners_sacrifice = needs(Dataset::SinnersSacrifice);
        let load_stat_modifier_events = needs(Dataset::StatModifierEvents);
        let load_active_modifiers = needs(Dataset::ActiveModifiers);
        let load_ability_ticks = needs(Dataset::AbilityTicks);
        let load_melee_attacks = needs(Dataset::MeleeAttacks);
        let load_parries = needs(Dataset::Parries);
        let load_ability_usages = needs(Dataset::AbilityUsages);
        let track_melee = load_melee_attacks || load_parries;
        let load_urn = needs(Dataset::Urn);
        let read_modifiers =
            load_active_modifiers || load_urn || load_parries || load_ability_usages;
        let load_street_brawl_ticks = needs(Dataset::StreetBrawlTicks);
        let load_street_brawl_rounds = needs(Dataset::StreetBrawlRounds);
        let load_rift = needs(Dataset::Rift);

        // Resolve once, before advancing the parser, so acquisition failures are retryable.
        let breakable_names: HashMap<u32, String> = if load_breakables {
            py.import("boon")?
                .getattr("breakable_names")?
                .call0()?
                .extract()?
        } else {
            HashMap::new()
        };

        // Stat gains, active modifiers and urn events must use the same
        // verified catalog. Resolve it once, including for offline scoring.
        let catalog_dir = (load_stat_modifier_events || load_active_modifiers || load_urn)
            .then(|| boon_parser::data::catalog_dir(None))
            .transpose()
            .map_err(|error| InvalidDemoError::new_err(error.to_string()))?;
        let modifier_types = catalog_dir
            .as_deref()
            .filter(|_| load_stat_modifier_events)
            .map(boon_parser::StatModifierTypes::from_directory)
            .transpose()
            .map_err(|error| pyo3::exceptions::PyValueError::new_err(error.to_string()))?;

        if snapshots.any() {
            py.detach(|| self.ensure_snapshots(snapshots))?;
        }
        if !pending.contains(&true) {
            return Ok(());
        }

        let game_directory = if load_item_purchases {
            self.parser.file_header().map_err(to_py_err)?.game_directory
        } else {
            None
        };

        // Decode only the event types consumed by the requested datasets.
        // Deadlock demos can contain hundreds of thousands of particle, sound,
        // and combat events that would otherwise be allocated and immediately
        // discarded by this pass.
        let mut event_types = HashSet::new();
        if load_kills {
            event_types.insert(Msg::KEUserMsgHeroKilled as u32);
        }
        if load_damage || load_sinners_sacrifice {
            event_types.insert(Msg::KEUserMsgDamage as u32);
        }
        if load_flex_slots {
            event_types.insert(Msg::KEUserMsgFlexSlotUnlocked as u32);
        }
        if load_abilities {
            event_types.insert(Msg::KEUserMsgImportantAbilityUsed as u32);
        }
        if load_item_purchases {
            event_types.insert(Msg::KEUserMsgAbilitiesChanged as u32);
        }
        if load_chat {
            event_types.insert(Msg::KEUserMsgChatMsg as u32);
        }
        if load_mid_boss {
            event_types.insert(Msg::KEUserMsgMidBossSpawned as u32);
            event_types.insert(Msg::KEUserMsgBossKilled as u32);
            event_types.insert(Msg::KEUserMsgRejuvStatus as u32);
        }
        if load_street_brawl_rounds {
            event_types.insert(Msg::KEUserMsgStreetBrawlScoring as u32);
        }

        // The serial entity pass already visits every packet. Retain the two
        // small match messages even for entity-only requests like objectives.
        let scan_match_events = !self.always_events_scanned;
        if scan_match_events {
            event_types.insert(Msg::KEUserMsgGameOver as u32);
            event_types.insert(Msg::KEUserMsgBannedHeroes as u32);
        }

        // ability_ticks needs every ability *entity* class decoded. There are
        // hundreds (one per ability), so collect their names from the send tables
        // (any networked class whose name contains "Ability") into an owned Vec
        // that outlives the borrowed `&str` class filter below.
        let ability_class_names: Vec<String> =
            if load_ability_ticks || load_active_modifiers || load_urn {
                self.parser
                    .parse_send_tables()
                    .map(|sc| {
                        sc.iter()
                            .map(|(name, _)| name)
                            .filter(|name| {
                                if load_ability_ticks || load_active_modifiers {
                                    name.contains("Ability")
                                } else {
                                    *name == "CCitadel_Ability_GoldenIdol"
                                }
                            })
                            .map(str::to_owned)
                            .collect()
                    })
                    .unwrap_or_default()
            } else {
                Vec::new()
            };

        // Build union class filter
        let mut usage_tracker = if load_ability_usages {
            UsageTracker::from_serializers(&self.parser.parse_send_tables().map_err(to_py_err)?)
        } else {
            UsageTracker::default()
        };
        let usage_classes: Vec<String> = usage_tracker.classes().map(str::to_owned).collect();
        let mut class_names: Vec<&str> = Vec::new();
        class_names.extend(usage_classes.iter().map(String::as_str));
        if track_melee {
            class_names.push(MELEE_CLASS);
        }
        let needs_rules = load_street_brawl_ticks || load_rift || read_modifiers;
        if load_world || needs_rules {
            class_names.push("CCitadelGameRulesProxy");
        }
        if load_abilities
            || load_kills
            || load_damage
            || track_melee
            || load_sinners_sacrifice
            || load_mid_boss
            || read_modifiers
        {
            class_names.push("CCitadelPlayerPawn");
        }
        if load_ability_upgrades
            || load_item_purchases
            || load_chat
            || load_stat_modifier_events
            || read_modifiers
        {
            class_names.push("CCitadelPlayerController");
        }
        if load_objectives {
            class_names.push("CNPC_Boss_Tier2");
            class_names.push("CNPC_Boss_Tier3");
            class_names.push("CNPC_BarrackBoss");
            class_names.push("CNPC_MidBoss");
            class_names.push("CCitadel_Destroyable_Building");
        }
        if load_neutrals {
            class_names.push("CNPC_TrooperNeutral");
        }
        if load_breakables {
            class_names.push("CCitadel_BreakableProp");
        }
        if load_sinners_sacrifice {
            class_names.push("CNPC_Neutral_SinnersSacrifice");
            class_names.push("CNPC_Neutral_SinnersSacrifice_Hideout");
        }
        if load_urn {
            class_names.push("CCitadelIdolReturnTrigger");
        }
        if load_rift {
            // The spawner announces a Rift before it becomes contestable; the
            // rest of the lifecycle comes off the game rules entity.
            class_names.push("CCitadelItemKothSpawner");
        }
        if load_ability_ticks || load_active_modifiers || load_urn {
            // Ability owners and sources for snapshots and modifier lifetimes.
            class_names.push("CCitadelPlayerPawn");
            for n in &ability_class_names {
                class_names.push(n.as_str());
            }
        }
        let class_filter: std::collections::HashSet<&str> = class_names.into_iter().collect();

        // Lifetime and urn readers need additional pawn/ability state. Keep full
        // fields for those mixed requests until their dependencies are audited.
        let mut properties: Vec<(&str, &[&str])> = Vec::new();
        if load_world && !needs_rules {
            properties.push(("CCitadelGameRulesProxy", &WkKeys::PATHS));
        }
        if !load_active_modifiers && !load_urn {
            if load_abilities
                || load_kills
                || load_damage
                || load_ability_ticks
                || track_melee
                || load_ability_usages
            {
                properties.push(("CCitadelPlayerPawn", PAWN_HERO_PROPERTIES));
            }
            if track_melee {
                properties.push((MELEE_CLASS, &MELEE_PROPERTIES));
            }
            properties.extend(
                usage_classes
                    .iter()
                    .map(|name| (name.as_str(), USAGE_PROPERTIES.as_slice())),
            );
            if load_ability_ticks {
                properties.extend(
                    ability_class_names
                        .iter()
                        .map(|name| (name.as_str(), ABILITY_PROPERTIES.as_slice())),
                );
            }
        }

        // ── Kill / damage event collection ──
        struct RawEvent<T> {
            tick: i32,
            message: Result<T, prost::DecodeError>,
        }
        let mut raw_kill_events: Vec<RawEvent<boon_proto::proto::CCitadelUserMsgHeroKilled>> =
            Vec::new();
        struct RawDamageEvent {
            event: RawEvent<boon_proto::proto::CCitadelUserMessageDamage>,
            victim_hero_id: i64,
            attacker_hero_id: i64,
        }
        let mut raw_damage_events = Vec::new();
        let mut entity_to_hero: HashMap<i32, i64> = HashMap::new();
        let mut entity_to_hero_built = false;
        let mut found_game_over: Option<(i32, i32)> = None;
        let mut world = WtCols::default();
        let mut world_keys = WkKeys::default();
        // Modifier and game-rule histories already decode the pause flag.
        // For clock-only consumers retain just the paused tick numbers.
        let mut pauses = (needs_rules
            && !load_world
            && self.paused_ticks.is_none()
            && self.cached_datasets[Dataset::WorldTicks].is_none())
        .then(Vec::new);
        let mut found_banned_heroes: Vec<u32> = Vec::new();

        let mut flex_slots_cols = columns::FlexSlots::default();
        let mut abilities_cols = columns::Abilities::default();
        let mut ability_upgrades_cols = columns::AbilityUpgrades::default();
        let mut chat_cols = columns::Chat::default();
        let mut objectives_cols = columns::Objectives::default();
        let mut mid_boss_cols = columns::MidBoss::default();
        let mut item_purchases_cols = columns::ItemPurchases::default();
        let mut neutrals_cols = columns::Neutrals::default();
        let mut breakables_cols = columns::Breakables::default();
        let mut sinners_sacrifice_cols = columns::SinnersSacrifice::default();
        let mut stat_modifier_events_cols = columns::StatModifierEvents::default();
        let mut active_modifiers_cols = columns::ActiveModifiers::default();
        let mut ability_ticks_cols = columns::AbilityTicks::default();
        let mut melee_attacks_cols = columns::MeleeAttacks::default();
        let mut parries_cols = columns::Parries::default();
        let mut ability_usages_cols = columns::AbilityUsages::default();
        let mut street_brawl_rounds_cols = columns::StreetBrawlRounds::default();
        let mut urn_cols = columns::Urn::default();
        let mut rift_cols = columns::Rift::default();

        // Change detection: (controller_entity_index, slot_index) → previous upgrade_bits
        let mut au_prev_bits: HashMap<(i32, usize), i32> = HashMap::new();

        // Key by entity lifetime, not just a reusable slot index.
        let mut obj_prev: HashMap<boon_parser::EntityId, (i64, i64, i64)> = HashMap::new();
        // Patron phase key
        let mut patron_phase_key: Option<u64> = None;

        // Change detection: entity_index → (was_alive, health, max_health, x_bits, y_bits, z_bits)
        let mut nt_prev: HashMap<i32, (bool, i64, i64, u32, u32, u32)> = HashMap::new();

        // ── Breakable prop terminal-leave events ──
        let mut bk_live: HashMap<boon_parser::entity::EntityId, BreakableState> = HashMap::new();
        let mut bk_pending: HashMap<boon_parser::entity::EntityId, (i32, BreakableState)> =
            HashMap::new();

        // ── Sinner's Sacrifice machine lifecycle and hit events ──
        let mut sn_live: HashMap<boon_parser::entity::EntityId, SinnersSacrificeState> =
            HashMap::new();
        // Health changes are staged until all Damage messages for that tick
        // have been seen. Any unmatched decrease becomes an unattributed
        // fallback hit rather than disappearing from the dataset.
        let mut sn_pending_tick: Option<i32> = None;
        let mut sn_pending_hits: HashMap<
            boon_parser::entity::EntityId,
            (i32, SinnersSacrificeState),
        > = HashMap::new();
        let mut sn_damage_decode_error: Option<String> = None;

        // Change detection: (controller_entity_index, eValType) → previous summed value
        let mut sm_prev: HashMap<(i32, u32), f32> = HashMap::new();

        let sbt_capacity = if load_street_brawl_ticks {
            self.total_ticks as usize
        } else {
            0
        };
        let mut street_brawl_ticks_cols = columns::StreetBrawlTicks::with_capacity(sbt_capacity);

        let mut sbr_round_counter: i32 = 0;

        let mut rifts = RiftTracker::default();

        // The shared tracker supplies the effective lifecycle. Cache identity
        // for removals after the owner entity disappears or changes hero.
        struct CachedMod {
            hero_id: i64,
            modifier_id: u32,
            ability_id: u32,
            last_applied_time: f32,
            duration: f32,
            caster_hero_id: i64,
            stacks: i32,
        }
        let mut am_prev: HashMap<u32, CachedMod> = HashMap::new();
        let (mut am_state, mut urn_state) = if let Some(directory) = catalog_dir
            .as_deref()
            .filter(|_| load_active_modifiers || load_urn)
        {
            let catalog = boon_parser::hero_stats::StatCatalog::from_directory(directory)
                .map_err(|error| InvalidDemoError::new_err(error.to_string()))?;
            let urn = if load_urn {
                Some(
                    boon_parser::urn::UrnState::with_catalog(&catalog)
                        .map_err(|error| InvalidDemoError::new_err(error.to_string()))?,
                )
            } else {
                None
            };
            (
                boon_parser::EffectiveModifierState::with_catalog(&catalog),
                urn,
            )
        } else {
            (boon_parser::EffectiveModifierState::default(), None)
        };

        let mut ability_tracker = AbilityTracker::default();
        let mut melee_tracker = MeleeTracker::default();

        // Cache full carrier identity for removals after a pawn disappears.
        let mut urn_owners: HashMap<u32, (i64, [f32; 3])> = HashMap::new();
        let mut urn_trigger_prev: HashMap<boon_parser::EntityId, (bool, i64)> = HashMap::new();

        // ── Field keys ──
        let mut keys_resolved = false;

        // Pawn keys for hero resolution and urn positions
        let mut pk_hero_id: Option<u64> = None;
        let mut modifier_clock = boon_parser::ModifierClock::default();
        let mut pk_vec_x: Option<u64> = None;
        let mut pk_vec_y: Option<u64> = None;
        let mut pk_vec_z: Option<u64> = None;
        let mut pk_cell_x: Option<u64> = None;
        let mut pk_cell_y: Option<u64> = None;
        let mut pk_cell_z: Option<u64> = None;
        // Controller hero_id key (for purchases/shop_events slot→hero mapping)
        let mut ck_hero_id: Option<u64> = None;
        let mut ck_steam_id: Option<u64> = None;

        // Ability upgrade slot keys: (item_id_key, upgrade_bits_key) for indices 0..7
        let mut au_slot_keys: Vec<(Option<u64>, Option<u64>)> = Vec::new();

        // Objective NPC keys (shared across all NPC classes)
        let mut nk_health: Option<u64> = None;
        let mut nk_max_health: Option<u64> = None;
        let mut nk_team_num: Option<u64> = None;
        let mut nk_lane: Option<u64> = None;
        let mut nk_vec_x: Option<u64> = None;
        let mut nk_vec_y: Option<u64> = None;
        let mut nk_vec_z: Option<u64> = None;
        let mut nk_cell_x: Option<u64> = None;
        let mut nk_cell_y: Option<u64> = None;
        let mut nk_cell_z: Option<u64> = None;
        // Shrine (CCitadel_Destroyable_Building) has different field keys
        let mut shrine_health: Option<u64> = None;
        let mut shrine_max_health: Option<u64> = None;
        let mut shrine_vec_x: Option<u64> = None;
        let mut shrine_vec_y: Option<u64> = None;
        let mut shrine_vec_z: Option<u64> = None;
        let mut shrine_cell_x: Option<u64> = None;
        let mut shrine_cell_y: Option<u64> = None;
        let mut shrine_cell_z: Option<u64> = None;
        let mut shrine_team_num: Option<u64> = None;

        // Neutral NPC keys
        let mut ntk_health: Option<u64> = None;
        let mut ntk_max_health: Option<u64> = None;
        let mut ntk_team_num: Option<u64> = None;
        let mut ntk_lifestate: Option<u64> = None;
        let mut ntk_vec_x: Option<u64> = None;
        let mut ntk_vec_y: Option<u64> = None;
        let mut ntk_vec_z: Option<u64> = None;
        let mut ntk_cell_x: Option<u64> = None;
        let mut ntk_cell_y: Option<u64> = None;
        let mut ntk_cell_z: Option<u64> = None;

        // Breakable prop keys
        let mut bkk_subclass_id: Option<u64> = None;
        let mut bkk_team_num: Option<u64> = None;
        let mut bkk_vec_x: Option<u64> = None;
        let mut bkk_vec_y: Option<u64> = None;
        let mut bkk_vec_z: Option<u64> = None;
        let mut bkk_cell_x: Option<u64> = None;
        let mut bkk_cell_y: Option<u64> = None;
        let mut bkk_cell_z: Option<u64> = None;

        // Sinner's Sacrifice machine keys
        let mut snk_health: Option<u64> = None;
        let mut snk_max_health: Option<u64> = None;
        let mut snk_team_num: Option<u64> = None;
        let mut snk_vec_x: Option<u64> = None;
        let mut snk_vec_y: Option<u64> = None;
        let mut snk_vec_z: Option<u64> = None;
        let mut snk_cell_x: Option<u64> = None;
        let mut snk_cell_y: Option<u64> = None;
        let mut snk_cell_z: Option<u64> = None;

        // StatViewerModifierValues keys for indices 0..20.
        let mut smk_count: Option<u64> = None;
        let mut smk_keys = [StatViewerKeys::default(); STAT_VIEWER_SLOTS];

        // Urn delivery trigger keys (CCitadelIdolReturnTrigger)
        let mut urnk_disabled: Option<u64> = None;
        let mut urnk_team_num: Option<u64> = None;
        let mut urnk_vec_x: Option<u64> = None;
        let mut urnk_vec_y: Option<u64> = None;
        let mut urnk_vec_z: Option<u64> = None;
        let mut urnk_cell_x: Option<u64> = None;
        let mut urnk_cell_y: Option<u64> = None;
        let mut urnk_cell_z: Option<u64> = None;

        // Street brawl keys
        let mut sbk_round: Option<u64> = None;
        let mut sbk_state: Option<u64> = None;
        let mut sbk_amber_score: Option<u64> = None;
        let mut sbk_sapphire_score: Option<u64> = None;
        let mut sbk_buy_countdown: Option<u64> = None;
        let mut sbk_next_state_time: Option<u64> = None;
        let mut sbk_state_start_time: Option<u64> = None;
        let mut sbk_non_combat_time: Option<u64> = None;

        // ── Single-pass callback logic (shared between both code paths) ──
        //
        // We use a macro to avoid duplicating the entity extraction code across
        // the events-aware and entities-only branches.

        macro_rules! push_sinner_event {
            ($tick:expr, $event:expr, $id:expr, $attacker:expr, $damage:expr, $state:expr) => {{
                let id = $id;
                let state = $state;
                sinners_sacrifice_cols.tick.push($tick);
                sinners_sacrifice_cols.event.push($event);
                sinners_sacrifice_cols.entity_id.push(id.index);
                sinners_sacrifice_cols.entity_serial.push(id.serial);
                sinners_sacrifice_cols.attacker_hero_id.push($attacker);
                sinners_sacrifice_cols.damage.push($damage);
                sinners_sacrifice_cols.health.push(state.health);
                sinners_sacrifice_cols.max_health.push(state.max_health);
                sinners_sacrifice_cols.team_num.push(state.team_num);
                sinners_sacrifice_cols.x.push(state.x);
                sinners_sacrifice_cols.y.push(state.y);
                sinners_sacrifice_cols.z.push(state.z);
            }};
        }

        macro_rules! flush_pending_sinner_hits {
            () => {{
                if let Some(tick) = sn_pending_tick.take() {
                    let mut pending: Vec<_> = sn_pending_hits.drain().collect();
                    pending.sort_unstable_by_key(|(id, _)| (id.index, id.serial));
                    for (id, (damage, state)) in pending {
                        push_sinner_event!(tick, "hit", id, 0, damage, state);
                    }
                }
            }};
        }

        macro_rules! collect_entity_data {
            ($ctx:expr) => {
                if load_sinners_sacrifice
                    && sn_pending_tick.is_some()
                    && sn_pending_tick != Some($ctx.tick())
                {
                    flush_pending_sinner_hits!();
                }

                if !keys_resolved {
                    if load_world || pauses.is_some() {
                        world_keys = WkKeys::resolve($ctx);
                    }
                    if load_abilities || load_kills || load_damage || load_sinners_sacrifice || read_modifiers || load_ability_ticks || track_melee {
                        if let Some(s) = $ctx.serializers().get("CCitadelPlayerPawn") {
                            pk_hero_id = s.resolve_field_key(PAWN_HERO_PROPERTIES[0]);
                            if load_urn {
                                pk_vec_x = s.resolve_field_key(
                                    "CBodyComponent.m_skeletonInstance.m_vecOrigin.m_vecX",
                                );
                                pk_vec_y = s.resolve_field_key(
                                    "CBodyComponent.m_skeletonInstance.m_vecOrigin.m_vecY",
                                );
                                pk_vec_z = s.resolve_field_key(
                                    "CBodyComponent.m_skeletonInstance.m_vecOrigin.m_vecZ",
                                );
                                pk_cell_x = s.resolve_field_key(
                                    "CBodyComponent.m_skeletonInstance.m_vecOrigin.m_cellX",
                                );
                                pk_cell_y = s.resolve_field_key(
                                    "CBodyComponent.m_skeletonInstance.m_vecOrigin.m_cellY",
                                );
                                pk_cell_z = s.resolve_field_key(
                                    "CBodyComponent.m_skeletonInstance.m_vecOrigin.m_cellZ",
                                );
                            }
                        }
                    }
                    if load_item_purchases || load_chat {
                        if let Some(s) = $ctx.serializers().get("CCitadelPlayerController") {
                            ck_hero_id =
                                s.resolve_field_key("m_PlayerDataGlobal.m_nHeroID");
                            ck_steam_id = s.resolve_field_key("m_steamID");
                        }
                    }
                    if load_ability_upgrades {
                        if let Some(s) = $ctx.serializers().get("CCitadelPlayerController") {
                            if ck_hero_id.is_none() {
                                ck_hero_id =
                                    s.resolve_field_key("m_PlayerDataGlobal.m_nHeroID");
                            }
                            for i in 0..8usize {
                                let item_key = s.resolve_field_key(&format!(
                                    "m_PlayerDataGlobal.m_vecAbilityUpgradeState.{i:04}.m_ItemID"
                                ));
                                let bits_key = s.resolve_field_key(&format!(
                                    "m_PlayerDataGlobal.m_vecAbilityUpgradeState.{i:04}.m_nUpgradeInfo"
                                ));
                                au_slot_keys.push((item_key, bits_key));
                            }
                        }
                    }
                    if load_stat_modifier_events {
                        if let Some(s) = $ctx.serializers().get("CCitadelPlayerController") {
                            if ck_hero_id.is_none() {
                                ck_hero_id =
                                    s.resolve_field_key("m_PlayerDataGlobal.m_nHeroID");
                            }
                            smk_count = s.resolve_field_key(
                                "m_PlayerDataGlobal.m_vecStatViewerModifierValues",
                            );
                            smk_keys = resolve_stat_viewer_keys(Some(s));
                        }
                    }
                    if load_objectives {
                        // NPC objective classes share field names; resolve from first found
                        for obj_class in &["CNPC_Boss_Tier2", "CNPC_Boss_Tier3", "CNPC_BarrackBoss", "CNPC_MidBoss"] {
                            if let Some(s) = $ctx.serializers().get(*obj_class) {
                                nk_health = s.resolve_field_key("m_iHealth");
                                nk_max_health = s.resolve_field_key("m_iMaxHealth");
                                nk_team_num = s.resolve_field_key("m_iTeamNum");
                                nk_lane = s.resolve_field_key("m_iLane");
                                nk_vec_x = s.resolve_field_key("CBodyComponent.m_skeletonInstance.m_vecOrigin.m_vecX");
                                nk_vec_y = s.resolve_field_key("CBodyComponent.m_skeletonInstance.m_vecOrigin.m_vecY");
                                nk_vec_z = s.resolve_field_key("CBodyComponent.m_skeletonInstance.m_vecOrigin.m_vecZ");
                                nk_cell_x = s.resolve_field_key("CBodyComponent.m_skeletonInstance.m_vecOrigin.m_cellX");
                                nk_cell_y = s.resolve_field_key("CBodyComponent.m_skeletonInstance.m_vecOrigin.m_cellY");
                                nk_cell_z = s.resolve_field_key("CBodyComponent.m_skeletonInstance.m_vecOrigin.m_cellZ");
                                break;
                            }
                        }
                        // Patron phase key
                        if let Some(s) = $ctx.serializers().get("CNPC_Boss_Tier3") {
                            patron_phase_key = s.resolve_field_key("m_ePhase");
                        }
                        // Shrine has a different serializer with different field keys
                        if let Some(s) = $ctx.serializers().get("CCitadel_Destroyable_Building") {
                            shrine_health = s.resolve_field_key("m_iHealth");
                            shrine_max_health = s.resolve_field_key("m_iMaxHealth");
                            shrine_team_num = s.resolve_field_key("m_iTeamNum");
                            shrine_vec_x = s.resolve_field_key("CBodyComponent.m_skeletonInstance.m_vecOrigin.m_vecX");
                            shrine_vec_y = s.resolve_field_key("CBodyComponent.m_skeletonInstance.m_vecOrigin.m_vecY");
                            shrine_vec_z = s.resolve_field_key("CBodyComponent.m_skeletonInstance.m_vecOrigin.m_vecZ");
                            shrine_cell_x = s.resolve_field_key("CBodyComponent.m_skeletonInstance.m_vecOrigin.m_cellX");
                            shrine_cell_y = s.resolve_field_key("CBodyComponent.m_skeletonInstance.m_vecOrigin.m_cellY");
                            shrine_cell_z = s.resolve_field_key("CBodyComponent.m_skeletonInstance.m_vecOrigin.m_cellZ");
                        }
                    }
                    if load_neutrals {
                        for nt_class in &["CNPC_TrooperNeutral"] {
                            if let Some(s) = $ctx.serializers().get(*nt_class) {
                                ntk_health = s.resolve_field_key("m_iHealth");
                                ntk_max_health = s.resolve_field_key("m_iMaxHealth");
                                ntk_team_num = s.resolve_field_key("m_iTeamNum");
                                ntk_lifestate = s.resolve_field_key("m_lifeState");
                                ntk_vec_x = s.resolve_field_key(
                                    "CBodyComponent.m_skeletonInstance.m_vecOrigin.m_vecX",
                                );
                                ntk_vec_y = s.resolve_field_key(
                                    "CBodyComponent.m_skeletonInstance.m_vecOrigin.m_vecY",
                                );
                                ntk_vec_z = s.resolve_field_key(
                                    "CBodyComponent.m_skeletonInstance.m_vecOrigin.m_vecZ",
                                );
                                ntk_cell_x = s.resolve_field_key(
                                    "CBodyComponent.m_skeletonInstance.m_vecOrigin.m_cellX",
                                );
                                ntk_cell_y = s.resolve_field_key(
                                    "CBodyComponent.m_skeletonInstance.m_vecOrigin.m_cellY",
                                );
                                ntk_cell_z = s.resolve_field_key(
                                    "CBodyComponent.m_skeletonInstance.m_vecOrigin.m_cellZ",
                                );
                                break;
                            }
                        }
                    }
                    if load_breakables {
                        if let Some(s) = $ctx.serializers().get("CCitadel_BreakableProp") {
                            bkk_subclass_id = s.resolve_field_key("m_nSubclassID");
                            bkk_team_num = s.resolve_field_key("m_iTeamNum");
                            bkk_vec_x = s.resolve_field_key(
                                "CBodyComponent.m_skeletonInstance.m_vecOrigin.m_vecX",
                            );
                            bkk_vec_y = s.resolve_field_key(
                                "CBodyComponent.m_skeletonInstance.m_vecOrigin.m_vecY",
                            );
                            bkk_vec_z = s.resolve_field_key(
                                "CBodyComponent.m_skeletonInstance.m_vecOrigin.m_vecZ",
                            );
                            bkk_cell_x = s.resolve_field_key(
                                "CBodyComponent.m_skeletonInstance.m_vecOrigin.m_cellX",
                            );
                            bkk_cell_y = s.resolve_field_key(
                                "CBodyComponent.m_skeletonInstance.m_vecOrigin.m_cellY",
                            );
                            bkk_cell_z = s.resolve_field_key(
                                "CBodyComponent.m_skeletonInstance.m_vecOrigin.m_cellZ",
                            );
                        }
                    }
                    if load_sinners_sacrifice {
                        for sn_class in &[
                            "CNPC_Neutral_SinnersSacrifice",
                            "CNPC_Neutral_SinnersSacrifice_Hideout",
                        ] {
                            if let Some(s) = $ctx.serializers().get(*sn_class) {
                                snk_health = s.resolve_field_key("m_iHealth");
                                snk_max_health = s.resolve_field_key("m_iMaxHealth");
                                snk_team_num = s.resolve_field_key("m_iTeamNum");
                                snk_vec_x = s.resolve_field_key(
                                    "CBodyComponent.m_skeletonInstance.m_vecOrigin.m_vecX",
                                );
                                snk_vec_y = s.resolve_field_key(
                                    "CBodyComponent.m_skeletonInstance.m_vecOrigin.m_vecY",
                                );
                                snk_vec_z = s.resolve_field_key(
                                    "CBodyComponent.m_skeletonInstance.m_vecOrigin.m_vecZ",
                                );
                                snk_cell_x = s.resolve_field_key(
                                    "CBodyComponent.m_skeletonInstance.m_vecOrigin.m_cellX",
                                );
                                snk_cell_y = s.resolve_field_key(
                                    "CBodyComponent.m_skeletonInstance.m_vecOrigin.m_cellY",
                                );
                                snk_cell_z = s.resolve_field_key(
                                    "CBodyComponent.m_skeletonInstance.m_vecOrigin.m_cellZ",
                                );
                                break;
                            }
                        }
                    }
                    if load_urn {
                        if let Some(s) = $ctx.serializers().get("CCitadelIdolReturnTrigger") {
                            urnk_disabled = s.resolve_field_key("m_bDisabled");
                            urnk_team_num = s.resolve_field_key("m_iTeamNum");
                            urnk_vec_x = s.resolve_field_key(
                                "CBodyComponent.m_skeletonInstance.m_vecOrigin.m_vecX",
                            );
                            urnk_vec_y = s.resolve_field_key(
                                "CBodyComponent.m_skeletonInstance.m_vecOrigin.m_vecY",
                            );
                            urnk_vec_z = s.resolve_field_key(
                                "CBodyComponent.m_skeletonInstance.m_vecOrigin.m_vecZ",
                            );
                            urnk_cell_x = s.resolve_field_key(
                                "CBodyComponent.m_skeletonInstance.m_vecOrigin.m_cellX",
                            );
                            urnk_cell_y = s.resolve_field_key(
                                "CBodyComponent.m_skeletonInstance.m_vecOrigin.m_cellY",
                            );
                            urnk_cell_z = s.resolve_field_key(
                                "CBodyComponent.m_skeletonInstance.m_vecOrigin.m_cellZ",
                            );
                        }
                    }
                    if load_street_brawl_ticks {
                        if let Some(s) = $ctx.serializers().get("CCitadelGameRulesProxy") {
                            sbk_round = s.resolve_field_key("m_pGameRules.m_tStreetBrawl.m_iRound");
                            sbk_state = s.resolve_field_key("m_pGameRules.m_tStreetBrawl.m_eStreetBrawlState");
                            sbk_amber_score = s.resolve_field_key("m_pGameRules.m_tStreetBrawl.m_iTeamAmberScore");
                            sbk_sapphire_score = s.resolve_field_key("m_pGameRules.m_tStreetBrawl.m_iTeamSapphireScore");
                            sbk_buy_countdown = s.resolve_field_key("m_pGameRules.m_tStreetBrawl.m_iLastBuyCountDown");
                            sbk_next_state_time = s.resolve_field_key("m_pGameRules.m_tStreetBrawl.m_flNextStateTime");
                            sbk_state_start_time = s.resolve_field_key("m_pGameRules.m_tStreetBrawl.m_flStreetBrawlStateStartTime");
                            sbk_non_combat_time = s.resolve_field_key("m_pGameRules.m_tStreetBrawl.m_flStreetBrawlTotalNonCombatTime");
                        }
                    }
                    if load_rift {
                        rifts.resolve_keys($ctx);
                    }
                    if read_modifiers {
                        modifier_clock = boon_parser::ModifierClock::resolve($ctx);
                    }
                    keys_resolved = true;
                }

                if load_world {
                    world.collect_tick($ctx, &world_keys);
                } else if let Some(pauses) = &mut pauses
                    && world_keys.rules($ctx).is_some_and(|rules| rules.get_bool(world_keys.is_paused))
                {
                    pauses.push($ctx.tick());
                }

                // ── Collect street_brawl_ticks ──
                if load_street_brawl_ticks {
                    if let Some((_, entity)) = $ctx
                        .entities()
                        .iter()
                        .find(|(_, e)| e.class_name.as_ref() == "CCitadelGameRulesProxy")
                    {
                        street_brawl_ticks_cols.tick.push($ctx.tick());
                        street_brawl_ticks_cols.round.push(entity.get_i64(sbk_round) as i32);
                        street_brawl_ticks_cols.state.push(entity.get_i64(sbk_state) as i32);
                        street_brawl_ticks_cols.amber_score.push(entity.get_i64(sbk_amber_score) as i32);
                        street_brawl_ticks_cols.sapphire_score.push(entity.get_i64(sbk_sapphire_score) as i32);
                        street_brawl_ticks_cols.buy_countdown.push(entity.get_i64(sbk_buy_countdown) as i32);
                        street_brawl_ticks_cols.next_state_time.push(entity.get_f32(sbk_next_state_time));
                        street_brawl_ticks_cols.state_start_time.push(entity.get_f32(sbk_state_start_time));
                        street_brawl_ticks_cols.non_combat_time.push(entity.get_f32(sbk_non_combat_time));
                    }
                }

                if load_rift && let Some(row) = rifts.update($ctx) {
                    rift_cols.rift_num.push(row.rift_num);
                    rift_cols.announce_tick.push(row.announce_tick);
                    rift_cols.active_tick.push(row.active_tick);
                    rift_cols.capture_tick.push(row.capture_tick);
                    rift_cols.expire_tick.push(row.expire_tick);
                    rift_cols.winning_team.push(row.winning_team);
                    rift_cols.lane.push(row.lane);
                    rift_cols.x.push(row.x);
                    rift_cols.y.push(row.y);
                    rift_cols.z.push(row.z);
                }

                // ── Build entity_to_hero map (for kills/damage/mid_boss resolution) ──
                //
                // A pawn's m_spawnedHero.m_nHeroID reads a pre-lock placeholder during the
                // intro (on some demos Bebop shows as hero 66, Billy as 27) and only settles
                // to the real hero once the match starts. Building this map once from that
                // early frame froze the placeholder, so every later modifier / kill on those
                // pawns attributed to the wrong hero and never appeared under the real one.
                // Do the full scan once, then refresh the pawns touched each tick so the
                // settled hero id wins.
                if load_abilities || load_kills || load_damage || load_sinners_sacrifice || load_mid_boss || load_active_modifiers || load_urn || load_ability_ticks {
                    if !entity_to_hero_built {
                        for (idx, entity) in $ctx.entities().iter() {
                            if entity.class_name.as_ref() == "CCitadelPlayerPawn" {
                                let hid = entity.get_i64(pk_hero_id);
                                if hid != 0 {
                                    entity_to_hero.insert(idx, hid);
                                }
                            }
                        }
                        entity_to_hero_built = true;
                    } else {
                        for &idx in $ctx.entities().updated_indices() {
                            let Some(entity) = $ctx.entities().get(idx) else {
                                continue;
                            };
                            if entity.class_name.as_ref() == "CCitadelPlayerPawn" {
                                let hid = entity.get_i64(pk_hero_id);
                                if hid != 0 {
                                    entity_to_hero.insert(idx, hid);
                                }
                            }
                        }
                    }
                }

                // ── Collect ability_upgrades (entity change detection) ──
                if load_ability_upgrades {
                    for &idx in $ctx.entities().updated_indices() {
                        let Some(entity) = $ctx.entities().get(idx) else {
                            continue;
                        };
                        if entity.class_name.as_ref() != "CCitadelPlayerController" {
                            continue;
                        }
                        let hero_id = entity.get_i64(ck_hero_id);
                        if hero_id == 0 {
                            continue;
                        }
                        for (slot_idx, (item_key, bits_key)) in au_slot_keys.iter().enumerate() {
                            let ability_id = entity.get_u32(*item_key);
                            if ability_id == 0 {
                                continue;
                            }
                            // m_nUpgradeInfo packs upgrade bits in bits 17+
                            let upgrade_bits = bits_key
                                .and_then(|k| entity.fields.get(&k))
                                .and_then(|v| match v {
                                    boon_parser::FieldValue::I32(n) => Some((*n >> 17) as i32),
                                    boon_parser::FieldValue::I64(n) => Some((*n >> 17) as i32),
                                    boon_parser::FieldValue::U32(n) => Some((*n >> 17) as i32),
                                    boon_parser::FieldValue::U64(n) => Some((*n >> 17) as i32),
                                    _ => None,
                                })
                                .unwrap_or(0);
                            let key = (idx, slot_idx);
                            let prev = au_prev_bits.get(&key).copied().unwrap_or(0);
                            if upgrade_bits != prev {
                                au_prev_bits.insert(key, upgrade_bits);
                                if upgrade_bits > prev {
                                    ability_upgrades_cols.tick.push($ctx.tick());
                                    ability_upgrades_cols.hero_id.push(hero_id);
                                    ability_upgrades_cols.ability_id.push(ability_id);
                                    ability_upgrades_cols.tier.push(upgrade_bits.count_ones() as i32 - 1);
                                }
                            }
                        }
                    }
                }

                // ── Collect objectives (change detection on health/max_health/phase) ──
                if load_objectives {
                    for &idx in $ctx.entities().updated_indices() {
                        let Some(entity) = $ctx.entities().get(idx) else {
                            continue;
                        };
                        let obj_class = entity.class_name.as_ref();
                        let is_patron = obj_class == "CNPC_Boss_Tier3";
                        let (otype, hp_key, max_hp_key, team_key, lane_key, cell_keys, offset_keys) = match obj_class {
                            "CNPC_Boss_Tier2" => ("walker", nk_health, nk_max_health, nk_team_num, nk_lane, [nk_cell_x, nk_cell_y, nk_cell_z], [nk_vec_x, nk_vec_y, nk_vec_z]),
                            "CNPC_Boss_Tier3" => ("patron", nk_health, nk_max_health, nk_team_num, nk_lane, [nk_cell_x, nk_cell_y, nk_cell_z], [nk_vec_x, nk_vec_y, nk_vec_z]),
                            "CNPC_BarrackBoss" => ("barracks", nk_health, nk_max_health, nk_team_num, nk_lane, [nk_cell_x, nk_cell_y, nk_cell_z], [nk_vec_x, nk_vec_y, nk_vec_z]),
                            "CNPC_MidBoss" => ("mid_boss", nk_health, nk_max_health, nk_team_num, nk_lane, [nk_cell_x, nk_cell_y, nk_cell_z], [nk_vec_x, nk_vec_y, nk_vec_z]),
                            "CCitadel_Destroyable_Building" => ("shrine", shrine_health, shrine_max_health, shrine_team_num, None, [shrine_cell_x, shrine_cell_y, shrine_cell_z], [shrine_vec_x, shrine_vec_y, shrine_vec_z]),
                            _ => continue,
                        };
                        let max_hp = entity.get_i64(max_hp_key);
                        if max_hp == 0 {
                            continue;
                        }
                        let hp = entity.get_i64(hp_key);
                        let phase = if is_patron { entity.get_i64(patron_phase_key) } else { 0 };
                        let cur = (hp, max_hp, phase);
                        let id = entity.id();
                        let changed = match obj_prev.get(&id) {
                            None => true,
                            Some(prev) => *prev != cur,
                        };
                        if changed {
                            obj_prev.insert(id, cur);
                            objectives_cols.tick.push($ctx.tick());
                            objectives_cols.objective_type.push(otype.to_string());
                            objectives_cols.team_num.push(entity.get_i64(team_key));
                            objectives_cols.lane.push(entity.get_i64(lane_key));
                            objectives_cols.health.push(hp);
                            objectives_cols.max_health.push(max_hp);
                            objectives_cols.phase.push(phase);
                            let [ox, oy, oz] = world_position(entity, cell_keys, offset_keys);
                            objectives_cols.x.push(ox);
                            objectives_cols.y.push(oy);
                            objectives_cols.z.push(oz);
                            objectives_cols.entity_id.push(idx);
                            objectives_cols.entity_serial.push(id.serial);
                        }

                    }
                }

                // ── Collect stat_modifiers (event-based change detection) ──
                if load_stat_modifier_events {
                    for &idx in $ctx.entities().updated_indices() {
                        let Some(entity) = $ctx.entities().get(idx) else {
                            continue;
                        };
                        if entity.class_name.as_ref() != "CCitadelPlayerController" {
                            continue;
                        }
                        let hero_id = entity.get_i64(ck_hero_id);
                        if hero_id == 0 {
                            continue;
                        }

                        // Sum values by eValType
                        let mut by_type: HashMap<u32, f32> = HashMap::new();
                        let count = entity.get_i64(smk_count).clamp(0, STAT_VIEWER_SLOTS as i64)
                            as usize;
                        for keys in smk_keys.iter().take(count) {
                            let vt_val = entity.get_u32(keys.value_type);
                            if vt_val == 0 {
                                continue;
                            }
                            let fl_val = entity.get_f32(keys.value);
                            *by_type.entry(vt_val).or_insert(0.0) += fl_val;
                        }

                        // Emit events for changed stat types
                        for (vt_val, total) in &by_type {
                            let Some(decoded) =
                                modifier_types.as_ref().expect("stat types loaded").decode(*vt_val)
                            else {
                                continue;
                            };
                            let key = (idx, *vt_val);
                            let prev = sm_prev.get(&key).copied().unwrap_or(0.0);
                            if (*total - prev).abs() > f32::EPSILON {
                                sm_prev.insert(key, *total);
                                stat_modifier_events_cols.tick.push($ctx.tick());
                                stat_modifier_events_cols.hero_id.push(hero_id);
                                stat_modifier_events_cols.stat_type.push(decoded.kind.name().to_string());
                                stat_modifier_events_cols.amount.push((*total - prev) * decoded.value_scale);
                            }
                        }
                    }
                }

                // ── Collect active_modifiers (effective, duration-aware state) ──
                let modifier_time = if read_modifiers {
                    modifier_clock.game_time($ctx)
                } else { None };
                let modifier_changes = if read_modifiers {
                    am_state.update($ctx, modifier_time)
                } else { Vec::new() };
                if load_active_modifiers {
                    for change in &modifier_changes {
                        let serial = change.serial;
                        if change.kind == boon_parser::ModifierChangeKind::Removed {
                            if let Some(cached) = am_prev.remove(&serial) {
                                active_modifiers_cols.tick.push($ctx.tick());
                                active_modifiers_cols.hero_id.push(cached.hero_id);
                                active_modifiers_cols.event.push("removed".to_string());
                                active_modifiers_cols.serial.push(serial);
                                active_modifiers_cols.modifier_id.push(cached.modifier_id);
                                active_modifiers_cols.ability_id.push(cached.ability_id);
                                active_modifiers_cols.duration.push(cached.duration);
                                active_modifiers_cols.caster_hero_id.push(cached.caster_hero_id);
                                active_modifiers_cols.stacks.push(cached.stacks);
                            }
                            continue;
                        }

                        let modifier = &change.entry;
                        let hero_id = modifier.parent.and_then(|handle| $ctx.entities().get_by_handle(handle))
                            .filter(|pawn| pawn.class_name.as_ref() == "CCitadelPlayerPawn")
                            .map(|pawn| pawn.get_i64(pk_hero_id))
                            .or_else(|| am_prev.get(&serial).map(|cached| cached.hero_id))
                            .unwrap_or(0);
                        if hero_id == 0 {
                            continue;
                        }

                        let modifier_id = modifier.modifier_subclass.unwrap_or(0);
                        let ability_id = modifier.ability_subclass.unwrap_or(0);
                        let duration = modifier.duration.unwrap_or(-1.0);
                        let last_applied_time =
                            modifier.last_applied_time.unwrap_or(-1.0);
                        let caster_hero_id =
                            modifier.caster.and_then(|handle| $ctx.entities().get_by_handle(handle))
                                .filter(|pawn| pawn.class_name.as_ref() == "CCitadelPlayerPawn")
                                .map(|pawn| pawn.get_i64(pk_hero_id))
                                .unwrap_or(0);
                        let stacks = modifier.stack_count.unwrap_or(0);

                        match am_prev.entry(serial) {
                            std::collections::hash_map::Entry::Vacant(entry) => {
                                active_modifiers_cols.tick.push($ctx.tick());
                                active_modifiers_cols.hero_id.push(hero_id);
                                active_modifiers_cols.event.push("applied".to_string());
                                active_modifiers_cols.serial.push(serial);
                                active_modifiers_cols.modifier_id.push(modifier_id);
                                active_modifiers_cols.ability_id.push(ability_id);
                                active_modifiers_cols.duration.push(duration);
                                active_modifiers_cols.caster_hero_id.push(caster_hero_id);
                                active_modifiers_cols.stacks.push(stacks);
                                entry.insert(CachedMod {
                                    hero_id,
                                    modifier_id,
                                    ability_id,
                                    last_applied_time,
                                    duration,
                                    caster_hero_id,
                                    stacks,
                                });
                            }
                            std::collections::hash_map::Entry::Occupied(mut entry) => {
                                let cached = entry.get_mut();
                                let caster_hero_id = if caster_hero_id == 0 {
                                    cached.caster_hero_id
                                } else {
                                    caster_hero_id
                                };
                                let hero_changed = hero_id != cached.hero_id;
                                let changed = hero_changed
                                    || modifier_id != cached.modifier_id
                                    || ability_id != cached.ability_id
                                    || stacks != cached.stacks
                                    || caster_hero_id != cached.caster_hero_id
                                    || duration.to_bits() != cached.duration.to_bits()
                                    || last_applied_time.to_bits()
                                        != cached.last_applied_time.to_bits();
                                if changed {
                                    // A retained serial can follow a hero swap. Close the
                                    // old hero's lifetime before opening the new one.
                                    if hero_changed {
                                        active_modifiers_cols.tick.push($ctx.tick());
                                        active_modifiers_cols.hero_id.push(cached.hero_id);
                                        active_modifiers_cols.event.push("removed".to_string());
                                        active_modifiers_cols.serial.push(serial);
                                        active_modifiers_cols.modifier_id.push(cached.modifier_id);
                                        active_modifiers_cols.ability_id.push(cached.ability_id);
                                        active_modifiers_cols.duration.push(cached.duration);
                                        active_modifiers_cols.caster_hero_id.push(cached.caster_hero_id);
                                        active_modifiers_cols.stacks.push(cached.stacks);
                                    }
                                    active_modifiers_cols.tick.push($ctx.tick());
                                    active_modifiers_cols.hero_id.push(hero_id);
                                    active_modifiers_cols.event.push(if hero_changed { "applied" } else { "changed" }.to_string());
                                    active_modifiers_cols.serial.push(serial);
                                    active_modifiers_cols.modifier_id.push(modifier_id);
                                    active_modifiers_cols.ability_id.push(ability_id);
                                    active_modifiers_cols.duration.push(duration);
                                    active_modifiers_cols.caster_hero_id.push(caster_hero_id);
                                    active_modifiers_cols.stacks.push(stacks);
                                    *cached = CachedMod {
                                        hero_id,
                                        modifier_id,
                                        ability_id,
                                        last_applied_time,
                                        duration,
                                        caster_hero_id,
                                        stacks,
                                    };
                                }
                            }
                        }
                    }
                }
                if track_melee {
                    melee_tracker.update($ctx, pk_hero_id, |row| {
                        if !load_melee_attacks { return; }
                        melee_attacks_cols.tick.push($ctx.tick());
                        melee_attacks_cols.hero_id.push(row.hero_id);
                        melee_attacks_cols.ability_id.push(row.ability_id);
                        melee_attacks_cols.melee_type.push(row.melee_type);
                    });
                }
                if load_parries {
                    for row in modifier_changes.iter().filter_map(|change| melee_tracker.parry($ctx, change, pk_hero_id)) {
                        parries_cols.tick.push($ctx.tick());
                        parries_cols.defender_hero_id.push(row.defender_hero_id);
                        parries_cols.attacker_hero_id.push(row.attacker_hero_id);
                        parries_cols.attacker_ability_id.push(row.attacker_ability_id);
                        parries_cols.defender_ability_id.push(row.defender_ability_id);
                    }
                }
                if load_ability_usages {
                    usage_tracker.update($ctx, pk_hero_id, &modifier_changes, |hero, ability, kind| {
                        ability_usages_cols.usage_id.push(ability_usages_cols.tick.len() as u64);
                        ability_usages_cols.tick.push($ctx.tick());
                        ability_usages_cols.hero_id.push(hero);
                        ability_usages_cols.ability_id.push(ability);
                        ability_usages_cols.usage_kind.push(kind);
                    });
                }
                if load_ability_ticks {
                    ability_tracker.update($ctx, pk_hero_id, |row| {
                        ability_ticks_cols.tick.push($ctx.tick());
                        ability_ticks_cols.hero_id.push(row.hero_id);
                        ability_ticks_cols.ability_id.push(row.ability_id);
                        ability_ticks_cols.slot.push(row.slot);
                        ability_ticks_cols.cooldown_start.push(row.cooldown_start);
                        ability_ticks_cols.cooldown_end.push(row.cooldown_end);
                        ability_ticks_cols.remaining_charges.push(row.remaining_charges);
                        ability_ticks_cols.charge_recharge_start.push(row.recharge_start);
                        ability_ticks_cols.charge_recharge_end.push(row.recharge_end);
                    });
                }

                // ── Collect urn carrier and delivery-point transitions ──
                if let Some(state) = urn_state.as_mut() {
                    let mut delivery_closed = false;
                    let mut trigger_events = Vec::new();
                    for &idx in $ctx.entities().updated_indices() {
                        let Some(entity) = $ctx.entities().get(idx) else { continue };
                        if entity.class_name.as_ref() != "CCitadelIdolReturnTrigger" {
                            continue;
                        }
                        // Missing fields are unknown, not a delivery transition.
                        let Some(boon_parser::FieldValue::Bool(disabled)) = urnk_disabled.and_then(|key| entity.fields.get(&key)) else { continue };
                        if urnk_team_num.is_none_or(|key| !entity.fields.contains_key(&key)) {
                            continue;
                        }
                        let disabled = *disabled;
                        let team = entity.get_i64(urnk_team_num);
                        let id = entity.id();
                        let previous = urn_trigger_prev.insert(id, (disabled, team));
                        if previous == Some((disabled, team)) { continue }
                        let event = if !disabled && team != 0 {
                            Some("delivery_active")
                        } else if disabled && previous.is_some_and(|(was_disabled, _)| !was_disabled) {
                            delivery_closed = true;
                            Some("delivery_inactive")
                        } else { None };
                        if let Some(event) = event {
                            trigger_events.push((event, team, world_position(
                                entity,
                                [urnk_cell_x, urnk_cell_y, urnk_cell_z],
                                [urnk_vec_x, urnk_vec_y, urnk_vec_z],
                            )));
                        }
                    }
                    for change in state.update(&modifier_changes, modifier_time, delivery_closed) {
                        let owner = $ctx.entities().get_by_handle(change.parent)
                            .filter(|pawn| pawn.class_name.as_ref() == "CCitadelPlayerPawn")
                            .map(|pawn| (pawn.get_i64(pk_hero_id), world_position(
                                pawn, [pk_cell_x, pk_cell_y, pk_cell_z], [pk_vec_x, pk_vec_y, pk_vec_z],
                            )))
                            .or_else(|| urn_owners.get(&change.parent).copied());
                        let Some((hero_id, position)) = owner.filter(|(hero, _)| *hero != 0) else { continue };
                        urn_owners.insert(change.parent, (hero_id, position));
                        if change.kind != boon_parser::urn::UrnEventKind::PickedUp {
                            urn_owners.remove(&change.parent);
                        }
                        urn_cols.tick.push($ctx.tick());
                        urn_cols.event.push(change.kind.as_str().to_owned());
                        urn_cols.hero_id.push(hero_id);
                        urn_cols.team_num.push(0);
                        urn_cols.x.push(position[0]);
                        urn_cols.y.push(position[1]);
                        urn_cols.z.push(position[2]);
                    }
                    for (event, team, position) in trigger_events {
                        urn_cols.tick.push($ctx.tick());
                        urn_cols.event.push(event.to_owned());
                        urn_cols.hero_id.push(0);
                        urn_cols.team_num.push(team);
                        urn_cols.x.push(position[0]);
                        urn_cols.y.push(position[1]);
                        urn_cols.z.push(position[2]);
                    }
                }

                // ── Collect neutrals (change-detected, only emit on state change) ──
                if load_neutrals {
                    for &idx in $ctx.entities().updated_indices() {
                        let Some(entity) = $ctx.entities().get(idx) else {
                            continue;
                        };
                        if entity.class_name.as_ref() != "CNPC_TrooperNeutral" {
                            continue;
                        }
                        let max_hp = entity.get_i64(ntk_max_health);
                        if max_hp == 0 {
                            continue;
                        }
                        let lifestate = entity.get_i64(ntk_lifestate);
                        let alive = lifestate == 0;
                        let [x, y, z] = world_position(
                            entity,
                            [ntk_cell_x, ntk_cell_y, ntk_cell_z],
                            [ntk_vec_x, ntk_vec_y, ntk_vec_z],
                        );
                        let hp = entity.get_i64(ntk_health);

                        let cur = (alive, hp, max_hp, x.to_bits(), y.to_bits(), z.to_bits());
                        let changed = match nt_prev.get(&idx) {
                            None => true,
                            Some(prev) => {
                                alive != prev.0
                                    || (alive && (hp != prev.1 || max_hp != prev.2 || x.to_bits() != prev.3 || y.to_bits() != prev.4 || z.to_bits() != prev.5))
                            }
                        };
                        if changed {
                            nt_prev.insert(idx, cur);
                            if alive {
                                neutrals_cols.tick.push($ctx.tick());
                                neutrals_cols.team_num.push(entity.get_i64(ntk_team_num));
                                neutrals_cols.health.push(hp);
                                neutrals_cols.max_health.push(max_hp);
                                neutrals_cols.x.push(x);
                                neutrals_cols.y.push(y);
                                neutrals_cols.z.push(z);
                                neutrals_cols.entity_id.push(idx);
                            }
                        }
                    }
                }

                // ── Collect breakable map-prop destruction events ──
                if load_breakables {
                    let changes = $ctx.entities().entity_changes();

                    // A genuine reactivation cancels an earlier PVS-leave candidate.
                    for change in changes {
                        if change.class_name.as_ref() == "CCitadel_BreakableProp"
                            && change.kind
                                == boon_parser::entity::EntityChangeKind::Reactivated
                        {
                            bk_pending.remove(&change.id());
                        }
                    }

                    // updated_indices also contains the sign-on baseline in the
                    // first callback, while entity_changes intentionally does not.
                    // This seeds last-known state without a full entity scan.
                    for &idx in $ctx.entities().updated_indices() {
                        let Some(entity) = $ctx.entities().get(idx) else {
                            continue;
                        };
                        if entity.class_name.as_ref() != "CCitadel_BreakableProp" {
                            continue;
                        }
                        let id = boon_parser::entity::EntityId::new(idx, entity.serial);
                        if bk_pending.contains_key(&id) {
                            continue;
                        }
                        let [x, y, z] = world_position(
                            entity,
                            [bkk_cell_x, bkk_cell_y, bkk_cell_z],
                            [bkk_vec_x, bkk_vec_y, bkk_vec_z],
                        );
                        bk_live.insert(
                            id,
                            BreakableState {
                                subclass_id: entity.get_u32(bkk_subclass_id),
                                team_num: entity.get_i64(bkk_team_num),
                                x,
                                y,
                                z,
                            },
                        );
                    }

                    // pbdems2 reports slot replacement (including full-packet
                    // rebuilds) as Deleted(old) followed by Created(new).
                    for change in changes {
                        if change.class_name.as_ref() != "CCitadel_BreakableProp" {
                            continue;
                        }
                        match change.kind {
                            boon_parser::entity::EntityChangeKind::LeftPvs => {
                                if let Some(state) = bk_live.remove(&change.id()) {
                                    bk_pending
                                        .entry(change.id())
                                        .or_insert(($ctx.tick(), state));
                                }
                            }
                            boon_parser::entity::EntityChangeKind::Deleted => {
                                if let Some(current) = $ctx.entities().get(change.index) {
                                    let current_id =
                                        boon_parser::entity::EntityId::new(
                                            current.index,
                                            current.serial,
                                        );
                                    if current_id != change.id() {
                                        bk_live.remove(&change.id());
                                    }
                                    continue;
                                }
                                if let Some(state) = bk_live.remove(&change.id()) {
                                    bk_pending
                                        .entry(change.id())
                                        .or_insert(($ctx.tick(), state));
                                }
                            }
                            _ => {}
                        }
                    }
                }

                // ── Collect Sinner's Sacrifice lifecycle and health state ──
                if load_sinners_sacrifice {
                    // Drop stale identities on genuine deletion or slot reuse,
                    // but retain the same identity across a full-packet rebuild.
                    // Left-PVS state is retained so a later reactivation can be
                    // recognized as the same machine rather than a new spawn.
                    for change in $ctx.entities().entity_changes() {
                        if !is_sinners_sacrifice(change.class_name.as_ref())
                            || change.kind != boon_parser::entity::EntityChangeKind::Deleted
                        {
                            continue;
                        }
                        let current_id = $ctx.entities().get(change.index).map(|entity| {
                            boon_parser::entity::EntityId::new(entity.index, entity.serial)
                        });
                        if current_id != Some(change.id()) {
                            sn_live.remove(&change.id());
                            sn_pending_hits.remove(&change.id());
                        }
                    }

                    for &idx in $ctx.entities().updated_indices() {
                        let Some(entity) = $ctx.entities().get(idx) else {
                            continue;
                        };
                        if !is_sinners_sacrifice(entity.class_name.as_ref()) {
                            continue;
                        }

                        let health = entity.get_i64(snk_health);
                        let max_health = entity.get_i64(snk_max_health);
                        // Inactive machines can briefly omit these fields. A
                        // real machine bottoms out at one health, so zero here
                        // is missing state rather than a hit or destruction.
                        if health <= 0 || max_health <= 0 {
                            continue;
                        }

                        let id = boon_parser::entity::EntityId::new(idx, entity.serial);
                        let [x, y, z] = world_position(
                            entity,
                            [snk_cell_x, snk_cell_y, snk_cell_z],
                            [snk_vec_x, snk_vec_y, snk_vec_z],
                        );
                        let state = SinnersSacrificeState {
                            health,
                            max_health,
                            team_num: entity.get_i64(snk_team_num),
                            x,
                            y,
                            z,
                        };

                        match sn_live.insert(id, state) {
                            None => {
                                push_sinner_event!($ctx.tick(), "spawned", id, 0, 0, state);
                            }
                            Some(previous) if health > previous.health => {
                                push_sinner_event!($ctx.tick(), "reset", id, 0, 0, state);
                            }
                            Some(previous) if health < previous.health => {
                                sn_pending_tick = Some($ctx.tick());
                                let health_lost = i32::try_from(previous.health - health)
                                    .unwrap_or(i32::MAX);
                                sn_pending_hits
                                    .entry(id)
                                    .and_modify(|(damage, pending_state)| {
                                        *damage = damage.saturating_add(health_lost);
                                        *pending_state = state;
                                    })
                                    .or_insert((health_lost, state));
                            }
                            _ => {}
                        }
                    }
                }

            };
        }

        // ── Run the parse pass ──
        if !event_types.is_empty() {
            py.detach(|| {
                self.parser.query(&properties)?.run_to_end(
                    &class_filter,
                    Some(&event_types),
                    |ctx, events| {
                        collect_entity_data!(ctx);

                        for event in events {
                            if load_kills && event.msg_type == Msg::KEUserMsgHeroKilled as u32 {
                                raw_kill_events.push(RawEvent {
                                    tick: event.tick,
                                    message: boon_proto::proto::CCitadelUserMsgHeroKilled::decode(
                                        event.payload.as_slice(),
                                    ),
                                });
                            }
                            if (load_damage || load_sinners_sacrifice)
                                && event.msg_type == Msg::KEUserMsgDamage as u32
                            {
                                // Decode once even when both the generic damage
                                // and Sinner's Sacrifice datasets are requested.
                                let message = boon_proto::proto::CCitadelUserMessageDamage::decode(
                                    event.payload.as_slice(),
                                );

                                if load_sinners_sacrifice {
                                    match &message {
                                        Ok(msg) => {
                                            let victim_index = msg.entindex_victim.unwrap_or(-1);
                                            let current_id = ctx
                                                .entities()
                                                .get(victim_index)
                                                .filter(|entity| {
                                                    is_sinners_sacrifice(entity.class_name.as_ref())
                                                })
                                                .map(|entity| {
                                                    boon_parser::entity::EntityId::new(
                                                        entity.index,
                                                        entity.serial,
                                                    )
                                                });
                                            let victim_id = current_id.or_else(|| {
                                                sn_live
                                                    .keys()
                                                    .find(|id| id.index == victim_index)
                                                    .copied()
                                            });

                                            if let Some(id) = victim_id
                                                && let Some(state) = sn_live.get(&id).copied()
                                            {
                                                let attacker_hero_id = entity_to_hero
                                                    .get(&msg.entindex_attacker.unwrap_or(-1))
                                                    .copied()
                                                    .unwrap_or(0);
                                                push_sinner_event!(
                                                    event.tick,
                                                    "hit",
                                                    id,
                                                    attacker_hero_id,
                                                    msg.damage.unwrap_or(0),
                                                    state
                                                );
                                                if sn_pending_tick == Some(event.tick) {
                                                    sn_pending_hits.remove(&id);
                                                }
                                            }
                                        }
                                        Err(error) => {
                                            if sn_damage_decode_error.is_none() {
                                                sn_damage_decode_error = Some(error.to_string());
                                            }
                                        }
                                    }
                                }

                                if load_damage {
                                    // Capture hero identity at the event tick, before a
                                    // later hero swap or entity-index reuse can change it.
                                    let hero_id = |index: Option<i32>| {
                                        index
                                            .and_then(|index| ctx.entities().get(index))
                                            .filter(|entity| {
                                                entity.class_name.as_ref() == "CCitadelPlayerPawn"
                                            })
                                            .map_or(0, |entity| entity.get_i64(pk_hero_id))
                                    };
                                    let (victim_hero_id, attacker_hero_id) =
                                        message.as_ref().map_or((0, 0), |msg| {
                                            (
                                                hero_id(msg.entindex_victim),
                                                hero_id(msg.entindex_attacker),
                                            )
                                        });
                                    raw_damage_events.push(RawDamageEvent {
                                        event: RawEvent {
                                            tick: event.tick,
                                            message,
                                        },
                                        victim_hero_id,
                                        attacker_hero_id,
                                    });
                                }
                            }
                            if found_game_over.is_none()
                                && event.msg_type == Msg::KEUserMsgGameOver as u32
                                && let Ok(msg) =
                                    boon_proto::proto::CCitadelUserMessageGameOver::decode(
                                        event.payload.as_slice(),
                                    )
                            {
                                found_game_over = Some((msg.winning_team.unwrap_or(0), event.tick));
                            }
                            if event.msg_type == Msg::KEUserMsgBannedHeroes as u32
                                && let Ok(msg) =
                                    boon_proto::proto::CCitadelUserMsgBannedHeroes::decode(
                                        event.payload.as_slice(),
                                    )
                            {
                                found_banned_heroes.extend(msg.banned_hero_ids);
                            }
                            // Collect FlexSlotUnlocked events (msg_type 356)
                            if load_flex_slots
                                && event.msg_type == Msg::KEUserMsgFlexSlotUnlocked as u32
                                && let Ok(msg) =
                                    boon_proto::proto::CCitadelUserMsgFlexSlotUnlocked::decode(
                                        event.payload.as_slice(),
                                    )
                            {
                                flex_slots_cols.tick.push(event.tick);
                                flex_slots_cols.team_num.push(msg.team_number.unwrap_or(0));
                            }
                            // Collect ImportantAbilityUsed events (msg_type 365)
                            if load_abilities
                            && event.msg_type == Msg::KEUserMsgImportantAbilityUsed as u32
                            && let Ok(msg) =
                                boon_proto::proto::CCitadelUserMessageImportantAbilityUsed::decode(
                                    event.payload.as_slice(),
                                )
                        {
                            let hero_id = boon_parser::protobuf_handle_index(msg.player)
                                .and_then(|i| entity_to_hero.get(&i).copied())
                                .unwrap_or(0);
                            abilities_cols.tick.push(event.tick);
                            abilities_cols.hero_id.push(hero_id);
                            abilities_cols.ability.push(msg.ability_name.unwrap_or_default());
                        }
                            // Collect AbilitiesChanged events (msg_type 309) for item_purchases
                            if load_item_purchases
                                && event.msg_type == Msg::KEUserMsgAbilitiesChanged as u32
                                && let Ok(msg) =
                                    boon_proto::proto::CCitadelUserMsgAbilitiesChanged::decode(
                                        event.payload.as_slice(),
                                    )
                            {
                                let hero_id = boon_parser::hero_id_for_player_slot(
                                    ctx.entities(),
                                    msg.purchaser_player_slot,
                                    ck_hero_id,
                                );
                                let ability_id = msg.ability_id.unwrap_or(0);
                                let change = boon_parser::demo::ability_change_name(
                                    msg.change,
                                    game_directory.as_deref(),
                                );
                                let steam_id = msg
                                    .purchaser_player_slot
                                    .filter(|&slot| slot >= 0)
                                    .and_then(|slot| slot.checked_add(1))
                                    .and_then(|index| ctx.entities().get(index))
                                    .filter(|entity| {
                                        entity.class_name.as_ref() == "CCitadelPlayerController"
                                    })
                                    .and_then(|entity| {
                                        ck_steam_id.and_then(|key| entity.fields.get(&key))
                                    })
                                    .and_then(|value| match value {
                                        boon_parser::FieldValue::U64(id) => Some(*id),
                                        _ => None,
                                    })
                                    .filter(|&id| id != 0);
                                item_purchases_cols.tick.push(event.tick);
                                item_purchases_cols.hero_id.push(hero_id);
                                item_purchases_cols.steam_id.push(steam_id);
                                item_purchases_cols.ability_id.push(ability_id);
                                item_purchases_cols.change.push(change.to_string());
                            }
                            // Collect ChatMsg events (msg_type 314)
                            if load_chat
                                && event.msg_type == Msg::KEUserMsgChatMsg as u32
                                && let Ok(msg) = boon_proto::proto::CCitadelUserMsgChatMsg::decode(
                                    event.payload.as_slice(),
                                )
                            {
                                let hero_id = boon_parser::hero_id_for_player_slot(
                                    ctx.entities(),
                                    msg.player_slot,
                                    ck_hero_id,
                                );
                                let chat_type = if msg.all_chat.unwrap_or(false) {
                                    "all"
                                } else {
                                    "team"
                                };
                                chat_cols.tick.push(event.tick);
                                chat_cols.hero_id.push(hero_id);
                                chat_cols.text.push(msg.text.unwrap_or_default());
                                chat_cols.chat_type.push(chat_type.to_string());
                            }
                            // Collect mid_boss lifecycle events
                            if load_mid_boss {
                                if event.msg_type == Msg::KEUserMsgMidBossSpawned as u32 {
                                    mid_boss_cols.tick.push(event.tick);
                                    mid_boss_cols.team_num.push(0);
                                    mid_boss_cols.event.push("spawned".to_string());
                                }
                                if event.msg_type == Msg::KEUserMsgBossKilled as u32
                                    && let Ok(msg) =
                                        boon_proto::proto::CCitadelUserMsgBossKilled::decode(
                                            event.payload.as_slice(),
                                        )
                                    && msg.entity_killed_class.unwrap_or(0) == 8
                                // mid_boss entity class
                                {
                                    mid_boss_cols.tick.push(event.tick);
                                    mid_boss_cols.team_num.push(msg.objective_team.unwrap_or(0));
                                    mid_boss_cols.event.push("killed".to_string());
                                }
                                if event.msg_type == Msg::KEUserMsgRejuvStatus as u32
                                    && let Ok(msg) =
                                        boon_proto::proto::CCitadelUserMsgRejuvStatus::decode(
                                            event.payload.as_slice(),
                                        )
                                {
                                    // RejuvStatus event_type enum from proto
                                    let event_name = match msg.event_type.unwrap_or(0) {
                                        6 => "picked_up", // rejuv buff picked up
                                        7 => "used",      // rejuv buff consumed
                                        8 => "expired",   // rejuv buff expired
                                        _ => "unknown",
                                    };
                                    mid_boss_cols.tick.push(event.tick);
                                    mid_boss_cols.team_num.push(msg.user_team.unwrap_or(0));
                                    mid_boss_cols.event.push(event_name.to_string());
                                }
                            }
                            // Collect StreetBrawlScoring events (msg_type 362)
                            if load_street_brawl_rounds
                                && event.msg_type == Msg::KEUserMsgStreetBrawlScoring as u32
                                && let Ok(msg) =
                                    boon_proto::proto::CCitadelUserMsgStreetBrawlScoring::decode(
                                        event.payload.as_slice(),
                                    )
                            {
                                sbr_round_counter += 1;
                                street_brawl_rounds_cols.round.push(sbr_round_counter);
                                street_brawl_rounds_cols.tick.push(event.tick);
                                street_brawl_rounds_cols
                                    .scoring_team
                                    .push(msg.scoring_team.unwrap_or(0));
                                street_brawl_rounds_cols
                                    .amber_score
                                    .push(msg.amber_score.unwrap_or(0));
                                street_brawl_rounds_cols
                                    .sapphire_score
                                    .push(msg.sapphire_score.unwrap_or(0));
                            }
                        }
                    },
                )
            })
            .map_err(to_py_err)?;
        } else {
            py.detach(|| {
                self.parser
                    .query(&properties)?
                    .run_to_end(&class_filter, None, |ctx, _| {
                        collect_entity_data!(ctx);
                    })
            })
            .map_err(to_py_err)?;
        }

        if load_sinners_sacrifice {
            flush_pending_sinner_hits!();
            if let Some(error) = sn_damage_decode_error {
                return Err(DemoMessageError::new_err(format!(
                    "Failed to decode Damage event: {error}"
                )));
            }
        }

        if load_world {
            self.cached_datasets[Dataset::WorldTicks] = Some(world.into_dataframe()?);
        }
        if let Some(pauses) = pauses {
            self.paused_ticks = Some(pauses);
        }

        // ── Store always-scanned events if found during events pass ──
        if scan_match_events {
            self.game_over = found_game_over;
            self.banned_hero_ids = Some(found_banned_heroes);
            self.always_events_scanned = true;
        }

        if load_breakables {
            // Only terminal leaves remain pending after the full demo has been
            // parsed. Sort by event time so HashMap iteration cannot affect the
            // DataFrame's deterministic row order.
            let mut breaks: Vec<_> = bk_pending.into_iter().collect();
            breaks.sort_unstable_by_key(|(id, (tick, _))| (*tick, id.index, id.serial));
            for (id, (tick, state)) in breaks {
                breakables_cols.tick.push(tick);
                breakables_cols.event.push("broken");
                breakables_cols.entity_id.push(id.index);
                breakables_cols.entity_serial.push(id.serial);
                breakables_cols.subclass_id.push(state.subclass_id);
                breakables_cols.subclass_name.push(
                    breakable_names
                        .get(&state.subclass_id)
                        .map_or("BREAKABLE_NOT_FOUND", String::as_str)
                        .to_owned(),
                );
                breakables_cols.team_num.push(state.team_num);
                breakables_cols.x.push(state.x);
                breakables_cols.y.push(state.y);
                breakables_cols.z.push(state.z);
            }
        }

        // ── Build and cache DataFrames ──

        if load_kills {
            // Decode raw kill events and resolve entity indices to hero IDs
            let n = raw_kill_events.len();
            let mut kills_cols = columns::Kills::with_capacity(n);

            for raw in &raw_kill_events {
                let msg = raw.message.as_ref().map_err(|e| {
                    DemoMessageError::new_err(format!("Failed to decode HeroKilled event: {e}"))
                })?;

                kills_cols.tick.push(raw.tick);
                kills_cols.victim_hero_id.push(
                    entity_to_hero
                        .get(&msg.entindex_victim.unwrap_or(-1))
                        .copied()
                        .unwrap_or(0),
                );
                kills_cols.attacker_hero_id.push(
                    entity_to_hero
                        .get(&msg.entindex_attacker.unwrap_or(-1))
                        .copied()
                        .unwrap_or(0),
                );

                let assister_ids: Vec<i64> = msg
                    .entindex_assisters
                    .iter()
                    .filter_map(|idx| entity_to_hero.get(idx).copied())
                    .collect();
                kills_cols.assister_hero_ids.append_slice(&assister_ids);
            }

            kills_cols.store(&mut self.cached_datasets)?;
        }

        if load_damage {
            // Build damage rows with the hero identities captured at each event.
            let n = raw_damage_events.len();
            let mut damage_cols = columns::Damage::with_capacity(n);

            for raw in &raw_damage_events {
                let msg = raw.event.message.as_ref().map_err(|e| {
                    DemoMessageError::new_err(format!("Failed to decode Damage event: {e}"))
                })?;

                damage_cols.tick.push(raw.event.tick);
                damage_cols.damage.push(msg.damage.unwrap_or(0));
                damage_cols.pre_damage.push(msg.pre_damage.unwrap_or(0.0));
                damage_cols
                    .victim_entity_id
                    .push(msg.entindex_victim.unwrap_or(-1));
                damage_cols.victim_hero_id.push(raw.victim_hero_id);
                damage_cols.attacker_hero_id.push(raw.attacker_hero_id);
                damage_cols
                    .victim_health_new
                    .push(msg.victim_health_new.unwrap_or(0));
                damage_cols.hitgroup_id.push(msg.hitgroup_id.unwrap_or(0));
                damage_cols.crit_damage.push(msg.crit_damage.unwrap_or(0.0));
                damage_cols
                    .attacker_class
                    .push(msg.attacker_class.unwrap_or(0));
                damage_cols.victim_class.push(msg.victim_class.unwrap_or(0));
                let ability_id = msg.ability_id.unwrap_or(0);
                let citadel_type = msg.citadel_type.unwrap_or(0);
                let damage_flags = msg.flags.unwrap_or(0);
                let (is_melee, melee_type) = classify_melee_damage(citadel_type, damage_flags);
                damage_cols.ability_id.push(ability_id);
                damage_cols.damage_type.push(msg.r#type.unwrap_or(0));
                damage_cols.citadel_type.push(citadel_type);
                damage_cols.damage_flags.push(damage_flags);
                damage_cols.is_melee.push(is_melee);
                damage_cols.melee_type.push(melee_type);
                damage_cols.damage_absorbed.push(msg.damage_absorbed);
                damage_cols.victim_shield_new.push(msg.victim_shield_new);
                damage_cols.victim_shield_max.push(msg.victim_shield_max);
                damage_cols.server_tick.push(msg.server_tick);
            }

            damage_cols.store(&mut self.cached_datasets)?;
        }

        if load_abilities {
            abilities_cols.store(&mut self.cached_datasets)?;
        }

        if load_flex_slots {
            flex_slots_cols.store(&mut self.cached_datasets)?;
        }

        if load_ability_upgrades {
            ability_upgrades_cols.store(&mut self.cached_datasets)?;
        }

        if load_item_purchases {
            item_purchases_cols.store(&mut self.cached_datasets)?;
        }

        if load_chat {
            chat_cols.store(&mut self.cached_datasets)?;
        }

        if load_objectives {
            objectives_cols.store(&mut self.cached_datasets)?;
        }

        if load_mid_boss {
            mid_boss_cols.store(&mut self.cached_datasets)?;
        }

        if load_neutrals {
            neutrals_cols.store(&mut self.cached_datasets)?;
        }

        if load_breakables {
            breakables_cols.store(&mut self.cached_datasets)?;
        }

        if load_sinners_sacrifice {
            sinners_sacrifice_cols.store(&mut self.cached_datasets)?;
        }

        if load_stat_modifier_events {
            stat_modifier_events_cols.store(&mut self.cached_datasets)?;
        }

        if load_active_modifiers {
            active_modifiers_cols.store(&mut self.cached_datasets)?;
        }

        if load_ability_ticks {
            ability_ticks_cols.store(&mut self.cached_datasets)?;
        }
        if load_melee_attacks {
            melee_attacks_cols.store(&mut self.cached_datasets)?;
        }
        if load_parries {
            parries_cols.store(&mut self.cached_datasets)?;
        }
        if load_ability_usages {
            ability_usages_cols.store(&mut self.cached_datasets)?;
        }

        if load_urn {
            urn_cols.store(&mut self.cached_datasets)?;
        }

        if load_street_brawl_ticks {
            street_brawl_ticks_cols.store(&mut self.cached_datasets)?;
        }

        if load_street_brawl_rounds {
            street_brawl_rounds_cols.store(&mut self.cached_datasets)?;
        }

        if load_rift {
            rift_cols.store(&mut self.cached_datasets)?;
        }

        Ok(())
    }
}
