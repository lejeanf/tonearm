# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/). The workspace version in `Cargo.toml` must match
the release tag (`v<version>`); the release workflow refuses a mismatch. Version `0.0.0`
means nothing has been released yet.

## [Unreleased]

### Added

- **The Music tab has a Recent section: the albums added last, newest first.** They are grouped by when they
  arrived: today, in the last 7 days, in the last 30 days, earlier. An album that gets a missing song moves
  back up. Fixing tags, renaming files or replacing a song with a better format does not make old music
  look new. After the update, the dates of the music you already have come from the player's database and
  the files, so some can be off; music that arrives from then on is dated exactly.
- **Requests say where each album stands on Soulseek.** With slskd set up in **Settings > Requests**,
  each row in progress has a Soulseek line: no search seen yet, searching now, nothing found, found but
  nothing taken yet, or the download and its progress, with the time of the last search. To see finished
  searches, set `delete_searches = False` in Soularr's `config.ini`: it deletes them otherwise.

### Changed

- **"No results from any indexer" now reads "Lidarr: nothing found".** It never covered Soulseek,
  which is searched separately. Without slskd set up, **Why and options** links to the
  setting.

## [1.4.1] - 2026-12-29

### Fixed

- **Tags are written to more files that were refused.** MP3 files with the same cover twice ("would
  lose a tag (APIC)"), with old iTunes entries (CM1), with a cover that cannot be read, or with a damaged
  tag, and M4A files from iTunes ("an item of the tag list"). Only the tags you change are written anew,
  the others are copied as they are. Tap **Fix** again after the update.
- **What can be read in a damaged MP3 tag is saved.** Tags after the damaged spot show again once the
  album is fixed.
- **What was just written is shown.** Some podcasts, M4A files and MP3 files hold an entry that hid the ones
  after it from Tonearm, so an album could stay in the list after a fix.
- **MP3 files cut in the middle of the sound take tags.**
- **Tags written to files with a second set of tags are shown.** Some FLAC files hold the track and disc
  number under two names, and some MP3 files hold an APE tag that players read first: both now say what you
  wrote.
- **MP3 files with only an old ID3v1 tag keep their title and artist.** Writing one tag, such as a MusicBrainz
  id, made the player forget the others. They are now copied into the new tag.
- **Genres of old iTunes files keep their name.** They could turn into a number such as (17) after a write.
- **Undo brings back what a file said on more files.** It could be refused on M4A files, and it could lose
  the disc number of a FLAC file that holds it under another name.

## [1.4.0] - 2026-12-29

### Added

- **Go through the albums that need you one at a time.** In **Tags & names**, tap an album under **Needs
  you**, or **Start**: every field shows what the files hold and what will be written. Correct what you
  want, then **Write and next**. Writing goes on in the background while the next album is open.
- **Change several albums at once.** Tap **Select** under **Needs you**, tick the albums, and write one
  album artist, artist, album, year or genre to all of them.
- **Give your artists their MusicBrainz id.** The **Artists** tab lists the artists without one. **Look up**
  finds them from your albums, **Link** writes the certain ones in one go, and you choose among namesakes
  for the others. Artist links in Radio and covers from fanart.tv need this id: after the update, open
  **Music > Artists > Tags & names > Artists** and tap **Look up**. MusicBrainz is often busy: tap it
  again and only the artists still left are asked for.

### Changed

- **Old MP3 tags are saved in the newer form.** A file with an ID3v2.2 tag gets an ID3v2.4 tag with everything
  it held.

### Fixed

- **Tags are written to many files that were refused.** FLAC files whose cover is labelled in an unusual way
  ("would change the sound"), MP3 files with the side of a record as track number, such as A1 ("would
  lose a tag (TRCK)"), MP3 files with old iTunes tags, and MP3 files with two tags. Tap **Fix** again
  after the update.
- **MP3 files with a damaged iTunes tag show their names again.** The player refused the whole tag because of one
  old entry in it. The entry is repaired when you fix the album.
- **A track number keeps its form.** A 03 or a 3/12 stays as it is when you change another tag, and the
  total stays when you change the number. The side of a record, such as A1, is shown under **Before**.
  **Undo** brings back an A1 or a 03 in an MP3 as it was written.
- **A file that cannot be written says why.** Its album is listed under **Needs you** with the reason, and no
  longer comes back among the certain fixes.
- **File names such as "Artist - Album Tr 11" give the track number.** They were suggested as titles. When
  one file alone has no number and one number is missing, it gets that one.
- **A number in the artist's name is no longer taken for the track number.** A file named "40 Lanterns - Copper"
  was suggested as track 40.
- **More albums find their match on MusicBrainz.** Albums with missing songs are found too, and the release
  that fits the most files comes first.
- **Albums called "+" or "( )" get covers.** A title made only of signs was taken for no title.
- **Buttons in Tags & names no longer turn grey.** A button is there when it works, and is gone while a
  change is being written.

## [1.3.1] - 2026-12-28

### Fixed

- **Tags & names can fix many albums it only listed before.** An album that lacks only its album artist
  is ready to fix when its tracks and its folder name the same artist: **Fix N albums** writes them all.
- **More artists get their MusicBrainz id.** When MusicBrainz knows the album in another edition, the
  artist's id can still be written in one go. Albums whose files lack only that id are now looked up too.
  After the update, open **Music > Artists > Tags & names** and tap **Look up**: albums without a certain
  match are asked about once more.
- **Albums split into one folder per song can be put right.** When the title and album tags were swapped,
  the lookup now finds the real album and artist, and replaces the wrong ones after you confirm.
- **Artists such as "!!!" are looked up by name.** Their albums and covers got suggestions from other artists.
- **A release that would change nothing is no longer offered,** so **Write** is not greyed out by the first
  choice.
- **blissify can read your songs after an update.** On a server set up before 1.3.0, **Songs listened
  to** in Settings > Playback stopped with "you don't have permission for "search"". After this
  update, run `sudo tonearm-install --upgrade` once, then switch **Follow the sound** off and on to
  try again at once.

## [1.3.0] - 2026-12-28

### Added

- **Listen to a podcast before subscribing.** Tap a show in **Podcasts > Discover**, or in the search
  results, to see its episodes and play them. **Subscribe** is at the top of its page, to follow new
  episodes and to download.
- **Discover has a search bar.** Type keywords to search the Podcast Index; the chosen category and
  language narrow the results.
- **Keep playing remembers what you skip.** A suggestion you skip early comes less often for the
  next weeks, and songs you hear to the end a little more often. Skips near the end of a song, and
  several quick ones in a row, change nothing. The list stays on your server.
- **The radio mix can follow links between artists.** Switch on **Follow artist links** in Settings >
  Playback: bands that share a member, side projects and similar artists then play together, and the
  reason under a song says why. Tonearm looks your artists up on MusicBrainz and ListenBrainz, slowly,
  in the background. Off until you switch it on.
- **The radio mix can follow the sound of your songs.** With the free program blissify on the server,
  songs that sound alike follow each other and the energy of the mix is measured. It listens only while
  nothing plays. The install guide says how to add blissify; after this update, also run
  `sudo tonearm-install --upgrade` once, which adds the helper that starts it.

### Changed

- **The category and language menus of Discover are easier to tap.** They open a list with large
  rows, and a search field for the categories. The choice stays when you open a show and come back.
- **Keep playing uses every genre of a song.** Until now only the first genre tag was read. The
  library is read once more after the update.

### Fixed

- **The Discover menus show what you chose**, such as **Category: Music**. The category went back to
  **Any category** as soon as the shows arrived.
- **The search bar in Podcasts no longer touches the buttons above it.**

## [1.2.0] - 2026-12-27

### Added

- **Settings > Updates shows what is new in each version.** Tap a version to read its full notes,
  with headings and lists. When a newer version is out, its notes are already open above the
  older ones. Versions up to 1.1.1 keep the short list of technical changes they were published
  with.

## [1.1.1] - 2026-12-27

### Fixed

- **Podcasts: the menus no longer touch each other**, and the back button of a show has no grey
  background.
- **The arrow of a drop-down menu keeps its distance from the edge**, everywhere in the app.
- **Subscribe and Subscribed are the same width** in the lists of shows.

### Changed

- **The Music tab downloads about 13 KB less** before it opens.

## [1.1.0] - 2026-12-27

### Added

- **Keep playing has two modes**, chosen on the queue page or in **Settings > Playback**.
  **Radio mix** goes from artist to artist through your genre and moods close to it, and the energy
  builds, peaks and rests like a radio show. **Albums** plays a whole album in order, then another
  one of a similar genre, mood or time, by another artist.
- **Podcasts tab.** Search shows in the Podcast Index directory (free key and secret in
  **Settings > Advanced > Podcasts**) and subscribe to them. Your subscriptions are searched first.
  Open a show to download episodes, play them, resume where you stopped and skip 15 or 30 seconds.
  The `Podcasts` folder stays out of the music library, and nothing is added after a podcast.
  The **Episodes** switch lists every show's episodes, filtered by category, language, length, age,
  explicit, downloaded and unplayed, and grouped as Continue listening, New since you last listened,
  By topic, By length, By network or host, or Because you listen to….
  The tab loads on demand; the first load gains only its button and the player's skip buttons.
- **Podcast Discover.** A **Discover** switch lists trending and new shows from the Podcast Index, by
  category and language, and subscribing opens the show. Without a key, or without subscriptions, the
  tab explains how to get a key and where to enter it.
- **Stream an episode.** **Play** starts a podcast episode without downloading it. Position, played
  marks and the skip buttons work as for downloads; the episode address stays on the server, which
  fetches it through its public-address checks and hands the player a loopback-only address.
- **Library list.** Tonearm keeps a list of every album (artist, album, year, MusicBrainz ids,
  folder), enough to request the library again if the music disk is lost. With `[library]
  list_dir` set to a folder on a backup share, it saves a dated file there each time the library
  changes and keeps the earlier ones (the 90 newest). An empty library or a missing music folder never replaces
  a list; a library that lost more than a fifth of its albums is saved with a warning in Activity.
  **Settings > Library** shows where the list is and when it was last saved, with **Save now**.

### Fixed

- **Keep playing no longer goes round between a few artists.** When only a few artists shared your
  genre, it repeated them every other song. It now widens to similar moods first, leaves up to 11
  songs before an artist comes back, and an artist with many albums no longer crowds out the others.
- **A podcast series plays in order and stops at its end**, also when shuffle or repeat was on:
  playing an episode turns them off.
- **Fix albums no longer runs the server out of memory.** On a music folder that is a network
  share, the files being rewritten filled the service's 256 MiB and the system ended it:
  the server came back after a few seconds and nothing was fixed. What is written is now sent
  to the disk every 8 MiB and released, in tag writes, in the checks after them and in moves
  to the trash across disks. The stored MusicBrainz answers take about a tenth of the memory
  they did, and fixing a few albums no longer copies all of them.
- **A server that stopped without warning says so.** After such a stop, Activity shows a
  warning at the next start that points to the system journal.
- **A file the tag library fails on costs that file, not the server.** The write is reported
  as interrupted and the job goes on.
- **Tags & names writes more files it used to refuse.** An MP3, WAV or AIFF whose year is not
  one year ("2007/2008", "unknown"): that year stays as it is until you change it. An MP3
  whose tag has an extended header. A WAV or AIFF whose tag has text without a byte order
  mark or a comment without a language, as an MP3 already was. A track or disc number written
  with its total ("3/12") can be cleared, and the total goes with it. Two genres in an
  ID3v2.3 tag are written "One/Two", not "(One)Two".
- **Tags that sit beside the usual place in an M4A are shown.** Such a file is still not
  written.
- **An M4A, APE or WavPack file is no longer changed in a way nobody asked for.** A number
  under a name Tonearm does not know, a flag that is neither 0 nor 1 and APE flag bits were
  written back differently in a change reported as done; such a file is now refused and left
  as it is.
- **Clearer reasons.** A file in a folder Tonearm may not enter is reported as "no
  permission to read", not as a read-only library; text named `.mp3` or `.wv` is reported as
  a file type that cannot be tagged, not as a layout that cannot be rewritten.
- **Keep playing: a suggested song you queue yourself plays once.** It takes its place among your
  songs and leaves the suggestions. It stayed in both before.
- **Keep playing: every skip counts on a busy server.** A *Next* pressed while it was still
  adding songs could go uncounted, so an artist you had skipped twice was offered again.
- **A switch tapped twice in a row keeps your last tap.** On a slow connection, turning a
  setting or Keep playing off and on again before the server answered could leave it off.

## [1.0.1] - 2026-12-24

### Changed

- **Tags can be fixed on a disk that is almost full.** A tag change may use the 2 GB that are
  kept free: it needs room for a copy of the file while it writes, and 64 MB more. Covers and
  downloads keep the 2 GB as before.
- **Characters nobody can see are left out of tags and names.** Zero-width spaces and marks
  that change the direction of text are taken out of what you type in the tag editor, of what
  MusicBrainz suggests and of the file and folder names Tonearm makes. Joiners that Persian,
  Indic scripts or emoji need stay.

### Fixed

- **A MusicBrainz value follows the rules of a typed one.** A suggested value with a line
  break, another control character or more than 300 characters is not offered, and its album
  is not fixed without you looking.

- **Tags & names writes four kinds of file it used to refuse.** An MP3 with a Lyrics3 block
  ("rewriting it would change the sound"): the block is kept as it is. An MP3 whose year is
  written twice in one tag ("its tags have a field that cannot be read"). A FLAC that starts
  with an ID3 tag ("its layout cannot be rewritten"): that tag is kept as it is. A FLAC whose
  cover sits among its comments ("rewriting it would lose a tag it holds (a picture)"): the
  cover moves to a picture block of its own.

## [1.0.0] - 2026-12-23

### Changed

- **Updates: signed with the new release key only.** Releases from `1.0.0` on are signed with the
  new Tonearm release key, and the old key is no longer trusted, for any version. A server on
  `0.1.13` or later updates as usual; one still on `0.1.12` or older installs `1.0.0` with
  `sudo deploy/linux-setup.sh --version v1.0.0` from a checkout. The updater reads only the key
  built into it; the installer removes the old copy in `/etc/tonearm/minisign.pub`.

## [0.1.15] - 2026-12-23

### Fixed

- **Keep playing with shuffle.** Switching it off, or **Not this time**, also takes out a suggestion that
  had moved to the top of the queue after you removed your own song.
- **Keep playing: the music goes on** when a song ends, or you tap **Next**, at the very moment the
  next ones are added. It stopped there before.

## [0.1.14] - 2026-12-23

### Added

- **Keep playing.** When your queue is about to end, songs from your own library follow: close in
  genre, artist or year, never one you dislike, each with the reason it was picked. Your own songs
  always play first. **Not this time** lets the music stop after this queue, and Settings >
  Playback turns it off. It is on by default, so an automation that waits for the music to stop
  runs later than before.

### Changed

- **Room dials follow a fade.** The dial and its number sweep with the level and turn grey only
  once the channel is off, as in CueDesk; an off channel reads **Off** and the level it returns
  to. Turning a dial during a fade sets the level and ends the fade.
- **A removed album stays removed.** Lidarr stops monitoring it even when it does not answer at
  that moment: the files move at once and Tonearm tells Lidarr later, also after a restart. The
  album is matched by its files or release id instead of its name, an open request for it is
  closed, and Lidarr keeps monitoring it when another copy stays. Setting aside Lidarr's whole
  copy in Duplicates stops it too. Restore turns monitoring on again only if Tonearm turned it
  off.

## [0.1.13] - 2026-12-23

### Added

- **Tags & names: Fix all spellings.** The Artists tab takes you through the artists spelled
  several ways one at a time, with the spellings to choose from, **Merge and next**, **Skip**
  and **Back**, also from the keyboard. **Merge all** merges every artist into its most used
  spelling, or the one you chose, after one confirmation; a tie is left for you to decide.
- **Tags & names: the log is always at hand.** **Show log** at the bottom of File names opens
  the files of the last change and the earlier changes while nothing runs.

### Changed

- **Library search finds more.** Words in any order across artist, album and title, including a
  track's own artist on a compilation; punctuation, `&`, `þ` and separately typed accents no
  longer get in the way; the best matches come first, and **Show all** lists every artist and
  album that matches.
- **A request still waiting is searched again by itself:** daily for a week, then weekly, one
  search at a time, until it downloads or you remove it. The row says when.
- **Updates: ready for the new release key.** This version also trusts the new Tonearm release
  key, for any version, and keeps the current key for `0.x` releases only. From `1.0.0` on,
  updates are signed with the new key alone, so install this version before `1.0.0`. The
  installer applies the same rule to `--version`.
- **Merging artist spellings no longer waits for the library.** A merge can be started while
  another is written; they run in order and the library is read again once, after the last.
- A damaged state file is kept as `<name>.damaged` instead of being overwritten.
- Failure reasons read the same in Tags & names, Duplicates and the trash.
- Duplicates and Trash show a running job as it happens, on the same progress card as Tags &
  names; **Retry failed** says how many it will try again.
- A pasted address that is refused for being too long (over 2,048 characters), for holding
  spaces or for carrying a user name is reported as not valid.
- A download over its size limit or cut short is reported in the same words as any other
  answer that is too big or cut short.
- Loading and error messages look and read the same on every page, and a screen reader
  announces an error when it appears.

### Removed

- The unused `QueueSave` socket command.
- Settings > Security, which showed sample devices, and the **Preview** pill.

### Fixed

- **Stop stops a search at once.** On Covers (**Search all**, **Find covers**) and on Tags &
  names (**Look up N**), Stop gives up the album being searched instead of waiting for the
  sources to answer, and says "Stopping…" on every device. The album given up counts as not
  searched.
- A volume dial turned quickly sends its last value; before, it could be lost and the dial
  jumped back. The dial also stays put while a finger rests on it or the room is slow to
  answer.
- A dial or power button whose command is never answered says so after ten seconds and shows
  the real value again.
- A settings switch the server refuses now says why and goes back.
- The room controls ask cuemix-web to read the speaker switch again when they are shown or
  focused, and every 30 seconds, so a change at the wall reaches the button (with the
  cuemix-web release after 0.10.0).
- A tag or rename job that crashes ends as **Interrupted** instead of staying running until
  a restart.
- **iPhone Home Screen app: the status bar is solid black** instead of see-through, which left
  an empty strip under the tab bar.
- **A full disk no longer locks Duplicates and the trash.** Emptying the trash works, and so do
  flagging and choosing the copy to keep. When exact copies cannot move, the page says why
  beside the button and how much emptying the trash frees.
- **Flagged duplicates no longer come back.** A flag follows its file when Tags & names renames
  it, as does "Not duplicates", and a flag that could not be saved is reported instead of lost at the next restart.
- **Tonearm stops before the disk is full.** Tag changes and covers are refused with
  the reason when less than 2 GB would stay free (a twentieth of a small disk).
- **Requests wait while the disk is nearly full.** With less than 2 GB free (a twentieth of a
  small disk), new requests are kept and start by themselves once 3 GB are free; searching
  again, grabbing a release and links are refused. The Requests page says why. The requests that
  waited then start one after another, so they do not fill the disk again together.
- Leaving Requests within a few seconds of a search no longer freezes the app.
- A request, a retry or a removal that cannot be saved is reported instead of lost at the next
  restart, and unfinished downloads in the import folder are removed.
- Cover marks and automations that cannot be saved are reported and taken back, and a restored
  album says when its rating could not be saved.
- Empty trash says when the disk got no space back, for example because a snapshot holds the files.
- Unfinished files left by a crash or a full disk are removed at the next start.
- Tags & names no longer waits for ever on a music folder that stops answering: the job
  stops at that file, and Undo covers a write that lands late. What you ask meanwhile waits
  under **Finishing earlier writes** and runs afterwards.
- A rename stops at the first file the music folder does not answer for, instead of going on
  through the rest. Undo covers a move that lands late.
- Renaming onto another name of the same file (a hard link) no longer leaves a hidden
  temporary file beside the song.
- The search box's focus outline is no longer cut off at the top.
- **iPhone Home Screen app: the tab labels are no longer cut in half** at the bottom of the
  screen.
- **Back returns to the place you left**: in the artists list, an artist, playlists, search
  results and other pages, also with the browser's Back and the iPhone edge swipe. A page opened
  from a tab or a link still starts at the top.

## [0.1.12] - 2026-12-14

### Added

- **Tags & names: Fix all tags.** Beside the files the rename leaves alone, it writes the
  certain fixes, then takes you through the rest one folder at a time: what each tag is now,
  what would be written (editable), **Write and next**, **Skip**, **Look up** and **Back**,
  also from the keyboard.
- **Changes says what each change did**, for example "Album → Low Tide · Year → 2014", and
  unfolds to the values before and after, file by file, or the old and new paths of a rename.
  Undo asks with the same summary.

### Changed

- **A rename has one card.** It shows the share done, the files renamed, moved and failed,
  the time left and the file being moved, with a log you can fold open: one line per file
  with its result, and the earlier changes below, each opening to what it changed. **Rename all** and the lists of files are
  hidden until it ends.
- **Tag fixes count albums and tracks.** The page says "12 albums to fix · 143 tracks", the
  card "Fixing album 5 of 12 · 56 of 143 tracks", and the end "Fixed 12 albums · 143 tracks".
  Tag changes are counted in tracks.
- **Undoing a tag change says what it did**, as in "Undid the tag changes in 12 tracks".

### Fixed

- **A repaired garbled album is listed under its readable name** in Changes and the Activity
  log (before: under the garbled one).
- **Tags & names writes files it refused with "rewriting it would lose other tag fields".**
  Merging an artist spelled several ways, a fix or an edit now goes through on:
  - MP3 files tagged in ID3v2.3 that hold a sort name for the artist, album or title (what
    MusicBrainz Picard and iTunes write);
  - MP3 files that hold the same custom field twice;
  - FLAC, Ogg and Opus files with an `ALBUM ARTIST` field beside or instead of `ALBUMARTIST`
    (before: "the new value did not read back"); the merge now updates both.
  Every other field stays as it was, custom fields keep the exact name they had (before: some
  were renamed to upper case in MP3, WAV and AIFF).
- **WAV and AIFF files no longer lose a custom field that is there twice** when their tags are
  written (before: one of the two was dropped without a word).
- **A tag write no longer rewrites tags it was not asked to change.** In MP3, WAV and AIFF a
  genre of two values could come out as "(Rock)Pop" and a track "3 of 12" in another form. They now stay byte for byte.
- **A file with a year that is not a year** ("unknown") is listed with its other tags
  (before: it could not be read at all).
- A damaged AIFF or WAV that looked like an MP3 is refused instead of being given an MP3 tag.
- A file whose tags still cannot all be kept is left as it is and the reason names the field,
  as in "rewriting it would lose a tag it holds (TSOP)"; the rest of the batch is written.
- **A switched-off secondary button looks switched off** on every page; it looked clickable.
- **Music**: the artist list no longer starts over at the top when you scroll past its end
  after the library changed. It ends with *End of list (1,000 artists)* and **Back to top**.
- **Music**: the A-Z rail runs from the first artist on screen down to the player bar,
  letters spread out, instead of staying short where the list began.
- **Music**: after a long jump down the list, the A-Z rail lights the letter of the artists on
  screen instead of the one from before the jump.
- **Music**: dragging a finger down the A-Z rail lights every letter it passes; the rail no
  longer slides under the finger as the list scrolls.
- **iPhone Home Screen app**: the player and tab bars sit at the bottom of the screen, above
  the home indicator, instead of where Safari's address bar would be.

## [0.1.11] - 2026-12-13

### Changed

- **The trash is a folder you can see.** It is `_Tonearm_Trash` at the top of the music
  folder (before: the hidden `.tonearm-trash`, which a Windows share does not show). The
  old folder is renamed at the first start with everything in it, and **Music > Trash** says
  where it is. MPD and Jellyfin skip it.
- **Fix N and Set aside go on past a file that fails.** They end with "1,198 of 1,200 fixed,
  2 failed" and each failure with its reason in plain words; **Retry failed** tries those
  again. Fix N is one run whatever the number of songs ticked (before: refused above 200
  files, and stopped whole on one file).
- **A running job is shown again when you come back.** Duplicates and Trash both show the
  job that runs, its progress, its end and its failures, whichever page started it.
- In **Trash**, an item that is not in the list can only be deleted; to get it back, move it
  out of the folder.
- **Tags & names never lists what is in the trash**, also when the player still knows those
  files.
- **Tags & names: a fix goes on past a file that fails.** **Fix N** and every other tag write
  end with "N of M files fixed, K failed", each failure with its reason, and **Retry failed**
  tries those files again. **Stop** works for tag writes too, between two files. An album
  whose tags changed since the list was shown is left alone instead of refusing the whole
  fix. After a restart of the server in the middle of a write, the page says how many files
  may not be done and offers them again. A retry leaves alone a file that was changed since
  the write was planned, so it never writes over newer tags.
- **Edit tags goes on without a file that left the library or changed** since the editor was
  opened: the other files are written and that one is named. An edit of thousands of tracks at
  once is no longer refused as too large.
- **Tags & names: the progress of a running change is back when you return to the page** or
  reload it, with live counts.

### Fixed

- **What is in the trash is what the page lists, also after a crash or power cut.** Each item
  in the trash describes itself on disk before its files move, and the list is checked
  against the folder at each start.
- **File work no longer stalls the server.** Moves, the write check and saves run apart from
  the requests, with a time limit, so a slow share gives a failed item with its reason and
  not "server unreachable".
- Flagging several copies at once no longer stops at one that cannot be flagged: the others
  are flagged and the page says which one was not, and why.
- MPD and Tags & names no longer list what is in the trash: the files that tell MPD to skip
  the trash folder can be read by MPD, and are repaired at start.
- A file or folder with a backslash in its name can be set aside, restored and deleted from
  the trash like any other.
- A move that ran out of time says it may still finish, and nothing else starts in the trash
  until it has ended. An album moved to another disk that fails halfway is put back whole.
- A copy is set aside only while it is still the file that was compared and the copy that is
  kept is still there.
- **The server stays reachable while tags are written.** A file is copied and edited in small
  pieces instead of being held several times in memory, which could get the server killed on
  large files (an error 503 in the browser).
- **A tag write is checked for every file type**, not only MP3: the new values, every other
  tag, the cover and the sound are compared before the new file replaces the old one. A
  read-only file and a file that changed during the write are left alone and reported.
- **A file with a tag that cannot be read in full is refused instead of losing it**: text
  that is not UTF-8 in FLAC, Ogg, Opus or M4A, a field with a name outside the standard, a
  damaged M4A tag.
- **Undo of a fix that added several MusicBrainz ids to an MP3** no longer fails with
  "rewriting it would lose other tag fields".

### Removed

- `GET /api/duplicates/aside`, `POST /api/duplicates/put-back`, `/empty` and `/stop`, and
  `POST /api/trash/ghost/restore`. Use `/api/trash`.

## [0.1.10] - 2026-12-11

### Added
- **Check this album.** On an album page, **⋯ > Check this album** lists what is wrong with
  that album alone (cover, tags, file names, duplicates), each with a button that opens the
  right page at that album. Nothing is changed by checking.
- **Duplicates: review faster.** A song unfolds in the list to compare its copies, with no
  window in the way: each copy shows its waveform, the played part is coloured, and the
  waveform is the scrub bar. **Play** on the other copy carries on from the same moment. After
  each decision the next song to compare unfolds by itself, with **Skip**. The list sorts by
  artist, album or certainty. Ticked songs are fixed in one go with **Fix N** (exact copies
  set aside, the others flagged keeping the copy chosen in each row, nothing deleted);
  **Shift+click** ticks a range and **Ctrl+click** adds a row. The selection sits in the
  header row, which stays in view, instead of floating over the list.

### Changed
- **Music › Trash** lists removed albums and set-aside songs together, newest first, with
  **Restore** for one or several (with a progress card and **Stop**), **Empty trash**, and the
  folders a cut-short removal left behind. Open it from Liked & disliked, after a set-aside in
  Duplicates, or from Settings › Library. Liked & disliked no longer has a Trash tab, and
  Duplicates no longer has a Set aside tab.
- **Removed albums and set-aside songs share one trash.** Duplicates' **Set aside** and
  "Find the rest of an album" now move copies to `.tonearm-trash/` in your music folder, like
  **Remove album from disk**. At the first start after the update, the copies set aside
  earlier move from `.tonearm-removed/` into it with their titles and dates; nothing is
  deleted. A copy that cannot move stays where it is and is tried again at each start.
  Emptying the trash also deletes the leftover numbered folders of a removal that was cut
  short.
- **Tags & names: an unfolded album reads Before | After.** What every track shares (album,
  year…) is said once, tracks are in number order, and changed values are highlighted.
- **Tags & names: a folder that mixes many albums is no longer written as one.** It says "not
  one album", and only the titles and artists of the artists you tick can be written.
- The Radios tab downloads about 40 KB less before it first shows, and every other tab a little
  less: the interface's shared code is cut into a few more, smaller pieces.
- **Covers** rows show before and after: the cover the album has now, an arrow, and the cover
  that was found. On a phone the size and source of what was found ("1200 px · Cover Art
  Archive") are no longer hidden: the text sits under the two pictures.
- **Duplicates** is laid out as tables. **To review** says, for each song, which copy is
  kept and which copies go, and unfolds to every copy's path. **Flagged** and **Set aside**
  show each copy's size and date, with tick boxes to **Unflag** or **Put back** several at
  once.

### Fixed
- **Setting a copy aside checks the real folder.** A folder link inside the music folder that
  points outside it can no longer lead a set-aside, or a put-back, out of the music folder.
- **Duplicates** no longer stays on "Updating the library…" after a set-aside or a put-back
  that the server has finished: the page now asks again by itself while a job or the first
  check runs, where it used to wait for the server to tell it.
- **A key, setting or radio station saved from the command line is no longer lost.** Storing
  a key or a setting with `tonearm setup set-secret` or `set`, or importing radio stations with
  `tonearm import-mympd`, while the server runs could be undone by the server's next save. Both now take turns on
  the file and keep each other's changes.
- **Duplicates actions are in the Activity log**: setting aside, putting back, flagging,
  unflagging and deleting for good each leave one entry with the count and the files.
- **Tags & names can write tags to files it refused before.** MP3s with text stored without a
  byte order mark (the cause of artist names shown as Chinese characters), a blank comment
  language, two tags one after the other, or a long gap before the sound are now written. A
  file that still cannot be written safely is left as it was, and the page says why in plain
  words, grouped by reason, with how many files were written. Files over 256 MiB are skipped.
- **Tags & names** flags names that are contact or promo text (an email, a telephone number, a
  web address, "download from") and suggests one from the folder and file names. Covers does not
  search for an album named that way and links to the fix.
- **A busy cover or MusicBrainz server** is asked again with longer pauses, and is said to be
  busy instead of showing the server's raw answer. "No source knows this album" shows once.
- **Duplicates > Set aside no longer ends in "request timeout".** It answers at once and runs
  on the server, with a card that shows how far it is, the file it is on and **Stop**, then
  what happened and each file that could not be moved, with the reason. A stop midway leaves
  every moved file listed under **Set aside**. **Put back** works the same way.
- **Covers knows every music file the rest of Tonearm does.** Albums of AAC, MP4, WMA,
  Musepack, DSD (.dff), TTA or .oga files were left out of Covers, and a `cover.webp` was taken
  for a missing cover.
- **Settings > Automations: "Play a playlist" lists your playlists.** It offered four sample
  names ("Morning", "Dinner"…) instead of the playlists on the server.
- **Error messages no longer end in "(preview)".** A failed update check or command said, for
  example, "cannot connect (preview)", as if nothing had really happened.
- **A message stays up for its full time.** The timer of an earlier message could hide a newer
  one early, or take away its **Undo**.
- **"1 album", "1 day ago", "1 artist is still being looked up"**: Covers, Updates and Artist
  photos no longer say "1 albums", "1 days ago" or "1 artists are".
- **Settings > Covers saves its keys all together or not at all.** When one of the three keys
  was a systemd credential, or the save failed, the keys before it were already changed. Every
  API key field (Covers, Requests, slskd) now takes up to 256 characters.
- **Covers: a "wanted" or "no cover" mark is never lost.** Two marks set at the same moment
  could be saved over each other, and one was gone after a restart.
- **The Proxmox installer always checks a downloaded release's signature.** Without minisign
  on the host, `--version` used to install after checking only the SHA-256 sum, which comes
  from the same place as the binary. It now asks you to `apt install minisign` first.

### Deprecated
- `GET /api/duplicates/aside`, `POST /api/duplicates/put-back` and `POST /api/duplicates/empty`
  still work on the songs Duplicates sent, for one release; use `/api/trash` instead.

## [0.1.9] - 2026-12-10

### Added
- **Any sound card.** Without cuemix-web, the top of Settings is one **Volume** dial with a
  mute button, driving the player's own volume. With a cuemix-web server set up, the Monitors
  and Headphones card is as before, reachable or not, and **Show headphones** (Settings,
  Playback) can hide its second box.
- **A second sound card.** Without cuemix-web, **Headphones card** (Settings, Playback, Audio
  output) plays on another card too and adds a **Headphones** dial with On to the Volume box,
  turning that card's own volume through a small unit of its own (`tonearm-mixer.socket`). An
  existing install needs `sudo tonearm-install --upgrade` once (on Proxmox, `proxmox-setup.sh
  --ctid N`), which adds it; the server's own sandbox is unchanged.
- **Edit tags** on an album page: change the album, album artist, year, genre and each track's
  number, title and artist, check the changes, and write them, with **Undo** in Changes.
- **Tags & names** spots titles such as `01 - Artist - Title` and offers to take them apart.
- Every tag write is now in **Settings > Activity log** ("Wrote tags in N files"), the bulk fix and
  the artist spelling included.
- **Likes and dislikes** for tracks and albums: a heart and a ban button on track rows, album
  pages and the full player, and a **Liked & disliked** page under Music > Artists, with a
  download of all ratings. Shuffle leaves disliked tracks out and favours liked ones and
  their artists and genres, random mode skips disliked tracks, and Requests > Discover
  follows your ratings.
- **Remove album from disk** (album page, ⋯): shows the files and size, moves the album to a
  trash inside the music folder and can tell Lidarr to stop monitoring it. Restore it any
  time; the space is freed only when you empty the trash.
- **Find the rest of an album**: an album with gaps in its track numbers, or one track whose
  tags say there is more, says so with **Find the rest** (Lidarr set up). Tonearm looks the release up once, on
  MusicBrainz and in Lidarr, and lists its tracks next to the ones you have, with **Request
  the full album**. It offers it only when the release is identified for sure; otherwise it
  offers a search in Requests. When the album arrives, Tonearm keeps the better copy of each
  track you already had (lossless first, then sample rate, bit depth and bit rate) and sets the
  other aside (Duplicates, Set aside), where you can put it back; nothing is deleted. The album's
  ⋯ menu has **Find the rest of this album…** too.

### Fixed
- **The Music page and the fixing pages show the same numbers.** The chips now read "Tags &
  names · 12 albums · 340 files", "Duplicates · 5 songs" and "7 covers to fix", counted once on
  the server: the same numbers as the headings of Tags & names, File names, Duplicates and
  Covers. The cover count no longer includes albums you marked "wanted" or "no cover", and
  Settings > Library shows the Covers page's numbers.
- **A rescan, or a change made in another window, updates an open fixing page.** Tags & names,
  File names and Duplicates read their lists again when the library changes; before, they
  kept the numbers from when the page was opened.
- **Music > Artists** is quicker to browse: the A-Z rail lights each letter as you drag over it
  (it could lag by half a second and skip letters), a letter lands on its first artist instead
  of a screen or more away, the rail always fits above the player bar, opening an artist is
  faster, and pictures for where you are heading are fetched ahead. With a mouse you can drag
  the list and it glides when you let go.
- **Tags & names** finds tags whose text came out as unrelated symbols (UTF-16 stored in the wrong
  byte order) and, when the letters can be read back, offers to write them again.
- **Tags & names** counts say "1 file" and "1 track", not "1 files" or "1 tracks".
- **Back from an album opened through Now Playing** leads to the album's artist, then to the
  artists, instead of reopening the player.

## [0.1.8] - 2026-12-09

### Added
- **Install on any Linux machine** with systemd: `install.sh` from a release downloads and
  verifies Tonearm, then asks for the music folder, the player, the audio output, the port and
  the addresses, and offers the optional connections. Running it again keeps what is
  configured; `--upgrade` only swaps the program; `--yes` runs without questions
  ([docs/INSTALL.md](docs/INSTALL.md)).
- Each release also carries `install.sh` and the installer's archive, signed like the program
  and listed in `SHA256SUMS`.
- **Settings > Library**: the music folder can be changed, with **Test** (does it exist, can
  the server read it, how many audio files).
- **Settings > Playback**: the audio output (sound card, network stream or nothing) can be
  changed when the installer set up MPD.
- **Stuck requests explain themselves**: a row says why no source was taken (how many releases
  were rejected and for what) or why a download does not move. **Why and options** offers
  **Search again**, **Pick another source** (the releases with Lidarr's rejections; a rejected
  one can still be taken after a confirmation) and **Remove and blocklist**.
- **Use a link** to provide a requested album yourself: a magnet or .torrent link, a Soulseek
  folder (with slskd), or the address of an audio file or zip (with an import folder, `[lidarr]
  import_dir`). **Find elsewhere** opens a search on Bandcamp or Qobuz.
- Optional **slskd** connection (Settings > Requests) to show what Soulseek is doing about a
  request.
- **Search all** (Music > Covers) looks for a cover for every album listed, or **Search
  selected** for the ones you ticked. It runs on the server with its progress and **Stop**, and
  carries on after a restart. **Fix all found** writes every cover found; nothing is written
  before you tap it.
- **Rename all shows its progress**: how many files of how many, the current album, and what
  was moved, skipped and failed, with **Stop**. It keeps running if you close the app. At the
  end it lists each failure with its reason, and **Changes** has one **Undo** for the whole
  rename.
- **File names**: each left-alone folder has **Fix tags**, which opens that album.

### Changed
- An existing install needs the installer's upgrade once (`sudo tonearm-install --upgrade`, or
  `proxmox-setup.sh --ctid N` on Proxmox) before the folder and output can be saved from
  Settings. An update from the app does not add the helper.
- **Each tab loads its own code.** The app starts with the tab you open and brings in the
  player, the other tabs and then the tools right after, so they open without a wait.
- The room card's level meters use less battery: they redraw 30 times a second at most, and
  stop while scrolled out of view.
- **Scrubbing from the now-playing bar** no longer needs the thin line at its top: slide
  sideways anywhere on the bar and let go to seek. A tap still does what it did. Press **Esc**,
  or slide well above the bar, to call it off.
- In the full player, the cover, the album name and **Show album** open the album's page, and
  the artist name opens the artist's. **Show album** no longer unfolds a track list inside the
  player.
- **Tags & names** has compact tables with **Albums** and **Artists** on separate tabs. Certain
  matches sit on top under **Ready to fix**, each row saying what it adds or replaces, and the
  bulk fix writes exactly those. An album unfolds in place instead of opening a window, with
  the matching releases side by side and one **Write** button.
- **File names** lists albums by artist with a search, and shows each old name right above the
  new one with what changes highlighted. A Lidarr naming mismatch is at the top, with **Apply
  to Lidarr**.
- **Rename all** no longer refuses everything when one album of a Lidarr artist cannot be
  renamed: it leaves that artist folder alone, renames the rest and lists what to fix.

### Fixed
- **Settings > Activity log** shows what your server really did, renames and requests
  included, instead of sample entries.
- Requests: a download that stalls with a warning stays under **In progress** instead of being
  reported as an import problem.
- Requests: **New from your artists** and search answer a request alike: *Already in Lidarr*
  when there was nothing new to ask for, *In your library* once the album is imported.
- Requests: album covers fetched at the same time could show under each other's album. Lidarr
  album covers now also need a paired device when pairing is on, like the other Lidarr
  requests.
- **Show album** was missing for files without an album tag.
- A yellow outline could stay on the now-playing bar or the player's close button after using
  the mouse. It now shows only when you move around with the keyboard.
- A track longer than an hour shows as 1:12:03 on album and playlist pages too, not 72:03.
- Counts say "1 track" and "1 release", not "1 tracks" or "1 releases".
- An unpaired device is told what needs pairing: requests, tag changes and duplicate changes no
  longer say "covers need a paired device".

## [0.1.7] - 2026-12-08

### Added
- **Duplicates** (Music > Artists): lists the songs you have more than once and compares the
  copies (format, size, folder, waveform, play in the room). Keep one and flag the others to
  hide them from the library. Copies with exactly the same audio can be moved together to a
  hidden folder, then put back or deleted for good, each after a confirmation. A read-only
  library is only previewed.
- **Label releases**: a label's page has **Artists** and **Releases**: its albums and EPs,
  newest first, 25 to a page, each with **Request** or *In your library*. A label found by
  search says *Label · 42 artists · 180 releases*.
- Level meters on the Settings room card: a thin stereo bar right of the Monitors and Headphones
  dials, as in CueMix 5. They follow the source patched to each output, with smooth decay and a
  peak mark (still, in coarse steps, when reduced motion is on). The server reads them from
  cuemix-web only while a page asks, sends at most about 16 updates a second and only when they
  change, and nothing goes to pages that did not ask. They are measured before the volume, so an
  off channel's meter still moves, in grey. UltraLite-mk5 layout; empty with another interface.
- **Your own cover sources** (admins): a small JSON file in a `cover-sources` folder next to
  `config.toml` adds an image source to one server: a search address and where the image is in
  the answer. Tonearm ships none and asks them last; they go through the same guarded download
  as the others. See ARCHITECTURE.md › Custom cover sources.

### Changed
- **Faster first load.** The app downloads less than half as much before it can be used (about
  300 KB of code instead of 664 KB, compressed). Covers, Tags & names, Duplicates, Requests, the
  Settings sub-pages and automations are fetched the first time you open them. Building from
  source now also needs `wasm-split-cli` (see the README).
- **Covers is one compact table.** The tall header and the Ready to fix / Needs you sections
  became a one-line bar of counts (tap one to filter) and one table, best rows first. A row
  unfolds in place to choose or search, without a pop-up; its button reads **Fix**, or
  **Replace** when the album has a cover. Tick several rows (or all) and tap **Fix selection**.
  A cover that cannot be written says why on its own row.
- **Crossfade is 2 s by default**, for new installs and wherever none was saved. **Gapless
  albums** (on by default) keeps the tracks of one album joined without a fade.
- Settings room card: On is an accent outline and tint, Off a grey outline, and a line in the
  warning colours says when the room is unreachable. The two boxes are narrower on a desktop.
- An off channel (and one fading out) is drawn grey, arc and needle included, and keeps showing
  the level its next On returns to instead of dropping to -100 dB. Dragging it sets that level.
  When cuemix-web does not report the level, Tonearm remembers the one before the fade-out.
- Settings, Activity log: compact rows (time, a coloured dot with the source, message) under
  **Today**, **Yesterday** and day headings, and smaller filters. One line per entry on a wide
  screen, two short ones on a phone. The page still shows sample entries.
- **A-Z rail**: the letters of the artists on screen light up as you scroll, and the page no
  longer shows a scrollbar.

### Fixed
- **Settings > Playback** now saves: Crossfade, ReplayGain and the gapless switch were a preview
  that changed nothing. They are kept on the server and put back on MPD after a restart of
  either, and the page shows MPD's real output.
- **Fix did nothing** on albums that got a cover since the last search ("the album already has a
  cover.jpg"), and **⋯** found nothing there although the row showed a cover. Covers found by an
  older search for albums that have a good cover now, or that come from sources Tonearm no
  longer asks, are dropped; the finder shows what was found before searching again.
- Radios, Discover: the Genre, Country and Language sheets no longer stay on *Loading…* when
  opened before the lists arrived. A directory that fails or lists nothing now says so, with
  **Try again**, and the lists are fetched together, so they arrive sooner.

## [0.1.6] - 2026-12-08

### Added
- **Third-party licences** ship with Tonearm: **Settings > About** links to them, and each
  release carries `THIRD-PARTY-LICENSES.txt`. The README gained a Legal section and credits,
  and SECURITY.md lists what your server sends to other services.
- **Tags & names** (Music > Artists): lists albums with missing or inconsistent tags, suggests
  values from MusicBrainz or from file and folder names, and writes the ones you confirm.
  Renames the library to one convention (`Album Artist/Year - Album/01 - Title`) after a
  preview; playlists, ratings, play counts and the queue follow, and every batch can be undone.
  Can set Lidarr's naming to match. A read-only library is only previewed.
- **Scrubbable seek bar** in the full player and on the line along the top of the now-playing
  bar: tap or drag to any moment (a bubble shows the time you would land on, one seek is sent
  on release), arrow keys move 5 s, Home and End jump to the start and just before the end. It
  is a proper slider for screen readers ("1:23 of 4:56"). Radio streams have no seek bar.
- **Waveform while scrubbing.** While you drag, the track's loudness grows in as thin bars,
  yellow up to your finger, so a chorus or the end of an intro can be found by eye. In the
  now-playing bar it fills the bar, behind the cover, title and buttons. The server
  reads the track (read-only) and keeps a 600-value envelope in its state folder, computed on
  first play (and ahead for the next track), one file at a time at the lowest CPU priority, with
  caps on decoded audio and time. FLAC, MP3, AAC/M4A, ALAC, Ogg Vorbis and WAV; other formats
  such as Opus keep the plain bar. New endpoint `GET /api/waveform?uri=`, limited to audio
  files under the music root.
- **Show album** in the full player lists the playing track's album under the controls, with
  that track marked (also on the album page). The **Add to playlist** and **Queue** buttons
  show their names on hover or when held.
- The **playing album and artist** are marked in the artist list, an artist's albums and search
  results, in the same yellow with a ▶ as the playing track.
- New dependency: `symphonia` (pure-Rust audio decoding, MPL-2.0, allowed per crate in
  `deny.toml`).
- **Requests, Discover**: above *In progress*, **New from your artists** (recent and coming
  releases by artists in both your library and Lidarr, with **Request**), **Add the others to
  Lidarr...** (adds your library's other artists to Lidarr unmonitored, after a confirmation;
  also in Settings, Requests), and **You might like**: artists linked to yours on
  MusicBrainz (shared band members, side projects, collaborations) and similar ones from
  ListenBrainz, each with its reason ("Shares a member with Can (Holger Czukay)") and a
  **Request** button. Both sources are on by default and can be switched off in Settings,
  Requests; each sends only the MusicBrainz ids of your artists. Album covers from Lidarr
  show as small pictures where one exists, through a server proxy limited to a few image
  hosts.
- **Requests search, projects and labels**: under the first artists found, their aliases,
  bands and duos from MusicBrainz, each with **Request**; a **Labels** section when a label's
  name matches the search (spaces and case aside: *otherpeople* finds *Other People*), and a
  label page listing the artists of its releases with **Request**. `[library]
  musicbrainz_url` points Requests at a MusicBrainz mirror.
- **You might like** also suggests label-mates (other artists of the labels your artists
  release on most: "On Other People with Nicolas Jaar") and ranks across all of it at once:
  an artist reached from several of yours, or in several ways (shared musicians, a label, a
  similar sound), comes first and says each. Collaborations of more than 25 artists are left
  out. Label searches are kept for an hour and, when MusicBrainz is busy, the last answer is
  used; otherwise the page says *Labels unavailable right now, try again*.
- The installer can stream instead of playing on a sound card: `MPD_HTTPD_PORT` in
  `deploy/proxmox.env` makes MPD send what it plays as MP3 320k over HTTP. Also new:
  `MUSIC_READONLY` (a read-only music share), `HWADDR` and `TAGS`, and `--env FILE`.
- Artist pictures: every artist gets a round picture on the artist list and a large one on
  the artist page. A photo is looked up in the background, on the server only (Lidarr's
  poster when Lidarr holds the artist, by MusicBrainz id or exact name; fanart.tv by
  MusicBrainz id when a key is set), re-encoded and cached with the album thumbnails (misses
  retried after 30 days). Otherwise the artist's newest album cover is used. Namesakes in
  Lidarr are shown side by side under Covers › Artists for you to choose.
  "Use album cover instead" and "Find photo again" fix a wrong photo. Settings > Cover sources
  has "Artist photos from the internet", on by default; off asks nothing
  (**Turn on artist photos** under Covers › Artists switches it back on).
- Covers › Albums is a compact list instead of a grid: **Ready to fix** shows the cover found
  for each album with its size and source, with **Fix** per row and **Fix all**; **Needs you**
  holds the albums with several different covers (choose side by side) or none found. The
  same artwork found at two sources is offered once. A read-only music folder is reported
  as such, once, instead of a failure per album.
- The library index keeps MusicBrainz artist ids (the saved index is rebuilt once after the
  update).

### Fixed
- Searching from a long artist list answers faster: rows off screen are no longer drawn.
- A **Requests** search for something Lidarr had not looked up before (which can take half a
  minute) no longer fails with "request timed out": Lidarr's routes now wait up to 100 s, the
  page says *Still searching: Lidarr is asking MusicBrainz...* after a few seconds, and a
  search that really times out says so in plain words and suggests trying again.
- A reverse proxy in front of Lidarr that answers 403 (HAProxy not letting Tonearm in) is now
  reported as "Address refused this server" with advice to use Lidarr's own address, instead
  of "Wrong API key". Only Lidarr's 401 means a wrong key.
- Settings pages: the Updates version list, section headings, footnotes, the activity log and the back link line up with the text in the cards.
- Station logos that are a site icon now show: a logo address that redirects (such as
  `http://` to `https://`, up to 3 times, each address checked again) is followed, and an
  ICO file (`favicon.ico`) is turned into a PNG on the server. When the logo address gives
  nothing usable, or only a tiny icon, the icon the station's homepage lists
  (`apple-touch-icon`, `icon`, `og:image`) is used. Before, such stations showed only their
  initials on a fresh install.
- The full player and the queue's Now playing showed the album's initials instead of its
  cover (the bottom bar already showed it).

### Changed
- Artist photos and covers no longer come from Deezer or iTunes, whose terms don't allow
  keeping copies. Covers come from the Cover Art Archive (and fanart.tv, Discogs, Last.fm
  with a key); artist photos from Lidarr and fanart.tv. Photos kept from Deezer by a beta are
  deleted at start and looked up again.
- Building from source needs Rust 1.89 or newer.
- Buttons that are links (such as **Open in Lidarr**) are no longer underlined.
- **Requests**, redesigned: results are grouped (Artists, Albums, Singles & EPs) and capped
  with **Show all**, artist rows open the artist page, no letter tiles, plain stage words
  (*Looking for a source*, *Downloading · 40 %*, *Waiting for Lidarr to import*), a clear
  headline with **Details**, **Open in Lidarr** and **Remove from list** on requests that need
  attention, a **Recently requested** history kept for 30 days, and the **Request albums** bar
  no longer covers the last rows.

## [0.1.5] - 2026-12-07

### Added
- **Playlists (M4)**, for real: Music > Playlists lists your MPD playlists (name, track count,
  length, last change) and each opens with its tracks, covers from your library, and streams
  (radio `.m3u`) too. Play, shuffle, play from a track, create, rename, delete (tap twice),
  reorder with the arrows, remove a track (with **Undo**), add the playlist to the queue or
  play it next. A file that has left the library stays in the list, dimmed, and is skipped
  when playing.
- **Add to playlist** from anywhere: an icon next to **+** on every track row, the album and artist
  pages, the full player (the track now playing) and the queue: a small sheet lists your
  playlists and **New playlist**. Tracks already in the playlist are skipped, and the
  message says so ("Added 9 tracks, 3 were already there").
- Changes are pushed to every open device the moment MPD reports them (`stored_playlist`),
  including edits made by another MPD client.
- Radios > Discover now searches the real radio-browser.info directory instead of a made-up
  list (it used to say "No station matches" for every real name, such as "bbc"). The search
  runs on your Tonearm server (`GET /api/radio/search`), pausing 300 ms after you type, with
  loading, error ("Try again") and empty ("No station found for ...") states. The Genre,
  Country and Language chips list the directory's most used values (`GET /api/radio/filters`),
  with a search field when a list is long. Results show a tick when the station is already a
  favourite, and the **+** opens the confirmation sheet, which now also shows the logo
  address.
- Pasting a stream or playlist address (`.m3u`, `.m3u8`, `.pls`, `.xspf`) into the search
  resolves it on the server through the outbound-address guard: the directory's station if it
  lists that address, otherwise what the stream announces (name, genre, bitrate, codec), or
  the first stream of the playlist. Needs a paired device when the admin token is on.
- The directory is reached on several radio-browser servers with failover, a 10-minute cache
  for searches and a one-day cache for the filter lists. Only the search text and the chosen
  filters are sent, with the client name `Tonearm/<version>`; nothing about what you play.
- `[radio] directory_url` (`TONEARM_RADIO_DIRECTORY_URL`): use your own radio-browser mirror.
- **Requests work against a real Lidarr** (3.x, API v1). Settings, Requests (Lidarr) takes
  Lidarr's address (applied at once, no Save button) and its API key (write-only, stored in
  `secrets.json`, never sent back or logged), has a **Test connection** that shows Lidarr's
  version or why it failed, and lets you pick the root folder, quality profile and metadata
  profile from Lidarr's own lists (the first of each by default). Music, Requests searches
  Lidarr for artists and albums, shows which are already in Lidarr or in the library, and
  requests an album (the artist is added with nothing monitored, then only that album is
  monitored and searched for) or chosen albums of an artist, with an option for future
  releases. Each request is followed from requested to downloading (with progress) to
  imported, failed ones can be searched again, and the library is rescanned once an import is
  seen. Lidarr is polled only while something is in flight. Without Lidarr set up the page
  says so and links to its settings. New `lidarr_json` fuzz target for the JSON read from
  Lidarr.
- A release the Lidarr metadata profile does not list (a single or EP under a profile such as
  Standard) no longer sticks at "Adding to Lidarr": after a short wait Tonearm adds that one
  album through Lidarr's own add-album route, monitored and searched for. If Lidarr refuses,
  the request ends with a note naming the metadata profile.
- A release the Lidarr metadata profile does not list (a single or EP under a profile such as
  Standard) no longer sticks at "Adding to Lidarr": after a short wait Tonearm adds that one
  album through Lidarr's own add-album route, monitored and searched for. If Lidarr refuses,
  the request ends with a note naming the metadata profile.
- A slow Lidarr search is no longer reported as unreachable: only a failed connection says
  "Tonearm can't reach Lidarr"; a connected Lidarr that is slow says "Lidarr took too long to
  answer. Try again; long searches can be slow." Searches and album lookups now wait up to
  45 s.
- When Lidarr cannot be reached, Test connection and every other Lidarr error say "Tonearm
  can't reach Lidarr at <address>" and suggest a firewall rule or a wrong address or port
  (Lidarr's default is 8686), apart from a refused API key or an answer that is not Lidarr.
- The Lidarr root folder you choose stands for Tonearm's music folder, so imports are found
  even when Lidarr sees the share at another path (Lidarr's `/music`, Tonearm's `/srv/music`):
  Settings shows "Lidarr's /music is Tonearm's /srv/music." in place of the old mismatch
  warning in Library settings.
- Settings, Requests says that nothing was saved from the earlier preview while no address is
  set. The Preview pill no longer shows on Requests or its settings.

### Changed
- After an install or a rollback, open pages and the installed phone app reload themselves
  onto the new version instead of keeping the old interface until they are closed.
- The queue page's **Save as playlist** is now **Add to playlist**: the same sheet, so the
  queue can go into an existing playlist or a new one.
- The "Test stream" button of the station sheet, which only pretended to test, is gone.
- The Preview pill no longer shows on Discover. The Automations "Play radio" action lists
  your favourites instead of made-up stations.
- **Settings > Updates** is compact: the installed version and whether a newer one is out come
  first, each release takes one line, a **Betas** chip sits on the list, and the automatic
  check and install settings are folded into **Update settings**. The restart warning appears
  after the first tap on **Install** or **Roll back**.
- The cover finder searches with cleaner names, so it finds more covers in a real library: an
  album title loses what only a folder or a ripper adds ("CD1", "(Disc 2)", "[FLAC 16-44]",
  "(Deluxe Edition)", "(1997)", "OST", "[Limited]", a catalog number), a soundtrack whose
  artist is "Soundtrack" is searched by its title, names whose tags were read as garbled
  Chinese-looking characters (byte-swapped UTF-16) are read back, an untagged album named
  "Artist - Album"
  after its folder is searched as that artist and album, a name with a character the tags
  could not decode ("Apr�s") still matches, and Deezer is asked a second, plain way when its
  fielded search misses (a self-titled album). "Unknown Album" is not searched for.
- **Search with different words** starts from the names the finder searched for (the cleaned
  album name, the artist taken from an "Artist - Album" folder), and **Use this cover** is
  hidden while there is nothing to pick.
- **Use all** (and every approval) writes the covers in the background with a "Writing the
  approved covers: N left" line, so hundreds of covers no longer outlast the request time
  limit; covers that could not be written are listed with the reason, and their suggestions
  stay.
- The bulk job's **Suggestions to review** are kept across restarts and updates (with their
  pictures), and the job keeps only the picture it suggests for each album, instead of every
  candidate it saw.

### Fixed
- A failed install no longer shows its steps as done: only the reason is shown. A rolled-back
  one marks the check that failed.
- Covers page: the album list now follows the counts at once. It used to keep showing an album
  after its cover was written, it was marked "No cover exists" or added to Wanted, until the
  page was reloaded (the counts were right, the grid was not). Opening a page also scrolls to
  the top again.
- Cover finder: candidate pictures stayed hidden behind the album initials once more results
  arrived; the same happened to station logos and suggestion pictures in lists that update.
- Albums from a CUE sheet (`Album.cue`, or a cue sheet inside the FLAC file) now find the
  `cover.jpg` or `folder.jpg` next to the sheet, and the cover finder writes `cover.jpg` into
  that folder; it used to count them as missing and fail with "the album folder cannot be
  found". The library index is rebuilt once after the update.
- A `cover.jpg` written by the finder is used even when the folder also has an older
  `Cover.jpg` (any other capitalisation), and every album that shares the folder (the discs of
  one release) gets it at once.
- After **Use all**, an album could turn from low-res to missing although its new
  `cover.jpg` was written: two cover checks of the same album collided while saving its
  thumbnail.
- The weekly re-check of the Wanted list takes albums off it when they got a cover some other
  way; before, enough of those blocked the re-check of the others for good.

### Removed
- The sample playlists and their "Preview" pill: Music > Playlists and the playlist page no
  longer show made-up data. (Automation rules keep their sample playlists until M9.)
- The sample data of Requests (the fake artists, "Closest matches (sample)", the sample
  progress and "Upgrades available" rows) and of the Lidarr settings form.

### Security
- serde_json updated to 1.0.157 (RUSTSEC-2026-0649, RUSTSEC-2026-0650: stack overflow on
  deeply nested untrusted JSON).

## [0.1.4] - 2026-12-07

### Added
- `scripts/dev-instance.sh`: a throwaway local instance (server, MPD and a generated sample
  library) per branch or worktree, so parallel development no longer shares one test
  container. See `docs/DEVELOPMENT.md`.
- **Automations** (M9) run for real. Add a Shelly plug by its address (with its password if
  login is on), test it and watch its live power. Rules start from a template, such as
  **Coffee → morning music**: when the coffee machine draws more than 300 W for 3 s, between
  07:30 and 12:00, if nothing is playing and at most once a day, the monitors come on at
  their last level and the "Morning" playlist plays shuffled. Triggers: power above or below,
  a plug switching on or off, a time of day, playback starting or stopping. **Test now (dry
  run)** checks a rule against the state now without doing anything. Every run and every
  skip, with its reason, is in the Activity log.

### Fixed
- The app icon and favicon are centred: the record and arm leaned to the left. The favicon
  is now the full app icon instead of a simplified variant.
- Tapping a letter on the Artists A–Z rail right after opening the page now scrolls to it.
  Before, a tap in the first moments after opening could do nothing.
- Album pages: the "No cover" label could not be tapped; a **Find cover** button on the cover
  now opens the cover finder for that album.
- Album and artist grids: every tile has the same size (a long title no longer widens its
  column).
- Phone: the tab bar and the now-playing bar stay pinned while scrolling (the page scrolls
  inside the app frame, so iOS bounce and toolbar changes no longer move them).

### Changed
- Track rows keep a single **+** (add to queue) button; the playing track is shown in bold.
- The lock screen and the now-playing bar show the album cover of a library track.
- Station logos fill their tile, without the light frame.
- Play, pause, previous and next are filled icons.

### Removed
- "Find on network" for devices and the "Fade out" step (turning the monitors off already
  fades).

## [0.1.3] - 2026-12-06

### Changed
- New look: dark neutral greys with a warm yellow accent matching the app icon (replaces the
  blue), used only for the current tab, the main button, progress and the playing state.
  Status colours stay apart from it: green connected, orange warnings, red errors. Text and
  button colours meet WCAG AA contrast.
- Leaner, Apple Music-style layout: flat lists with hairline separators and no avatar
  circles, large bold section titles, square artwork, a smaller header, 52 px rows (44 px
  touch targets kept), fewer borders and one radius scale. Album, artist and playlist
  buttons always sit in one row. The desktop rail marks the current tab with a tint.
- The bin on the Radios list is grey; the first tap turns it red, the second removes the
  station.

## [0.1.2] - 2026-12-06

### Changed
- **New icon**: the tonearm is redrawn (thin arm, square headshell at the usual offset angle,
  counterweight, grooved record) on a warm yellow ground. Every PNG is now an opaque,
  full-bleed square, so iOS and Android round the corners themselves: no more white corners
  on the home screen and the lock screen. The maskable icon keeps the glyph in the safe zone,
  and the favicon is a simplified variant for 16-32 px.

### Fixed
- **Lock screen controls**: next/previous replace the ±10 s buttons on iOS (a radio steps
  through the favourites, anything else through the queue), the lock screen shows the
  station logo or the app icon and follows the radio's song title, and a press after the
  phone was locked reconnects at once and is sent again instead of being lost. Volume and
  room power cannot be on the lock screen; the user guide says why.
- **Release key**: `deploy/minisign.pub` is an Ed25519 key. The key pinned in 0.1.1 was a
  minisign 2 SLH-DSA key, which signing and the updater refuse, so `v0.1.1` was never
  published. `scripts/check-version.sh` now refuses a non-Ed25519 key on the PR.

## [0.1.1] - 2026-12-06

The first published release: the content of 0.1.0, signed with the real release key.

### Fixed
- The release public key in `deploy/minisign.pub` is the real one. `v0.1.0` was tagged with
  the placeholder key, so it was never signed or published; use 0.1.1.

## [0.1.0] - 2026-12-06

Milestones M0 (foundation), M1 (MPD core and player), the library of M2 and the cover
finder of M7: the first release, with signed updates.

### Cover finder (M7)
- The **Covers** page is real: it lists the albums of the music folder that are missing a
  cover, have only a low-res one (under 500 px), are Wanted, or are marked "No cover exists",
  with live counts. The finder sheet searches, shows candidates as they arrive (size written,
  size at the source, source, MusicBrainz match), writes the chosen one as `cover.jpg` (asks
  before replacing, keeps the old one for **Undo**), and offers other words or a MusicBrainz
  release id, a pasted image address, an upload with a square crop (sliders, zoom), Wanted
  and No cover. The bulk job searches every missing (optionally low-res) album with progress
  over the WebSocket and writes nothing until its suggestions are approved (one by one, all,
  or only MusicBrainz matches); albums with no result become Wanted, re-checked weekly.
- Sources: MusicBrainz + Cover Art Archive (by release id, then release group), MusicBrainz
  name search, Deezer, iTunes; with a key, fanart.tv, Discogs, Last.fm (Settings › Cover
  sources, write-only). Paced per host (1 s, iTunes 3 s), one retry on 503/429, a generic
  `User-Agent` with no personal details. `[library] cover_sources = false`
  (`TONEARM_COVER_SOURCES`) turns online lookups off; `TONEARM_MUSIC_ROOT` overrides the
  music root.
- Every outbound fetch goes through one client, `net::Fetcher` (the station-logo fetcher,
  generalised): SSRF check on every hop, re-checked redirects (never https to http), body
  caps, images judged by their first bytes, per-host pacing.
- Images are decoded and re-encoded server-side (new dependency `image` 0.25 with JPEG, PNG
  and WebP only; `libc` on unix for the `O_NOFOLLOW` checks): input up to 15 MB / 50 MP /
  20 000 px a side, EXIF orientation applied, written as a JPEG of at most 1500 px and 4 MB.
  Candidates are served as thumbnails from `/api/covers/candidate/{id}`; the CSP stays
  `img-src 'self' data:`. Uploads must be JPEG, PNG or WebP by content type and first bytes,
  and are capped before decoding.
- `cover.jpg` writes: canonical folder under the music root, opened without following
  symlinks and checked again through `/proc/self/fd`, temporary file + fsync + atomic rename,
  mode 0644 regardless of the service's umask; backups in `<state>/cover-backups/`, marks in
  `<state>/covers.json`.
- The finder works through an `AlbumSource` trait (album by id, albums missing covers,
  `cover_changed` to refresh thumbnails), implemented over the M2 library index (album ids,
  folders, MusicBrainz ids and cover flags; a written cover triggers `recheck_cover`). A
  folder scan of the music root stands in when there is no library.
- Protocol (additive): `ServerMsg::CoverStatus` (sent after `Settings` and on change) and
  `ServerMsg::CoverSearch`; the types are in `tonearm_proto::covers`.

### M2: the library
- Server index of MPD's database (`library/`): read in windows of 1,000 songs on its own
  connection (`find "(modified-since '0')" window`, MPD 0.21+), retried when MPD's database
  changes mid-read; albums grouped by MusicBrainz id or by tag and folder (disc folders join
  their parent), album artist rules with "Various Artists" for compilations, merged artist
  spellings, sort names (leading "The", `ArtistSort`), stable 32-bit ids. Rebuilt on MPD's
  `database` event and on **Rescan**; a gzip snapshot in the state directory gives a fast
  start when MPD's database has not changed.
- Browser copy: artists and albums as gzip JSON keyed by a content hash at
  `GET /api/library/index/{hash}` (immutable), announced by the new `ServerMsg::Library`
  (counts, scanning, cover counts). The interface keeps it in memory (and the last hash in
  `localStorage`), so A-Z and artist/album search need no network. Album tracks
  (`/api/library/album/{id}`) and track search (`/api/library/search`) come from the server.
- New commands `LibraryPlay` (artist, album or track; in order, shuffled, or from a track),
  `LibraryQueue` (append or play next) and `LibraryRescan`; only indexed paths reach MPD, in
  one command list.
- Covers: folder image, then MPD `albumart`, then `readpicture`; decoded with limits and
  resized by the server to 96 and 360 px JPEG thumbnails in `<state>/thumbs/`, served
  same-origin at `/api/cover/{album}/{size}/{v}` (the CSP is unchanged). Each album has a
  cover flag (unchecked, ok, low-res under 500 px, missing); initials are the fallback. New
  dependency: `image` (JPEG, PNG and WebP only); `flate2` moves to the server's dependencies.
- Interface: Artists (A-Z rail), artist, album and search pages and Settings > Library read
  the real library; the Preview pill is gone from them. Playlists, requests and the cover
  finder stay sample data.
- Fake MPD: a library (`--library demo|scale|AxT`), `stats`, `update`, windowed `find`,
  binary `albumart`/`readpicture`, relative `add` positions. Integration tests cover the
  index, covers, play and queue, rebuilds, the snapshot and the 3,000-album scale; the
  browser tests run on the scale library with new budgets (library in memory on a repeat
  visit, Artists tab and search within 50 ms).

### Updater
- **Settings > Updates** is real: the installed version, scheduled checks (6 h, 12 h, daily
  or weekly; settings `update.check`, `update.interval_h`, `update.auto_install`, saved on
  the server), **Check now**, the versions list with release notes, Latest/Previous tags
  and a beta filter, and **Install** / **Roll back**, each confirmed by a second tap and
  followed by a progress sheet (download, signature, install, restart, health check). Automatic installs
  are off by default and only take the newest stable release.
- The server lists the releases of `lejeanf/tonearm` (ETag cache, rate limits reported),
  downloads the musl binary, `SHA256SUMS` and their `.minisig` files, and verifies the
  minisign signatures (key compiled in from `deploy/minisign.pub`, or
  `/etc/tonearm/minisign.pub` while that is the placeholder) and the SHA-256 sum. Downloads
  follow redirects only to GitHub's hosts. `[update] api_url` (or `TONEARM_UPDATE_API_URL`)
  points it at a mirror or a test server.
- A root helper does the install: `tonearm update-apply`, started by the new
  `tonearm-update.path` / `tonearm-update.service` when the server writes its request. It
  verifies the release again, swaps `/usr/local/bin/tonearm` atomically, keeps the previous
  binary in `/var/lib/tonearm-update/`, restarts Tonearm and rolls back by itself when
  `/api/health` does not report the new version within 60 s.
- Update commands (`UpdateCheck`, `UpdateInstall`, `UpdateRollback`) need a paired device
  when the admin token is on. New protocol message `ServerMsg::Update` (additive).
- The installers set up the helper units and the release key, including on an upgrade
  (`linux-setup.sh --binary-only`, `proxmox-setup.sh --ctid N`).
- The updater's GitHub client (`net/http.rs`: status codes, ETags, chunked bodies, download
  progress) shares the TLS configuration and `User-Agent` of the guarded `net::Fetcher`. New
  dependency: `minisign-verify` (MIT).

### Radio now playing, logos, keyboard
- Station logos: `GET /api/radio/logo/{id}` fetches the logo of a favourite through the
  outbound-address guard (no redirects, 10 s limit, 512 KB cap, PNG/JPEG/WebP/GIF checked by
  their first bytes, SVG refused), keeps it in `<state>/radio-logos/` (atomic write) and
  serves it with `nosniff` and a year-long cache keyed by `?v=`. The content security policy
  is unchanged (`img-src 'self' data:`); a logo that cannot be fetched is a 404 and the
  interface keeps the initials. New dependencies for the HTTPS fetch: `rustls` (with the
  `ring` provider), `tokio-rustls` and `webpki-roots` (the CA list is compiled in; its
  licence, CDLA-Permissive-2.0, is allowed in `deny.toml`).
- The playing favourite is bold in the list (`aria-current`), found by matching the current
  song's address against each station's streams. Tapping it does not restart it; a paused one
  resumes.
- The now-playing bar and the full player show the station's name, the stream's own title
  (MPD `Title`, e.g. "Artist - Track") or else the genre and country, and the logo. A stream
  that is not a favourite shows MPD's `Name` tag, then the address. `Track` gains an optional
  `name` (additive).
- Space (and the media play/pause key) toggles playback from anywhere instead of pressing
  the focused button.

### M1: MPD core and player
- MPD client: async, over the unix socket (TCP for development only), one idle connection
  plus a small command pool, password, reconnect with backoff, a strict protocol parser with
  many unit tests, a `cargo-fuzz` skeleton (`fuzz/`, outside the workspace) and a stand-in
  MPD (`fake_mpd` example) used by the integration and browser tests.
- Engine: mirrors MPD's status, current song, options and queue (versioned `plchanges`
  patches); a snapshot and patches go to every WebSocket client; play, pause, next,
  previous, seek, queue move/remove/clear, play from here, save as playlist and options are
  acknowledged per command; the Activity log keeps the last 1000 entries in memory and in
  the state directory; `/api/health` reports MPD (`degraded` while it is away).
