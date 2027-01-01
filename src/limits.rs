use crate::engine::Result;
use std::{env, time::Duration};
pub struct Limits {
    pub total: usize,
    pub per: usize,
    pub timeout: Duration,
}
impl Limits {
    pub fn load() -> Result<Self> {
        let get = |key| env::var(key).unwrap_or_default();
        let count = |key| match get(key).as_str() {
            "" => Ok(0),
            s => s.parse(),
        };
        Ok(Self {
            total: count("ROOSTER_MAX_CONCURRENT")?,
            per: count("ROOSTER_MAX_PER_TASK")?,
            timeout: match get("ROOSTER_EXECUTION_TIMEOUT").as_str() {
                "" | "0" => Duration::ZERO,
                s => humantime::parse_duration(s)?,
            },
        })
    }
}
