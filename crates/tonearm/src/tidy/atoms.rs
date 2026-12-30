use std::fs::File;
use std::io::{Result, Seek as _, SeekFrom, Write as _};
use std::ops::Range;

use super::sound::{self, read_at};
use super::tags::Field;

const LARGEST_MOOV: u64 = 64 << 20;

#[derive(Debug, Clone)]
struct Atom {
    id: [u8; 4],
    whole: Range<usize>,
    head: usize,
}

impl Atom {
    fn body(&self) -> Range<usize> {
        self.whole.start + self.head..self.whole.end
    }
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(*b.get(at..at + 4)?.first_chunk()?))
}

fn children(b: &[u8], within: Range<usize>) -> (Vec<Atom>, usize) {
    let mut out = Vec::new();
    let mut at = within.start;
    while at + 8 <= within.end {
        let (Some(size), Some(id)) = (u32_at(b, at), b[at + 4..].first_chunk()) else {
            break;
        };
        let wide = b.get(at + 8..at + 16).and_then(|w| w.first_chunk());
        let (head, len) = match (size, wide) {
            (1, Some(wide)) => (
                16,
                usize::try_from(u64::from_be_bytes(*wide)).unwrap_or(usize::MAX),
            ),
            _ => (8, size as usize),
        };
        if len < head || len > within.end - at {
            break;
        }
        out.push(Atom {
            id: *id,
            whole: at..at + len,
            head,
        });
        at += len;
    }
    (out, at)
}

fn atom(id: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let size = u32::try_from(body.len() + 8).unwrap_or(u32::MAX);
    [&size.to_be_bytes(), &id[..], body].concat()
}

struct List {
    holders: Vec<usize>,
    items: Vec<Atom>,
    tail: Range<usize>,
    room: Option<Atom>,
}

fn list(moov: &[u8]) -> Option<List> {
    let named = |within: Range<usize>, id: &[u8; 4]| {
        children(moov, within)
            .0
            .into_iter()
            .find(|a| &a.id == id && a.head == 8)
    };
    let udta = named(8..moov.len(), b"udta")?;
    let meta = named(udta.body(), b"meta")?;
    let inside = meta.body();
    let versioned = !matches!(
        moov.get(inside.start + 4..inside.start + 8)?,
        b"hdlr" | b"ilst"
    );
    let inside = inside.start + if versioned { 4 } else { 0 }..inside.end;
    let (all, _) = children(moov, inside);
    let at = all.iter().position(|a| &a.id == b"ilst" && a.head == 8)?;
    let ilst = all[at].clone();
    let (items, end) = children(moov, ilst.body());
    Some(List {
        holders: vec![0, udta.whole.start, meta.whole.start, ilst.whole.start],
        items,
        tail: end..ilst.whole.end,
        room: all
            .get(at + 1)
            .filter(|a| &a.id == b"free" && a.head == 8)
            .cloned(),
    })
}

fn is_edited(moov: &[u8], item: &Atom, fields: &[Field]) -> bool {
    if &item.id != b"----" {
        return fields.iter().any(|f| f.atoms().contains(&&item.id[..]));
    }
    let parts = children(moov, item.body()).0;
    let name = parts
        .iter()
        .find(|p| &p.id == b"name")
        .and_then(|p| moov.get(p.body())?.get(4..));
    name.is_some_and(|name| {
        fields.iter().any(|f| {
            let ours: &[u8] = match f {
                Field::MbTrack => b"MusicBrainz Track Id",
                Field::MbAlbum => b"MusicBrainz Album Id",
                Field::MbArtist => b"MusicBrainz Album Artist Id",
                _ => return false,
            };
            name.eq_ignore_ascii_case(ours)
        })
    })
}

pub struct Tags {
    at: u64,
    moov: Vec<u8>,
    fragments: bool,
    list: List,
}

pub fn tags(f: &mut File) -> Result<Option<Tags>> {
    let end = f.metadata()?.len();
    let (mut at, mut found, mut fragments, mut sound) = (0, None, false, false);
    let mut h = [0; 16];
    while at + 8 <= end && read_at(f, at, &mut h)? >= 8 {
        let size = u64::from(u32::from_be_bytes([h[0], h[1], h[2], h[3]]));
        let len = match size {
            0 => end - at,
            1 => u64::from_be_bytes(*h[8..].first_chunk().unwrap_or(&[0; 8])),
            n => n,
        };
        if len < 8 {
            break;
        }
        match &h[4..8] {
            b"moov" if found.is_some() || size < 8 || len > end - at || len > LARGEST_MOOV => {
                return Ok(None);
            }
            b"moov" => found = Some((at, len)),
            b"moof" => fragments = true,
            b"mdat" => sound = true,
            _ => {}
        }
        at = at.saturating_add(len);
    }
    let Some((at, len)) = found.filter(|_| sound) else {
        return Ok(None);
    };
    let mut moov = vec![0; len as usize];
    read_at(f, at, &mut moov)?;
    Ok(list(&moov).map(|list| Tags {
        at,
        moov,
        fragments,
        list,
    }))
}

fn small(items: &[u8]) -> Vec<u8> {
    let handler = [&[0; 8][..], b"mdirappl", &[0; 9]].concat();
    let meta = [
        vec![0; 4],
        atom(b"hdlr", &handler),
        atom(b"ilst", items),
        atom(b"free", &[0; 1024]),
    ]
    .concat();
    let moov = atom(b"moov", &atom(b"udta", &atom(b"meta", &meta)));
    [
        atom(b"ftyp", b"M4A \0\0\0\0M4A mp42isom"),
        moov,
        atom(b"mdat", &[0; 8]),
    ]
    .concat()
}

