import { expect, type Page } from "@playwright/test";
import { png } from "./png";

const ARTIST = "Blue Atlas 1";
const ALBUM = "Orchestra Distant 1";

export const CHANGEABLE = [`${ARTIST}/${ALBUM}/01 Blue Fields 1.flac`];

type Status = { hash: string; covers: { unchecked: number } };

async function serverStatus(url: string): Promise<Status> {
  const ws = new WebSocket(url.replace(/^http/, "ws") + "/ws");
  try {
    return await new Promise<Status>((resolve, reject) => {
      ws.onmessage = (ev) => {
        const m = JSON.parse(String(ev.data));
        if (m.type === "library") resolve(m);
      };
      ws.onerror = () => reject(new Error("ws"));
    });
  } finally {
    ws.close();
  }
}

export const catalogs = (page: Page) => page.evaluate(() => performance.getEntriesByName("ta:library").length);

export async function catalogFinal(page: Page, url: string) {
  await expect
    .poll(
      async () => {
        const server = await serverStatus(url);
        if (!server.hash || server.covers.unchecked > 0) return `server: ${server.covers.unchecked} covers unchecked`;
        const seen = await page.evaluate(() => ({
          fetched: performance.getEntriesByType("resource").map((e) => e.name).filter((n) => n.includes("/api/library/index/")),
          drawn: performance.getEntriesByName("ta:library").length,
        }));
        const current = seen.drawn === seen.fetched.length && seen.fetched.at(-1)?.endsWith(server.hash);
        return current ? "final" : `page: ${seen.drawn} of ${seen.fetched.length} catalogs drawn`;
      },
      { timeout: 60_000, message: "the server published for the last time and the page drew it" },
    )
    .toBe("final");
  return catalogs(page);
}

async function ok<T>(response: Response): Promise<T> {
  if (!response.ok) throw new Error(`${response.url}: ${response.status} ${await response.text()}`);
  return response.json() as Promise<T>;
}

export async function changeLibrary(url: string) {
  const overview = await ok<{ albums: { id: string; artist: string; title: string }[] }>(await fetch(`${url}/api/covers`));
  const album = overview.albums.find((a) => a.artist === ARTIST && a.title === ALBUM);
  if (!album) throw new Error(`no album ${ARTIST} - ${ALBUM} without a cover`);
  const at = `${url}/api/covers/album/${album.id}`;
  const candidate = await ok<{ id: string }>(
    await fetch(`${at}/upload`, { method: "POST", headers: { "Content-Type": "image/png", Origin: url }, body: png(600, 600) }),
  );
  await ok(
    await fetch(`${at}/save`, {
      method: "POST",
      headers: { "Content-Type": "application/json", Origin: url },
      body: JSON.stringify({ candidate: candidate.id, replace: false }),
    }),
  );
}

export async function newCatalog(page: Page, since: number) {
  await expect.poll(() => catalogs(page), { timeout: 30_000, message: "the page drew the changed library" }).toBeGreaterThan(since);
}
