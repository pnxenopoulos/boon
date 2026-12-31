use crate::*;

type OrderedPass<'a> = dyn FnMut(&boon_parser::Parser) -> boon_parser::Result<()> + 'a;

impl Demo {
    /// Load and cache the post-match summary frames on first access.
    pub(super) fn ensure_summary(&mut self, py: Python<'_>) -> PyResult<()> {
        use boon_proto::proto::{CCitadelUserMsgPostMatchDetails, CMsgMatchMetaDataContents};

        if self.cached_summary.is_none() {
            // Metadata has 32-bit account IDs. Match the low 32 bits of recorded
            // Steam IDs; summary slots need not equal controller entity slots.
            let roster = self.players(py)?.0;
            let steam_ids: HashMap<u32, u64> = roster
                .column("steam_id")
                .and_then(|column| column.u64())
                .map_err(|error| DemoMessageError::new_err(error.to_string()))?
                .into_no_null_iter()
                .filter(|id| *id as u32 != 0)
                .map(|id| (id as u32, id))
                .collect();
            let frames = py.detach(|| {
                let event_types = HashSet::from([Msg::KEUserMsgPostMatchDetails as u32]);
                let events = self
                    .parser
                    .events_filtered(None, &event_types)
                    .map_err(to_py_err)?;
                let event = events
                    .iter()
                    .find(|e| e.msg_type == Msg::KEUserMsgPostMatchDetails as u32)
                    .ok_or_else(|| {
                        DemoMessageError::new_err("no PostMatchDetails event found in demo")
                    })?;

                let outer = CCitadelUserMsgPostMatchDetails::decode(event.payload.as_slice())
                    .map_err(|e| {
                        DemoMessageError::new_err(format!("failed to decode PostMatchDetails: {e}"))
                    })?;
                let details_bytes = outer.match_details.as_ref().ok_or_else(|| {
                    DemoMessageError::new_err("PostMatchDetails has no match_details bytes")
                })?;
                let contents = CMsgMatchMetaDataContents::decode(details_bytes.as_slice())
                    .map_err(|e| {
                        DemoMessageError::new_err(format!("failed to decode match metadata: {e}"))
                    })?;
                let match_info = contents
                    .match_info
                    .ok_or_else(|| DemoMessageError::new_err("match metadata has no match_info"))?;

                let to_df_err = |e: PolarsError| {
                    DemoMessageError::new_err(format!("failed to build summary: {e}"))
                };
                let damage = build_damage_frame(&match_info, &steam_ids).map_err(to_df_err)?;
                let healing = build_healing_frame(&damage).map_err(to_df_err)?;
                Ok::<SummaryFrames, PyErr>(SummaryFrames {
                    snapshots: build_snapshots_frame(&match_info, &steam_ids).map_err(to_df_err)?,
                    last_hits: build_last_hits_frame(&match_info, &steam_ids).map_err(to_df_err)?,
                    objectives: build_objectives_frame(&match_info).map_err(to_df_err)?,
                    damage,
                    healing,
                    gold_sources: build_gold_sources_frame(&match_info, &steam_ids)
                        .map_err(to_df_err)?,
                })
            })?;
            self.cached_summary = Some(frames);
        }

        Ok(())
    }

    pub(super) fn dataset_frame(
        &mut self,
        py: Python<'_>,
        dataset: Dataset,
    ) -> PyResult<PyDataFrame> {
        self.load_datasets(py, &[dataset])?;
        self.loaded_frame(dataset).cloned().map(PyDataFrame)
    }

    fn loaded_frame(&self, dataset: Dataset) -> PyResult<&DataFrame> {
        self.cached_frame(dataset).ok_or_else(|| {
            pyo3::exceptions::PyRuntimeError::new_err(format!(
                "dataset '{}' was not cached after loading",
                dataset.as_str()
            ))
        })
    }