fn moved(moov: &mut [u8], from: u64, by: i64) -> Option<()> {
    for at in tables(moov) {
        let wide = &moov[at.whole.start + 4..at.whole.start + 8] == b"co64";
        let entries = at.body().start + 8..at.body().end;
        if wide {
            for e in moov[entries].as_chunks_mut::<8>().0 {
                let was = u64::from_be_bytes(*e);
                if was >= from {
                    *e = was.checked_add_signed(by)?.to_be_bytes();
                }
            }
        } else {
            for e in moov[entries].as_chunks_mut::<4>().0 {
                let was = u64::from(u32::from_be_bytes(*e));
                if was >= from {
                    let now = was.checked_add_signed(by)?;
                    *e = u32::try_from(now).ok()?.to_be_bytes();
                }
            }
        }
    }
    Some(())
}

fn tables(moov: &[u8]) -> Vec<Atom> {
    let mut within = children(moov, 8..moov.len()).0;
    for id in [b"trak", b"mdia", b"minf", b"stbl"] {
        within = within
            .into_iter()
            .filter(|a| &a.id == id)
            .flat_map(|a| children(moov, a.body()).0)
            .collect();
    }
    within
        .into_iter()
        .filter(|a| matches!(&a.id, b"stco" | b"co64") && a.body().len() >= 8)
        .collect()
}

impl Tags {
    fn end(&self) -> u64 {
        self.at + self.moov.len() as u64
    }

    pub fn edited(&self, fields: &[Field], readable: impl Fn(&[u8]) -> bool) -> Vec<u8> {
        let items: Vec<&[u8]> = self
            .list
            .items
            .iter()
            .filter(|i| is_edited(&self.moov, i, fields))
            .map(|i| &self.moov[i.whole.clone()])
            .filter(|i| readable(&small(i)))
            .collect();
        small(&items.concat())
    }

    pub fn joined(&self, written: &[u8], fields: &[Field]) -> Option<Vec<u8>> {
        let (all, _) = children(written, 0..written.len());
        let new = &written[all.iter().find(|a| &a.id == b"moov")?.whole.clone()];
        let mut new_items: Vec<u8> = list(new)
            .map(|l| l.items)
            .unwrap_or_default()
            .iter()
            .filter(|i| is_edited(new, i, fields))
            .flat_map(|i| &new[i.whole.clone()])
            .copied()
            .collect();
        let old = &self.list;
        let mut body = Vec::new();
        for item in &old.items {
            if is_edited(&self.moov, item, fields) {
                body.append(&mut new_items);
            } else {
                body.extend(&self.moov[item.whole.clone()]);
            }
        }
        body.append(&mut new_items);
        body.extend(&self.moov[old.tail.clone()]);
        let ilst = *old.holders.last()?;
        let was = old.tail.end - ilst - 8;
        let mut room = old.room.as_ref().map_or(0, |r| r.whole.len());
        let after = old.tail.end + room;
        let left = (was + room).checked_sub(body.len()).unwrap_or(1);
        if left == 0 || left >= 8 {
            room = left;
        }
        let mut moov = self.moov[..ilst].to_vec();
        moov.extend(atom(b"ilst", &body));
        if room > 0 {
            moov.extend(atom(b"free", &vec![0; room - 8]));
        }
        moov.extend(&self.moov[after..]);
        let by = moov.len() as i64 - self.moov.len() as i64;
        for at in &old.holders[..old.holders.len() - 1] {
            let size = i64::from(u32_at(&moov, *at)?) + by;
            moov[*at..at + 4].copy_from_slice(&u32::try_from(size).ok()?.to_be_bytes());
        }
        if by != 0 {
            if self.fragments {
                return None;
            }
            moved(&mut moov, self.end(), by)?;
        }
        Some(moov)
    }

    pub fn copied(&self, from: &mut File, to: &mut File, moov: &[u8]) -> Result<()> {
        from.seek(SeekFrom::Start(0))?;
        crate::fsutil::copy_paced(from, Some(self.at), to)?;
        to.write_all(moov)?;
        from.seek(SeekFrom::Start(self.end()))?;
        crate::fsutil::copy_paced(from, None, to)?;
        Ok(())
    }

    fn others(&self, fields: &[Field]) -> Vec<&[u8]> {
        self.list
            .items
            .iter()
            .filter(|i| !is_edited(&self.moov, i, fields))
            .map(|i| &self.moov[i.whole.clone()])
            .chain([&self.moov[self.list.tail.clone()]])
            .collect()
    }

    fn around(&self) -> Option<(Vec<u8>, Vec<u8>)> {
        let mut moov = self.moov.clone();
        moved(&mut moov, self.end(), -i64::try_from(self.end()).ok()?)?;
        for at in &self.list.holders {
            moov[*at..at + 4].fill(0);
        }
        let ilst = *self.list.holders.last()?;
        let after = self
            .list
            .room
            .as_ref()
            .map_or(self.list.tail.end, |r| r.whole.end);
        Some((moov[..ilst].to_vec(), moov[after..].to_vec()))
    }
}

pub fn others_kept(
    (a, before): (&mut File, &Tags),
    (b, after): (&mut File, &Tags),
    fields: &[Field],
) -> Result<bool> {
    let (x, y) = (before.end(), after.end());
    let ends = (a.metadata()?.len(), b.metadata()?.len());
    Ok(before.others(fields) == after.others(fields)
        && before.around().is_some()
        && before.around() == after.around()
        && before.at == after.at
        && sound::equal(a, 0..before.at, b, 0..after.at)?
        && sound::equal(a, x..ends.0, b, y..ends.1)?)
}
