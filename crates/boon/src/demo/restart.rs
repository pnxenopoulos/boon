//! Inputs to a cold entity replay that a full packet may omit.
use std::collections::HashSet;

use super::adapter::CitadelAdapter;
use crate::Result;
use boon_proto::proto::CsvcMsgPacketEntities;
use pbdems2::entity::{EntityContainer, StringTableContainer};
use pbdems2::io::{BitReader, ByteReader};
use pbdems2::{ParserState, PlaybackSegment, PlaybackSession};

pub(super) struct Seeds {
    offsets: std::vec::IntoIter<usize>,
    pub(super) states: Vec<(StringTableContainer, f32)>,
}

impl Seeds {
    pub(super) fn new(offsets: Vec<usize>) -> Self {
        Self {
            offsets: offsets.into_iter(),
            states: Vec::new(),
        }
    }

    pub(super) fn before(&mut self, offset: usize, state: &ParserState) {
        if self.offsets.as_slice().first() == Some(&offset) {
            self.offsets.next();
            self.states
                .push((state.string_tables().clone(), state.tick_interval()));
        }
    }
}

/// The first operation on a slot after the shared boundary tick. Leaving
/// visibility preserves its contents. A create or delete erases them.
#[derive(Copy, Clone, PartialEq)]
enum Touch {
    Unseen,
    Read,
    Replaced,
}

#[derive(Default)]
pub(super) struct SlotReads {
    first: Vec<Touch>,
    unframed: bool,
}

impl SlotReads {
    pub(super) fn observe(&mut self, msg: &CsvcMsgPacketEntities, class_bits: usize) {
        if !self.unframed && self.walk(msg, class_bits).is_none() {
            self.unframed = true;
        }
    }

    // Framed updates carry their own bit lengths, so a skipped class cannot
    // affect the cursor. Unframed value payloads need the serial slot map.
    fn walk(&mut self, msg: &CsvcMsgPacketEntities, class_bits: usize) -> Option<()> {
        let mut bits = BitReader::new(msg.entity_data.as_deref().unwrap_or_default());
        let mut lengths = ByteReader::new(msg.serialized_entities.as_deref().unwrap_or_default());
        let mut next = 0usize;
        for _ in 0..msg.updated_entries.unwrap_or_default() {
            let slot = next.checked_add(bits.read_ubitvar().ok()? as usize)?;
            if slot >= 1 << 14 {
                return None;
            }
            next = slot + 1;
            let (touch, payload) = match bits.read_bits(2).ok()? {
                0 => {
                    if msg.has_pvs_vis_bits_deprecated.unwrap_or_default() != 0
                        && bits.read_bits(2).ok()? & 1 != 0
                    {
                        continue;
                    }
                    (Touch::Read, true)
                }
                1 => continue, // leave PVS
                2 => {
                    bits.skip_bits(class_bits + 17).ok()?; // class ID and creation serial
                    bits.read_uvarint32().ok()?;
                    (Touch::Replaced, true)
                }
                _ => (Touch::Replaced, false), // delete
            };
            if self.first.len() <= slot {
                self.first.resize(next, Touch::Unseen);
            }
            if self.first[slot] == Touch::Unseen {
                self.first[slot] = touch;
            }
            if payload {
                bits.skip_bits(lengths.read_uvarint32().ok()? as usize)
                    .ok()?;
            }
        }
        lengths.is_empty().then_some(())
    }

    fn carries(&self, dormant: &mut HashSet<i32>) -> bool {
        let mut safe = true;
        dormant.retain(|&slot| match self.first.get(slot as usize) {
            Some(Touch::Read) => {
                safe = false;
                true
            }
            Some(Touch::Replaced) => false,
            _ => true,
        });
        safe
    }
}

struct Boundary {
    tick: i32,
    entities: EntityContainer,
}

#[derive(Default)]
pub(super) struct RestartChain {
    dormant: HashSet<i32>,
    // Skipped slots also select the serializer used for an unframed update.
    // Once a restart omits any slot, that map may differ from continuous replay.
    has_omissions: bool,
}

impl Boundary {
    fn at(state: &ParserState) -> Self {
        Self {
            tick: state.tick(),
            entities: state.entities().clone(),
        }
    }

    /// Compare every retained field bit, slot generation and visibility flag.
    /// Carry a missing dormant slot until a later create/delete proves its
    /// value dead; a delta before that replacement invalidates the restart.
    fn joins(
        &self,
        cold: &Self,
        reads: &SlotReads,
        chain: &mut RestartChain,
    ) -> crate::Result<bool> {
        if self.tick != cold.tick {
            return Ok(false);
        }
        if !chain.has_omissions && self.entities.same_replay_entities(&cold.entities) {
            return Ok(true);
        }
        chain.has_omissions = true;
        if reads.unframed {
            return Ok(false);
        }
        let mut warm_tracked = EntityContainer::new();
        for (slot, entity) in self.entities.iter() {
            if !entity.active && cold.entities.get(slot).is_none() {
                chain.dormant.insert(slot);
            } else {
                warm_tracked.insert(entity.clone())?;
            }
        }
        let mut cold_tracked = EntityContainer::new();
        for (_, entity) in cold.entities.iter() {
            cold_tracked.insert(entity.clone())?;
        }
        Ok(warm_tracked.same_replay_entities(&cold_tracked) && reads.carries(&mut chain.dormant))
    }
}

