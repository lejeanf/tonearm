# Design guidelines

The conventions of Tonearm's interface. Follow them for new screens and when you change one.
How the pieces are built is in [ARCHITECTURE.md](ARCHITECTURE.md); what users see is in the
[user guide](USER-GUIDE.md).

## Phone first

- Design for a narrow phone, then let a wider window use the room: same pages, centred in a
  column, with the tabs in a rail on the left from 900 px.
- On a phone, a table row stacks or drops what is secondary rather than scrolling sideways.
- Respect the safe areas, and keep the bar of a selection above the now-playing bar.

## Colour and type

Dark only, system fonts, no web fonts. Use the tokens of `crates/tonearm-ui/index.html`, never
a literal colour.

| Token | Use |
|---|---|
| `--bg`, `--surface`, `--field`, `--raised` | Page, grouped list or card, input and quiet button, what floats above |
| `--line`, `--line2` | Separators; the quiet part of a chart or waveform |
| `--text`, `--dim`, `--dim2` | Text; secondary text; a pinned table header (5:1 on `--bg`) |
| `--accent` (amber), `--accent-bg`, `--ink` | The one action of a row or page, links, what is selected or playing; the text on amber |
| `--ok`, `--warn`, `--err` (and their `-bg`) | State: done, needs attention (and the **Preview** pill), failed or destructive |
| `--r1`, `--r2`, `--r3` | Corner radii |

Numbers that are compared or that change (times, levels, counts, progress) use tabular figures.

## Lists and tables

- A dense list is the **compact table**: `ul.ctbl > li`, each row a `.ctr`, with `.sumbar`
  (counts that filter) above, `.ctbl-head` and the sticky `.ctbl-bar` for a selection
  ([the compact table](ARCHITECTURE.md#the-compact-table-ctbl)). Add a variant of it rather
  than another table style.
- **Columns line up** from row to row, and between a row and the table unfolded under it.
- **Rows of one list have one height.** An empty slot keeps its place (a row without a chevron
  still reserves it), so buttons stay in one column.
- **Actions are at the right end**, one per row. More choices go in the unfolded row.
- **Before and after** are shown one above the other or side by side, aligned and at the same
  size, with only the difference highlighted (file names letter under letter, covers as equal
  squares).
- A long list shows the first rows and **Show all**; it keeps its place after an action.

## Details unfold in place

A row unfolds into its details and choices (an accordion) instead of opening a pop-up. A
bottom sheet or dialog is for confirming a write and for a choice that belongs to no row, such
as *Add to playlist* or adding a station.

## Changes

- **Settings save at once.** No Save button: a switch, a choice or a text field (on Enter or
  leaving it, when valid) saves and shows the **Saved** tick when the server has it. Only
  secrets, destructive confirmations and forms that create something keep a button.
- **Writing to the user's files is asked for**, and the question says what will change. A tap
  on a button that names the result (**Fix**, **Replace**) counts as asking.
- **Destructive and bulk actions can be undone** (**Undo** in the message or in **Changes**)
  and are written in the **Activity log**. What cannot be undone takes a second, explicit
  confirmation.
- **Long jobs run on the server**: show progress with a **Stop** button, survive leaving the
  page, and end with what happened and why anything failed.
- Show the effect of a tap at once and let the server's answer correct it. A refusal says why
  in plain words.

## Touch, pointer and keyboard

- Touch targets are at least **44 px** (`.btn`, `.chip`, inputs, list actions). The compact
  table is the exception: its rows are 40 to 52 px high and their buttons 34 px. So are the
  tag editor's rows on an album page, whose inputs are 34 px high.
- **Drag and scrub targets are generous**: the whole now-playing bar scrubs, not only its thin
  line. A gesture must not steal a tap or a vertical scroll.
- Focus rings are drawn on **`:focus-visible`** only, in the accent colour; a tap or a click
  leaves none behind ([focus rings](ARCHITECTURE.md#focus-rings)).
- Everything works from the keyboard: real buttons and links with labels, Escape closes or
  cancels.
- Honour `prefers-reduced-motion`.

## Loading

- Nothing jumps: rows, tiles and covers have fixed sizes, and the skeleton matches the app.
- A **new screen goes in a lazy chunk**, not in the first load
  ([how to add one](ARCHITECTURE.md#how-to-add-a-lazy-screen)). The size budget of what a tab
  downloads before its first frame is enforced in CI (`e2e/budgets.json`).
- A page that has to wait says so (*Loading…*), and a failure offers **Try again** or
  **Reload**.

## Words

Plain words for what the user sees and does. The same thing keeps the same name everywhere, and
a message says what happened and what to do next.
