//! Raw and effective state for Deadlock's ordered `ActiveModifiers` writes.
//!
//! String-table entries are protobuf changes. An update can contain only changed
//! fields. [`ModifierState`] merges the changes. It handles slot reuse and
//! explicit removals. It can rebuild state from a keyframe snapshot.

pub(crate) mod lifetimes;

use lifetimes::ModifierLifetimes;
use std::collections::{BTreeSet, HashMap};

use boon_proto::proto::CModifierTableEntry;
use prost::Message;

#[cfg(test)]
use crate::FieldValue;
use crate::{Context, EntityContainer};

/// The lifecycle transition produced by a modifier-table delta.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ModifierChangeKind {
    Applied,
    Changed,
    Removed,
}

impl ModifierChangeKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Applied => "applied",
            Self::Changed => "changed",
            Self::Removed => "removed",
        }
    }
}

/// One modifier lifecycle change.
#[derive(Clone, Debug, PartialEq)]
pub struct ModifierChange {
    pub kind: ModifierChangeKind,
    pub serial: u32,
    /// Complete state after an apply or change.
    /// A removal contains the last complete state.
    pub entry: CModifierTableEntry,
}

/// Complete live state for the `ActiveModifiers` string table.
#[derive(Clone, Debug, Default)]
pub struct ModifierState {
    by_serial: HashMap<u32, CModifierTableEntry>,
}

impl ModifierState {
    /// Current live modifiers, keyed by their runtime serial number.
    pub fn entries(&self) -> &HashMap<u32, CModifierTableEntry> {
        &self.by_serial
    }

    /// A live modifier by serial number.
    pub fn get(&self, serial: u32) -> Option<&CModifierTableEntry> {
        self.by_serial.get(&serial)
    }

    /// Clear all tracked state.
    pub fn clear(&mut self) {
        self.by_serial.clear();
    }

    /// Apply the entries touched by this tick's string-table delta.
    pub fn update(&mut self, ctx: &Context) -> Vec<ModifierChange> {
        let mut changes = Vec::new();
        self.visit_changes(ctx, |change| changes.push(change));
        changes
    }

    pub(crate) fn visit_changes(&mut self, ctx: &Context, visit: impl FnMut(ModifierChange)) {
        if let Some(table) = ctx.string_tables().find_table("ActiveModifiers") {
            self.visit_table_changes(table, visit);
        }
    }

    fn visit_table_changes(
        &mut self,
        table: &crate::StringTable,
        mut visit: impl FnMut(ModifierChange),
    ) {
        for change in table.changes() {
            // Keyframe snapshots are table state, not new modifier events.
            if change.kind == pbdems2::entity::StringTableChangeKind::Snapshot {
                continue;
            }
            let Some(data) = change
                .entry
                .user_data
                .as_deref()
                .filter(|data| !data.is_empty())
            else {
                continue;
            };
            if let Ok(delta) = CModifierTableEntry::decode(data)
                && let Some(change) = self.merge_delta(delta)
            {
                visit(change);
            }
        }
    }

    /// Build live state from a complete string-table snapshot.
    ///
    /// Reused event slots can omit earlier applications at arbitrary ticks.
    /// A relay keyframe can also contain modifier state ahead of its entities.
    /// Use packet deltas from signon for calculations at an exact replay tick.
    pub fn rebuild(&mut self, ctx: &Context) {
        self.clear();
        let Some(table) = ctx.string_tables().find_table("ActiveModifiers") else {
            return;
        };
        for table_entry in table.entries() {
            let Some(data) = table_entry
                .user_data
                .as_deref()
                .filter(|data| !data.is_empty())
            else {
                continue;
            };
            if let Ok(delta) = CModifierTableEntry::decode(data) {
                self.merge_delta(delta);
            }
        }
    }

    /// Merge one decoded string-table delta.
    pub fn apply_delta(
        &mut self,
        _index: usize,
        delta: CModifierTableEntry,
    ) -> Vec<ModifierChange> {
        self.merge_delta(delta).into_iter().collect()
    }

    // One wire delta affects at most one serial. Stream its change without
    // allocating a temporary vector for each write in a whole-replay scan.
    #[inline]
    fn merge_delta(&mut self, delta: CModifierTableEntry) -> Option<ModifierChange> {
        let serial = delta.serial_number?;

        // Table slots carry events. Reusing a slot does not end the previous
        // serial's effect (for example, an equipped item's intrinsic modifier).
        // Only an explicit removal ends raw state; effective state also expires.
        if delta.entry_type.unwrap_or(1) == 2 {
            return Some(ModifierChange {
                kind: ModifierChangeKind::Removed,
                serial,
                entry: self.by_serial.remove(&serial)?,
            });
        }

        match self.by_serial.entry(serial) {
            std::collections::hash_map::Entry::Vacant(slot) => {
                slot.insert(delta.clone());
                Some(ModifierChange {
                    kind: ModifierChangeKind::Applied,
                    serial,
                    entry: delta,
                })
            }
            std::collections::hash_map::Entry::Occupied(mut slot) => {
                merge_entry(slot.get_mut(), delta).then(|| ModifierChange {
                    kind: ModifierChangeKind::Changed,
                    serial,
                    entry: slot.get().clone(),
                })
            }
        }
    }
}

