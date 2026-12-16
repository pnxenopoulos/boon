use std::collections::HashSet;

use pbdems2::{DemoParser, PlaybackCheckpoint, PlaybackSession, PreparedPlayback, PropertyFilter};

use crate::entity::{ClassInfo, SerializerContainer};
use crate::error::{Error, Result};

use super::{CitadelAdapter, Context, GameEvent, HEADER_SIZE, Parser};

const DEFAULT_TICK_INTERVAL: f32 = 1.0 / 30.0;

/// A single continuation of the ordered modifier stream. The playback
/// checkpoint and merged rows must always refer to the same completed tick.
pub struct ModifierCursor {
    replay: std::sync::Arc<()>,
    through: i32,
    resume: Option<Box<(PlaybackCheckpoint<CitadelAdapter>, crate::ModifierState)>>,
}

impl ModifierCursor {
    /// Whether all packet changes up to and including this tick were visited.
    pub fn covers(&self, tick: i32) -> bool {
        tick <= self.through
    }
}

/// A schema-bound field selection shared by independent seeks and replay segments.
pub struct ReplayQuery<'a> {
    parser: DemoParser<'a>,
    prepared: &'a PreparedPlayback<CitadelAdapter>,
    properties: Option<PropertyFilter>,
}

impl<'a> ReplayQuery<'a> {
    fn session(&self) -> Result<PlaybackSession<'a, 'a, CitadelAdapter>> {
        match &self.properties {
            Some(filter) => self
                .prepared
                .session_with_properties(self.parser, filter.clone()),
            None => self.prepared.session(self.parser),
        }
    }

    /// Collect stateless snapshots of active entities, in serial tick and slot order.
    /// Each worker owns its accumulator. Both callbacks can run speculatively and
    /// should only produce output in that accumulator. A failed boundary check
    /// discards the parts and returns one continuous replay from signon.
    pub fn collect_active_segments<T: Default + Send>(
        &self,
        workers: usize,
        classes: &HashSet<&str>,
        selected: impl Fn(i32) -> bool + Sync,
        collect: impl Fn(&mut T, i32, &crate::Entity) + Sync,
    ) -> Result<Vec<T>> {
        self.session()?
            .collect_active_snapshots(workers, classes, selected, collect)
    }

    /// Seek to a tick with the same keyframe and tick semantics as `Parser::parse_to_tick`.
    pub fn parse_to_tick(&self, tick: i32) -> Result<Context> {
        self.session()?.parse_to_tick(tick)
    }

    /// Visit one segment using the post-header offsets from `Parser::full_packet_offsets`.
    pub fn decode_segment(
        &self,
        start: Option<usize>,
        end_tick: i32,
        classes: &HashSet<&str>,
        on_tick: impl FnMut(&Context),
    ) -> Result<()> {
        self.session()?.decode_segment(
            start.map(|offset| offset + HEADER_SIZE),
            end_tick,
            classes,
            on_tick,
        )?;
        Ok(())
    }

    /// Visit completed ticks and optionally collect the selected event types.
    pub fn run_to_end(
        &self,
        classes: &HashSet<&str>,
        events: Option<&HashSet<u32>>,
        mut on_tick: impl FnMut(&Context, &[GameEvent]),
    ) -> Result<()> {
        let mut session = self.session()?;
        if let Some(events) = events {
            session.adapter_mut().enable_event_types(events);
            session.run_to_end_filtered_with_adapter(classes, |state, adapter| {
                on_tick(state, adapter.tick_events());
                adapter.clear_tick_events();
            })?;
        } else {
            session.run_to_end_filtered(classes, |state| on_tick(state, &[]))?;
        }
        Ok(())
    }
}

impl Parser {
    pub(crate) fn replay_identity(&self) -> &std::sync::Arc<()> {
        &self.replay_identity
    }