    /// Build the paused_ticks cache from world_ticks if not already done.
    pub(super) fn ensure_paused_ticks_built(&mut self) -> PyResult<()> {
        if self.paused_ticks.is_some() {
            return Ok(());
        }
        if self.cached_datasets[Dataset::WorldTicks].is_none() {
            Python::attach(|py| self.load_datasets(py, &[Dataset::WorldTicks]))?;
        }
        let world_ticks = self.loaded_frame(Dataset::WorldTicks)?;
        let (ticks, paused) = world_ticks
            .column("tick")
            .and_then(|column| column.i32())
            .and_then(|ticks| Ok((ticks, world_ticks.column("is_paused")?.bool()?)))
            .map_err(|error| {
                InvalidDemoError::new_err(format!("Failed to read pause state: {error}"))
            })?;
        self.paused_ticks = Some(
            ticks
                .iter()
                .zip(paused.iter())
                .filter_map(|(tick, paused)| tick.filter(|_| paused == Some(true)))
                .collect(),
        );
        Ok(())
    }

    /// Count non-paused ticks up to the given tick.
    pub(super) fn count_active_ticks(&self, tick: i32) -> i32 {
        let paused = self
            .paused_ticks
            .as_ref()
            .map(|pts| pts.partition_point(|&t| t < tick) as i32)
            .unwrap_or(0);
        (tick - paused).max(0)
    }

    /// Scan once for `GameOver` and `BannedHeroes` messages.
    ///
    /// Use the event-only parser pass.
    pub(super) fn ensure_always_events_scanned(&mut self) -> PyResult<()> {
        if self.always_events_scanned {
            return Ok(());
        }
        let event_types = HashSet::from([
            Msg::KEUserMsgGameOver as u32,
            Msg::KEUserMsgBannedHeroes as u32,
        ]);
        let events = self
            .parser
            .events_filtered(None, &event_types)
            .map_err(to_py_err)?;
        let mut banned: Vec<u32> = Vec::new();
        for event in &events {
            if event.msg_type == Msg::KEUserMsgGameOver as u32
                && let Ok(msg) =
                    boon_proto::proto::CCitadelUserMessageGameOver::decode(event.payload.as_slice())
            {
                self.game_over = Some((msg.winning_team.unwrap_or(0), event.tick));
            }
            if event.msg_type == Msg::KEUserMsgBannedHeroes as u32
                && let Ok(msg) =
                    boon_proto::proto::CCitadelUserMsgBannedHeroes::decode(event.payload.as_slice())
            {
                banned.extend(msg.banned_hero_ids);
            }
        }
        // A completed scan always sets Some.
        // An empty list means "no ban data" and not "not scanned."
        self.banned_hero_ids = Some(banned);
        self.always_events_scanned = true;
        Ok(())
    }

    /// Read the replicated match clock at the game-over tick once.
    pub(super) fn ensure_game_over_match_clock_scanned(&mut self) -> PyResult<()> {
        if self.game_over_match_clock_scanned {
            return Ok(());
        }

        self.ensure_always_events_scanned()?;
        self.game_over_match_clock = match self.game_over {
            Some((_, tick)) => self.match_clock_at(tick)?,
            None => None,
        };
        self.game_over_match_clock_scanned = true;
        Ok(())
    }

    /// Read the authoritative HUD match clock from the game-rules entity.
    fn match_clock_at(&self, tick: i32) -> PyResult<Option<f32>> {
        let ctx = self.parser.parse_to_tick(tick).map_err(to_py_err)?;
        let Some(serializer) = ctx.serializers().get("CCitadelGameRulesProxy") else {
            return Ok(None);
        };
        let Some(key) = serializer.resolve_field_key("m_pGameRules.m_flMatchClockAtLastUpdate")
        else {
            return Ok(None);
        };
        let Some((_, game_rules)) = ctx
            .entities()
            .iter()
            .find(|(_, entity)| entity.class_name.as_ref() == "CCitadelGameRulesProxy")
        else {
            return Ok(None);
        };
        if !game_rules.fields.contains_key(&key) {
            return Ok(None);
        }

        let seconds = game_rules.get_f32(Some(key));
        // Old builds can replicate the field with its default value. A match
        // that has ended must have a positive clock, so use the active-tick
        // fallback when the value is zero.
        // This fallback can include pregame recording time, so it might not
        // match the HUD clock exactly.
        if seconds.is_finite() && seconds > 0.0 {
            Ok(Some(seconds))
        } else {
            Ok(None)
        }
    }