/// Cached field keys for the game clock used by modifier timestamps.
/// Resolve these keys once per replay, after its serializers are available.
#[derive(Clone, Copy, Debug, Default)]
pub struct ModifierClock {
    tick_base: Option<u64>,
    hero_pawn: Option<u64>,
    pawn: Option<u64>,
    total_paused_ticks: Option<u64>,
}

impl ModifierClock {
    pub fn resolve(ctx: &Context) -> Self {
        let controller = ctx.serializers().get("CCitadelPlayerController");
        Self {
            tick_base: controller.and_then(|s| s.resolve_field_key("m_nTickBase")),
            hero_pawn: controller.and_then(|s| s.resolve_field_key("m_hHeroPawn")),
            pawn: controller.and_then(|s| s.resolve_field_key("m_hPawn")),
            total_paused_ticks: ctx
                .serializers()
                .get("CCitadelGameRulesProxy")
                .and_then(|s| s.resolve_field_key("m_pGameRules.m_nTotalPausedTicks")),
        }
    }

    /// Read simulation time minus accumulated pauses, in seconds.
    /// Uses tick bases from controllers with a live hero pawn.
    /// Missing clock fields or a missing pause counter return `None`.
    pub fn game_time(&self, ctx: &Context) -> Option<f32> {
        self.time_from_entities(ctx.entities(), ctx.tick_interval())
    }

    fn time_from_entities(&self, entities: &EntityContainer, interval: f32) -> Option<f32> {
        let controllers = entities
            .iter()
            .filter(|(_, e)| e.class_name.as_ref() == "CCitadelPlayerController")
            .map(|(_, e)| e);
        self.time_from_controllers(entities, interval, controllers)
    }

    /// As in [Self::game_time], using an existing index of all player controllers.
    pub fn time_from_controllers<'a>(
        &self,
        entities: &EntityContainer,
        interval: f32,
        controllers: impl Iterator<Item = &'a crate::Entity>,
    ) -> Option<f32> {
        // Spectator tick bases can be ahead of the active players.
        let simulation_time = controllers
            .filter(|e| {
                [self.hero_pawn, self.pawn].into_iter().any(|key| {
                    e.get_handle(key)
                        .and_then(|handle| entities.get_by_handle(handle))
                        .is_some_and(|pawn| pawn.class_name.as_ref() == "CCitadelPlayerPawn")
                })
            })
            .filter_map(|e| u32::try_from(e.get_u64(self.tick_base)?).ok())
            .max()? as f32
            * interval;
        let (_, rules) = entities
            .iter()
            .find(|(_, e)| e.class_name.as_ref() == "CCitadelGameRulesProxy")?;
        let paused_ticks = u32::try_from(rules.get_u64(self.total_paused_ticks)?).ok()?;
        pause_adjusted_time(simulation_time, paused_ticks, interval)
    }
}

fn pause_adjusted_time(simulation_time: f32, paused_ticks: u32, interval: f32) -> Option<f32> {
    if !interval.is_finite() || interval <= 0.0 {
        return None;
    }
    let time = simulation_time - paused_ticks as f32 * interval;
    time.is_finite().then_some(time)
}

/// Effective modifier state for gameplay and derived-stat consumers.
///
/// ModifierState intentionally mirrors the replicated ActiveModifiers table.
/// Valve can leave an active row in that table after its finite duration ends
/// and remove the row later as a bookkeeping operation. Such a row is useful
/// as raw state, but it must not continue to affect derived stats.
///
/// This type keeps the raw, merged state separate from the effective state.
/// That separation is important. A later refresh can be a partial protobuf
/// delta that needs fields from the stale raw row. Deleting the raw row when
/// its timer ends would make that refresh incomplete.
#[derive(Clone, Debug, Default)]
pub struct EffectiveModifierState {
    raw: ModifierState,
    effective_by_serial: HashMap<u32, CModifierTableEntry>,
    // One timer per finite application. Refreshes replace the timer so the
    // queue stays bounded even for modifiers that refresh on every tick.
    deadlines: BTreeSet<(Deadline, u32)>,
    ended_applications: HashMap<u32, ModifierApplication>,
    lifetimes: ModifierLifetimes,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Deadline(f32);

impl Deadline {
    fn for_entry(entry: &CModifierTableEntry) -> Option<Self> {
        // Zero and negative durations have externally controlled lifetimes.
        let duration = entry.duration.filter(|d| *d > 0.0 && d.is_finite())?;
        let at = entry.last_applied_time? + duration;
        at.is_finite().then_some(Self(at))
    }
}

// Only finite timestamps enter the queue.
impl Eq for Deadline {}

impl Ord for Deadline {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.0.partial_cmp(&other.0).expect("finite deadline")
    }
}

