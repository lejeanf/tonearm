import AxeBuilder from "@axe-core/playwright";
import { expect, test, type Page } from "@playwright/test";
import { launchFakeRadioBrowser } from "./fake-radio-browser.mjs";
import { startServer } from "./start-server.mjs";

export type Server = Awaited<ReturnType<typeof startServer>>;
type Options = NonNullable<Parameters<typeof startServer>[0]>;

const NEEDS = {
  server: ["hasServer", "needs the Tonearm server (TONEARM_BIN)"],
  player: ["hasPlayer", "needs the Tonearm server and the fake MPD (TONEARM_BIN, TONEARM_FAKE_MPD)"],
} as const;

export function useServer(
  options: Options | (() => Promise<Options>) = {},
  { needs }: { needs?: keyof typeof NEEDS } = {},
): Server {
  const server = {} as Server;
  test.beforeAll(async () => {
    Object.assign(server, await startServer(typeof options === "function" ? await options() : options));
  });
  test.afterAll(async () => {
    await server.stop?.();
  });
  if (needs) {
    const [has, why] = NEEDS[needs];
    test.beforeEach(() => {
      test.skip(!server[has], why);
    });
  }
  return server;
}

export const SAMPLE = {
  music: ["Sample Artist/Sample Album/01 Track.flac"],
  env: { TONEARM_COVER_SOURCES: "false" },
};

export function useDirectoryServer(): Server {
  let directory: Awaited<ReturnType<typeof launchFakeRadioBrowser>> | undefined;
  const server = useServer(async () => {
    directory = process.env.TONEARM_BIN ? await launchFakeRadioBrowser() : undefined;
    const env = { ...SAMPLE.env, ...(directory ? { TONEARM_RADIO_DIRECTORY_URL: directory.url } : {}) };
    return { ...SAMPLE, env };
  });
  test.afterAll(async () => {
    await directory?.stop();
  });
  return server;
}

export const ready = (page: Page) =>
  page.waitForFunction(() => performance.getEntriesByName("ta:interactive").length > 0);

export async function gotoReady(page: Page, url: string) {
  await page.goto(url);
  await ready(page);
}

export const logged = (page: Page, text: string) =>
  page.getByRole("main").getByRole("listitem").filter({ hasText: text }).first();

export const libraryIn = (page: Page) =>
  page.waitForFunction(() => performance.getEntriesByName("ta:library").length > 0, null, { timeout: 30_000 });

export async function expectNoSeriousAxe(page: Page) {
  const results = await new AxeBuilder({ page }).analyze();
  const bad = results.violations.filter((v) => v.impact === "serious" || v.impact === "critical");
  expect(bad, JSON.stringify(bad.map((v) => [v.id, v.nodes.map((n) => n.target)]), null, 1)).toEqual([]);
}

export function collectProblems(page: Page): string[] {
  const problems: string[] = [];
  page.on("console", (m) => m.type() === "error" && problems.push(m.text()));
  page.on("pageerror", (e) => problems.push(e.message));
  return problems;
}

type MP = string | number | MP[] | { [k: string]: MP };

function mp(v: MP, out: number[] = []): number[] {
  if (typeof v === "number") {
    if (v < 128) out.push(v);
    else out.push(0xcd, v >> 8, v & 255);
  } else if (typeof v === "string") {
    const b = [...new TextEncoder().encode(v)];
    if (b.length < 32) out.push(0xa0 | b.length);
    else out.push(0xda, b.length >> 8, b.length & 255);
    out.push(...b);
  } else if (Array.isArray(v)) {
    out.push(0x90 | v.length);
    v.forEach((x) => mp(x, out));
  } else {
    const e = Object.entries(v);
    out.push(0x80 | e.length);
    e.forEach(([k, x]) => (mp(k, out), mp(x, out)));
  }
  return out;
}

export function mympdFile(): Buffer {
  const entry = (name: string, uri: string, extra: Record<string, MP> = {}): MP => ({
    Name: name,
    Image: "https://pics.example.org/db/x.webp",
    Homepage: "",
    Country: "France",
    Region: "",
    Description: "",
    Added: 1700000000 % 65536,
    Genres: ["Jazz"],
    Languages: ["French"],
    Streams: [{ Uri: uri, Codec: "AAC", Bitrate: 192 }],
    ...extra,
  });
  return Buffer.from(
    mp([
      entry("Import Alpha", "http://stream.example.com/import-alpha.aac"),
      entry("Import Bravo", "https://stream.example.com/import-bravo"),
      entry("Import Local", "http://nas/stream"),
    ]),
  );
}

export async function setFavourites(url: string, names: string[]): Promise<void> {
  const ws = new WebSocket(url.replace(/^http/, "ws") + "/ws");
  let list: { id: number }[] | null = null;
  const waiting = new Map<number, () => void>();
  let nextId = 1;
  ws.onmessage = (ev) => {
    const m = JSON.parse(String(ev.data));
    if (m.type === "radios") list = m.stations;
    if (m.type === "ack") {
      const done = waiting.get(Number(m.id));
      if (typeof done === "function") done();
    }
  };
  await new Promise<void>((res, rej) => ((ws.onopen = () => res()), (ws.onerror = () => rej(new Error("ws")))));
  for (let i = 0; i < 100 && list === null; i++) await new Promise((r) => setTimeout(r, 50));
  const send = (cmd: object) =>
    new Promise<void>((res) => {
      const id = nextId++;
      waiting.set(id, res);
      ws.send(JSON.stringify({ type: "command", id, cmd }));
    });
  for (const s of list ?? []) await send({ cmd: "radio_remove", id: s.id });
  for (const n of names)
    await send({ cmd: "radio_add", station: { name: n, streams: [`https://stream.example.com/e2e-${n.replace(/\W+/g, "-")}`] } });
  ws.close();
}

export async function freshMpd(server: Server): Promise<void> {
  await server.stopMpd();
  await server.startMpd();
}

export async function playerNow(url: string): Promise<{ state: string; id: number | null }> {
  const ws = new WebSocket(url.replace(/^http/, "ws") + "/ws");
  const snap = await new Promise<any>((res, rej) => {
    ws.onmessage = (ev) => {
      const m = JSON.parse(String(ev.data));
      if (m.type === "snapshot") res(m);
    };
    ws.onerror = () => rej(new Error("ws"));
  });
  ws.close();
  return { state: snap.player.state, id: snap.player.current?.id ?? null };
}

export async function pushedTrashJob(page: Page, status: () => object): Promise<() => void> {
  let push = () => {};
  await page.routeWebSocket(/\/ws$/, (socket) => {
    const server = socket.connectToServer();
    push = () => socket.send(JSON.stringify({ type: "job", of: "trash", status: status() }));
    server.onMessage((m) => {
      const message = JSON.parse(String(m));
      if (message.type === "job" && message.of === "trash") push();
      else socket.send(m);
    });
  });
  return () => push();
}
