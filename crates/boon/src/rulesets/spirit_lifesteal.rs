//! Spirit lifesteal in percentage points.
use super::Rule;
pub use super::lifesteal::calculate;
use crate::hero_stats::HeroStat;

pub const V1: Rule = HeroStat::SpiritLifesteal.v1_rule();
