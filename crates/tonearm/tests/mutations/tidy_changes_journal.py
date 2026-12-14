MUTATIONS = [
    (
        'a batch with no summary',
        'summary: self.summary(),',
        'summary: Vec::new(),',
    ),
    (
        'a summary that counts each field once',
        'held.files = held.files.saturating_add(1);',
        '',
    ),
    (
        'a summary that keeps the first old value',
        'if held.old != old {',
        'if held.old.is_empty() {',
    ),
    (
        'an unfolded change without its moves',
        '.moves\n                .iter()\n                .map(|m| Rename {',
        '.moves\n                .iter()\n                .take(0)\n                .map(|m| Rename {',
    ),
]