    /// Collect the player roster from controllers at `tick`.
    /// Skip bots and empty slots that have no Steam ID.
    /// Return an empty frame when the tick has no controllers.
    pub(super) fn collect_players_at(&self, tick: i32) -> PyResult<DataFrame> {
        let ctx = self.parser.parse_to_tick(tick).map_err(to_py_err)?;

        let mut player_names: Vec<String> = Vec::new();
        let mut steam_ids: Vec<u64> = Vec::new();
        let mut hero_ids: Vec<i64> = Vec::new();
        let mut team_nums: Vec<i64> = Vec::new();
        let mut start_lanes: Vec<i64> = Vec::new();
        let mut ranks: Vec<i64> = Vec::new();

        // Resolve field keys once for CCitadelPlayerController
        let player_serializer = ctx.serializers().get("CCitadelPlayerController");
        let key_player_name = player_serializer
            .as_ref()
            .and_then(|s| s.resolve_field_key("m_iszPlayerName"));
        let key_steam_id = player_serializer
            .as_ref()
            .and_then(|s| s.resolve_field_key("m_steamID"));
        let key_hero_id = player_serializer
            .as_ref()
            .and_then(|s| s.resolve_field_key("m_PlayerDataGlobal.m_nHeroID"));
        let key_team_num = player_serializer
            .as_ref()
            .and_then(|s| s.resolve_field_key("m_iTeamNum"));
        let key_start_lane = player_serializer
            .as_ref()
            .and_then(|s| s.resolve_field_key("m_nOriginalLaneAssignment"));
        let key_rank = player_serializer
            .as_ref()
            .and_then(|s| s.resolve_field_key("m_PlayerDataGlobal.m_unPackedRank"));

        // Find all CCitadelPlayerController entities
        for (_idx, entity) in ctx.entities().iter() {
            if entity.class_name.as_ref() == "CCitadelPlayerController" {
                let player_name = key_player_name
                    .and_then(|k| entity.fields.get(&k))
                    .and_then(|v| match v {
                        boon_parser::FieldValue::String(bytes) => {
                            Some(String::from_utf8_lossy(bytes).to_string())
                        }
                        _ => None,
                    })
                    .unwrap_or_default();

                let steam_id = key_steam_id
                    .and_then(|k| entity.fields.get(&k))
                    .and_then(|v| match v {
                        boon_parser::FieldValue::U64(id) => Some(*id),
                        _ => None,
                    })
                    .unwrap_or(0);

                // Skip players with no steam ID
                if steam_id == 0 {
                    continue;
                }

                let hero_id = entity.get_i64(key_hero_id);
                let team_num = entity.get_i64(key_team_num);
                // Original lane assignment (CMsgLaneColor IDs: 1=yellow, 3=green,
                // 4=blue, 6=purple, 0=none).
                let start_lane = entity.get_i64(key_start_lane);
                // Packed display-rank value used by the server's post-match
                // `initial_display_rank`; 0 also covers calibration / no rank.
                let rank = entity.get_i64(key_rank);

                player_names.push(player_name);
                steam_ids.push(steam_id);
                hero_ids.push(hero_id);
                team_nums.push(team_num);
                start_lanes.push(start_lane);
                ranks.push(rank);
            }
        }

        df_from_columns(vec![
            Column::new("player_name".into(), player_names),
            Column::new("steam_id".into(), steam_ids),
            Column::new("hero_id".into(), hero_ids),
            Column::new("team_num".into(), team_nums),
            Column::new("start_lane".into(), start_lanes),
            Column::new("rank".into(), ranks),
        ])
        .map_err(|e| InvalidDemoError::new_err(format!("Failed to create DataFrame: {e}")))
    }

