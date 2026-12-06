use std::collections::HashSet;
use std::path::Path;

use anyhow::{Context, Result};
use boon::rift::RiftTracker;
use colored::Colorize;

/// List Rift (Koth) lifecycle rows — one per Rift.
pub fn run(
    file: &Path,
    summary: bool,
    limit: Option<usize>,
    min_tick: Option<i32>,
    max_tick: Option<i32>,
    json: bool,
) -> Result<()> {
    let parser = boon::Parser::from_file(file)
        .with_context(|| format!("failed to open {}", file.display()))?;

    let class_filter: HashSet<&str> = ["CCitadelGameRulesProxy", "CCitadelItemKothSpawner"]
        .into_iter()
        .collect();

    let mut tracker = RiftTracker::default();
    let mut keys_resolved = false;
    let mut rows = Vec::new();
    parser
        .run_to_end_filtered(&class_filter, |ctx| {
            if !keys_resolved {
                keys_resolved = tracker.resolve_keys(ctx);
            }
            rows.extend(tracker.update(ctx));
        })
        .with_context(|| "failed to parse demo")?;

    if let Some(min) = min_tick {
        rows.retain(|r| r.active_tick >= min);
    }
    if let Some(max) = max_tick {
        rows.retain(|r| r.active_tick <= max);
    }

    if summary {
        let captured = rows.iter().filter(|r| r.capture_tick.is_some()).count();
        let expired = rows.len() - captured;
        if json {
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "rifts": rows.len(),
                    "captured": captured,
                    "expired": expired,
                }))?
            );
            return Ok(());
        }
        println!("{:<12} {:>6}", "Outcome".bold(), "Count".bold());
        println!("{}", "-".repeat(20));
        println!("{:<12} {:>6}", "captured".green(), captured);
        println!("{:<12} {:>6}", "expired".yellow(), expired);
        println!("\n{} rifts", rows.len());
        return Ok(());
    }

    let limit = limit.unwrap_or(rows.len());

    if json {
        let output: Vec<_> = rows.iter().take(limit).collect();
        println!("{}", serde_json::to_string_pretty(&output)?);
        return Ok(());
    }

    println!(
        "{:>4} {:>9} {:>8} {:>9} {:>9} {:>7} {:>5} {:>10} {:>10} {:>8}",
        "#".bold(),
        "announce".bold(),
        "active".bold(),
        "capture".bold(),
        "expire".bold(),
        "winner".bold(),
        "lane".bold(),
        "x".bold(),
        "y".bold(),
        "z".bold()
    );
    println!("{}", "-".repeat(90));

    let dash = |v: Option<i32>| v.map(|n| n.to_string()).unwrap_or_else(|| "-".to_string());
    for r in rows.iter().take(limit) {
        println!(
            "{:>4} {:>9} {:>8} {:>9} {:>9} {:>7} {:>5} {:>10.1} {:>10.1} {:>8.1}",
            r.rift_num,
            dash(r.announce_tick),
            r.active_tick,
            dash(r.capture_tick).green(),
            dash(r.expire_tick).yellow(),
            dash(r.winning_team),
            r.lane,
            r.x,
            r.y,
            r.z
        );
    }

    println!(
        "\n{} rifts{}",
        rows.len(),
        if limit < rows.len() {
            format!(" (showing {limit})")
        } else {
            String::new()
        }
    );

    Ok(())
}
