use std::collections::BTreeSet;
use std::path::Path;

use tonearm_proto::covers::BulkRequest;
use tonearm_proto::duplicates::{DupFix, DupPaths};
use tonearm_proto::radio::{ImportCommit, StationDraft};
use tonearm_proto::ratings::TrashIds;
use tonearm_proto::tidy::{
    ApplyConfident, Change, EditTags, Link, LinkArtists, Pick, RespellAll, SetTag, TagsOf,
};

use crate::TestResult;
use crate::app::{App, Error, make_tree};
use crate::support::TempDir;

pub enum Takes {
    NoList,
    List {
        page_can_send: usize,
        body: fn(usize) -> Result<String, serde_json::Error>,
    },
}

const LIBRARY: usize = 5000;

fn paths(n: usize) -> Vec<String> {
    let folder = "Some Artist With A Long Name/An Album With A Longer Title (Deluxe Edition)";
    (0..n)
        .map(|i| format!("{folder}/{i:05} A Track Title.flac"))
        .collect()
}

fn ids(n: usize) -> Vec<String> {
    (0..n).map(|i| format!("{i:032x}")).collect()
}

fn list(page_can_send: usize, body: fn(usize) -> Result<String, serde_json::Error>) -> Takes {
    Takes::List {
        page_can_send,
        body,
    }
}

pub fn table() -> Vec<(&'static str, Takes)> {
    use Takes::NoList;
    vec![
        ("/api/admin/pair", NoList),
        ("/api/admin/unpair", NoList),
        ("/api/covers/album/{id}/mark", NoList),
        ("/api/covers/album/{id}/save", NoList),
        ("/api/covers/album/{id}/search", NoList),
        ("/api/covers/album/{id}/undo", NoList),
        ("/api/covers/album/{id}/upload", NoList),
        ("/api/covers/album/{id}/url", NoList),
        (
            "/api/covers/bulk",
            list(LIBRARY, |n| {
                serde_json::to_string(&BulkRequest::Approve { albums: ids(n) })
            }),
        ),
        ("/api/covers/keys", NoList),
        ("/api/duplicates/dismiss", NoList),
        (
            "/api/duplicates/fix",
            list(LIBRARY, |n| {
                serde_json::to_string(&DupFix {
                    flag: paths(n),
                    aside: paths(n),
                })
            }),
        ),
        (
            "/api/duplicates/flag",
            list(LIBRARY, |n| {
                serde_json::to_string(&DupPaths { paths: paths(n) })
            }),
        ),
        ("/api/duplicates/set-aside", NoList),
        (
            "/api/duplicates/unflag",
            list(LIBRARY, |n| {
                serde_json::to_string(&DupPaths { paths: paths(n) })
            }),
        ),
        ("/api/host/folder", NoList),
        ("/api/host/output", NoList),
        ("/api/host/refresh", NoList),
        ("/api/host/test", NoList),
        ("/api/library-list/save", NoList),
        ("/api/lidarr/artist/{id}/add", NoList),
        ("/api/lidarr/blocklist", NoList),
        ("/api/lidarr/discover/add-artists", NoList),
        ("/api/lidarr/dismiss", NoList),
        ("/api/lidarr/grab", NoList),
        ("/api/lidarr/key", NoList),
        ("/api/lidarr/link", NoList),
        ("/api/lidarr/request", NoList),
        ("/api/lidarr/retry", NoList),
        ("/api/lidarr/slskd-key", NoList),
        ("/api/lidarr/test", NoList),
        ("/api/podcasts/download", NoList),
        ("/api/podcasts/keys", NoList),
        ("/api/podcasts/play", NoList),
        ("/api/podcasts/remove-download", NoList),
        ("/api/podcasts/subscribe", NoList),
        ("/api/podcasts/unsubscribe", NoList),
        (
            "/api/radio/import/commit",
            list(1000, |n| {
                let stations = (0..n)
                    .map(|i| StationDraft {
                        name: format!("Station number {i}"),
                        streams: vec![format!("http://192.0.2.1/{i}/stream.mp3")],
                        ..StationDraft::default()
                    })
                    .collect();
                serde_json::to_string(&ImportCommit { stations })
            }),
        ),
        ("/api/radio/import/mympd", NoList),
        ("/api/tidy/album/{id}/apply", NoList),
        ("/api/tidy/album/{id}/search", NoList),
        (
            "/api/tidy/apply-confident",
            list(LIBRARY, |n| {
                let albums = ids(n)
                    .into_iter()
                    .map(|id| Pick { id, version: 1 })
                    .collect();
                serde_json::to_string(&ApplyConfident { albums })
            }),
        ),
        (
            "/api/tidy/artists/link",
            list(LIBRARY, |n| {
                let artists = (0..n)
                    .map(|i| Link {
                        key: format!("an artist with a long name {i:05}"),
                        id: "0f5a2f3c-1b2a-4c3d-9e8f-0123456789ab".to_owned(),
                    })
                    .collect();
                serde_json::to_string(&LinkArtists { artists })
            }),
        ),
        ("/api/tidy/artists/lookup", NoList),
        ("/api/tidy/batch/{id}/undo", NoList),
        (
            "/api/tidy/edit",
            list(LIBRARY, |n| {
                let changes = paths(n)
                    .into_iter()
                    .map(|file| Change {
                        file,
                        field: "Title".to_owned(),
                        old: "A Track Title".to_owned(),
                        new: "Another Track Title".to_owned(),
                    })
                    .collect();
                serde_json::to_string(&EditTags { changes })
            }),
        ),
        ("/api/tidy/lidarr/apply", NoList),
        ("/api/tidy/lookup", NoList),
        ("/api/tidy/rename", NoList),
        ("/api/tidy/retry", NoList),
        ("/api/tidy/run/{id}/undo", NoList),
        (
            "/api/tidy/set",
            list(LIBRARY, |n| {
                serde_json::to_string(&SetTag {
                    albums: ids(n),
                    field: "Genre".to_owned(),
                    value: "Folk".to_owned(),
                })
            }),
        ),
        ("/api/tidy/spelling", NoList),
        (
            "/api/tidy/spellings",
            list(LIBRARY, |n| {
                let names = (0..n).map(|i| format!("An Artist With A Long Name {i:05}"));
                serde_json::to_string(&RespellAll {
                    names: names.collect(),
                })
            }),
        ),
        ("/api/tidy/stop", NoList),
        (
            "/api/tidy/tags",
            list(LIBRARY, |n| {
                serde_json::to_string(&TagsOf { files: paths(n) })
            }),
        ),
        ("/api/trash/empty", NoList),
        ("/api/trash/ghost/delete", NoList),
        ("/api/trash/remove", NoList),
        ("/api/trash/restore", NoList),
        (
            "/api/trash/restore-many",
            list(LIBRARY, |n| {
                serde_json::to_string(&TrashIds {
                    ids: (1..=n as u64).map(|i| i + 1_000_000).collect(),
                })
            }),
        ),
        ("/api/trash/retry", NoList),
        ("/api/trash/stop", NoList),
    ]
}

