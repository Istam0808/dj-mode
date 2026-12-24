import { useEffect, useMemo, useState } from "react";
import { api } from "../lib/api";
import { BASES, contrast, derive, isLight, MAIN, MIN_CONTRAST, readHex, type BaseTheme, type Theme } from "../lib/look";
import { useStore } from "../lib/store";
import { applyLook, tokensOf } from "../lib/theme";
import { chooseTheme } from "./LookSection";

/** The user's own theme: a panel beside the app, which shows every change
 * at once. Nothing is kept until «Сохранить». */
export function ThemeEditor() {
  const theme = useStore((s) => s.themeEdit);
  return theme ? <Editor key={theme.id || "new"} start={theme} /> : null;
}

const close = () => useStore.setState({ themeEdit: null });

function Editor({ start }: { start: Theme }) {
  const look = useStore((s) => s.look);
  const [draft, setDraft] = useState(start);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const base = tokensOf(draft.base);
  const vars = useMemo(() => derive(tokensOf(draft.base), draft.colors), [draft.base, draft.colors]);

  // The draft on the page; also again after a layout or a font change,
  // which puts the saved look back. Closing leaves what is saved.
  useEffect(() => applyLook({ ...look, base: draft.base, vars }), [look, draft.base, vars]);
  useEffect(() => () => applyLook(useStore.getState().look), []);

  /** `null`: back to the base's colour. Only what differs is kept. */
  const setColor = (token: string, value: string | null) =>
    setDraft((d) => {
      const { [token]: _, ...colors } = d.colors;
      if (value && value !== tokensOf(d.base)[token]) colors[token] = value;
      return { ...d, colors };
    });

  const save = async () => {
    setBusy(true);
    setError(null);
    try {
      const kept = await api.themeSave({ ...draft, name: draft.name.trim() });
      const { themes } = await api.lookGet();
      useStore.setState({ themes });
      chooseTheme(kept);
    } catch (e) {
      setError(String(e));
      setBusy(false);
    }
  };

  const ratio = contrast(vars.text, vars.panel);
  const light = isLight(vars);
  return (
    // In the base's own colours, not the draft's: a draft that cannot be read
    // must not take the way back with it.
    // Escape does not throw changes away: then only the buttons close it.
    <aside className="theme-editor" data-theme={draft.base} aria-label="Своя тема" onKeyDown={(e) => e.key === "Escape" && draft === start && close()}>
      <header>
        <h2>{start.id ? "Тема" : "Новая тема"}</h2>
        <button className="icon-btn" onClick={close} title="Закрыть без сохранения">
          ×
        </button>
      </header>
      <label className="te-field">
        Название
        <input className="text-input" value={draft.name} maxLength={40} onChange={(e) => setDraft({ ...draft, name: e.target.value })} />
      </label>
      <label className="te-field">
        Основа
        <select className="text-input" value={draft.base} onChange={(e) => setDraft({ ...draft, base: e.target.value as BaseTheme })}>
          {BASES.map((b) => (
            <option key={b.id} value={b.id}>
              {b.label}
            </option>
          ))}
        </select>
      </label>
      <div className="te-colors">
        {MAIN.map(({ token, label }) => (
          <div key={token} className="te-color">
            <input type="color" value={vars[token]} aria-label={label} onChange={(e) => setColor(token, readHex(e.target.value))} />
            <span>{label}</span>
            <HexField value={vars[token]} label={label} onChange={(v) => setColor(token, v)} />
            <button className="icon-btn small-x" disabled={vars[token] === base[token]} onClick={() => setColor(token, null)} title="Вернуть цвет основы">
              ↺
            </button>
          </div>
        ))}
      </div>
      {ratio < MIN_CONTRAST && (
        <p className="te-note">
          Текст плохо виден: контраст {(Math.floor(ratio * 10) / 10).toFixed(1)}, нужно от {MIN_CONTRAST}
        </p>
      )}
      {light !== (draft.base === "day") && <p className="te-note">{light ? "Для светлой темы возьмите основу «День»" : "Для тёмной темы возьмите основу «Ночь»"}</p>}
      <p className="hint">Остальные цвета подбираются сами.</p>
      {error && <p className="error">{error}</p>}
      <footer>
        <button className="small" onClick={close}>
          Отмена
        </button>
        <button className="small primary" onClick={save} disabled={busy || !draft.name.trim()}>
          Сохранить
        </button>
      </footer>
    </aside>
  );
}

/** A colour as text: applied as soon as it reads as one. */
function HexField({ value, label, onChange }: { value: string; label: string; onChange(v: string): void }) {
  const [text, setText] = useState(value);
  // Changed elsewhere (the picker, the base, ↺).
  useEffect(() => setText((t) => (readHex(t) === value ? t : value)), [value]);
  return (
    <input
      className={`text-input te-hex ${readHex(text) ? "" : "bad"}`}
      value={text}
      maxLength={7}
      spellCheck={false}
      aria-label={`${label}, код цвета`}
      onChange={(e) => {
        setText(e.target.value);
        // "#abc" on the way to "#abcdef" is not a choice yet: see onBlur.
        const v = e.target.value.replace("#", "").length === 6 ? readHex(e.target.value) : null;
        if (v) onChange(v);
      }}
      onBlur={() => {
        const v = readHex(text);
        if (v && v !== value) onChange(v);
        setText(v ?? value);
      }}
    />
  );
}
