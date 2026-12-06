//! Spike app. Results are written to `window.__spike` and `<pre id="spike-result">`.

use leptos::mount::mount_to_body;
use leptos::prelude::*;
use serde::Deserialize;
use std::fmt::Write as _;

const ROW_H: f64 = 56.0;
const VIEW_H: f64 = 560.0;
const OVERSCAN: usize = 6;
const ALBUMS: usize = 3_000;
const TRACKS: usize = 40_000;

// What a real snapshot would carry per album and track (kept to plausible sizes).
#[derive(Deserialize)]
struct Index {
    albums: Vec<Album>,
    tracks: Vec<Track>,
}
#[derive(Deserialize)]
#[allow(dead_code)]
struct Album {
    id: u32,
    artist: String,
    title: String,
    year: u16,
    cover: String,
}
#[derive(Deserialize)]
#[allow(dead_code)]
struct Track {
    album: u32,
    no: u16,
    title: String,
    secs: u16,
}

fn now() -> f64 {
    web_sys::window()
        .and_then(|w| w.performance())
        .map_or(0.0, |p| p.now())
}

/// Deterministic xorshift, so every run decodes the same bytes.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn pick<'a>(&mut self, xs: &[&'a str]) -> &'a str {
        xs[(self.next() % xs.len() as u64) as usize]
    }
}

const WORDS: &[&str] = &[
    "Blue", "Night", "River", "Golden", "Silent", "Electric", "Paper", "Moon", "Harbor", "Velvet",
    "Echo", "Garden", "Winter", "Summer", "Iron", "Glass", "Ocean", "Violet", "Static", "Morning",
    "Shadow", "Light", "Road", "Fire", "Stone", "Dream", "Ghost", "Honey", "Rain", "Orbit",
];

/// Builds the index JSON by hand (no `Serialize` in the bundle: the real client only decodes).
fn generate_json() -> String {
    let mut rng = Rng(0x9E3779B97F4A7C15);
    let mut out = String::with_capacity(3_000_000);
    out.push_str("{\"albums\":[");
    for i in 0..ALBUMS {
        if i > 0 {
            out.push(',');
        }
        let artist = format!("{} {}", rng.pick(WORDS), rng.pick(WORDS));
        let title = format!(
            "{} {} {}",
            rng.pick(WORDS),
            rng.pick(WORDS),
            rng.pick(WORDS)
        );
        let _ = write!(
            out,
            "{{\"id\":{i},\"artist\":\"{artist}\",\"title\":\"{title}\",\"year\":{},\"cover\":\"c/{:016x}.jpg\"}}",
            1960 + rng.next() % 64,
            rng.next()
        );
    }
    out.push_str("],\"tracks\":[");
    for i in 0..TRACKS {
        if i > 0 {
            out.push(',');
        }
        let _ = write!(
            out,
            "{{\"album\":{},\"no\":{},\"title\":\"{} {}\",\"secs\":{}}}",
            i % ALBUMS,
            1 + i / ALBUMS,
            rng.pick(WORDS),
            rng.pick(WORDS),
            90 + rng.next() % 400
        );
    }
    out.push_str("]}");
    out
}

#[component]
fn VirtualList(rows: Vec<String>, jump: Vec<(char, usize)>) -> impl IntoView {
    let total = rows.len();
    let rows = StoredValue::new(rows);
    let top = RwSignal::new(0.0_f64);
    let el = NodeRef::<leptos::html::Div>::new();

    let window = move || {
        let first = ((top.get() / ROW_H) as usize).saturating_sub(OVERSCAN);
        let last = (first + (VIEW_H / ROW_H) as usize + 2 * OVERSCAN).min(total);
        (first..last).collect::<Vec<_>>()
    };

    let jump_to = move |idx: usize| {
        let t0 = now();
        let y = idx as f64 * ROW_H;
        if let Some(e) = el.get() {
            e.set_scroll_top(y as i32);
        }
        top.set(y);
        // Effects run in a microtask; measuring after one tick covers the re-render.
        leptos::task::spawn_local(async move {
            leptos::task::tick().await;
            let dt = now() - t0;
            if let Some(w) = web_sys::window() {
                let _ = js_sys::Reflect::set(&w, &"__lastJump".into(), &dt.into());
            }
        });
    };

    view! {
        <div class="az">
            {jump
                .into_iter()
                .map(|(c, idx)| view! { <button on:click=move |_| jump_to(idx)>{c.to_string()}</button> })
                .collect_view()}
        </div>
        <div class="vlist" node_ref=el on:scroll=move |_| {
            if let Some(e) = el.get() { top.set(e.scroll_top() as f64); }
        }>
            <div style=format!("height:{}px", total as f64 * ROW_H)>
                <For each=window key=|i| *i let(i)>
                    <div class="row" style=format!("top:{}px", i as f64 * ROW_H)>
                        {rows.with_value(|r| r[i].clone())}
                    </div>
                </For>
            </div>
        </div>
    }
}