const TOO_SMALL_TODAY: &[&str] = &["/api/covers/bulk"];

fn call(text: &str, from: usize) -> &str {
    let mut depth = 0usize;
    let mut quoted = false;
    for (i, c) in text[from..].char_indices() {
        match c {
            '"' => quoted = !quoted,
            '(' if !quoted => depth += 1,
            ')' if !quoted => {
                depth -= 1;
                if depth == 0 {
                    return &text[from..from + i];
                }
            }
            _ => {}
        }
    }
    &text[from..]
}

fn posts(word: &str) -> usize {
    let mut found = 0;
    for (at, _) in word.match_indices("post(") {
        let before = word[..at].chars().next_back();
        if !before.is_some_and(|c| c.is_alphanumeric() || c == '_') {
            found += 1;
        }
    }
    found
}

fn post_routes() -> Result<(BTreeSet<String>, usize), Error> {
    let web = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/web");
    let mut routes = BTreeSet::new();
    let mut registrations = 0;
    for entry in std::fs::read_dir(web)? {
        let text = std::fs::read_to_string(entry?.path())?;
        let code = text.split("#[cfg(test)]").next().unwrap_or_default();
        registrations += posts(code);
        for (at, _) in code.match_indices(".route(") {
            let inside = call(code, at + ".route".len());
            if posts(inside) == 0 {
                continue;
            }
            let path = inside.split('"').nth(1).ok_or("a route without a path")?;
            routes.insert(path.to_owned());
        }
    }
    Ok((routes, registrations))
}

#[test]
fn every_changing_route_says_whether_it_takes_a_list() -> TestResult {
    let (found, registrations) = post_routes()?;
    let declared: BTreeSet<String> = table().iter().map(|(p, _)| (*p).to_owned()).collect();
    println!(
        "{} POST routes in src/web, {} declared",
        found.len(),
        declared.len()
    );
    assert_eq!(
        registrations,
        found.len(),
        "a post(..) is registered in a way this guard does not read"
    );
    let new: Vec<&String> = found.difference(&declared).collect();
    let gone: Vec<&String> = declared.difference(&found).collect();
    assert!(
        new.is_empty() && gone.is_empty(),
        "declare in tests/guards/routes.rs whether these take a list from the page: {new:?}; \
         no longer routes: {gone:?}"
    );
    Ok(())
}

async fn answer_to(route: &str, body: &str) -> Result<u16, Error> {
    let dir = TempDir::new("guard-size")?;
    make_tree(&dir)?;
    let app = App::start(&dir).await?;
    Ok(app.post(route, body).await?.status)
}

#[tokio::test]
async fn as_many_as_the_page_can_tick_are_taken_like_one() -> TestResult {
    let mut refused = Vec::new();
    let mut examined = 0;
    for (route, takes) in table() {
        let Takes::List {
            page_can_send,
            body,
        } = takes
        else {
            continue;
        };
        let one = answer_to(route, &body(1)?).await?;
        let many = body(page_can_send)?;
        let all = answer_to(route, &many).await?;
        println!(
            "{route}: 1 item -> {one}, {page_can_send} items ({} KiB) -> {all}",
            many.len() / 1024
        );
        assert!(
            ![403, 404, 405, 500].contains(&one),
            "{route}: one item does not get as far as the handler ({one})"
        );
        if one != all {
            refused.push(route);
        }
        examined += 1;
    }
    println!("{examined} list routes examined");
    assert!(examined >= 8, "the list routes were not examined");
    assert_eq!(
        refused, TOO_SMALL_TODAY,
        "routes that refuse what the page can send. A new one needs a larger limit; one that \
         is fixed leaves TOO_SMALL_TODAY"
    );
    Ok(())
}
