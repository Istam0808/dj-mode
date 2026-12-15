import { BINDINGS, describeKey } from "../lib/keyboard";
import { useStore } from "../lib/store";

export function Help() {
  const open = useStore((s) => s.helpOpen);
  if (!open) return null;
  const groups = [...new Set(BINDINGS.map((b) => b.group))];
  const close = () => useStore.setState({ helpOpen: false });
  return (
    <div className="modal-backdrop" onPointerDown={(e) => e.target === e.currentTarget && close()}>
      <div className="modal wide">
        <header>
          <h2>Горячие клавиши</h2>
          <button className="icon-btn" onClick={close}>
            ×
          </button>
        </header>
        <div className="help-grid">
          {groups.map((g) => (
            <div key={g}>
              <h3>{g}</h3>
              <table>
                <tbody>
                  {BINDINGS.filter((b) => b.group === g && !(b.shift && b.label.startsWith("Удалить хот-кью") && !b.label.endsWith("1"))).map((b) => (
                    <tr key={b.code + (b.shift ? "s" : "")}>
                      <td>
                        <kbd>{describeKey(b)}</kbd>
                      </td>
                      <td>{b.label}</td>
                    </tr>
                  ))}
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
                <tr><td><kbd>Правый клик</kbd></td><td>Удалить хот-кью</td></tr>
                <tr><td><kbd>Перетащить</kbd></td><td>Трек из браузера или Finder/Проводника на деку</td></tr>
              </tbody>
            </table>
          </div>
        </div>
        <p className="hint">Клавиши работают в любой раскладке.</p>
      </div>
    </div>
  );
}
