const HOUR_MS: u64 = 3_600_000;
const DAY_MS: u64 = 24 * HOUR_MS;
const WEEK_MS: u64 = 7 * DAY_MS;
pub(super) const APART_MS: u64 = 5 * 60 * 1000;

pub(super) fn due_ms(id: &str, asked_ms: u64, searched_ms: u64) -> u64 {
    let every = if searched_ms.saturating_sub(asked_ms) < WEEK_MS {
        DAY_MS
    } else {
        WEEK_MS
    };
    let spread = u64::from(crate::library::model::fnv(id)) % (every / 12);
    searched_ms.saturating_add(every).saturating_add(spread)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn daily_for_a_week_then_weekly_and_spread_out() {
        let asked = 1_000 * DAY_MS;
        let gap = |searched: u64, id: &str| due_ms(id, asked, searched) - searched;
        for day in [0, 1, 6] {
            let g = gap(asked + day * DAY_MS, "a");
            assert!(
                (DAY_MS..DAY_MS + 2 * HOUR_MS).contains(&g),
                "day {day}: {g}"
            );
        }
        for day in [7, 30] {
            let g = gap(asked + day * DAY_MS, "a");
            assert!(
                (WEEK_MS..WEEK_MS + 14 * HOUR_MS).contains(&g),
                "day {day}: {g}"
            );
        }
        assert_ne!(gap(asked, "a"), gap(asked, "b"));
        assert_eq!(gap(asked, "a"), gap(asked, "a"));
    }
}