    pub(crate) fn stat_checkpoint(
        &self,
        previous: Option<&PlaybackCheckpoint<CitadelAdapter>>,
        tick: i32,
        classes: &std::collections::HashSet<&str>,
        mut on_tick: impl FnMut(&Context),
    ) -> Result<PlaybackCheckpoint<CitadelAdapter>> {
        let parser = self.demo_parser()?;
        let visit = |ctx: &Context, _: &mut CitadelAdapter| {
            on_tick(ctx);
            Ok(())
        };
        if let Some(previous) = previous {
            previous.replay_through(parser, tick, visit)
        } else {
            let mut session = self.prepared()?.session(parser)?;
            session.adapter_mut().skip_modifier_snapshots();
            session.checkpoint_through(tick, classes, visit)
        }
    }
    fn demo_parser(&self) -> Result<DemoParser<'_>> {
        DemoParser::new(self.data()).map_err(Error::from)
    }

    fn prepared(&self) -> Result<&PreparedPlayback<CitadelAdapter>> {
        if let Some(prepared) = self.prepared_cache.get() {
            return Ok(prepared);
        }

        let _guard = self.prepared_lock.lock().map_err(|_| Error::Parse {
            context: "prepared-playback cache lock poisoned".into(),
        })?;
        if self.prepared_cache.get().is_none() {
            let prepared = self
                .demo_parser()?
                .prepare(CitadelAdapter::default(), DEFAULT_TICK_INTERVAL)?;
            self.prepared_cache.set(prepared).unwrap_or_else(|_| {
                unreachable!("prepared-playback cache initialized while locked")
            });
        }
        Ok(self
            .prepared_cache
            .get()
            .expect("prepared-playback cache populated"))
    }

    /// Parse send tables from the signon stream.
    pub fn parse_send_tables(&self) -> Result<SerializerContainer> {
        Ok(self.prepared()?.initial_state().serializers().clone())
    }

    /// Parse network class information from the signon stream.
    pub fn parse_class_info(&self) -> Result<ClassInfo> {
        Ok(self.prepared()?.initial_state().class_info().clone())
    }

    /// Parse all initialization data through `DEM_SyncTick`.
    pub fn parse_init(&self) -> Result<Context> {
        Ok(self.prepared()?.initial_state().clone())
    }

    /// Parse the demo to a specific tick, restoring the nearest full packet.
    pub fn parse_to_tick(&self, target_tick: i32) -> Result<Context> {
        let parser = self.demo_parser()?;
        self.prepared()?.session(parser)?.parse_to_tick(target_tick)
    }

    /// Parse the entire demo, calling a callback once per completed tick.
    pub fn run_to_end<F>(&self, on_tick: F) -> Result<()>
    where
        F: FnMut(&Context),
    {
        let parser = self.demo_parser()?;
        self.prepared()?.session(parser)?.run_to_end(on_tick)?;
        Ok(())
    }

    /// Parse the entire demo. Create only the selected entity classes.
    pub fn run_to_end_filtered<F>(
        &self,
        class_filter: &std::collections::HashSet<&str>,
        on_tick: F,
    ) -> Result<()>
    where
        F: FnMut(&Context),
    {
        let parser = self.demo_parser()?;
        self.prepared()?
            .session(parser)?
            .run_to_end_filtered(class_filter, on_tick)?;
        Ok(())
    }

    /// Byte offsets relative to the post-header stream and ticks of full packets.
    pub fn full_packet_offsets(&self) -> Result<Vec<(usize, i32)>> {
        Ok(self
            .prepared()?
            .index()
            .full_packets()
            .iter()
            .map(|position| (position.offset() - HEADER_SIZE, position.tick()))
            .collect())
    }

    /// Every distinct post-signon tick in ascending stream order.
    pub fn distinct_ticks(&self) -> Result<Vec<i32>> {
        Ok(self.prepared()?.index().distinct_ticks().to_vec())
    }

    /// Decode one full-packet-bounded segment for parallel consumers.
    pub fn decode_segment<F>(
        &self,
        start: Option<usize>,
        end_tick: i32,
        class_filter: &std::collections::HashSet<&str>,
        on_tick: F,
    ) -> Result<()>
    where
        F: FnMut(&Context),
    {
        let parser = self.demo_parser()?;
        self.prepared()?.session(parser)?.decode_segment(
            start.map(|offset| offset + HEADER_SIZE),
            end_tick,
            class_filter,
            on_tick,
        )?;
        Ok(())
    }

    /// Read modifier changes from the packet stream, without keyframe snapshots.
    pub(crate) fn decode_stat_ticks<F>(
        &self,
        end_tick: i32,
        classes: &std::collections::HashSet<&str>,
        on_tick: F,
    ) -> Result<()>
    where
        F: FnMut(&Context),
    {
        let mut session = self.prepared()?.session(self.demo_parser()?)?;
        // Relay keyframes can contain server-side modifier state ahead of the
        // recorded entities. Replay deltas from signon to keep both at one time.
        session.adapter_mut().skip_modifier_snapshots();
        session.decode_segment(None, end_tick, classes, on_tick)?;
        Ok(())
    }

    /// Visit merged modifier changes at each recorded tick.
    ///
    /// Relay keyframe tables can have a different capture time from entities.
    /// This reads packet deltas from signon and does not decode entities.
    /// # Errors
    /// Returns an error if the replay or a packet cannot be decoded.
    pub fn visit_modifier_changes(
        &self,
        mut visit: impl FnMut(i32, crate::ModifierChange),
    ) -> Result<()> {
        let mut state = crate::ModifierState::default();
        self.decode_stat_ticks(i32::MAX, &HashSet::new(), |ctx| {
            state.visit_changes(ctx, |change| visit(ctx.tick(), change));
        })
    }

    /// Visit only the new modifier changes through an inclusive tick.
    ///
    /// Start with `None`, then pass back the returned cursor. Earlier requests
    /// are no-ops. Relay keyframes cannot replace the accumulated packet deltas.
    /// At the end of the stream the cursor releases the decoded replay state.
    /// # Errors
    /// Returns an error for a foreign cursor or an invalid packet. Discard
    /// any partial visitor output if replay fails.
    pub fn visit_modifier_changes_through(
        &self,
        previous: Option<ModifierCursor>,
        tick: i32,
        mut visit: impl FnMut(i32, crate::ModifierChange),
    ) -> Result<ModifierCursor> {
        let (checkpoint, mut state) = if let Some(cursor) = previous {
            if !std::sync::Arc::ptr_eq(&cursor.replay, self.replay_identity()) {
                return Err(Error::Parse {
                    context: "modifier cursor belongs to a different replay".into(),
                });
            }
            if cursor.covers(tick) {
                return Ok(cursor);
            }
            let (checkpoint, state) = *cursor.resume.expect("incomplete modifier cursor");
            // Before the first packet, the checkpoint still reports the
            // signon tick. Another earlier-than-signon query must start fresh.
            (
                (checkpoint.state().tick() <= tick).then_some(checkpoint),
                state,
            )
        } else {
            (None, crate::ModifierState::default())
        };
        let last_tick = self.prepared()?.index().distinct_ticks().last().copied();
        let complete = tick == i32::MAX || last_tick.is_some_and(|last| tick >= last);
        let resume = if tick == i32::MAX && checkpoint.is_none() {
            self.visit_modifier_changes(visit)?;
            None
        } else {
            let playback =
                self.stat_checkpoint(checkpoint.as_ref(), tick, &HashSet::new(), |ctx| {
                    state.visit_changes(ctx, |change| visit(ctx.tick(), change));
                })?;
            (!complete).then(|| Box::new((playback, state)))
        };
        Ok(ModifierCursor {
            replay: self.replay_identity().clone(),
            through: if complete { i32::MAX } else { tick },
            resume,
        })
    }

    /// Compile the fields a query reads. Listed classes retain the requested subtrees
    /// and their ancestors. Unlisted classes retain all fields. Empty selections
    /// and recordings with post-signon schema changes use ordinary decoding.
    pub fn query(&self, properties: &[(&str, &[&str])]) -> Result<ReplayQuery<'_>> {
        let prepared = self.prepared()?;
        let filter =
            (!properties.is_empty() && !prepared.index().has_schema_changes()).then(|| {
                PropertyFilter::for_query(
                    prepared.initial_state().serializers(),
                    properties
                        .iter()
                        .map(|&(class, paths)| {
                            (class, paths.iter().map(|&path| path.to_owned()).collect())
                        })
                        .collect(),
                )
            });
        Ok(ReplayQuery {
            parser: self.demo_parser()?,
            prepared,
            properties: filter,
        })
    }

    /// Parse selected entity properties and optional event types in one pass.
    ///
    /// Listed classes retain the selected dotted paths and their descendants.
    /// Unlisted classes keep all fields. Pointer presence and array lengths are
    /// retained. The selection is fixed for this run and does not change later
    /// runs. An empty property plan or post-signon schema commands use full decoding.
    /// Pass `None` for `event_types` to skip event collection.
    pub fn run_to_end_with_properties<F>(
        &self,
        class_filter: &std::collections::HashSet<&str>,
        properties: &[(&str, &[&str])],
        event_types: Option<&std::collections::HashSet<u32>>,
        on_tick: F,
    ) -> Result<()>
    where
        F: FnMut(&Context, &[GameEvent]),
    {
        let prepared = self.prepared()?;
        let filter =
            (!properties.is_empty() && !prepared.index().has_schema_changes()).then(|| {
                PropertyFilter::new(
                    prepared.initial_state().serializers(),
                    properties
                        .iter()
                        .map(|&(class, paths)| (class, paths.iter().copied())),
                )
            });
        ReplayQuery {
            parser: self.demo_parser()?,
            prepared,
            properties: filter,
        }
        .run_to_end(class_filter, event_types, on_tick)
    }

    /// Parse entities and only selected final event message types in one pass.
    pub fn run_to_end_with_event_types_filtered<F>(
        &self,
        class_filter: &std::collections::HashSet<&str>,
        event_types: &std::collections::HashSet<u32>,
        mut on_tick: F,
    ) -> Result<()>
    where
        F: FnMut(&Context, &[GameEvent]),
    {
        let parser = self.demo_parser()?;
        let mut session = self.prepared()?.session(parser)?;
        session.adapter_mut().enable_event_types(event_types);
        session.run_to_end_filtered_with_adapter(class_filter, |state, adapter| {
            on_tick(state, adapter.tick_events());
            adapter.clear_tick_events();
        })?;
        Ok(())
    }

    /// Parse entities and game events in one filtered pass.
    pub fn run_to_end_with_events_filtered<F>(
        &self,
        class_filter: &std::collections::HashSet<&str>,
        mut on_tick: F,
    ) -> Result<()>
    where
        F: FnMut(&Context, &[GameEvent]),
    {
        let parser = self.demo_parser()?;
        let mut session = self.prepared()?.session(parser)?;
        session.adapter_mut().enable_events();
        session.run_to_end_filtered_with_adapter(class_filter, |state, adapter| {
            on_tick(state, adapter.tick_events());
            adapter.clear_tick_events();
        })?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use boon_proto::proto::{CDemoSendTables, EDemoCommands};
    use prost::Message;

    fn empty_send_tables() -> Vec<u8> {
        CDemoSendTables {
            data: Some(vec![0]),
        }
        .encode_to_vec()
    }

    fn replay_with(commands: impl IntoIterator<Item = (EDemoCommands, u64, Vec<u8>)>) -> Parser {
        use EDemoCommands::*;
        let mut bytes = b"PBDEMS2\0".to_vec();
        bytes.extend([0; 8]);
        let signon = [
            (DemSendTables, 0, empty_send_tables()),
            (DemClassInfo, 0, vec![]),
            (DemSyncTick, 0, vec![]),
        ];
        for (command, tick, body) in signon.into_iter().chain(commands) {
            for value in [command as u64, tick, body.len() as u64] {
                prost::encoding::encode_varint(value, &mut bytes);
            }
            bytes.extend(body);
        }
        Parser::from_bytes(bytes)
    }

    #[test]
    fn modifier_cursor_stops_at_inclusive_bound_and_resumes_across_gaps() {
        use EDemoCommands::*;
        let parser = replay_with([
            (DemPacket, 1, vec![]),
            (DemFullPacket, 10, vec![]),
            (DemPacket, 20, vec![]),
            (DemStop, 21, vec![]),
        ]);
        let advance = |previous, tick| {
            parser
                .visit_modifier_changes_through(previous, tick, |_, _| unreachable!())
                .unwrap()
        };
        let before = advance(None, -100);
        let before = advance(Some(before), -90);
        let cursor = advance(Some(before), 1);
        assert!(cursor.covers(1));
        assert!(!cursor.covers(10));
        let cursor = advance(Some(cursor), 12);
        assert_eq!(cursor.resume.as_ref().unwrap().0.state().tick(), 10);
        assert!(cursor.covers(12));
        let cursor = advance(Some(cursor), 3);
        assert!(cursor.covers(12));
        let cursor = advance(Some(cursor), 20);
        assert!(cursor.covers(i32::MAX));
        assert!(cursor.resume.is_none());
        let other = replay_with([(DemStop, 1, vec![])]);
        assert!(
            other
                .visit_modifier_changes_through(Some(cursor), 1, |_, _| {})
                .is_err()
        );
    }

    #[test]
    fn modifier_cursor_does_not_decode_later_corrupt_packets() {
        use EDemoCommands::*;
        let parser = replay_with([
            (DemPacket, 1, vec![]),
            (DemPacket, 2, vec![0xff]),
            (DemStop, 3, vec![]),
        ]);
        let cursor = parser
            .visit_modifier_changes_through(None, 1, |_, _| {})
            .unwrap();
        assert!(
            parser
                .visit_modifier_changes_through(Some(cursor), 2, |_, _| {})
                .is_err()
        );
    }

    #[test]
    fn complete_keyframes_produce_independent_snapshot_parts() {
        use EDemoCommands::*;
        let parser = replay_with([
            (DemPacket, 1, vec![]),
            (DemFullPacket, 2, vec![]),
            (DemFullPacket, 3, vec![]),
            (DemStop, 4, vec![]),
        ]);
        let query = parser.query(&[]).unwrap();
        let parts = query
            .collect_active_segments(3, &HashSet::new(), |_| true, |_: &mut (), _, _| {})
            .unwrap();
        assert_eq!(parts.len(), 3);
    }

    #[test]
    fn property_selection_falls_back_for_later_schema_commands() {
        use EDemoCommands::*;
        replay_with([
            (DemSendTables, 1, empty_send_tables()),
            (DemStop, 2, vec![]),
        ])
        .run_to_end_with_properties(
            &Default::default(),
            &[("Missing", &["optional"])],
            None,
            |_, _| {},
        )
        .unwrap();
    }

    #[test]
    fn exact_queries_skip_modifier_snapshots_but_keep_other_tables() {
        use boon_proto::proto::{
            CDemoFullPacket, CDemoPacket, CDemoSendTables, CDemoStringTables,
            CsvcMsgCreateStringTable, EDemoCommands, SvcMessages,
            c_demo_string_tables::{ItemsT, TableT},
        };
        use prost::Message;

        let mut bits = Vec::new();
        let mut write_bits = |value: u64, count: u32| {
            bits.extend((0..count).map(|bit| value & (1 << bit) != 0));
        };
        let message_type = SvcMessages::SvcCreateStringTable as u64;
        assert!((16..256).contains(&message_type));
        for name in ["ActiveModifiers", "test_table"] {
            let body = CsvcMsgCreateStringTable {
                name: Some(name.into()),
                ..Default::default()
            }
            .encode_to_vec();
            // Source 2 frames use a UBitVar type followed by a varint length.
            write_bits((message_type & 15) | 16, 6);
            write_bits(message_type >> 4, 4);
            let mut length = Vec::new();
            prost::encoding::encode_varint(body.len() as u64, &mut length);
            for byte in length.into_iter().chain(body) {
                write_bits(u64::from(byte), 8);
            }
        }
        let signon = CDemoPacket {
            data: Some(
                bits.chunks(8)
                    .map(|chunk| {
                        chunk
                            .iter()
                            .enumerate()
                            .fold(0, |byte, (bit, &set)| byte | (u8::from(set) << bit))
                    })
                    .collect(),
            ),
        };
        let tables = CDemoStringTables {
            tables: ["ActiveModifiers", "test_table"]
                .into_iter()
                .map(|name| TableT {
                    table_name: Some(name.into()),
                    items: vec![ItemsT {
                        str: Some("entry".into()),
                        data: Some(vec![1]),
                    }],
                    ..Default::default()
                })
                .collect(),
        };
        let packet = CDemoFullPacket {
            string_table: Some(tables),
            ..Default::default()
        };
        let mut bytes = b"PBDEMS2\0".to_vec();
        bytes.extend([0; 8]);
        for (command, tick, body) in [
            (
                EDemoCommands::DemSendTables as i32,
                0,
                CDemoSendTables {
                    data: Some(vec![0]),
                }
                .encode_to_vec(),
            ),
            (EDemoCommands::DemClassInfo as i32, 0, Vec::new()),
            (
                EDemoCommands::DemSignonPacket as i32,
                0,
                signon.encode_to_vec(),
            ),
            (EDemoCommands::DemSyncTick as i32, 0, Vec::new()),
            (
                super::super::command::dem::FULL_PACKET,
                10,
                packet.encode_to_vec(),
            ),
            (super::super::command::dem::STOP, 11, Vec::new()),
        ] {
            for value in [command as u64, tick, body.len() as u64] {
                prost::encoding::encode_varint(value, &mut bytes);
            }
            bytes.extend(body);
        }
        let parser = Parser::from_bytes(bytes);
        let snapshot = parser.parse_to_tick(10).unwrap();
        assert_eq!(
            snapshot
                .string_tables()
                .find_table("ActiveModifiers")
                .unwrap()
                .entries()
                .len(),
            1
        );
        let mut checked = false;
        parser
            .decode_stat_ticks(11, &Default::default(), |ctx| {
                if ctx.tick() == 10 {
                    assert!(
                        ctx.string_tables()
                            .find_table("ActiveModifiers")
                            .unwrap()
                            .entries()
                            .is_empty()
                    );
                    assert_eq!(
                        ctx.string_tables()
                            .find_table("test_table")
                            .unwrap()
                            .entries()
                            .len(),
                        1
                    );
                    checked = true;
                }
            })
            .unwrap();
        assert!(checked);
    }
}