    /// Decode only player positions at selected ticks.
    pub(super) fn build_player_positions(&self, mut ticks: Vec<i32>) -> PyResult<DataFrame> {
        ticks.sort_unstable();
        ticks.dedup();

        if let Some(players) = self.cached_frame(Dataset::PlayerTicks) {
            let positions = players
                .select(["tick", "hero_id", "x", "y"])
                .map_err(|error| InvalidDemoError::new_err(error.to_string()))?;
            return TickPredicate::Set {
                ticks: ticks.into_iter().collect(),
                start: i32::MIN,
                end: i32::MAX,
            }
            .select(&positions);
        }

        let filter: HashSet<&str> = ["CCitadelPlayerPawn", "CCitadelPlayerController"]
            .into_iter()
            .collect();
        let init = self.parser.parse_init().map_err(to_py_err)?;
        let keys = PtKeys::resolve(&init);
        drop(init);

        let query = self
            .parser
            .query(&[
                ("CCitadelPlayerPawn", &POSITION_PAWN_PATHS),
                ("CCitadelPlayerController", &PAWN_HANDLE_PATHS),
            ])
            .map_err(to_py_err)?;
        let mut merged = PlayerPositionCols::default();
        if ticks.len() <= 4 {
            for tick in ticks {
                let ctx = query.parse_to_tick(tick).map_err(to_py_err)?;
                if ctx.tick() == tick {
                    merged.collect_tick(&ctx, &keys);
                }
            }
            return merged.into_dataframe();
        }

        let selected = TickPredicate::Set {
            ticks: ticks.into_iter().collect(),
            start: i32::MIN,
            end: i32::MAX,
        };
        let offsets = self.parser.full_packet_offsets().map_err(to_py_err)?;
        let workers = parallel_segments().min(offsets.len().max(1));
        let ranges = selected.ranges(&offsets, workers);
        let collect = |group: &[(Option<usize>, i32)]| {
            let mut columns = PlayerPositionCols::default();
            for &(start, end_tick) in group {
                query
                    .decode_segment(start, end_tick, &filter, |ctx| {
                        if selected.matches(ctx.tick()) {
                            columns.collect_tick(ctx, &keys);
                        }
                    })
                    .map_err(to_py_err)?;
            }
            columns.into_dataframe()
        };
        if workers == 1 || ranges.len() <= 1 {
            return collect(&ranges);
        }
        std::thread::scope(|scope| {
            let handles: Vec<_> = ranges
                .chunks(ranges.len().div_ceil(workers))
                .map(|group| scope.spawn(|| collect(group)))
                .collect();
            let mut merged = None;
            for handle in handles {
                append_snapshot_frame(
                    &mut merged,
                    Some(handle.join().expect("position segment thread panicked")?),
                )?;
            }
            Ok(merged.expect("position segments are nonempty"))
        })
    }

