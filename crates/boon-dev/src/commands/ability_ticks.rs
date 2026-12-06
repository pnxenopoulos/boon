use std::collections::HashMap;
use std::collections::HashSet;
use std::path::Path;

use anyhow::{Context, Result};
use colored::Colorize;
use serde::Serialize;

#[derive(Serialize)]
struct AbilityTickOutput {
    tick: i32,
    hero_id: i64,
    ability: String,
    slot: i32,
    cooldown_start: f32,
    cooldown_end: f32,
    remaining_charges: i32,
    charge_recharge_start: f32,
    charge_recharge_end: f32,
}

#[derive(Serialize)]
struct AbilityTickSummary {
    hero_id: i64,
    ability: String,
    count: usize,
}

/// List ability cooldown/charge state changes from a demo.
///
/// Emit a row when identity, cooldown, or charge state changes. Each ability has
/// a separate networked entity. Read the decoded ability entities for each tick.
/// Resolve the field keys for each class one time. Use `m_hOwnerEntity` to link
/// each ability to its hero.
pub fn run(
    file: &Path,
    filter: Option<String>,
    summary: bool,
    limit: Option<usize>,
    min_tick: Option<i32>,
    max_tick: Option<i32>,
    json: bool,
) -> Result<()> {
    let parser = boon::Parser::from_file(file)
        .with_context(|| format!("failed to open {}", file.display()))?;
    let names = boon::CatalogNames::load(None)?;

    // Every ability is its own networked class (hundreds of them). Collect their
    // names from the send tables — any class whose name contains "Ability" — and
    // decode those plus the pawns (for the owner -> hero mapping).
    let ability_class_names: Vec<String> = parser
        .parse_send_tables()
        .map(|sc| {
            sc.iter()
                .map(|(name, _)| name)
                .filter(|name| name.contains("Ability"))
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let mut class_filter: HashSet<&str> = HashSet::new();
    class_filter.insert("CCitadelPlayerPawn");
    for n in &ability_class_names {
        class_filter.insert(n.as_str());
    }

    let mut keys_resolved = false;
    let mut pk_hero_id: Option<u64> = None;
    let mut tracker = boon::ability_ticks::AbilityTracker::default();
    let mut events_out: Vec<AbilityTickOutput> = Vec::new();

    parser
        .run_to_end_filtered(&class_filter, |ctx| {
            // Resolve pawn hero_id key once (retry until serializers available).
            if !keys_resolved && let Some(s) = ctx.serializers().get("CCitadelPlayerPawn") {
                pk_hero_id = s.resolve_field_key("m_CCitadelHeroComponent.m_spawnedHero.m_nHeroID");
                keys_resolved = true;
            }

            tracker.update(ctx, pk_hero_id, |row| {
                events_out.push(AbilityTickOutput {
                    tick: ctx.tick(),
                    hero_id: row.hero_id,
                    ability: names.ability_name(row.ability_id).to_string(),
                    slot: row.slot,
                    cooldown_start: row.cooldown_start,
                    cooldown_end: row.cooldown_end,
                    remaining_charges: row.remaining_charges,
                    charge_recharge_start: row.recharge_start,
                    charge_recharge_end: row.recharge_end,
                });
            });
        })
        .with_context(|| "failed to parse demo")?;

    // Apply filters.
    if let Some(ref f) = filter {
        let f_lower = f.to_lowercase();
        events_out.retain(|e| e.ability.to_lowercase().contains(&f_lower));
    }
    if let Some(min) = min_tick {
        events_out.retain(|e| e.tick >= min);
    }
    if let Some(max) = max_tick {
        events_out.retain(|e| e.tick <= max);
    }

    if summary {
        let mut counts: HashMap<(i64, &str), usize> = HashMap::new();
        for e in &events_out {
            *counts.entry((e.hero_id, e.ability.as_str())).or_insert(0) += 1;
        }

        let mut sorted: Vec<_> = counts.into_iter().collect();
        sorted.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

        let limit = limit.unwrap_or(sorted.len());

        if json {
            let output: Vec<AbilityTickSummary> = sorted
                .iter()
                .take(limit)
                .map(|((hero_id, ability), count)| AbilityTickSummary {
                    hero_id: *hero_id,
                    ability: ability.to_string(),
                    count: *count,
                })
                .collect();
            println!("{}", serde_json::to_string_pretty(&output)?);
            return Ok(());
        }

        println!(
            "{:>8} {:<40} {:>8}",
            "Hero ID".bold(),
            "Ability".bold(),
            "Changes".bold()
        );
        println!("{}", "-".repeat(58));
        for ((hero_id, ability), count) in sorted.iter().take(limit) {
            println!("{:>8} {:<40} {:>8}", hero_id, ability.green(), count);
        }
        println!(
            "\n{} state changes ({} unique hero+ability combos){}",
            events_out.len(),
            sorted.len(),
            if limit < sorted.len() {
                format!(" (showing {})", limit)
            } else {
                String::new()
            }
        );
    } else {
        let limit = limit.unwrap_or(events_out.len());

        if json {
            let output: Vec<_> = events_out.iter().take(limit).collect();
            println!("{}", serde_json::to_string_pretty(&output)?);
            return Ok(());
        }

        println!(
            "{:<8} {:>7} {:<34} {:>5} {:>9} {:>9} {:>5} {:>9} {:>9}",
            "Tick".bold(),
            "Hero".bold(),
            "Ability".bold(),
            "Slot".bold(),
            "CD Start".bold(),
            "CD End".bold(),
            "Chg".bold(),
            "Rch Strt".bold(),
            "Rch End".bold(),
        );
        println!("{}", "-".repeat(106));
        for e in events_out.iter().take(limit) {
            println!(
                "{:<8} {:>7} {:<34} {:>5} {:>9.1} {:>9.1} {:>5} {:>9.1} {:>9.1}",
                e.tick,
                e.hero_id,
                e.ability.green(),
                e.slot,
                e.cooldown_start,
                e.cooldown_end,
                e.remaining_charges,
                e.charge_recharge_start,
                e.charge_recharge_end,
            );
        }
        println!(
            "\n{} ability state changes{}",
            events_out.len(),
            if limit < events_out.len() {
                format!(" (showing {})", limit)
            } else {
                String::new()
            }
        );
    }

    Ok(())
}
