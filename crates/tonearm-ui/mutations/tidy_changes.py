MUTATIONS = [
    (
        'a value of some files said for all',
        '.filter(|(_, n)| **n == files.len())',
        '.filter(|(_, n)| **n >= 1)',
    ),
    (
        'rows in path order, not track order',
        '(number.unwrap_or(u32::MAX), file.clone())',
        '(number.map_or(0, |_| 0), file.clone())',
    ),
    (
        "a run that keeps the first batch's values",
        'if held.old != s.old {',
        'if held.old.is_empty() {',
    ),
]