impl PartialOrd for Deadline {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// Recorded identity of one application, separate from later payload changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ModifierApplication {
    creation: Option<u32>,
    applied: Option<u32>,
    parent: Option<u32>,
    caster: Option<u32>,
    ability: Option<u32>,
    modifier: Option<u32>,
}

impl From<&CModifierTableEntry> for ModifierApplication {
    fn from(entry: &CModifierTableEntry) -> Self {
        Self {
            creation: entry.creation_time.map(f32::to_bits),
            applied: entry.last_applied_time.map(f32::to_bits),
            parent: entry.parent,
            caster: entry.caster,
            ability: entry.ability,
            modifier: entry.modifier_subclass,
        }
    }
}

impl EffectiveModifierState {
    /// Use catalog state masks and intrinsic-source rules in addition to duration and aura rules.
    /// All consumers can share this tracker, including modifier-span builders.
    pub fn with_catalog(catalog: &crate::hero_stats::StatCatalog) -> Self {
        Self {
            lifetimes: ModifierLifetimes::from_catalog(catalog),
            ..Self::default()
        }
    }

    /// Raw merged applications, including those whose effective lifetime ended.
    pub fn raw_entries(&self) -> &HashMap<u32, CModifierTableEntry> {
        self.raw.entries()
    }

    /// Modifiers that currently have a gameplay effect.
    pub fn entries(&self) -> &HashMap<u32, CModifierTableEntry> {
        &self.effective_by_serial
    }

    /// Apply ordered deltas, then apply duration, aura, and configured catalog rules.
    /// Catalog expiry emits a `Removed` change and keeps the raw row.
    ///
    /// game_time must use the same Source 2 GameTime_t domain as
    /// CModifierTableEntry::last_applied_time. Use [`ModifierClock::game_time`]
    /// to subtract accumulated pauses from entity simulation time. Do not pass
    /// the HUD match clock: it has a different origin.
    ///
    /// None disables time-based expiry for this tick. Explicit removals
    /// and aura exits still apply when no player clock is available.
    pub fn update(&mut self, ctx: &Context, game_time: Option<f32>) -> Vec<ModifierChange> {
        let raw_changes = self.raw.update(ctx);
        let mut changes = self.reconcile(raw_changes, game_time);
        for serial in self
            .lifetimes
            .expired(ctx, &self.effective_by_serial, &changes)
        {
            if let Some(change) = self.end_application(serial) {
                changes.push(change);
            }
        }
        changes
    }

    /// Rebuild effective state from a complete string-table snapshot.
    ///
    /// Expired rows are filtered. This does not correct a relay snapshot whose
    /// capture time differs from the entity tick; exact stat queries replay
    /// packet deltas instead.
    pub fn rebuild(&mut self, ctx: &Context, game_time: Option<f32>) {
        self.ended_applications.clear();
        self.raw.rebuild(ctx);
        self.effective_by_serial = self
            .raw
            .entries()
            .iter()
            .filter(|(_, entry)| modifier_is_effective_at(entry, game_time))
            .map(|(&serial, entry)| (serial, entry.clone()))
            .collect();
        self.deadlines = self
            .effective_by_serial
            .iter()
            .filter_map(|(&serial, entry)| Some((Deadline::for_entry(entry)?, serial)))
            .collect();
        self.lifetimes.rebuild(ctx, &self.effective_by_serial);
    }

    /// Clear the raw and effective views.
    pub fn clear(&mut self) {
        self.raw.clear();
        self.effective_by_serial.clear();
        self.deadlines.clear();
        self.ended_applications.clear();
        self.lifetimes.clear();
    }

    fn remove_effective(&mut self, serial: u32) -> Option<CModifierTableEntry> {
        let entry = self.effective_by_serial.remove(&serial)?;
        if let Some(at) = Deadline::for_entry(&entry) {
            self.deadlines.remove(&(at, serial));
        }
        Some(entry)
    }

