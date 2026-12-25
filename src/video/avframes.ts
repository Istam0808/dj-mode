// What a recording of the picture needs that is only sums: when a frame is
// due, the bytes the app takes, the encoder's names, the app's clock. No
// browser here: tested with node.

/** A compressed picture on its way to the app. */
export interface Packet {
  /** Ms on the session's clock. */
  at: number;
  /** It can be shown without those before it. */
  key: boolean;
  /** Not a picture but how to read them (avcC). */
  config: boolean;
  data: Uint8Array;
}

const HEAD = 13;

/** Records one after another, little endian: length (u32), flags (u8: 1 a key
 * frame, 2 a configuration), time (f64, ms), and the bytes. The app reads them
 * in src-tauri/src/avout.rs. */
export function pack(list: Packet[]): Uint8Array {
  const out = new Uint8Array(list.reduce((n, p) => n + HEAD + p.data.length, 0));
  const view = new DataView(out.buffer);
  let at = 0;
  for (const p of list) {
    view.setUint32(at, p.data.length, true);
    view.setUint8(at + 4, (p.key ? 1 : 0) | (p.config ? 2 : 0));
    view.setFloat64(at + 5, p.at, true);
    out.set(p.data, at + HEAD);
    at += HEAD + p.data.length;
  }
  return out;
}

/** Picks `fps` frames a second out of the screen's 60, 90 or 120: evenly, and
 * no fewer or more of them over hours. */
export class Pacer {
  private step: number;
  /** When the next one is due, ms. */
  private next: number | null = null;

  constructor(fps: number) {
    this.step = 1000 / fps;
  }

  due(now: number): boolean {
    // The screen's frame nearest to the time is taken, not the one after it: a
    // clock rounded to whole ms would lose every other one.
    if (this.next !== null && now < this.next - this.step / 4) return false;
    // After a gap it goes on from here; there is nothing to catch up with.
    const late = this.next === null || now - this.next > this.step;
    this.next = (late ? now : this.next!) + this.step;
    return true;
  }
}

/** Names of H.264 to ask the encoder for, the best known first: main, baseline
 * and high profile, of a level that holds 30 frames a second of this height. */
export function codecs(height: number): string[] {
  const level = height > 720 ? "28" : "1f";
  return ["4d00", "4200", "6400"].map((profile) => `avc1.${profile}${level}`);
}

/** What to add to this window's clock to get the app's. The answer that came
 * back fastest tells it best. */
export function clockOffset(pings: { sent: number; got: number; server: number }[]): number {
  let best = pings[0];
  for (const p of pings) if (p.got - p.sent < best.got - best.sent) best = p;
  return best ? best.server - (best.sent + best.got) / 2 : 0;
}
