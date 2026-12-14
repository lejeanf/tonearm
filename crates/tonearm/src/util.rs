use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub(crate) fn seed() -> u64 {
    let mut b = [0u8; 8];
    let _ = getrandom::fill(&mut b);
    u64::from_le_bytes(b)
}

pub(crate) fn clip(s: &str, n: usize) -> String {
    s.chars().filter(|c| !c.is_control()).take(n).collect()
}

pub(crate) fn redact(text: &str, key: &str) -> String {
    if key.is_empty() {
        text.to_owned()
    } else {
        text.replace(key, "…")
    }
}

pub(crate) fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_clock_counts_milliseconds_since_1970() {
        let secs = u64::from(u32::try_from(now_ms() / 1000).unwrap());
        let real = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        assert!(real.abs_diff(secs) <= 2);
    }

    #[test]
    fn a_poisoned_lock_still_opens() {
        let m = Mutex::new(7);
        let _ = std::thread::scope(|s| {
            s.spawn(|| {
                let _held = lock(&m);
                panic!("poison");
            })
            .join()
        });
        assert!(m.is_poisoned());
        assert_eq!(*lock(&m), 7);
    }

    #[test]
    fn bytes_become_two_lowercase_digits_each() {
        assert_eq!(hex(&[0x00, 0x0f, 0xa0, 0xff]), "000fa0ff");
    }

    #[test]
    fn two_seeds_differ() {
        assert_ne!(seed(), seed());
    }

    #[test]
    fn text_is_cut_between_characters_and_loses_control_characters() {
        assert_eq!(clip("é\n€xy", 3), "é€x");
        assert_eq!(clip("ab", 5), "ab");
    }

    #[test]
    fn a_key_is_taken_out_of_a_query() {
        assert_eq!(
            redact("GET /?api_key=s3cret&q=1", "s3cret"),
            "GET /?api_key=…&q=1"
        );
        assert_eq!(redact("GET /?q=1", ""), "GET /?q=1");
    }

    #[test]
    fn a_count_too_big_for_the_page_stays_at_the_largest() {
        assert_eq!(count(12), 12);
        assert_eq!(count(usize::MAX), u32::MAX);
        let past = usize::try_from(u64::from(u32::MAX) + 1).unwrap();
        assert_eq!(
            count(past),
            u32::MAX,
            "a count past the range must not wrap"
        );
    }
}
