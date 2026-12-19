import { useEffect, useState } from "react";
import { ask } from "@tauri-apps/plugin-dialog";
import { api } from "../lib/api";
import { describeKey, learnKey } from "../lib/keyboard";
import { DECK_NAMES, useStore } from "../lib/store";
import type { KeyBinding } from "../lib/types";
import { ScriptDocs, ScriptField } from "./ScriptField";

const GROUPS: { deck: number | null; name: string }[] = [
  { deck: 0, name: "Дека A" },
  { deck: 1, name: "Дека B" },
  { deck: null, name: "Общие" },
];

const same = (a: { code: string; shift: boolean }, b: { code: string; shift: boolean }) => a.code === b.code && a.shift === b.shift;

/** The keyboard: what each key does, and an editor for it. */
export function Help() {
  const open = useStore((s) => s.helpOpen);
  const keys = useStore((s) => s.keys);
  const [edit, setEdit] = useState<{ index: number | null; draft: KeyBinding } | null>(null);
  if (!open) return null;
  const close = () => {
    setEdit(null);
    useStore.setState({ helpOpen: false });
  };
  const reset = async () => {
    if (!(await ask("Вернуть стандартные клавиши? Ваши изменения пропадут.", { title: "Клавиатура", kind: "warning" }))) return;
    try {
      useStore.setState({ keys: await api.keymapReset() });
    } catch (e) {
      useStore.getState().notify(String(e));
    }
  };
  return (
    <div className="modal-backdrop" onPointerDown={(e) => e.target === e.currentTarget && !edit && close()}>
      <div className="modal wide keyboard-editor">
        <header>
          <h2>{edit ? (edit.index == null ? "Новая клавиша" : "Клавиша") : "Клавиатура"}</h2>
          <button className="icon-btn" onClick={close}>
            ×
          </button>
        </header>
        {edit ? (
          <KeyEdit index={edit.index} start={edit.draft} keys={keys} onDone={() => setEdit(null)} />
        ) : (
          <>
            <div className="help-grid">
              {GROUPS.map((g) => (
                <div key={g.name}>
                  <h3>{g.name}</h3>
                  <table>
                    <tbody>
                      {keys.map((k, i) =>
                        k.deck === g.deck ? (
                          <tr key={k.code + (k.shift ? "s" : "")} className="keymap-row" onClick={() => setEdit({ index: i, draft: { ...k } })} title={`${k.script}\nКлик — изменить`}>
                            <td>
                              <kbd>{describeKey(k)}</kbd>
                            </td>
                            <td>{k.label || <code>{k.script}</code>}</td>
                          </tr>
                        ) : null,
                      )}
                    </tbody>
                  </table>
                </div>
              ))}
              <div>
                <h3>Мышь</h3>
                <table>
                  <tbody>
                    <tr><td><kbd>Двойной клик</kbd></td><td>Сброс крутилки или фейдера</td></tr>
                    <tr><td><kbd>Shift + тянуть</kbd></td><td>Точная подстройка</td></tr>
                    <tr><td><kbd>Колесо</kbd></td><td>Масштаб волны / крутилки</td></tr>
                    <tr><td><kbd>Правый клик</kbd></td><td>Удалить хот-кью, изменить свой пэд</td></tr>
                    <tr><td><kbd>Перетащить</kbd></td><td>Трек из браузера или Finder/Проводника на деку</td></tr>
                    <tr><td><kbd>⌘V / Ctrl+V</kbd></td><td>Вне полей — трек по ссылке (YouTube, SoundCloud…): над пустой декой — сразу на неё</td></tr>
                  </tbody>
                </table>
              </div>
            </div>
            <footer>
              <span className="hint">Клик по строке — изменить. Клавиши работают в любой раскладке.</span>
              <button className="small" onClick={reset}>
                Стандартные
              </button>
              <button className="small primary" onClick={() => setEdit({ index: null, draft: { code: "", shift: false, deck: 0, script: "", label: "" } })}>
                + Клавиша
              </button>
            </footer>
          </>
        )}
      </div>
    </div>
  );
}

function KeyEdit({ index, start, keys, onDone }: { index: number | null; start: KeyBinding; keys: KeyBinding[]; onDone(): void }) {
  const [draft, setDraft] = useState(start);
  const [learning, setLearning] = useState(index == null);
  const [valid, setValid] = useState(false);
  const [docs, setDocs] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (!learning) return;
    return learnKey((k) => {
      setLearning(false);
      if (k) setDraft((d) => ({ ...d, ...k }));
    });
  }, [learning]);

  const clash = draft.code ? keys.find((k, i) => i !== index && same(k, draft)) : undefined;
  const save = async () => {
    // A key already in use moves to this action, in its place in the list.
    const old = index ?? keys.findIndex((k) => same(k, draft));
    const list = keys.filter((k, i) => i !== index && !same(k, draft));
    const at = old < 0 ? list.length : keys.slice(0, old).filter((k, i) => i !== index && !same(k, draft)).length;
    list.splice(at, 0, { ...draft, label: draft.label.trim(), script: draft.script.trim() });
    try {
      await api.keymapSet(list);
      useStore.setState({ keys: list });
      onDone();
    } catch (e) {
      setError(String(e));
    }
  };
  const remove = async () => {
    const list = keys.filter((_, i) => i !== index);
    try {
      await api.keymapSet(list);
      useStore.setState({ keys: list });
      onDone();
    } catch (e) {
      setError(String(e));
    }
  };

  return (
    <div className="key-edit">
      <div className="key-edit-row">
        <span>Клавиша</span>
        <button className={`key-learn ${learning ? "on" : ""}`} onClick={() => setLearning(!learning)}>
          {learning ? "Нажмите клавишу… (Esc — отмена)" : draft.code ? describeKey(draft) : "Выбрать"}
        </button>
        {clash && <small className="key-clash">Сейчас: «{clash.label || clash.script}» — заменится</small>}
      </div>
      <div className="key-edit-row">
        <span>Дека</span>
        <select value={draft.deck ?? ""} onChange={(e) => setDraft({ ...draft, deck: e.target.value === "" ? null : Number(e.target.value) })}>
          {DECK_NAMES.map((n, d) => (
            <option key={d} value={d}>
              {n}
            </option>
          ))}
          <option value="">Общая (весь микс)</option>
        </select>
      </div>
      <div className="key-edit-row">
        <span>Название</span>
        <input className="text-input" value={draft.label} maxLength={80} placeholder="Как подписать в списке" onChange={(e) => setDraft({ ...draft, label: e.target.value })} />
      </div>
      <div className="key-edit-row top">
        <span>Действие</span>
        <ScriptField value={draft.script} onChange={(script) => setDraft({ ...draft, script })} onValid={setValid} autoFocus={index != null} />
      </div>
      <button className="link" onClick={() => setDocs(!docs)}>
        {docs ? "Скрыть справку" : "Справка: все действия и условия"}
      </button>
      {docs && <ScriptDocs onPick={(name) => setDraft((d) => ({ ...d, script: d.script.trim() ? `${d.script.trim()}; ${name}` : name }))} />}
      {error && <p className="error">{error}</p>}
      <footer>
        {index != null && (
          <button className="small danger" onClick={remove}>
            Удалить
          </button>
        )}
        <span className="grow" />
        <button className="small" onClick={onDone}>
          Отмена
        </button>
        <button className="small primary" onClick={save} disabled={!valid || !draft.code || !draft.script.trim() || learning}>
          Сохранить
        </button>
      </footer>
    </div>
  );
}
