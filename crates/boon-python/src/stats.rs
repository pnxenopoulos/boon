use crate::*;
use boon_parser::player_states::{PlayerStateQuery, StateCatalog};
use boon_parser::stats::{Combat, MapAxis, Player, Positioning};
use pyo3::exceptions::PyValueError;

// Match accounts across hero changes. Bots without an account use their hero.
struct Roster {
    accounts: HashMap<u64, usize>,
    heroes: HashMap<i64, usize>,
    teams: Vec<i64>,
}

impl Roster {
    fn new(players: Vec<(u64, i64, i64)>) -> Self {
        let mut roster = Self {
            accounts: HashMap::new(),
            heroes: HashMap::new(),
            teams: Vec::new(),
        };
        for (index, (steam, hero, team)) in players.into_iter().enumerate() {
            if steam != 0 {
                roster.accounts.insert(steam, index);
            }
            roster.heroes.insert(hero, index);
            roster.teams.push(team);
        }
        roster
    }

    fn index(&self, account: Option<u64>, hero: i64) -> Option<usize> {
        match account.filter(|&id| id != 0) {
            Some(id) => self.accounts.get(&id),
            None => self.heroes.get(&hero),
        }
        .copied()
    }
}

/// Keep only one nullable combat bit per player and tick. Materializing the
/// three lists of state names for every pawn would dominate memory on long demos.
fn combat_flags(
    parser: &boon_parser::Parser,
    directory: &std::path::Path,
    ticks: &[i32],
    roster: &Roster,
) -> PyResult<Vec<Option<bool>>> {
    let catalog = StateCatalog::from_directory(directory)
        .map_err(|e| PyValueError::new_err(e.to_string()))?;
    if !catalog.contains("IN_COMBAT") {
        return Err(PyValueError::new_err("catalog has no IN_COMBAT state"));
    }
    let count = roster.teams.len();
    let mut flags = vec![None; ticks.len() * count];
    let mut index = 0;
    let mut query = PlayerStateQuery::default();
    if ticks.len() < 4096 {
        query = query.ticks(ticks.iter().copied());
    }
    parser
        .visit_player_states(&query, &catalog, |row| {
            while ticks.get(index).is_some_and(|&tick| tick < row.tick) {
                index += 1;
            }
            if ticks.get(index) == Some(&row.tick)
                && let Some(slot) = roster.index(row.steam_id, row.hero_id)
            {
                flags[index * count + slot] = row
                    .states
                    .as_ref()
                    .map(|states| states.names.iter().any(|s| s.as_ref() == "IN_COMBAT"));
            }
        })
        .map_err(|e| PyValueError::new_err(e.to_string()))?;
    Ok(flags)
}

/// Merge the sorted tick cache with the active game clock one frame at a time.
fn visit_frames(
    rows: &DataFrame,
    ticks: &[i32],
    roster: &Roster,
    mut visit: impl FnMut(usize, &[Option<Player>]),
) -> PolarsResult<()> {
    let times = rows.column("tick")?.i32()?;
    let accounts = rows.column("steam_id")?.u64()?;
    let heroes = rows.column("hero_id")?.i64()?;
    let alive = rows.column("is_alive")?.bool()?;
    let x = rows.column("x")?.f32()?;
    let y = rows.column("y")?.f32()?;
    let z = rows.column("z")?.f32()?;
    let mut frame = vec![None; roster.teams.len()];
    let mut row = 0;
    for (i, &tick) in ticks.iter().enumerate() {
        frame.fill(None);
        while row < rows.height() && times.get(row).is_some_and(|t| t <= tick) {
            if times.get(row) == Some(tick)
                && let Some(index) = roster.index(accounts.get(row), heroes.get(row).unwrap_or(0))
                && let (Some(alive), Some(x), Some(y), Some(z)) =
                    (alive.get(row), x.get(row), y.get(row), z.get(row))
            {
                frame[index] = Some(Player {
                    team: roster.teams[index],
                    position: [x.into(), y.into(), z.into()],
                    alive,
                });
            }
            row += 1;
        }
        visit(i, &frame);
    }
    Ok(())
}

fn frame_error(error: PolarsError) -> PyErr {
    InvalidDemoError::new_err(error.to_string())
}

