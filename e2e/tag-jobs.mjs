export function flac(size = 64) {
  return Buffer.concat([
    Buffer.from("fLaC"),
    Buffer.from([0x80, 0, 0, 34, 0x10, 0, 0x10, 0, 0, 0, 0, 0, 0, 0, 0x01, 0xf4, 0x00, 0xf0, 0, 0, 0, 0]),
    Buffer.alloc(16),
    Buffer.from([0xff, 0xf8, 0xc4, 0x08]),
    Buffer.alloc(size),
  ]);
}

const two = (n) => String(n).padStart(2, "0");

export const trackFile = (album, track) => `Adem/Set ${two(album)}/${two(track)}.flac`;

export function titlesAudio(albums, tracks, size) {
  const bytes = flac(size);
  const audio = {};
  for (let a = 1; a <= albums; a++) {
    for (let t = 1; t <= tracks; t++) audio[trackFile(a, t)] = bytes;
  }
  return audio;
}

export async function doneOf(card) {
  const text = (await card.textContent()) ?? "";
  const m = /([\d,]+) of ([\d,]+) (?:tracks|files)/.exec(text);
  return m ? Number(m[1].replaceAll(",", "")) : -1;
}
