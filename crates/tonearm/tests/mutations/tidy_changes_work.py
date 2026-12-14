MUTATIONS = [
    (
        'an edit labelled from the tags before the write',
        'let label = format!("Edit: {}", label_after(of, &changes));',
        'let label = format!("Edit: {}", label_of(of));',
    ),
    (
        'a single fix labelled from the tags before the write',
        '.map(|g| names_after(g, &chosen.changes));',
        '.map(|g| names_after(g, &[]));',
    ),
    (
        'a confident fix labelled from the tags before the write',
        '[(g, c)] => format!("Tags: {}", label_after(g, c)),',
        '[(g, _)] => format!("Tags: {}", label_of(g)),',
    ),
]
