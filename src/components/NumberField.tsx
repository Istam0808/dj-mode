import { useState } from "react";

/** A number that counts once it is typed whole (Enter, or leaving the box):
 * on the way to 15 it is 1, which may be too little. */
export function NumberField({
  value,
  min,
  max,
  step = 1,
  className = "",
  disabled,
  title,
  onChange,
}: {
  value: number;
  min: number;
  max: number;
  step?: number;
  className?: string;
  disabled?: boolean;
  title?: string;
  onChange(v: number): void;
}) {
  const [typed, setTyped] = useState<string | null>(null);
  const done = () => {
    const n = Number((typed ?? "").replace(",", "."));
    setTyped(null);
    if (!typed?.trim() || !Number.isFinite(n)) return;
    const v = Math.min(max, Math.max(min, Number((Math.round(n / step) * step).toFixed(3))));
    if (v !== value) onChange(v);
  };
  return (
    <input
      type="number"
      className={`text-input num ${className}`}
      min={min}
      max={max}
      step={step}
      value={typed ?? value}
      disabled={disabled}
      title={title}
      onChange={(e) => setTyped(e.target.value)}
      onBlur={done}
      onKeyDown={(e) => {
        if (e.key === "Enter") e.currentTarget.blur();
        if (e.key === "Escape" && typed != null) {
          e.stopPropagation();
          setTyped(null);
        }
      }}
    />
  );
}