- Interface: the now-playing bar, full player and Queue page use the live state with
  optimistic taps corrected by the next event; Media Session (lock screen, headset buttons);
  a thin "Reconnecting to player" strip. Library, Radios and Settings stay sample data.
- Installer: MPD with a hardened drop-in, a generated password handed over as a systemd
  credential, the music share as a Proxmox mount point (read-only for MPD) with 1:1 id
  mapping and a check of `/etc/subuid` and `/etc/subgid` that prints the lines to add, the
  sound card (`SOUND=1`), an optional hook script, and `--ctid N --configure` for an
  existing container this script created. Dry runs now say "would ..." instead of claiming
  success.
- Fuzzing: four `cargo-fuzz` targets on the MPD protocol parser (`fuzz/README.md`) with
  seeds recorded from the fake MPD and written in the shape of real replies; one minute
  per target on pull requests that touch the parser, half an hour every night, crash
  inputs uploaded. Fixed what it found: an `ACK` message from MPD is now shortened in error
  messages like every other value (a long one was printed whole), and a song's joined
  `Artist` tags stop at 1 KiB (many `Artist` lines took quadratic time).

### Room audio and settings (cuemix-web)
- Room audio: the Monitors and Headphones card in Settings is live. The server keeps one
  WebSocket to your cuemix-web server (reconnects with backoff), mirrors the levels and the
  on/off and fade state, forwards level, on/off and return-level commands with their real
  outcome, and coalesces knob drags (last value wins, about 20 writes a second at most). No
  token is needed. Without an address the card shows a "Connect cuemix-web" row; while the
  server is unreachable the controls are disabled with a status line.
