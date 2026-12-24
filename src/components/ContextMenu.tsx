import { useEffect, useLayoutEffect, useRef, useState } from "react";

export interface MenuItem {
  label: string;
  onClick?: () => void;
  disabled?: boolean;
  danger?: boolean;
  /** Opens to the side on hover. */
  sub?: MenuItem[];
  /** A line above this item. */
  separator?: boolean;
  /** Small text on the right (a shortcut, a count). */
  hint?: string;
}

/** A right-click menu at (x, y), kept inside the window. `className`: for its look, submenus included. */
export function ContextMenu({ x, y, items, className, onClose }: { x: number; y: number; items: MenuItem[]; className?: string; onClose: () => void }) {
  const ref = useRef<HTMLDivElement>(null);

  useEffect(() => {
    const down = (e: PointerEvent) => {
      if (!ref.current?.contains(e.target as Node)) onClose();
    };
    const key = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.stopPropagation();
        onClose();
      }
    };
    window.addEventListener("pointerdown", down, true);
    window.addEventListener("keydown", key, true);
    window.addEventListener("blur", onClose);
    return () => {
      window.removeEventListener("pointerdown", down, true);
      window.removeEventListener("keydown", key, true);
      window.removeEventListener("blur", onClose);
    };
  }, [onClose]);

  return <MenuList ref={ref} x={x} y={y} items={items} className={className} onClose={onClose} />;
}

function MenuList({
  x,
  y,
  items,
  className = "",
  onClose,
  ref,
}: {
  x: number;
  y: number;
  items: MenuItem[];
  className?: string;
  onClose: () => void;
  ref?: React.Ref<HTMLDivElement>;
}) {
  const own = useRef<HTMLDivElement>(null);
  const [pos, setPos] = useState({ left: x, top: y });
  const [open, setOpen] = useState<number | null>(null);

  useLayoutEffect(() => {
    const el = own.current;
    if (!el) return;
    const r = el.getBoundingClientRect();
    setPos({
      left: Math.max(4, Math.min(x, window.innerWidth - r.width - 4)),
      top: Math.max(4, Math.min(y, window.innerHeight - r.height - 4)),
    });
  }, [x, y, items]);

  return (
    <div
      ref={(el) => {
        own.current = el;
        if (typeof ref === "function") ref(el);
        else if (ref) (ref as React.RefObject<HTMLDivElement | null>).current = el;
      }}
      className={`ctx-menu ${className}`}
      style={pos}
      onContextMenu={(e) => e.preventDefault()}
    >
      {items.map((it, i) => (
        <div key={i} className="ctx-row" onPointerEnter={() => setOpen(it.sub ? i : null)}>
          {it.separator && <hr />}
          <button
            className={`${it.danger ? "danger" : ""} ${it.sub ? "has-sub" : ""} ${open === i ? "open" : ""}`}
            disabled={it.disabled}
            onClick={() => {
              if (it.sub) {
                setOpen(open === i ? null : i);
                return;
              }
              onClose();
              it.onClick?.();
            }}
          >
            <span className="ctx-label">{it.label}</span>
            {it.hint && <span className="ctx-hint">{it.hint}</span>}
            {it.sub && <span className="ctx-hint">▸</span>}
          </button>
          {it.sub && open === i && <SubMenu items={it.sub} onClose={onClose} />}
        </div>
      ))}
    </div>
  );
}

/** A submenu placed beside its row (or on the left when there is no room). */
function SubMenu({ items, onClose }: { items: MenuItem[]; onClose: () => void }) {
  const anchor = useRef<HTMLSpanElement>(null);
  const [at, setAt] = useState<{ x: number; y: number } | null>(null);
  useLayoutEffect(() => {
    const row = anchor.current?.parentElement?.getBoundingClientRect();
    if (row) setAt({ x: row.right + 2 + 200 > window.innerWidth ? row.left - 202 : row.right + 2, y: row.top - 4 });
  }, []);
  return (
    <span ref={anchor} className="ctx-anchor">
      {at && <MenuList x={at.x} y={at.y} items={items.length ? items : [{ label: "Пусто", disabled: true }]} onClose={onClose} />}
    </span>
  );
}