    /// End effects using additional replay evidence, while keeping raw payloads.
    /// A changed stack/value cannot revive the same application. A new recorded
    /// application time can; it may need fields retained in the raw row.
    fn end_application(&mut self, serial: u32) -> Option<ModifierChange> {
        let entry = self.remove_effective(serial)?;
        self.ended_applications
            .insert(serial, ModifierApplication::from(&entry));
        Some(ModifierChange {
            kind: ModifierChangeKind::Removed,
            serial,
            entry,
        })
    }

    fn reconcile(
        &mut self,
        raw_changes: Vec<ModifierChange>,
        game_time: Option<f32>,
    ) -> Vec<ModifierChange> {
        let mut changes = Vec::with_capacity(raw_changes.len());

        for change in raw_changes {
            let serial = change.serial;
            if change.kind == ModifierChangeKind::Removed {
                // An identical snapshot-style remove/reinsert cannot revive an
                // application already ended by semantic evidence.
                if self.ended_applications.get(&serial)
                    == Some(&ModifierApplication::from(&change.entry))
                    && self.raw.get(serial) == Some(&change.entry)
                {
                    continue;
                }
                self.ended_applications.remove(&serial);
                // Explicit removal, dispel, and owner cleanup take
                // precedence over the duration deadline. If the timer already
                // ended the effect, suppress this later table cleanup.
                if let Some(entry) = self.remove_effective(serial) {
                    changes.push(ModifierChange {
                        kind: ModifierChangeKind::Removed,
                        serial,
                        entry,
                    });
                }
                continue;
            }

            if self.ended_applications.get(&serial)
                == Some(&ModifierApplication::from(&change.entry))
            {
                continue;
            }
            self.ended_applications.remove(&serial);
            if modifier_is_effective_at(&change.entry, game_time) {
                // A finite modifier can use the same serial for a refresh. If
                // its old lifetime ended, this is a new effective application
                // even though the raw table calls it a change.
                let previous = self
                    .effective_by_serial
                    .insert(serial, change.entry.clone());
                let old = previous.as_ref().and_then(Deadline::for_entry);
                let new = Deadline::for_entry(&change.entry);
                if old != new {
                    if let Some(at) = old {
                        self.deadlines.remove(&(at, serial));
                    }
                    if let Some(at) = new {
                        self.deadlines.insert((at, serial));
                    }
                }
                let kind = if previous.is_some() {
                    ModifierChangeKind::Changed
                } else {
                    ModifierChangeKind::Applied
                };
                changes.push(ModifierChange {
                    kind,
                    serial,
                    entry: change.entry,
                });
            } else if let Some(entry) = self.remove_effective(serial) {
                // Aura exit and a shortened deadline are effective removals
                // even when the replicated row stays present. A later aura
                // entry or refresh becomes a new application.
                changes.push(ModifierChange {
                    kind: ModifierChangeKind::Removed,
                    serial,
                    entry,
                });
            }
        }

        // Process writes first. Several different deadlines can land on one
        // recorded tick, whose removals must still be emitted in serial order.
        let Some(now) = game_time.filter(|now| now.is_finite()) else {
            return changes;
        };
        let mut expired = Vec::new();
        while let Some(&(at, serial)) = self.deadlines.first() {
            if at.0 > now {
                break;
            }
            self.deadlines.pop_first();
            expired.push(serial);
        }
        expired.sort_unstable();
        for serial in expired {
            if let Some(entry) = self.effective_by_serial.remove(&serial) {
                changes.push(ModifierChange {
                    kind: ModifierChangeKind::Removed,
                    serial,
                    entry,
                });
            }
        }

        changes
    }
}

/// Return whether a replicated modifier still has a gameplay effect.
///
/// This function combines only universal rules available in each table row:
///
/// - an aura is inactive when Valve reports that its owner is out of range;
/// - a positive finite duration ends at last_applied_time + duration; and
/// - a negative duration, zero duration, or incomplete timestamp remains
///   active until another replicated transition ends it.
///
/// Zero is not an immediate expiry. Deadlock uses zero-duration rows for
/// modifiers whose lifetime another system controls. A player death is also
/// not a universal rule because some persistent modifiers survive death.
/// Consumers must use modifier-specific metadata for death cleanup.
pub fn modifier_is_effective_at(entry: &CModifierTableEntry, game_time: Option<f32>) -> bool {
    if entry.in_aura_range == Some(false) {
        return false;
    }

    match (game_time, Deadline::for_entry(entry)) {
        (Some(now), Some(at)) if now.is_finite() => now < at.0,
        _ => true,
    }
}