- Settings store: `settings.json` in the state directory (atomic, mode 0600) and the generic
  `SetSetting` command, with the "Saved" check in the interface. First key: the cuemix-web
  address (Settings, Advanced, cuemix-web; or `[room] cuemix_url`, `TONEARM_CUEMIX_URL`,
  `CUEMIX_URL` in `deploy/proxmox.env`), applied live.
- Wire protocol (still version 1, additive): `ServerMsg::Room`, `ServerMsg::Settings`,
  `Command::RoomSet`, `RoomPower`, `RoomReturnLevel` and `SetSetting`.

### M0: foundation

### Added
- Radio favourites are real: an ordered, persisted list (`radios.json` in the state
  directory, atomic writes, schema version, stable ids), shared by every device over
  `/ws` (`ServerMsg::Radios`, `Command::RadioAdd/Move/Remove/Play`). Discover's confirm
  sheet adds to it. `RadioPlay` answers "the player is not available yet" until M1.
- One-time import of myMPD favourites (`webradio_favorites.mpack`) and of `.m3u` / `.m3u8` /
  `.pls` playlists: `POST /api/radio/import/mympd` previews (nothing saved), `POST
  /api/radio/import/commit` saves the ticked stations (admin-protected when the token is
  on, size-capped, origin-checked); a sheet in Settings → Radios; and
  `tonearm import-mympd <file> [--dry-run]` for headless installs.
