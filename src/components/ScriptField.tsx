import { useEffect, useMemo, useState } from "react";
import { api } from "../lib/api";
import type { ControlDocs, ScriptError } from "../lib/types";

/** A script input that checks itself as you type. `onValid` reports
 *  whether the backend accepts it. */
export function ScriptField({
  value,
  onChange,
  onValid,
  autoFocus,
  placeholder = "play",
}: {
  value: string;
  onChange(v: string): void;
  onValid?(ok: boolean): void;
  autoFocus?: boolean;
  placeholder?: string;
}) {
  const [error, setError] = useState<ScriptError | null>(null);
  useEffect(() => {
    let live = true;
    const t = window.setTimeout(() => {
      api.controlCheck(value).then(
        (e) => {
          if (!live) return;
          setError(e);
          onValid?.(!e);
        },
        console.warn,
      );
    }, 120);
    return () => {
      live = false;
      window.clearTimeout(t);
    };
    // (onValid is the parent's callback: a new one is no reason to check again)
  }, [value]);
  return (
    <div className="script-field">
      <input
        className={`text-input script-input ${error && value ? "bad" : ""}`}
        value={value}
        spellCheck={false}
        autoCapitalize="off"
        autoCorrect="off"
        placeholder={placeholder}
        autoFocus={autoFocus}
        maxLength={500}
        onChange={(e) => onChange(e.target.value)}
      />
      {error && value && (
        <div className="script-error">
          <code>
            {value.slice(0, error.at)}
            <mark>{value.slice(error.at, wordEnd(value, error.at)) || " "}</mark>
            {value.slice(wordEnd(value, error.at))}
          </code>
          <span>{error.message}</span>
        </div>
      )}
    </div>
  );
}

/** End of the word (or the one character) at `at`, to mark the whole of it. */
function wordEnd(s: string, at: number) {
  const m = /^[\p{L}\p{N}_./%+-]+/u.exec(s.slice(at));
  return at + (m ? m[0].length : 1);
}

let docsCache: Promise<ControlDocs> | null = null;

/** All actions and conditions, by group, with a filter. */
export function ScriptDocs({ onPick }: { onPick?(name: string): void }) {
  const [docs, setDocs] = useState<ControlDocs | null>(null);
  const [filter, setFilter] = useState("");
  useEffect(() => {
    docsCache ??= api.controlDocs();
    docsCache.then(setDocs, console.warn);
  }, []);
  const groups = useMemo(() => {
    if (!docs) return [];
    const f = filter.trim().toLowerCase();
    const all = [...docs.verbs, ...docs.queries].filter((d) => !f || d.name.includes(f) || d.help.toLowerCase().includes(f));
    const names = [...new Set(all.map((d) => d.group))];
    return names.map((g) => ({ name: g, items: all.filter((d) => d.group === g) }));
  }, [docs, filter]);
  return (
    <div className="script-docs">
      <div className="script-syntax">
        <code>A play</code> — дека A, <code>other</code> — другая дека · <code>play; sync</code> — по очереди ·{" "}
        <code>if shift then … else …</code>, <code>and</code>, <code>or</code>, <code>not</code> · <code>volume +5</code> — со знаком
        относительно, <code>crossfader to -50</code> — точно · уровни в %, лупы в долях (<code>1/4</code>), время <code>500ms</code>
      </div>
      <input className="text-input" placeholder="Найти действие" value={filter} onChange={(e) => setFilter(e.target.value)} />
      <div className="script-doc-list">
        {groups.map((g) => (
          <div key={g.name}>
            <h4>{g.name}</h4>
            {g.items.map((d) => (
              <div key={g.name + d.name} className="script-doc">
                <button className="link" onClick={() => onPick?.(d.name)} disabled={!onPick} title={onPick ? "Вставить в скрипт" : undefined}>
                  {d.name}
                </button>
                <span>{d.help}</span>
              </div>
            ))}
          </div>
        ))}
      </div>
    </div>
  );
}