#[derive(Clone)]
struct LibData {
    rows: Vec<String>,
    jump: Vec<(char, usize)>,
    summary: String,
}

/// Generate, decode and index the library: the heavy part, and the split point of the `lazy` build.
fn compute_library() -> LibData {
    let t_gen = now();
    let json = generate_json();
    let gen_ms = now() - t_gen;

    let t_dec = now();
    let index: Index = serde_json::from_str(&json).unwrap_or(Index {
        albums: vec![],
        tracks: vec![],
    });
    let decode_ms = now() - t_dec;

    let t_prep = now();
    let mut albums: Vec<&Album> = index.albums.iter().collect();
    albums.sort_by(|a, b| a.artist.cmp(&b.artist).then_with(|| a.title.cmp(&b.title)));
    let rows: Vec<String> = albums
        .iter()
        .map(|a| format!("{} - {} ({})", a.artist, a.title, a.year))
        .collect();
    let mut jump: Vec<(char, usize)> = Vec::new();
    for (i, a) in albums.iter().enumerate() {
        let c = a.artist.chars().next().unwrap_or('#').to_ascii_uppercase();
        if jump.last().map(|(l, _)| *l) != Some(c) {
            jump.push((c, i));
        }
    }
    let prep_ms = now() - t_prep;

    let summary = format!(
        "{{\"json_bytes\":{},\"albums\":{},\"tracks\":{},\"gen_ms\":{gen_ms:.1},\"decode_ms\":{decode_ms:.1},\"sort_index_ms\":{prep_ms:.1}}}",
        json.len(),
        index.albums.len(),
        index.tracks.len()
    );
    LibData {
        rows,
        jump,
        summary,
    }
}

#[cfg(feature = "lazy")]
#[leptos::lazy]
fn compute_library_lazy() -> LibData {
    compute_library()
}

async fn load_library() -> LibData {
    #[cfg(feature = "lazy")]
    {
        compute_library_lazy().await
    }
    #[cfg(not(feature = "lazy"))]
    {
        compute_library()
    }
}

#[component]
fn Library() -> impl IntoView {
    let data = RwSignal::new_local(None::<LibData>);
    leptos::task::spawn_local(async move { data.set(Some(load_library().await)) });
    move || {
        data.get().map(|d| {
            view! {
                <pre id="spike-result">{d.summary}</pre>
                <VirtualList rows=d.rows jump=d.jump/>
            }
        })
    }
}

#[cfg(feature = "router")]
#[component]
fn App() -> impl IntoView {
    use leptos_router::components::{A, Route, Router, Routes};
    use leptos_router::path;
    view! {
        <Router>
            <nav><A href="/">"Library"</A>" "<A href="/music">"Music"</A>" "<A href="/settings">"Settings"</A></nav>
            <main>
                <Routes fallback=|| "not found">
                    <Route path=path!("/") view=Library/>
                    <Route path=path!("/music") view=|| view! { <p>"Music"</p> }/>
                    <Route path=path!("/settings") view=|| view! { <p>"Settings"</p> }/>
                </Routes>
            </main>
        </Router>
    }
}

#[cfg(not(feature = "router"))]
#[component]
fn App() -> impl IntoView {
    view! {
        <nav><a href="#/">"Radios"</a>" "<a href="#/music">"Music"</a>" "<a href="#/settings">"Settings"</a></nav>
        <main><Library/></main>
    }
}

fn main() {
    mount_to_body(App);
}
