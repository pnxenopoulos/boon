//! Bullet resist in percentage points.
use super::Rule;
pub use super::resistance::calculate;
use crate::hero_stats::HeroStat;

pub const V1: Rule = HeroStat::BulletResist.v1_rule();
