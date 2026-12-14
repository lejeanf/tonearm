MUTATIONS = [
    (
        'typed values dropped for the suggestion',
        'Some(i) if untouched && !case.mixed',
        'Some(i) if !case.mixed',
    ),
    (
        'a mixed folder applied whole',
        'Some(i) if untouched && !case.mixed',
        'Some(i) if untouched',
    ),
    (
        'an empty input written',
        'if value.is_empty() {\n            continue;',
        'if false {\n            continue;',
    ),
    (
        'per file changes dropped from an edit',
        'edits.extend(case.per_file.iter().cloned());',
        '',
    ),
]
