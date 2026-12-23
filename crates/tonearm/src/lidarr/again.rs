const HOUR_MS: u64 = 3_600_000;
const DAY_MS: u64 = 24 * HOUR_MS;
const WEEK_MS: u64 = 7 * DAY_MS;
pub(super) const APART_MS: u64 = 5 * 60 * 1000;

pub(super) fn last_sent_ms(searched: impl Iterator<Item = Option<u64>>, now: u64) -> u64 {
    searched.flatten().max().unwrap_or(0).min(now)
}

pub(super) fn due_ms(id: &str, setup_ms: Option<u64>, at_ms: u64, searched_ms: u64) -> u64 {
    let began = setup_ms.unwrap_or(at_ms);
    let every = if searched_ms.saturating_sub(began) < WEEK_MS {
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
        let gap = |searched: u64, id: &str| due_ms(id, None, asked, searched) - searched;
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

        let set_up = asked + 30 * DAY_MS;
        let waited = |day: u64| {
            let searched = set_up + day * DAY_MS;
            due_ms("a", Some(set_up), asked, searched) - searched
        };
        assert!(waited(6) < 2 * DAY_MS, "no daily week after the setup");
        assert!(waited(7) >= WEEK_MS);
    }

    #[test]
    fn the_last_search_is_the_newest_and_never_later_than_now() {
        assert_eq!(last_sent_ms([None, None].into_iter(), 100), 0);
        assert_eq!(
            last_sent_ms([Some(40), None, Some(70)].into_iter(), 100),
            70
        );
        assert_eq!(last_sent_ms([Some(40), Some(900)].into_iter(), 100), 100);
    }
}
