use crate::engine::Result;
use chrono::{DateTime, Local, Utc};
use chrono_tz::Tz;
use cron::Schedule;
use std::collections::BTreeSet;

fn weekdays(s: &str) -> Result<String> {
    let mut result = vec![];
    for entry in s.split(',') {
        let (range, step) = entry.split_once('/').unwrap_or((entry, ""));
        let mut names = vec![];
        for v in range.split('-') {
            names.push(match v.parse::<u8>() {
                Ok(i @ 0..=6) => (i + 1).to_string(),
                Ok(_) => return Err("weekday must be 0-6".into()),
                Err(_) => v.to_owned(),
            });
        }
        let mut item = names.join("-");
        if !step.is_empty() {
            item.push('/');
            item.push_str(step)
        }
        result.push(item)
    }
    Ok(result.join(","))
}
pub fn upcoming(expr: &str, n: usize) -> Result<Vec<DateTime<Utc>>> {
    let mut fields: Vec<_> = expr.split_whitespace().collect();
    let mut zone = None;
    if let Some(s) = fields
        .first()
        .and_then(|x| x.strip_prefix("CRON_TZ=").or_else(|| x.strip_prefix("TZ=")))
    {
        zone = Some(s.parse::<Tz>()?);
        fields.remove(0);
    }
    if fields.first() == Some(&"@every") && fields.len() == 2 {
        let duration = humantime::parse_duration(fields[1])?;
        let step =
            chrono::Duration::seconds(i64::try_from(duration.as_secs().max(1))?.min(9_223_372_036));
        let now = Utc::now();
        return Ok((1..=n).map(|i| now + step * i as i32).collect());
    }
    fields = match fields.as_slice() {
        ["@yearly" | "@annually"] => vec!["0", "0", "1", "1", "*"],
        ["@monthly"] => vec!["0", "0", "1", "*", "*"],
        ["@weekly"] => vec!["0", "0", "*", "*", "0"],
        ["@daily" | "@midnight"] => vec!["0", "0", "*", "*", "*"],
        ["@hourly"] => vec!["0", "*", "*", "*", "*"],
        [_, _, _, _, _] => fields,
        _ => return Err("expected five cron fields".into()),
    };
    let dow = weekdays(fields[4])?;
    fields[4] = &dow;
    let mut expressions = vec![fields.clone()];
    if !fields[2].starts_with('*') && !fields[4].starts_with('*') {
        expressions[0][2] = "*";
        fields[4] = "*";
        expressions.push(fields);
    }
    let mut dates = BTreeSet::new();
    for f in expressions {
        let schedule: Schedule = format!("0 {}", f.join(" ")).parse()?;
        if let Some(tz) = zone {
            dates.extend(schedule.upcoming(tz).take(n).map(|d| d.to_utc()))
        } else {
            dates.extend(schedule.upcoming(Local).take(n).map(|d| d.to_utc()))
        }
    }
    Ok(dates.into_iter().take(n).collect())
}
#[test]
fn calendar() {
    assert_eq!(
        upcoming("CRON_TZ=Asia/Shanghai 0 9 * * 1-5", 5).unwrap(),
        upcoming("TZ=Asia/Shanghai 0 9 * * MON-FRI", 5).unwrap()
    );
    assert_eq!(upcoming("0 8 1 * 0", 5).unwrap().len(), 5);
    assert!(upcoming("invalid", 1).is_err());
}
