import { useRef } from "react";
import { dragHandlers } from "../lib/hooks";

interface Props {
  value: number;
  min?: number;
  max?: number;
  defaultValue: number;
  onChange(v: number): void;
  orientation?: "vertical" | "horizontal";
  /** Vertical faders: top of the track is `max` unless inverted. */
  inverted?: boolean;
  className?: string;
  color?: string;
  title?: string;
  /** Centre tick, e.g. for pitch and crossfader. */
  centerMark?: boolean;
}

export function Fader({
  value,
  min = 0,
  max = 1,
  defaultValue,
  onChange,
  orientation = "vertical",
  inverted = false,
  className = "",
  color,
  title,
  centerMark,
}: Props) {
  const track = useRef<HTMLDivElement>(null);
  const vertical = orientation === "vertical";
  let t = (value - min) / (max - min);
  if (vertical !== inverted) t = 1 - t; // position from top/left

  const handlers = dragHandlers((dx, dy, e) => {
    const el = track.current;
    if (!el) return;
    const len = vertical ? el.clientHeight : el.clientWidth;
    let d = (vertical ? dy : dx) / Math.max(len, 1);
    if (vertical !== inverted) d = -d;
    const fine = e.shiftKey ? 0.2 : 1;
    const v = Math.max(min, Math.min(max, value + d * (max - min) * fine));
    value = v;
    onChange(v);
  });

  return (
    <div
      ref={track}
      className={`fader ${vertical ? "fader-v" : "fader-h"} ${className}`}
      title={title}
      onDoubleClick={() => onChange(defaultValue)}
      onWheel={(e) => {
        const step = (max - min) * 0.01 * (e.shiftKey ? 0.2 : 1);
        onChange(Math.max(min, Math.min(max, value - Math.sign(e.deltaY) * step * (vertical ? 1 : -1))));
      }}
    >
      <div className="fader-slot" />
      {centerMark && <div className="fader-center" />}
      <div className="fader-travel">
        <div
          className="fader-thumb"
          style={vertical ? { top: `${t * 100}%` } : { left: `${t * 100}%` }}
          {...handlers}
        >
          <div className="fader-grip" style={color ? { background: color } : undefined} />
        </div>
      </div>
    </div>
  );
}