/// Merge present fields and report whether the delta changes the stored values.
fn merge_entry(current: &mut CModifierTableEntry, delta: CModifierTableEntry) -> bool {
    let mut changed = false;
    macro_rules! merge {
        ($($field:ident),+ $(,)?) => {
            $(if let Some(value) = delta.$field {
                changed |= current.$field.as_ref() != Some(&value);
                current.$field = Some(value);
            })+
        };
    }

    merge!(
        entry_type,
        parent,
        serial_number,
        modifier_subclass,
        stack_count,
        max_stack_count,
        last_applied_time,
        duration,
        caster,
        ability,
        aura_provider_serial_number,
        aura_provider_ehandle,
        ability_subclass,
        in_aura_range,
        creation_time,
        attributes,
        bool1,
        bool2,
        bool3,
        bool4,
        int1,
        int2,
        int3,
        int4,
        float1,
        float2,
        float3,
        float4,
        float5,
        float6,
        float7,
        float8,
        float9,
        float10,
        float11,
        float12,
        float13,
        float14,
        float15,
        float16,
        uint1,
        uint2,
        uint3,
        uint4,
        vec1,
        vec2,
        vec3,
        vec4,
        string1,
        string2,
        string3,
        string4,
    );
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn active(serial: u32) -> CModifierTableEntry {
        CModifierTableEntry {
            entry_type: Some(1),
            parent: Some(42),
            serial_number: Some(serial),
            modifier_subclass: Some(100),
            duration: Some(5.0),
            stack_count: Some(1),
            float1: Some(7.0),
            ..Default::default()
        }
    }

    #[test]
    fn ordered_slot_reuse_merges_deltas_and_keeps_explicit_removals() {
        use pbdems2::entity::{CreateStringTable, StringTableEntry, UpdateStringTable};
        fn wire(data: &[u8]) -> Vec<u8> {
            let bits = [true, false, true]
                .into_iter()
                .chain((0..17).map(|i| data.len() >> i & 1 != 0))
                .chain(
                    data.iter()
                        .flat_map(|byte| (0..8).map(move |i| byte >> i & 1 != 0)),
                );
            let mut bytes = vec![0; (20 + data.len() * 8).div_ceil(8)];
            for (i, bit) in bits.enumerate() {
                bytes[i / 8] |= u8::from(bit) << (i % 8);
            }
            bytes
        }
        let mut tables = crate::StringTableContainer::new();
        tables
            .handle_create(
                CreateStringTable::new("ActiveModifiers", 0, vec![]).with_change_tracking(),
            )
            .unwrap();
        for entry in [
            active(7),
            active(8),
            CModifierTableEntry {
                serial_number: Some(8),
                stack_count: Some(2),
                ..Default::default()
            },
            CModifierTableEntry {
                serial_number: Some(7),
                entry_type: Some(2),
                ..Default::default()
            },
        ] {
            tables
                .handle_update(UpdateStringTable::new(0, 1, wire(&entry.encode_to_vec())))
                .unwrap();
        }
        // A snapshot is not a fresh application; key-only writes are not events.
        tables
            .do_full_update([(
                "ActiveModifiers".into(),
                vec![StringTableEntry::new(None, Some(active(9).encode_to_vec()))],
            )])
            .unwrap();
        let mut state = ModifierState::default();
        let mut changes = Vec::new();
        state.visit_table_changes(tables.find_table("ActiveModifiers").unwrap(), |change| {
            changes.push(change);
        });
        assert_eq!(
            changes
                .iter()
                .map(|c| (c.serial, c.kind))
                .collect::<Vec<_>>(),
            [
                (7, ModifierChangeKind::Applied),
                (8, ModifierChangeKind::Applied),
                (8, ModifierChangeKind::Changed),
                (7, ModifierChangeKind::Removed)
            ]
        );
        assert_eq!(state.entries().len(), 1);
        assert_eq!(state.get(8).unwrap().stack_count, Some(2));
        assert_eq!(state.get(8).unwrap().duration, Some(5.0));
    }

    #[test]
    fn state_mask_expiry_persists_until_a_recorded_refresh() {
        let mut state = EffectiveModifierState::default();
        let mut entry = active(7);
        entry.duration = None;
        entry.creation_time = Some(10.0);
        entry.last_applied_time = Some(10.0);
        let changes = state.raw.apply_delta(0, entry);
        state.reconcile(changes, Some(10.0));
        let removed = state.end_application(7).unwrap();
        assert_eq!(removed.kind, ModifierChangeKind::Removed);
        assert_eq!(removed.serial, 7);
        assert!(state.entries().is_empty());
        assert!(state.raw_entries().contains_key(&7));
        // Moving an unchanged raw row between slots cannot restore the effect.
        let same = state.raw.get(7).unwrap().clone();
        let mut changes = state.raw.apply_delta(
            0,
            CModifierTableEntry {
                entry_type: Some(2),
                serial_number: Some(7),
                ..Default::default()
            },
        );
        changes.extend(state.raw.apply_delta(1, same));
        assert!(state.reconcile(changes, Some(11.0)).is_empty());
        let changes = state.raw.apply_delta(
            1,
            CModifierTableEntry {
                serial_number: Some(7),
                stack_count: Some(2),
                ..Default::default()
            },
        );
        assert!(state.reconcile(changes, Some(20.0)).is_empty());
        assert!(state.entries().is_empty());
        let changes = state.raw.apply_delta(
            2,
            CModifierTableEntry {
                serial_number: Some(7),
                last_applied_time: Some(20.0),
                ..Default::default()
            },
        );
        assert_eq!(
            state.reconcile(changes, Some(20.0))[0].kind,
            ModifierChangeKind::Applied
        );
        assert_eq!(state.entries()[&7].stack_count, Some(2));
        state.end_application(7);
        let changes = state.raw.apply_delta(
            3,
            CModifierTableEntry {
                entry_type: Some(2),
                serial_number: Some(7),
                ..Default::default()
            },
        );
        state.reconcile(changes, Some(21.0));
        assert!(state.ended_applications.is_empty());
    }

    #[test]
    fn changed_parent_handle_is_a_new_application_but_values_are_not() {
        let mut state = EffectiveModifierState::default();
        let entry = CModifierTableEntry {
            parent: Some((9 << 14) | 2),
            duration: None,
            ..active(7)
        };
        let changes = state.raw.apply_delta(0, entry);
        state.reconcile(changes, None);
        state.end_application(7);
        let changes = state.raw.apply_delta(
            0,
            CModifierTableEntry {
                serial_number: Some(7),
                float1: Some(22.0),
                ..Default::default()
            },
        );
        assert!(state.reconcile(changes, None).is_empty());
        let changes = state.raw.apply_delta(
            0,
            CModifierTableEntry {
                serial_number: Some(7),
                parent: Some((10 << 14) | 2),
                ..Default::default()
            },
        );
        assert_eq!(
            state.reconcile(changes, None)[0].kind,
            ModifierChangeKind::Applied
        );
        assert_eq!(state.entries()[&7].float1, Some(22.0));
    }

    #[test]
    fn merges_partial_updates() {
        let mut state = ModifierState::default();
        assert_eq!(
            state.apply_delta(3, active(7))[0].kind,
            ModifierChangeKind::Applied
        );

        let changes = state.apply_delta(
            3,
            CModifierTableEntry {
                serial_number: Some(7),
                stack_count: Some(2),
                ..Default::default()
            },
        );
        assert_eq!(changes[0].kind, ModifierChangeKind::Changed);
        let entry = state.get(7).unwrap();
        assert_eq!(entry.stack_count, Some(2));
        assert_eq!(entry.duration, Some(5.0));
        assert_eq!(entry.float1, Some(7.0));
    }

    #[test]
    fn unchanged_deltas_preserve_owned_payloads_without_emitting_changes() {
        let mut state = ModifierState::default();
        let original = CModifierTableEntry {
            string1: Some("retained payload".into()),
            creation_time: Some(10.0),
            attributes: Some(32),
            int1: Some(12),
            ..active(7)
        };
        state.apply_delta(3, original.clone());

        for delta in [
            original.clone(),
            CModifierTableEntry {
                serial_number: Some(7),
                ..Default::default()
            },
        ] {
            assert!(state.apply_delta(3, delta).is_empty());
            assert_eq!(state.get(7), Some(&original));
        }

        let changes = state.apply_delta(
            3,
            CModifierTableEntry {
                serial_number: Some(7),
                string1: Some(String::new()),
                creation_time: Some(0.0),
                attributes: Some(0),
                int1: Some(0),
                ..Default::default()
            },
        );
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].kind, ModifierChangeKind::Changed);
        assert_eq!(changes[0].entry.string1.as_deref(), Some(""));
        assert_eq!(changes[0].entry.int1, Some(0));
        assert_eq!(changes[0].entry.creation_time, Some(0.0));
        assert_eq!(changes[0].entry.attributes, Some(0));
        assert_eq!(changes[0].entry.float1, original.float1);
        assert_eq!(
            changes[0].entry.modifier_subclass,
            original.modifier_subclass
        );
    }

    #[test]
    fn slot_reuse_preserves_other_serials_until_explicit_removal() {
        let mut state = ModifierState::default();
        state.apply_delta(3, active(7));
        let removed = state.apply_delta(
            9,
            CModifierTableEntry {
                entry_type: Some(2),
                serial_number: Some(7),
                ..Default::default()
            },
        );
        assert_eq!(removed[0].kind, ModifierChangeKind::Removed);
        assert!(state.get(7).is_none());

        state.apply_delta(3, active(8));
        let changes = state.apply_delta(3, active(9));
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].kind, ModifierChangeKind::Applied);
        assert_eq!(changes[0].serial, 9);
        assert!(state.get(8).is_some());
        let removed = state.apply_delta(
            3,
            CModifierTableEntry {
                entry_type: Some(2),
                serial_number: Some(8),
                ..Default::default()
            },
        );
        assert_eq!(removed.len(), 1);
        assert_eq!(removed[0].serial, 8);
        assert!(state.get(9).is_some());
    }

    #[test]
    fn controller_clock_excludes_spectators() {
        let clock = ModifierClock {
            tick_base: Some(1),
            total_paused_ticks: Some(2),
            hero_pawn: Some(3),
            pawn: Some(4),
        };
        let mut entities = EntityContainer::new();
        let entity = |id, class, fields: Vec<(u64, FieldValue)>| {
            crate::Entity::from_fields(id, 0, 0, class, true, fields.into_iter().collect()).unwrap()
        };
        entities
            .insert(entity(10, "CCitadelPlayerPawn", vec![]))
            .unwrap();
        entities
            .insert(entity(
                1,
                "CCitadelPlayerController",
                vec![(1, FieldValue::U32(1600)), (3, FieldValue::U32(10))],
            ))
            .unwrap();
        entities
            .insert(entity(
                2,
                "CCitadelPlayerController",
                vec![
                    (1, FieldValue::U32(9000)), // No hero pawn: spectator clock must not win.
                ],
            ))
            .unwrap();
        assert_eq!(clock.time_from_entities(&entities, 1.0 / 64.0), None);
        entities
            .insert(entity(
                20,
                "CCitadelGameRulesProxy",
                vec![(2, FieldValue::U32(640))],
            ))
            .unwrap();
        assert_eq!(clock.time_from_entities(&entities, 1.0 / 64.0), Some(15.0));
        // More paused ticks and simulation ticks leave game time unchanged.
        entities
            .insert(entity(
                1,
                "CCitadelPlayerController",
                vec![(1, FieldValue::I64(1664)), (4, FieldValue::U32(10))],
            ))
            .unwrap();
        entities
            .insert(entity(
                20,
                "CCitadelGameRulesProxy",
                vec![(2, FieldValue::I64(704))],
            ))
            .unwrap();
        assert_eq!(clock.time_from_entities(&entities, 1.0 / 64.0), Some(15.0));
        assert_eq!(clock.time_from_entities(&entities, f32::NAN), None);
    }

    #[test]
    fn paused_time_does_not_expire_modifiers_early() {
        let entry = CModifierTableEntry {
            last_applied_time: Some(10.0),
            duration: Some(5.0),
            ..active(7)
        };
        // Ten seconds of pauses advance simulation time, but not the timer.
        let before = pause_adjusted_time(24.0, 640, 1.0 / 64.0);
        let deadline = pause_adjusted_time(25.0, 640, 1.0 / 64.0);
        assert_eq!(before, Some(14.0));
        assert!(modifier_is_effective_at(&entry, before));
        assert!(!modifier_is_effective_at(&entry, deadline));
        assert_eq!(pause_adjusted_time(14.0, 0, 1.0 / 64.0), before);
        assert_eq!(pause_adjusted_time(f32::NAN, 0, 1.0 / 64.0), None);
        assert_eq!(pause_adjusted_time(14.0, 0, 0.0), None);
        assert_eq!(pause_adjusted_time(14.0, 0, f32::NAN), None);
    }

    #[test]
    fn finite_modifier_ends_at_its_game_time_deadline() {
        let entry = CModifierTableEntry {
            last_applied_time: Some(10.0),
            duration: Some(5.0),
            ..active(7)
        };
        assert!(modifier_is_effective_at(&entry, Some(14.999)));
        assert!(!modifier_is_effective_at(&entry, Some(15.0)));
    }

    #[test]
    fn indefinite_zero_and_incomplete_durations_need_a_replication_transition() {
        for entry in [
            CModifierTableEntry {
                last_applied_time: Some(10.0),
                duration: Some(-1.0),
                ..active(7)
            },
            CModifierTableEntry {
                last_applied_time: Some(10.0),
                duration: Some(0.0),
                ..active(8)
            },
            CModifierTableEntry {
                last_applied_time: None,
                duration: Some(5.0),
                ..active(9)
            },
        ] {
            assert!(modifier_is_effective_at(&entry, Some(100.0)));
        }
    }

    #[test]
    fn aura_exit_ends_an_effect_before_its_deadline() {
        let entry = CModifierTableEntry {
            last_applied_time: Some(10.0),
            duration: Some(5.0),
            in_aura_range: Some(false),
            ..active(7)
        };
        assert!(!modifier_is_effective_at(&entry, Some(11.0)));
    }

    #[test]
    fn effective_state_expires_but_keeps_raw_state_for_a_refresh() {
        let mut state = EffectiveModifierState::default();
        let initial = CModifierTableEntry {
            last_applied_time: Some(10.0),
            duration: Some(5.0),
            ..active(7)
        };
        let applied = state.raw.apply_delta(3, initial);
        let changes = state.reconcile(applied, Some(10.0));
        assert_eq!(changes[0].kind, ModifierChangeKind::Applied);

        let expired = state.reconcile(Vec::new(), Some(15.0));
        assert_eq!(expired[0].kind, ModifierChangeKind::Removed);
        assert!(state.entries().is_empty());
        assert!(state.raw.get(7).is_some());

        let refreshed = state.raw.apply_delta(
            3,
            CModifierTableEntry {
                serial_number: Some(7),
                last_applied_time: Some(20.0),
                ..Default::default()
            },
        );
        let changes = state.reconcile(refreshed, Some(20.0));
        assert_eq!(changes[0].kind, ModifierChangeKind::Applied);
        assert_eq!(
            state.entries().get(&7).unwrap().modifier_subclass,
            Some(100)
        );
    }

    #[test]
    fn timers_replace_refreshes_and_expire_in_serial_order_after_clock_gaps() {
        let mut state = EffectiveModifierState::default();
        for (serial, duration) in [(7, 4.0), (8, 2.0), (9, 1.0)] {
            let initial = CModifierTableEntry {
                last_applied_time: Some(10.0),
                duration: Some(duration),
                ..active(serial)
            };
            let applied = state.raw.apply_delta(serial as usize, initial);
            state.reconcile(applied, Some(10.0));
        }
        // Refresh on the original deadline. A stale timer must not remove the new application.
        let refresh = state.raw.apply_delta(
            9,
            CModifierTableEntry {
                serial_number: Some(9),
                last_applied_time: Some(11.0),
                duration: Some(5.0),
                ..Default::default()
            },
        );
        assert_eq!(state.reconcile(refresh, Some(11.0)).len(), 1);
        assert_eq!(state.deadlines.len(), 3);
        for clock in [None, Some(f32::NAN), Some(11.0)] {
            assert!(state.reconcile(Vec::new(), clock).is_empty());
        }
        let expired = state.reconcile(Vec::new(), Some(15.0));
        assert_eq!(expired.iter().map(|c| c.serial).collect::<Vec<_>>(), [7, 8]);
        assert!(state.entries().contains_key(&9));
        state.end_application(9).unwrap();
        assert!(state.deadlines.is_empty());
        assert!(state.reconcile(Vec::new(), Some(20.0)).is_empty());
    }

    #[test]
    fn table_refresh_preserves_an_unchanged_modifiers_deadline() {
        let mut state = EffectiveModifierState::default();
        let initial = CModifierTableEntry {
            last_applied_time: Some(10.0),
            duration: Some(5.0),
            ..active(7)
        };
        let applied = state.raw.apply_delta(3, initial.clone());
        state.reconcile(applied, Some(10.0));

        let mut refresh = state.raw.apply_delta(3, active(8));
        refresh.extend(state.raw.apply_delta(4, initial.clone()));
        let changes = state.reconcile(refresh, Some(12.0));
        assert!(
            !changes
                .iter()
                .any(|change| change.serial == 7 && change.kind == ModifierChangeKind::Removed)
        );
        assert_eq!(state.entries().get(&7), Some(&initial));
        let expired = state.reconcile(Vec::new(), Some(15.0));
        assert_eq!(expired.len(), 1);
        assert_eq!(expired[0].serial, 7);
        assert_eq!(expired[0].kind, ModifierChangeKind::Removed);
    }

    #[test]
    fn explicit_removal_wins_and_late_cleanup_is_not_duplicated() {
        let mut state = EffectiveModifierState::default();
        let initial = CModifierTableEntry {
            last_applied_time: Some(10.0),
            duration: Some(5.0),
            ..active(7)
        };
        let applied = state.raw.apply_delta(3, initial);
        state.reconcile(applied, Some(10.0));

        let removed = state.raw.apply_delta(
            9,
            CModifierTableEntry {
                entry_type: Some(2),
                serial_number: Some(7),
                ..Default::default()
            },
        );
        let changes = state.reconcile(removed, Some(12.0));
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].kind, ModifierChangeKind::Removed);
        assert!(state.reconcile(Vec::new(), Some(15.0)).is_empty());
    }
}
