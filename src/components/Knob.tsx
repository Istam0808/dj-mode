import { dragHandlers } from "../lib/hooks";

interface Props {
  value: number;
  min: number;
  max: number;
  /** Double-click resets to this. */
  defaultValue: number;
  onChange(v: number): void;
  label: string;
  color?: string;
  size?: number;
  /** Arc grows from the centre (EQ, filter) instead of from the minimum. */
  bipolar?: boolean;
  title?: string;
}

const START = -135;
const SWEEP = 270;

function polar(cx: number, cy: number, r: number, deg: number) {
  const a = ((deg - 90) * Math.PI) / 180;
  return [cx + r * Math.cos(a), cy + r * Math.sin(a)];
}

function arc(cx: number, cy: number, r: number, a0: number, a1: number) {
  const [x0, y0] = polar(cx, cy, r, a0);
  const [x1, y1] = polar(cx, cy, r, a1);
  const large = Math.abs(a1 - a0) > 180 ? 1 : 0;
  const sweep = a1 > a0 ? 1 : 0;
  return `M ${x0} ${y0} A ${r} ${r} 0 ${large} ${sweep} ${x1} ${y1}`;
}

export function Knob({ value, min, max, defaultValue, onChange, label, color = "var(--text)", size = 38, bipolar, title }: Props) {
  const t = (value - min) / (max - min);
  const angle = START + t * SWEEP;
  const from = bipolar ? START + ((defaultValue - min) / (max - min)) * SWEEP : START;
  const r = size / 2 - 3;
  const c = size / 2;
  const [px, py] = polar(c, c, r - 5, angle);
  const atDefault = Math.abs(value - defaultValue) < (max - min) * 0.004;

  const clamp = (v: number) => Math.max(min, Math.min(max, v));
  const handlers = dragHandlers((_dx, dy, e) => {
    const fine = e.shiftKey ? 4 : 1;
    let v = clamp(value - (dy / 160 / fine) * (max - min));
    // Gentle detent at the default position.
    if (Math.abs(v - defaultValue) < (max - min) * 0.015) v = defaultValue;
    value = v;
    onChange(v);
  });

  return (
    <div className="knob" title={title ?? label}>
      <svg
        width={size}
        height={size}
        {...handlers}
        onDoubleClick={() => onChange(defaultValue)}
        onWheel={(e) => onChange(clamp(value - Math.sign(e.deltaY) * (max - min) * 0.02))}
      >
        <circle cx={c} cy={c} r={r} className="knob-body" />
        <path d={arc(c, c, r, START, START + SWEEP)} className="knob-track" />
        {!atDefault && <path d={arc(c, c, r, Math.min(from, angle), Math.max(from, angle))} style={{ stroke: color }} className="knob-value" />}
        <line x1={c} y1={c} x2={px} y2={py} className="knob-pointer" />
      </svg>
      <span className="knob-label">{label}</span>
    </div>
  );
}
