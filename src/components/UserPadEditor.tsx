import { useState } from "react";
import { api } from "../lib/api";
import { DECK_NAMES, useStore } from "../lib/store";
import { ScriptDocs, ScriptField } from "./ScriptField";

/** Edit one pad of the "own" page (the same 8 pads on both decks). */
export function UserPadEditor({ index, deck, onClose }: { index: number; deck: number; onClose(): void }) {
  const pads = useStore((s) => s.userPads);
  const [label, setLabel] = useState(pads[index]?.label ?? "");
  const [script, setScript] = useState(pads[index]?.script ?? "");
  const [valid, setValid] = useState(false);
  const [docs, setDocs] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const save = async () => {
    const next = pads.map((p, i) => (i === index ? { label: label.trim(), script: script.trim() } : p));
    try {
      await api.userPadsSet(next);
      useStore.setState({ userPads: next });
      onClose();
    } catch (e) {
      setError(String(e));
    }
  };
  return (
    <div className="modal-backdrop" onPointerDown={(e) => e.target === e.currentTarget && onClose()}>
      <div className="modal wide user-pad-editor" onKeyDown={(e) => e.key === "Escape" && onClose()}>
        <header>
          <h2>Свой пэд {index + 1}</h2>
          <button className="icon-btn" onClick={onClose}>
            ×
          </button>
        </header>
        <div className="key-edit">
          <div className="key-edit-row">
            <span>Надпись</span>
            <input className="text-input" value={label} maxLength={24} placeholder="Коротко, это видно на пэде" onChange={(e) => setLabel(e.target.value)} />
          </div>
          <div className="key-edit-row top">
            <span>Действие</span>
            <ScriptField value={script} onChange={setScript} onValid={setValid} autoFocus />
          </div>
          <small>
            Пэд работает на той деке, где нажат (сейчас — {DECK_NAMES[deck]}); <code>other</code> — другая дека. Подсветка — по первому
            действию: например, «if looping then loop_exit else loop» горит, пока идёт луп.
          </small>
          <button className="link" onClick={() => setDocs(!docs)}>
            {docs ? "Скрыть справку" : "Справка: все действия и условия"}
          </button>
          {docs && <ScriptDocs onPick={(name) => setScript((s) => (s.trim() ? `${s.trim()}; ${name}` : name))} />}
          {error && <p className="error">{error}</p>}
        </div>
        <footer>
          <button className="small" onClick={onClose}>
            Отмена
          </button>
          <button className="small primary" onClick={save} disabled={!valid || !script.trim()}>
            Сохранить
          </button>
        </footer>
      </div>
    </div>
  );
}
