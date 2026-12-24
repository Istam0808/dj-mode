import { useMemo } from "react";
import { ask, open, save } from "@tauri-apps/plugin-dialog";
import { api } from "../lib/api";
import { BASES, derive, FONT_MAX, FONT_MIN, LAYOUTS, type LookSettings, type Theme } from "../lib/look";
import { useStore } from "../lib/store";
import { saveLook, tokensOf } from "../lib/theme";

const CLOCKS: { id: LookSettings["clock"]; label: string }[] = [
  { id: "system", label: "Как в системе" },
  { id: "24", label: "24 ч" },
  { id: "12", label: "12 ч" },
];

const FILTERS = [{ name: "Тема DJ Mode", extensions: ["json"] }];

const BUILT_IN = BASES.map((b) => ({ ...b, theme: { base: b.id, colors: {} } }));

/** Put a theme on (one without an id: the built-in it stands on). A user
 * theme's colours go to the settings worked out: at the next start they are
 * needed before any of this code runs. */
export function chooseTheme(t: Pick<Theme, "base" | "colors"> & { id?: string }) {
  useStore.setState({ themeEdit: null });
  saveLook(t.id ? { theme: t.id, base: t.base, vars: derive(tokensOf(t.base), t.colors) } : { theme: t.base, base: t.base, vars: {} });
}

/** A small picture of a theme, in its own colours. */
function Tile({ label, theme, on, onClick }: { label: string; theme: Pick<Theme, "base" | "colors">; on: boolean; onClick(): void }) {
  const style = useMemo(() => {
    if (!Object.keys(theme.colors).length) return undefined;
    const vars = derive(tokensOf(theme.base), theme.colors);
    return Object.fromEntries(Object.entries(vars).map(([k, v]) => [`--${k}`, v])) as React.CSSProperties;
  }, [theme]);
  return (
    <button className={`lk-tile ${on ? "on" : ""}`} role="radio" aria-checked={on} onClick={onClick} title={label}>
      <span className="lk-mini" data-theme={theme.base} style={style} aria-hidden>
        <span className="lk-wave">
          {[5, 9, 14, 8, 16, 11, 6, 13, 9, 4].map((h, i) => (
            <i key={i} style={{ height: h }} />
          ))}
        </span>
        <span className="lk-decks">
          <i style={{ background: "var(--deck-a)" }} />
          <b>Aa</b>
          <i style={{ background: "var(--deck-b)" }} />
        </span>
      </span>
      <span className="lk-name">{label}</span>
    </button>
  );
}

/** Settings: the theme, the layout, the library's font and the clock. All
 * of it applies at once. */
export function LookSection() {
  const look = useStore((s) => s.look);
  const themes = useStore((s) => s.themes);
  const notify = useStore((s) => s.notify);
  const own = themes.find((t) => t.id === look.theme) ?? null;
  const builtIn = own ? null : look.base;
  const fail = (e: unknown) => notify(String(e));
  const refresh = () => api.lookGet().then((v) => useStore.setState({ themes: v.themes }), fail);

  /** The editor stands beside the app, so the settings make way. */
  const edit = (t: Theme) => useStore.setState({ settingsOpen: false, themeEdit: t });
  const create = () =>
    edit({
      djModeTheme: 1,
      id: "",
      name: own ? `${own.name} (копия)`.slice(0, 40) : "Моя тема",
      base: own?.base ?? look.base,
      colors: { ...own?.colors },
    });
  const load = async () => {
    const path = await open({ multiple: false, filters: FILTERS, title: "Загрузить тему" });
    if (typeof path !== "string") return;
    try {
      const t = await api.themeImport(path);
      await refresh();
      chooseTheme(t);
    } catch (e) {
      fail(e);
    }
  };
  const keep = async (t: Theme) => {
    const name = t.name.replace(/[\\/:*?"<>|]/g, " ").trim() || "Тема";
    const path = await save({ defaultPath: `${name}.json`, filters: FILTERS, title: "Сохранить тему в файл" });
    if (path) api.themeExport(t.id, path).then(() => notify(`Тема сохранена в файл: ${path}`), fail);
  };
  const remove = async (t: Theme) => {
    if (!(await ask(`Удалить тему «${t.name}»?`, { title: "Удалить тему", kind: "warning" }))) return;
    try {
      await api.themeDelete(t.id);
    } catch (e) {
      return fail(e);
    }
    if (useStore.getState().look.theme === t.id) chooseTheme({ base: t.base, colors: {} });
    refresh();
  };
  const font = (d: number) => saveLook({ libraryFont: Math.max(FONT_MIN, Math.min(FONT_MAX, look.libraryFont + d)) });

  return (
    <section className="record-settings look-settings">
      <h3>Внешний вид</h3>
      <span className="lk-label">Тема</span>
      <div className="lk-tiles" role="radiogroup" aria-label="Тема">
        {BUILT_IN.map((b) => (
          <Tile key={b.id} label={b.label} theme={b.theme} on={builtIn === b.id} onClick={() => chooseTheme(b.theme)} />
        ))}
        {themes.map((t) => (
          <Tile key={t.id} label={t.name} theme={t} on={own?.id === t.id} onClick={() => chooseTheme(t)} />
        ))}
      </div>
      <div className="lk-actions">
        <button className="small" onClick={create} title="Копия выбранной темы, в которой можно поменять цвета">
          Своя тема…
        </button>
        <button className="small" onClick={load} title="Тема из файла JSON">
          Загрузить…
        </button>
        {own && (
          <>
            <span className="lk-gap" />
            <button className="small" onClick={() => edit(own)}>
              Изменить…
            </button>
            <button className="small" onClick={() => keep(own)}>
              Сохранить в файл…
            </button>
            <button className="small" onClick={() => remove(own)}>
              Удалить
            </button>
          </>
        )}
      </div>

      <div className="lk-row">
        <span>Раскладка</span>
        <div className="lk-seg" role="radiogroup" aria-label="Раскладка">
          {LAYOUTS.map((l) => (
            <button key={l.id} role="radio" aria-checked={look.layout === l.id} className={look.layout === l.id ? "on" : ""} onClick={() => useStore.getState().setLayout(l.id)} title={l.hint}>
              {l.label}
            </button>
          ))}
        </div>
      </div>
      <p className="hint lk-hint">{LAYOUTS.find((l) => l.id === look.layout)?.hint}</p>

      <div className="lk-row">
        <span>Шрифт библиотеки</span>
        <div className="lk-step">
          <button className="small" disabled={look.libraryFont <= FONT_MIN} onClick={() => font(-1)} aria-label="Мельче">
            −
          </button>
          <b>{look.libraryFont}</b>
          <button className="small" disabled={look.libraryFont >= FONT_MAX} onClick={() => font(1)} aria-label="Крупнее">
            +
          </button>
        </div>
      </div>

      <div className="lk-row">
        <span>Часы</span>
        <div className="lk-seg" role="radiogroup" aria-label="Часы">
          {CLOCKS.map((c) => (
            <button key={c.id} role="radio" aria-checked={look.clock === c.id} className={look.clock === c.id ? "on" : ""} onClick={() => saveLook({ clock: c.id })}>
              {c.label}
            </button>
          ))}
        </div>
      </div>
    </section>
  );
}