- Strict station validation (http/https only, no credentials in addresses, no local-network
  hosts in any spelling) and the outbound-address guard (`radio::ssrf`) for the future
  logo proxy and stream resolver. New dependency: `rmpv` (MIT) for MessagePack.
- Cargo workspace: `tonearm` (server), `tonearm-ui` (Leptos interface built by trunk),
  `tonearm-proto` (wire types shared by both).
- CI: format, clippy (server and wasm), tests, MSRV 1.88, interface build, static musl build,
  performance budgets, shellcheck, version and private-address checks.
- Security workflow: cargo audit, cargo deny (licences, bans, sources), CodeQL, dependency
  review, gitleaks; weekly as well.
- Release pipeline: automatic tag on a version bump, build of the static musl
  binary with the interface embedded, minisign signing in a protected environment, GitHub
  release; plus a dry run that signs and verifies with an ephemeral key on every change to
  the release files.
- Server: config file and `TONEARM_*` overrides, secrets file, host allowlist and origin
  checks, header and request timeouts, connection limits, optional admin token with a
  pairing link, trusted proxies, `/api/health`, WebSocket hello, the interface embedded
  with brotli/gzip variants and a hash-based content security policy.
- Interface design preview with sample data (orange "Preview" pill): Radios (favourites,
  discover, add by pasted URL), Music (artists, albums, playlists, requests with album
  selection, missing-cover finder), Queue, full player, Settings (room, collapsible
  Advanced, library root folder, updates with automatic checks, automations editor,
  Shelly devices). Settings apply at once, without Save buttons.
- PWA: manifest, app icon, service worker (network-first pages, cache-first hashed assets,
  offline start).
- First installer for a test Proxmox VE container (`deploy/proxmox-setup.sh`,
  `deploy/linux-setup.sh`) and the hardened systemd unit (`deploy/tonearm.service`).
- Documentation: architecture, roadmap, deployment, user guide, releasing, security policy.
