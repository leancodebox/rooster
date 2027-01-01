use crate::engine::Result;
use chrono::{DateTime, Local, Utc};
use chrono_tz::Tz;
use cron::Schedule;
use std::collections::BTreeSet;

fn weekdays(s: &str) -> Result<String> {
    let mut result = vec![];
    for entry in s.split(',') {
        let (range, step) = entry.split_once('/').unwrap_or((entry, ""));
        if entry.ends_with('/') {
            return Err("missing weekday step".into());
        }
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
    after(expr, n, Utc::now())
}
fn after(expr: &str, n: usize, now: DateTime<Utc>) -> Result<Vec<DateTime<Utc>>> {
    let normalized = expr.replace('?', "*");
    let mut fields: Vec<_> = normalized.split_whitespace().collect();
    let mut zone = None;
    if let Some(s) = fields
        .first()
        .and_then(|x| x.strip_prefix("CRON_TZ=").or_else(|| x.strip_prefix("TZ=")))
    {
        if s != "Local" {
            zone = Some(s.parse::<Tz>()?);
        }
        fields.remove(0);
    }
    if fields.first() == Some(&"@every") && fields.len() == 2 {
        let duration = humantime::parse_duration(fields[1])?;
        let step =
            chrono::Duration::seconds(i64::try_from(duration.as_secs().max(1))?.min(9_223_372_036));
        let now = DateTime::from_timestamp(now.timestamp(), 0).ok_or("invalid timestamp")?;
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
    // robfig/cron treats a stepped wildcard (step > 1) as restricted.
    let unrestricted = |field: &str| field.split(',').any(|part| matches!(part, "*" | "*/1"));
    if !unrestricted(fields[2]) && !unrestricted(fields[4]) {
        expressions[0][2] = "*";
        fields[4] = "*";
        expressions.push(fields);
    }
    let mut dates = BTreeSet::new();
    for f in expressions {
        let schedule: Schedule = format!("0 {}", f.join(" ")).parse()?;
        if let Some(tz) = zone {
            dates.extend(
                schedule
                    .after(&now.with_timezone(&tz))
                    .take(n)
                    .map(|d| d.to_utc()),
            )
        } else {
            dates.extend(
                schedule
                    .after(&now.with_timezone(&Local))
                    .take(n)
                    .map(|d| d.to_utc()),
            )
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

#[test]
fn restricted_days_and_dst() {
    let start = "2026-03-01T00:00:00Z".parse().unwrap();
    let dates = |expr| {
        after(expr, 2, start)
            .unwrap()
            .into_iter()
            .map(|d| d.timestamp())
            .collect::<Vec<_>>()
    };
    assert_eq!(dates("TZ=UTC 0 9 ? * MON"), dates("TZ=UTC 0 9 * * 1"));
    let either = after("TZ=UTC 0 9 */2 * MON", 2, start).unwrap();
    assert_eq!(either[0].to_rfc3339(), "2026-03-01T09:00:00+00:00");
    assert_eq!(either[1].to_rfc3339(), "2026-03-02T09:00:00+00:00");
    let spring = after(
        "TZ=America/New_York 30 2 * * *",
        2,
        "2026-03-07T00:00:00Z".parse().unwrap(),
    )
    .unwrap();
    assert_eq!(spring[1].to_rfc3339(), "2026-03-09T06:30:00+00:00");
    assert!(after("0 0 * * 1/", 1, start).is_err());
    assert!(after("0 0 * * */0", 1, start).is_err());
}