#[derive(Default)]
pub(super) struct SegmentSnapshots<T> {
    pub(super) rows: T,
    first: Option<Boundary>,
    last: Option<Boundary>,
    reads: Option<SlotReads>,
}

impl<T: Default> SegmentSnapshots<T> {
    pub(super) fn decode(
        mut session: PlaybackSession<'_, '_, CitadelAdapter>,
        segment: &PlaybackSegment,
        seed: Option<(StringTableContainer, f32)>,
        classes: &HashSet<&str>,
        visit: impl Fn(&mut T, &ParserState),
    ) -> Result<Self> {
        if let Some((tables, interval)) = seed {
            session.restore_keyframe_metadata(tables, interval)?;
        }
        let mut part = Self::default();
        let end = segment.end_tick();
        let (_, adapter) = session.try_decode_segment_parts(
            segment.start_offset(),
            end.saturating_add(1),
            classes,
            |state, adapter| {
                if end != i32::MAX && state.tick() == end {
                    // Both workers decode this tick. Only the right worker emits its rows.
                    part.last = Some(Boundary::at(state));
                } else {
                    if segment.start_offset().is_some() && part.first.is_none() {
                        part.first = Some(Boundary::at(state));
                        adapter.slot_reads = Some(SlotReads::default());
                    }
                    visit(&mut part.rows, state);
                }
                Ok(())
            },
        )?;
        part.reads = adapter.slot_reads;
        Ok(part)
    }

    pub(super) fn follows(&self, previous: &Self, chain: &mut RestartChain) -> Result<bool> {
        match (&previous.last, &self.first, &self.reads) {
            (Some(warm), Some(cold), Some(reads)) => warm.joins(cold, reads, chain),
            _ => Ok(false),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Entity, FieldValue};

    fn boundary(entity: Option<(bool, f32)>) -> Boundary {
        let mut entities = EntityContainer::new();
        if let Some((active, health)) = entity {
            let mut entity =
                Entity::from_fields(0, 3, 1, "Trooper", active, Default::default()).unwrap();
            entity.fields.insert(1, FieldValue::F32(health));
            entities.insert(entity).unwrap();
        }
        Boundary { tick: 4, entities }
    }

    fn packet(command: u8, length: Option<u8>) -> CsvcMsgPacketEntities {
        // Slot zero (six bits), then the two-bit command.
        CsvcMsgPacketEntities {
            updated_entries: Some(1),
            entity_data: Some(vec![command << 6, 0, 0, 0, 0]),
            serialized_entities: length.map(|n| vec![n]),
            ..Default::default()
        }
    }

    #[test]
    fn differing_active_field_bits_reject_the_restart() {
        assert!(
            !boundary(Some((true, 0.0)))
                .joins(
                    &boundary(Some((true, -0.0))),
                    &SlotReads::default(),
                    &mut RestartChain::default()
                )
                .unwrap()
        );
    }

    #[test]
    fn a_missing_active_slot_rejects_the_restart() {
        assert!(
            !boundary(Some((true, 1.0)))
                .joins(
                    &boundary(None),
                    &SlotReads::default(),
                    &mut RestartChain::default()
                )
                .unwrap()
        );
    }

    #[test]
    fn a_later_delta_can_read_a_slot_omitted_several_keyframes_ago() {
        let empty = boundary(None);
        let mut chain = RestartChain::default();
        assert!(
            boundary(Some((false, 1.0)))
                .joins(&empty, &SlotReads::default(), &mut chain)
                .unwrap()
        );
        let mut reads = SlotReads::default();
        reads.observe(&packet(1, None), 1); // leaving visibility preserves the slot
        reads.observe(&packet(0, Some(0)), 1);
        reads.observe(&packet(2, Some(0)), 1);
        assert!(!empty.joins(&empty, &reads, &mut chain).unwrap());
    }

    #[test]
    fn replacing_a_dormant_slot_before_its_first_read_is_safe() {
        for (command, length) in [(2, Some(0)), (3, None)] {
            let mut reads = SlotReads::default();
            reads.observe(&packet(command, length), 1);
            reads.observe(&packet(0, Some(0)), 1);
            let mut chain = RestartChain::default();
            assert!(
                boundary(Some((false, 1.0)))
                    .joins(&boundary(None), &reads, &mut chain)
                    .unwrap()
            );
            assert!(chain.dormant.is_empty());
        }
    }

    #[test]
    fn unframed_updates_require_complete_slot_history() {
        let mut reads = SlotReads::default();
        reads.observe(&packet(0, None), 1);
        assert!(reads.unframed);
        let empty = boundary(None);
        let mut chain = RestartChain::default();
        assert!(empty.joins(&empty, &reads, &mut chain).unwrap());
        assert!(
            boundary(Some((false, 1.0)))
                .joins(&empty, &SlotReads::default(), &mut chain)
                .unwrap()
        );
        assert!(!empty.joins(&empty, &reads, &mut chain).unwrap());
    }
}