#[pymethods]
impl Demo {
    /// Read one controller snapshot and resolve pickup amounts by source tier.
    fn _pickup_stats(
        &self,
        py: Python<'_>,
        directory: PathBuf,
        tick: i32,
    ) -> PyResult<PyDataFrame> {
        py.detach(|| {
            let catalog = boon_parser::hero_stats::StatCatalog::from_directory(&directory)
                .map_err(|e| PyValueError::new_err(e.to_string()))?;
            let ctx = self.parser.parse_to_tick(tick).map_err(to_py_err)?;
            let class = "CCitadelPlayerController";
            let serializer = ctx.serializers().get(class);
            let key = serializer.and_then(|s| s.resolve_field_key("m_steamID"));
            let mut players = Vec::new();
            let mut types = Vec::new();
            let mut amounts = Vec::new();
            let mut counts = Vec::new();
            for (_, entity) in ctx
                .entities()
                .iter()
                .filter(|(_, e)| e.class_name.as_ref() == class)
            {
                let Some(boon_parser::FieldValue::U64(steam_id)) = entity.field_value(key) else {
                    continue;
                };
                for (name, bonus) in catalog.pickup_bonuses(&ctx, entity) {
                    players.push(*steam_id);
                    types.push(name);
                    amounts.push(bonus.amount);
                    counts.push(bonus.count);
                }
            }
            df_from_columns(vec![
                Column::new("steam_id".into(), players),
                Column::new("stat_type".into(), types),
                Column::new("amount".into(), amounts),
                Column::new("count".into(), counts),
            ])
            .map(PyDataFrame)
            .map_err(frame_error)
        })
    }

    /// Aggregate active ticks in the supplied roster order.
    #[pyo3(signature = (ticks, players, *, patrons=None, directory=None, radius_meters=30.0))]
    fn _spatial_stats(
        &mut self,
        py: Python<'_>,
        ticks: Vec<i32>,
        players: Vec<(u64, i64, i64)>,
        patrons: Option<HashMap<i64, [f64; 2]>>,
        directory: Option<PathBuf>,
        radius_meters: f64,
    ) -> PyResult<PyDataFrame> {
        let rows = self.dataset_frame(py, Dataset::PlayerTicks)?.0;
        let roster = Roster::new(players);
        let count = roster.teams.len();
        py.detach(|| {
            let columns = if let Some(directory) = directory {
                let flags = combat_flags(&self.parser, &directory, &ticks, &roster)?;
                let mut combat: Vec<_> = (0..count).map(|_| Combat::new(radius_meters)).collect();
                visit_frames(&rows, &ticks, &roster, |i, frame| {
                    for (slot, stats) in combat.iter_mut().enumerate() {
                        stats.record(frame, slot, flags[i * count + slot]);
                    }
                })
                .map_err(frame_error)?;
                vec![
                    Column::new(
                        "ticks_in_combat".into(),
                        combat.iter().map(|s| s.in_combat_ticks).collect::<Vec<_>>(),
                    ),
                    Column::new(
                        "ticks_outnumbered".into(),
                        combat
                            .iter()
                            .map(|s| s.outnumbered_ticks)
                            .collect::<Vec<_>>(),
                    ),
                ]
            } else {
                let patrons = patrons.unwrap_or_default();
                let axes: Vec<_> = roster
                    .teams
                    .iter()
                    .map(|team| {
                        let enemy = match team {
                            2 => 3,
                            3 => 2,
                            _ => return None,
                        };
                        MapAxis::new(*patrons.get(team)?, *patrons.get(&enemy)?)
                    })
                    .collect();
                let mut positions: Vec<_> = (0..count).map(|_| Positioning::default()).collect();
                visit_frames(&rows, &ticks, &roster, |_, frame| {
                    for (slot, stats) in positions.iter_mut().enumerate() {
                        stats.record(frame[slot], axes[slot]);
                    }
                })
                .map_err(frame_error)?;
                let territory: Vec<_> = positions.iter().map(Positioning::territory).collect();
                let metric = |name: &str, value: fn(boon_parser::stats::Territory) -> f64| {
                    Column::new(
                        name.into(),
                        territory.iter().map(|t| t.map(value)).collect::<Vec<_>>(),
                    )
                };
                vec![
                    Column::new(
                        "ticks_alive".into(),
                        positions
                            .iter()
                            .map(Positioning::alive_ticks)
                            .collect::<Vec<_>>(),
                    ),
                    Column::new(
                        "distance".into(),
                        positions
                            .iter()
                            .map(Positioning::distance)
                            .collect::<Vec<_>>(),
                    ),
                    metric("pct_enemy_half", |t| t.enemy_half),
                    metric("avg_depth_pct", |t| t.depth),
                    metric("pct_own_zone", |t| t.zones[0]),
                    metric("pct_middle_zone", |t| t.zones[1]),
                    metric("pct_enemy_zone", |t| t.zones[2]),
                    metric("avg_patron_distance_pct", |t| t.patron_distance),
                ]
            };
            df_from_columns(columns)
                .map(PyDataFrame)
                .map_err(frame_error)
        })
    }
}
