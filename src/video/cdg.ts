// CD+G karaoke graphics (the .cdg file next to an .mp3): 300 packets of
// 24 bytes a second draw a 300×216 picture in 16 colours, tile by tile.

export const CDG_W = 300;
export const CDG_H = 216;
export const PACKETS_PER_SEC = 300;
const PACKET = 24;
const TILE_W = 6;
const TILE_H = 12;

const MEMORY_PRESET = 1;
const BORDER_PRESET = 2;
const TILE_NORMAL = 6;
const SCROLL_PRESET = 20;
const SCROLL_COPY = 24;
const LOAD_LOW = 30;
const LOAD_HIGH = 31;
const TILE_XOR = 38;

export class CdgPlayer {
  private data: Uint8Array;
  /** Colour index per pixel. */
  private screen = new Uint8Array(CDG_W * CDG_H);
  /** RGBA per colour index. */
  private palette = new Uint32Array(16);
  private done = 0;
  /** Something changed since the last `draw`. */
  dirty = true;
  /** Packets in the file. */
  readonly packets: number;

  constructor(bytes: Uint8Array) {
    this.data = bytes;
    this.packets = Math.floor(bytes.length / PACKET);
    this.reset();
  }

  private reset() {
    this.screen.fill(0);
    this.palette.fill(0xff000000);
    this.done = 0;
    this.dirty = true;
  }

  /** Bring the picture to `secs` into the track. */
  seek(secs: number) {
    const n = Math.max(0, Math.min(this.packets, Math.floor(secs * PACKETS_PER_SEC)));
    if (n < this.done) this.reset();
    while (this.done < n) this.packet(this.done++);
  }

  /** Colour index at a pixel (for tests). */
  pixel(x: number, y: number): number {
    return this.screen[y * CDG_W + x];
  }

  /** RGB of a colour index (for tests). */
  color(i: number): [number, number, number] {
    const c = this.palette[i];
    return [c & 0xff, (c >> 8) & 0xff, (c >> 16) & 0xff];
  }

  /** The picture into `img` (CDG_W × CDG_H). */
  draw(img: ImageData) {
    const out = new Uint32Array(img.data.buffer);
    for (let i = 0; i < this.screen.length; i++) out[i] = this.palette[this.screen[i]];
    this.dirty = false;
  }

  private packet(i: number) {
    const o = i * PACKET;
    const d = this.data;
    if ((d[o] & 0x3f) !== 9) return;
    const at = o + 4;
    const b = (k: number) => d[at + k] & 0x3f;
    switch (d[o + 1] & 0x3f) {
      case MEMORY_PRESET:
        this.screen.fill(b(0) & 0x0f);
        break;
      case BORDER_PRESET: {
        const c = b(0) & 0x0f;
        for (let y = 0; y < CDG_H; y++) {
          for (let x = 0; x < CDG_W; x++) {
            if (y < TILE_H || y >= CDG_H - TILE_H || x < TILE_W || x >= CDG_W - TILE_W) this.screen[y * CDG_W + x] = c;
          }
        }
        break;
      }
      case TILE_NORMAL:
      case TILE_XOR: {
        const xor = (d[o + 1] & 0x3f) === TILE_XOR;
        const c0 = b(0) & 0x0f;
        const c1 = b(1) & 0x0f;
        const row = b(2) & 0x1f;
        const col = b(3) & 0x3f;
        const x0 = col * TILE_W;
        const y0 = row * TILE_H;
        if (x0 + TILE_W > CDG_W || y0 + TILE_H > CDG_H) break;
        for (let y = 0; y < TILE_H; y++) {
          const bits = b(4 + y);
          for (let x = 0; x < TILE_W; x++) {
            const c = bits & (0x20 >> x) ? c1 : c0;
            const p = (y0 + y) * CDG_W + x0 + x;
            this.screen[p] = xor ? this.screen[p] ^ c : c;
          }
        }
        break;
      }
      case SCROLL_PRESET:
      case SCROLL_COPY:
        this.scroll(b(0) & 0x0f, (b(1) & 0x30) >> 4, (b(2) & 0x30) >> 4, (d[o + 1] & 0x3f) === SCROLL_COPY);
        break;
      case LOAD_LOW:
      case LOAD_HIGH: {
        const base = (d[o + 1] & 0x3f) === LOAD_LOW ? 0 : 8;
        for (let k = 0; k < 8; k++) {
          const hi = b(k * 2);
          const lo = b(k * 2 + 1);
          const r = ((hi & 0x3c) >> 2) * 17;
          const g = (((hi & 0x03) << 2) | ((lo & 0x30) >> 4)) * 17;
          const bl = (lo & 0x0f) * 17;
          this.palette[base + k] = (0xff << 24) | (bl << 16) | (g << 8) | r;
        }
        break;
      }
      default:
        return;
    }
    this.dirty = true;
  }

  /** Move the picture a tile: h 1 right, 2 left; v 1 down, 2 up. */
  private scroll(color: number, h: number, v: number, copy: boolean) {
    const dx = h === 1 ? TILE_W : h === 2 ? -TILE_W : 0;
    const dy = v === 1 ? TILE_H : v === 2 ? -TILE_H : 0;
    if (!dx && !dy) return;
    const old = this.screen.slice();
    for (let y = 0; y < CDG_H; y++) {
      for (let x = 0; x < CDG_W; x++) {
        let sx = x - dx;
        let sy = y - dy;
        const inside = sx >= 0 && sx < CDG_W && sy >= 0 && sy < CDG_H;
        if (!inside && copy) {
          sx = (sx + CDG_W) % CDG_W;
          sy = (sy + CDG_H) % CDG_H;
        }
        this.screen[y * CDG_W + x] = inside || copy ? old[sy * CDG_W + sx] : color;
      }
    }
  }
}
