import { useMemo, useState } from "react";
import { api } from "../lib/api";
import { applyRule, EMPTY_RULE, fieldDef, FIELDS, OPS, type Condition, type Rule, type RuleOrder } from "../lib/filters";
import { useStore } from "../lib/store";

/** What the filter editor works on: a new filter (id null) or a stored one. */
export interface FilterDraft {
  id: number | null;
  name: string;
  rule: Rule;
}

export function newFilterDraft(): FilterDraft {
  return { id: null, name: "Новый фильтр", rule: structuredClone(EMPTY_RULE) };
}

const ORDERS: { id: RuleOrder | ""; label: string }[] = [
  { id: "", label: "как есть" },
  { id: "added", label: "последние добавленные" },
  { id: "lastPlayed", label: "последние сыгранные" },
  { id: "plays", label: "самые сыгранные" },
];

/** Build a smart folder: conditions on tags, tempo, key, plays, dates. */
export function FilterEditor({ draft, onClose }: { draft: FilterDraft; onClose: (savedId?: number) => void }) {
  const library = useStore((s) => s.library);
  const [name, setName] = useState(draft.name);
  const [rule, setRule] = useState<Rule>(draft.rule);
  const [error, setError] = useState<string | null>(null);
  const found = useMemo(() => applyRule(library.tracks, rule, Date.now() / 1000).length, [library, rule]);

  const setCond = (i: number, patch: Partial<Condition>) =>
    setRule({ ...rule, conditions: rule.conditions.map((c, k) => (k === i ? { ...c, ...patch } : c)) });

  const save = async () => {
    const clean: Rule = {
      ...rule,
      conditions: rule.conditions.map((c) => {
        const op = OPS[fieldDef(c.field).kind].find((o) => o.id === c.op);
        return { field: c.field, op: c.op, ...(op && op.values > 0 ? { value: c.value ?? "" } : {}), ...(op?.values === 2 ? { value2: c.value2 ?? "" } : {}) };
      }),
    };
    const json = JSON.stringify(clean);
    try {
      if (draft.id == null) onClose(await api.filterCreate(name, json));
      else {
        await api.filterUpdate(draft.id, name, json);
        onClose(draft.id);
      }
    } catch (e) {
      setError(String(e));
    }
  };

  return (
    <div className="modal-backdrop" onPointerDown={(e) => e.target === e.currentTarget && onClose()}>
      <div className="modal wide filter-editor" onKeyDown={(e) => e.key === "Escape" && onClose()}>
        <header>
          <h2>{draft.id == null ? "Новый фильтр" : "Фильтр"}</h2>
          <button className="icon-btn" onClick={() => onClose()}>
            ×
          </button>
        </header>
        <label>
          Название
          <input className="text-input" value={name} maxLength={120} onChange={(e) => setName(e.target.value)} autoFocus />
        </label>

        <div className="filter-match">
          Треки, у которых
          <select value={rule.match} onChange={(e) => setRule({ ...rule, match: e.target.value as Rule["match"] })}>
            <option value="all">все условия</option>
            <option value="any">любое условие</option>
          </select>
        </div>

        <div className="filter-conds">
          {rule.conditions.map((c, i) => {
            const def = fieldDef(c.field);
            const ops = OPS[def.kind];
            const op = ops.find((o) => o.id === c.op) ?? ops[0];
            const numeric = def.kind === "number" || def.kind === "days";
            return (
              <div key={i} className="filter-cond">
                <select
                  value={def.id}
                  onChange={(e) => {
                    const kind = fieldDef(e.target.value).kind;
                    setCond(i, { field: e.target.value, ...(kind !== def.kind ? { op: OPS[kind][0].id, value: "", value2: "" } : {}) });
                  }}
                >
                  {FIELDS.map((f) => (
                    <option key={f.id} value={f.id}>
                      {f.label}
                    </option>
                  ))}
                </select>
                <select value={op.id} onChange={(e) => setCond(i, { op: e.target.value })}>
                  {ops.map((o) => (
                    <option key={o.id} value={o.id}>
                      {o.label}
                    </option>
                  ))}
                </select>
                {op.values > 0 && (
                  <input
                    className="text-input"
                    inputMode={numeric ? "decimal" : undefined}
                    placeholder={def.kind === "key" ? "8A" : def.kind === "days" ? "дней" : ""}
                    value={c.value ?? ""}
                    onChange={(e) => setCond(i, { value: e.target.value })}
                  />
                )}
                {op.values === 2 && (
                  <input className="text-input" inputMode="decimal" value={c.value2 ?? ""} onChange={(e) => setCond(i, { value2: e.target.value })} />
                )}
                <button
                  className="icon-btn"
                  title="Убрать условие"
                  onClick={() => setRule({ ...rule, conditions: rule.conditions.filter((_, k) => k !== i) })}
                >
                  ×
                </button>
              </div>
            );
          })}
          <button
            className="small filter-add"
            onClick={() => setRule({ ...rule, conditions: [...rule.conditions, { field: "bpm", op: "between", value: "", value2: "" }] })}
          >
            + Условие
          </button>
        </div>

        <div className="filter-match">
          Показать
          <select
            value={rule.limit ?? ""}
            onChange={(e) => setRule({ ...rule, limit: e.target.value ? Number(e.target.value) : null })}
          >
            <option value="">все</option>
            {[25, 50, 100, 250].map((n) => (
              <option key={n} value={n}>
                первые {n}
              </option>
            ))}
          </select>
          <select value={rule.order ?? ""} onChange={(e) => setRule({ ...rule, order: (e.target.value || null) as RuleOrder | null })}>
            {ORDERS.map((o) => (
              <option key={o.id} value={o.id}>
                {o.label}
              </option>
            ))}
          </select>
        </div>

        {error && <p className="error">{error}</p>}
        <footer>
          <span className="filter-found">Подходит треков: {found}</span>
          <button className="small" onClick={() => onClose()}>
            Отмена
          </button>
          <button className="small primary" onClick={save} disabled={!name.trim()}>
            Сохранить
          </button>
        </footer>
      </div>
    </div>
  );
}