    fn barriers(&self) -> PyResult<std::sync::MutexGuard<'_, BarrierTimeline>> {
        self.cached_barriers
            .lock()
            .map_err(|_| InvalidDemoError::new_err("barrier history lock poisoned"))
    }

    fn barrier_timeline(
        &self,
        wants: SnapWants,
        end: i32,
    ) -> PyResult<Option<std::sync::MutexGuard<'_, BarrierTimeline>>> {
        if !wants.player_ticks {
            return Ok(None);
        }
        let mut history = self.barriers()?;
        history
            .extend_through(&self.parser, end)
            .map_err(to_py_err)?;
        Ok(Some(history))
    }

    pub(super) fn snapshot_frames(
        &self,
        mut wants: SnapWants,
        pred: &TickPredicate,
        direct: bool,
    ) -> PyResult<SnapshotFrames> {
        let cached = |requested: &mut bool, dataset| -> PyResult<Option<DataFrame>> {
            if *requested && let Some(frame) = self.cached_frame(dataset) {
                *requested = false;
                return pred.select(frame).map(Some);
            }
            Ok(None)
        };
        let pt = cached(&mut wants.player_ticks, Dataset::PlayerTicks)?;
        let wt = cached(&mut wants.world_ticks, Dataset::WorldTicks)?;
        let tr = cached(&mut wants.troopers, Dataset::Troopers)?;
        if !wants.any() {
            return Ok((pt, wt, tr));
        }
        let segments = parallel_segments();
        let (players, world, troopers) =
            self.decode_snapshots(wants, pred, direct, segments, segments)?;
        Ok((pt.or(players), wt.or(world), tr.or(troopers)))
    }

    fn decode_snapshots(
        &self,
        wants: SnapWants,
        pred: &TickPredicate,
        direct: bool,
        segments: usize,
        workers: usize,
    ) -> PyResult<SnapshotFrames> {
        let read = |wants: SnapWants, segments, workers| {
            if !wants.any() {
                return Ok((None, None, None));
            }
            if direct && let TickPredicate::Set { ticks, .. } = pred {
                return self.snapshots_at_ticks(ticks.iter().copied().collect(), wants, workers);
            }
            self.build_snapshots_parallel(wants, pred, segments, workers)
        };
        if !wants.troopers {
            return read(wants, segments, workers);
        }
        if segments == 1 {
            return self.build_snapshots_parallel(wants, pred, 1, 1);
        }

        let others = SnapWants {
            troopers: false,
            ..wants
        };
        if !others.any() {
            return Ok((None, None, Some(self.trooper_snapshots(pred, workers)?)));
        }
        let player_segments = if direct {
            1
        } else if wants.player_ticks && matches!(pred, TickPredicate::Set { .. }) {
            segments - (segments / 3).max(1)
        } else {
            segments - segments / 2
        };
        // Keep the same player restart points. A different keyframe can omit live entities.
        let player_workers = if wants.player_ticks
            && self
                .barriers()?
                .covers(pred.bounds().map_or(i32::MIN, |(_, end)| end))
        {
            player_segments.min(workers.div_ceil(2))
        } else {
            player_segments.min(workers - 1)
        };
        std::thread::scope(|scope| {
            let tr = scope.spawn(|| self.trooper_snapshots(pred, workers - player_workers));
            let (pt, wt, _) = read(others, player_segments, player_workers)?;
            Ok((pt, wt, Some(tr.join().expect("trooper thread panicked")?)))
        })
    }

    fn trooper_snapshots(&self, pred: &TickPredicate, workers: usize) -> PyResult<DataFrame> {
        let init = self.parser.parse_init().map_err(to_py_err)?;
        let keys = TkKeys::resolve(&init);
        // The serial reader uses one key layout for both trooper classes. If an older
        // schema lays them out differently, preserve that reader's full-field input.
        let same_layout = TROOPER_CLASSES
            .iter()
            .filter_map(|name| init.serializers().get(name))
            .all(|s| TkKeys::from_serializer(s) == keys);
        let paths = TROOPER_CLASSES.map(|name| (name, TROOPER_PATHS.as_slice()));
        let query = self
            .parser
            .query(if same_layout { &paths } else { &[] })
            .map_err(to_py_err)?;
        let parts = query
            .collect_active_segments(
                workers,
                &TROOPER_CLASSES.into(),
                |tick| pred.matches(tick),
                |rows: &mut TrCols, tick, entity| rows.collect_entity(tick, entity, &keys),
            )
            .map_err(to_py_err)?;
        let mut out = None;
        for rows in parts {
            append_snapshot_frame(&mut out, Some(rows.into_dataframe()?))?;
        }
        Ok(out.expect("a snapshot query produces at least one part"))
    }

    /// Decode player and world snapshots across keyframes, or combine all datasets
    /// in a single continuous pass when parallel processing is disabled.
    fn build_snapshots_parallel(
        &self,
        wants: SnapWants,
        pred: &TickPredicate,
        segment_count: usize,
        workers: usize,
    ) -> PyResult<SnapshotFrames> {
        // Resolve all field keys once from the send-table serializers.
        let init = self.parser.parse_init().map_err(to_py_err)?;
        let mut pawn = Vec::new();
        let mut controller = vec![boon_parser::replay_inputs::UpgradeReader::PATH];
        let keys = SnapKeys {
            ammo: if wants.player_ticks {
                AmmoKeys::resolve(&init)
            } else {
                AmmoKeys::default()
            },
            pt: if wants.player_ticks {
                PtKeys::resolve_with_paths(&init, |p| pawn.push(p), |p| controller.push(p))
            } else {
                PtKeys::default()
            },
            wk: WkKeys::resolve(&init),
            tk: TkKeys::resolve(&init),
        };
        drop(init);
        let mut properties: Vec<(&str, &[&str])> = Vec::new();
        if wants.player_ticks {
            properties.push(("CCitadelPlayerPawn", &pawn));
            properties.push(("CCitadelPlayerController", &controller));
            properties.extend(
                keys.ammo
                    .classes()
                    .map(|class| (class, AmmoKeys::PATHS.as_slice())),
            );
        }
        if wants.world_ticks {
            properties.push(("CCitadelGameRulesProxy", &WkKeys::PATHS));
        }
        let mut filter: HashSet<&str> = properties.iter().map(|&(class, _)| class).collect();
        if wants.troopers {
            // Keep the serial trooper reader's full fields even on mixed requests.
            filter.extend(TROOPER_CLASSES);
        }
        let query = self.parser.query(&properties).map_err(to_py_err)?;

        let offsets = self.parser.full_packet_offsets().map_err(to_py_err)?;
        let segments = segment_count.min(offsets.len().max(1));
        let ranges = if wants.troopers {
            segment_ranges(&offsets, segments)
        } else {
            pred.ranges(&offsets, segments)
        };
        let n = ranges.len();
        if n == 0 {
            return SegSnap::default().into_frames(wants, Some(&BarrierTimeline::default()));
        }
        let collect = |ranges: &[(Option<usize>, i32)]| -> PyResult<SegSnap> {
            let mut cols = SegSnap::default();
            for &(start, end_tick) in ranges {
                let mut slots = PlayerSlots::default();
                query
                    .decode_segment(start, end_tick, &filter, |ctx| {
                        if wants.player_ticks {
                            slots.advance(ctx, &keys.ammo);
                        }
                        if pred.matches(ctx.tick()) {
                            cols.collect_tick(ctx, &keys, wants, &slots);
                        }
                    })
                    .map_err(to_py_err)?;
            }
            Ok(cols)
        };

        let end = pred.bounds().map_or(i32::MIN, |(_, end)| end);
        let overlap = workers > 1
            && wants.player_ticks
            && !self.barriers()?.covers(end)
            && pred.is_sparse(self.total_ticks);
        let workers = (workers - usize::from(overlap)).min(n);
        let history = if overlap {
            None
        } else {
            self.barrier_timeline(wants, end)?
        };
        if workers == 1 && !overlap {
            return collect(&ranges)?.into_frames(wants, history.as_deref());
        }
        std::thread::scope(|scope| {
            // Group the same keyframe ranges so restart points never change.
            let cut = |worker: usize| (worker * n).div_ceil(workers);
            let groups = (0..workers).map(|i| &ranges[cut(i)..cut(i + 1)]);
            let mut merged = (None, None, None);
            let mut append = |(pt, wt, tr): SnapshotFrames| {
                append_snapshot_frame(&mut merged.0, pt)?;
                append_snapshot_frame(&mut merged.1, wt)?;
                append_snapshot_frame(&mut merged.2, tr)
            };
            if overlap {
                // The caller can build the timeline while the workers collect
                // a small number of rows. Join in replay order.
                let handles: Vec<_> = groups
                    .map(|group| scope.spawn(move || collect(group)))
                    .collect();
                let barriers = self.barrier_timeline(wants, end)?;
                for handle in handles {
                    let cols = handle.join().expect("snapshot segment thread panicked")?;
                    append(cols.into_frames(wants, barriers.as_deref())?)?;
                }
            } else {
                // Dense exports need every worker. Finish frames in the worker
                // so temporary column buffers can be released immediately.
                let barriers = history.as_deref();
                let handles: Vec<_> = groups
                    .map(|group| scope.spawn(move || collect(group)?.into_frames(wants, barriers)))
                    .collect();
                for handle in handles {
                    append(handle.join().expect("snapshot segment thread panicked")?)?;
                }
            }
            Ok(merged)
        })
    }

    /// Get requested datasets at a small set of ticks with direct seeks.
    ///
    /// Sort and deduplicate the ticks so row order matches a normal decode.
    /// The caller limits this path to small explicit requests. A full pass is
    /// faster when the request contains many ticks.
    fn snapshots_at_ticks(
        &self,
        mut ticks: Vec<i32>,
        wants: SnapWants,
        workers: usize,
    ) -> PyResult<SnapshotFrames> {
        ticks.sort_unstable();
        ticks.dedup();

        let end = ticks.last().copied().unwrap_or(i32::MIN);
        let collect = || -> PyResult<SegSnap> {
            let mut cols = SegSnap::default();
            for &tick in &ticks {
                let ctx = self.parser.parse_to_tick(tick).map_err(to_py_err)?;
                if ctx.tick() != tick {
                    continue;
                }
                let keys = SnapKeys {
                    ammo: if wants.player_ticks {
                        AmmoKeys::resolve(&ctx)
                    } else {
                        AmmoKeys::default()
                    },
                    pt: PtKeys::resolve(&ctx),
                    wk: WkKeys::resolve(&ctx),
                    tk: TkKeys::resolve(&ctx),
                };
                let mut slots = PlayerSlots::default();
                if wants.player_ticks {
                    slots.advance(&ctx, &keys.ammo);
                }
                cols.collect_tick(&ctx, &keys, wants, &slots);
            }
            Ok(cols)
        };

        // Seek entities independently while one ordered modifier pass advances
        // through the last requested tick. Resolve barriers after joining.
        if workers > 1 && wants.player_ticks && !self.barriers()?.covers(end) {
            return std::thread::scope(|scope| {
                let handle = scope.spawn(collect);
                let barriers = self.barrier_timeline(wants, end)?;
                handle
                    .join()
                    .expect("snapshot seek thread panicked")?
                    .into_frames(wants, barriers.as_deref())
            });
        }
        let barriers = self.barrier_timeline(wants, end)?;
        collect()?.into_frames(wants, barriers.as_deref())
    }

    /// Overlap independent readers. Keep the event pass continuous and preserve
    /// player keyframe boundaries even when other readers borrow workers.
    pub(super) fn run_passes(
        &mut self,
        wants: SnapWants,
        ziplines: bool,
        replay: Option<&mut OrderedPass<'_>>,
    ) -> PyResult<()> {
        if !wants.any() && !ziplines {
            return replay.map_or(Ok(()), |run| run(&self.parser).map_err(to_py_err));
        }
        let segments = parallel_segments();
        // The parallel snapshot path needs one reader for players/world and
        // one for troopers. With a smaller budget, run the passes in turn.
        let readers =
            usize::from(wants.player_ticks || wants.world_ticks) + usize::from(wants.troopers);
        let overlap = readers > 0 && replay.is_some() && segments > readers;
        let busy = if readers == 0 {
            usize::from(replay.is_some())
        } else {
            readers + usize::from(overlap)
        };
        let parallel_zip = ziplines && busy > 0 && segments > busy;
        let demo = &*self;
        let ((pt, wt, tr), zip) = std::thread::scope(|scope| -> PyResult<_> {
            let zip = parallel_zip.then(|| scope.spawn(|| demo.zipline_frames()));
            let snapshots = || {
                let workers = segments - usize::from(overlap) - usize::from(parallel_zip);
                demo.decode_snapshots(wants, &TickPredicate::All, false, segments, workers)
            };
            let frames = overlap.then(|| scope.spawn(snapshots));
            if let Some(run) = replay {
                run(&demo.parser).map_err(to_py_err)?;
            }
            let frames = match frames {
                Some(task) => task.join().expect("snapshot thread panicked")?,
                None if wants.any() => snapshots()?,
                None => (None, None, None),
            };
            let zip = match zip {
                Some(task) => Some(task.join().expect("zipline thread panicked")?),
                None if ziplines => Some(demo.zipline_frames()?),
                None => None,
            };
            Ok((frames, zip))
        })?;
        if let Some((nodes, changes)) = zip {
            self.cached_datasets[Dataset::ZiplineNodes] = Some(nodes);
            self.cached_datasets[Dataset::ZiplineChanges] = Some(changes);
        }
        if let Some(df) = pt {
            self.cached_datasets[Dataset::PlayerTicks] = Some(df);
        }
        if let Some(df) = wt {
            self.cached_datasets[Dataset::WorldTicks] = Some(df);
        }
        if let Some(df) = tr {
            self.cached_datasets[Dataset::Troopers] = Some(df);
        }
        Ok(())
    }

    /// Borrow a cached frame for a validated dataset.
    fn cached_frame(&self, dataset: Dataset) -> Option<&DataFrame> {
        self.cached_datasets[dataset].as_ref()
    }

    /// Union of the `tick` columns of the given event datasets (loading each if
    /// needed), for `snapshots(events=)`.
    pub(super) fn event_ticks(
        &mut self,
        names: &[String],
    ) -> PyResult<std::collections::HashSet<i32>> {
        let datasets: Vec<Dataset> = names
            .iter()
            .map(|name| name.parse())
            .collect::<PyResult<_>>()?;
        let missing: Vec<Dataset> = datasets
            .iter()
            .copied()
            .filter(|&dataset| self.cached_frame(dataset).is_none())
            .collect();
        if missing
            .iter()
            .all(|name| direct_event_message_type(*name).is_some())
        {
            let mut set = std::collections::HashSet::new();
            for &dataset in &datasets {
                let name = dataset.as_str();
                let Some(df) = self.cached_frame(dataset) else {
                    continue;
                };
                let tick = df
                    .column("tick")
                    .and_then(|column| column.i32())
                    .map_err(|_| {
                        pyo3::exceptions::PyValueError::new_err(format!(
                            "snapshots(events=): '{name}' has no i32 tick column"
                        ))
                    })?;
                set.extend(tick.iter().flatten());
            }
            if missing.is_empty() {
                return Ok(set);
            }

            // These datasets have one row for each valid message. Read only the
            // selected messages. Do not decode entity state or build a frame.
            let event_types: HashSet<u32> = missing
                .iter()
                .filter_map(|name| direct_event_message_type(*name))
                .collect();
            let events = self
                .parser
                .events_filtered(None, &event_types)
                .map_err(to_py_err)?;
            for event in events {
                let has_row = match event.msg_type {
                    value if value == Msg::KEUserMsgHeroKilled as u32 => {
                        boon_proto::proto::CCitadelUserMsgHeroKilled::decode(
                            event.payload.as_slice(),
                        )
                        .map(|_| true)
                        .map_err(|error| {
                            DemoMessageError::new_err(format!(
                                "Failed to decode HeroKilled event: {error}"
                            ))
                        })?
                    }
                    value if value == Msg::KEUserMsgDamage as u32 => {
                        boon_proto::proto::CCitadelUserMessageDamage::decode(
                            event.payload.as_slice(),
                        )
                        .map(|_| true)
                        .map_err(|error| {
                            DemoMessageError::new_err(format!(
                                "Failed to decode Damage event: {error}"
                            ))
                        })?
                    }
                    value if value == Msg::KEUserMsgFlexSlotUnlocked as u32 => {
                        boon_proto::proto::CCitadelUserMsgFlexSlotUnlocked::decode(
                            event.payload.as_slice(),
                        )
                        .is_ok()
                    }
                    value if value == Msg::KEUserMsgImportantAbilityUsed as u32 => {
                        boon_proto::proto::CCitadelUserMessageImportantAbilityUsed::decode(
                            event.payload.as_slice(),
                        )
                        .is_ok()
                    }
                    value if value == Msg::KEUserMsgAbilitiesChanged as u32 => {
                        boon_proto::proto::CCitadelUserMsgAbilitiesChanged::decode(
                            event.payload.as_slice(),
                        )
                        .is_ok()
                    }
                    value if value == Msg::KEUserMsgChatMsg as u32 => {
                        boon_proto::proto::CCitadelUserMsgChatMsg::decode(event.payload.as_slice())
                            .is_ok()
                    }
                    _ => false,
                };
                if has_row {
                    set.insert(event.tick);
                }
            }
            return Ok(set);
        }

        // Load all missing event datasets in one parser pass. Loading each name
        // inside the loop makes compatible datasets scan the full demo once per
        // name, although `load` can collect them together.
        Python::attach(|py| self.load_datasets(py, &datasets))?;

        let mut set = std::collections::HashSet::new();
        for &dataset in &datasets {
            let name = dataset.as_str();
            let df = self.cached_frame(dataset).ok_or_else(|| {
                pyo3::exceptions::PyValueError::new_err(format!(
                    "snapshots(events=): '{name}' is not an event dataset with a tick column"
                ))
            })?;
            let tick = df.column("tick").and_then(|c| c.i32()).map_err(|_| {
                pyo3::exceptions::PyValueError::new_err(format!(
                    "snapshots(events=): '{name}' has no i32 `tick` column"
                ))
            })?;
            for t in tick.iter().flatten() {
                set.insert(t);
            }
        }
        Ok(set)
    }
}

fn append_snapshot_frame(output: &mut Option<DataFrame>, next: Option<DataFrame>) -> PyResult<()> {
    let Some(next) = next else {
        return Ok(());
    };
    if let Some(output) = output {
        output.vstack_mut(&next).map_err(|error| {
            InvalidDemoError::new_err(format!("Failed to combine snapshot frames: {error}"))
        })?;
    } else {
        *output = Some(next);
    }
    Ok(())
}

fn direct_event_message_type(dataset: Dataset) -> Option<u32> {
    match dataset {
        Dataset::Kills => Some(Msg::KEUserMsgHeroKilled as u32),
        Dataset::Damage => Some(Msg::KEUserMsgDamage as u32),
        Dataset::FlexSlots => Some(Msg::KEUserMsgFlexSlotUnlocked as u32),
        Dataset::Abilities => Some(Msg::KEUserMsgImportantAbilityUsed as u32),
        Dataset::ItemPurchases => Some(Msg::KEUserMsgAbilitiesChanged as u32),
        Dataset::Chat => Some(Msg::KEUserMsgChatMsg as u32),
        _ => None,
    }
}
