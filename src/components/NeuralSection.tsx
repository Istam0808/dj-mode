// Settings: the optional model that finds the voice. It is not part of the
// app: the DJ downloads it here, or brings files downloaded by hand.
import { useEffect, useRef, useState } from "react";
import { ask, open } from "@tauri-apps/plugin-dialog";
import { api } from "../lib/api";
import { useNeural } from "../lib/neural";
import { actionsOf, CACHE_GB, downloadLabel, factsText, limitQuestion, prepareText, progressText, removeQuestion, share, sizeText, type NeuralAction } from "../lib/neuralInfo";
import { useStore } from "../lib/store";
import type { NeuralModel, NeuralStatus } from "../lib/types";

export function NeuralSection() {
  const status = useNeural((s) => s.status);
  const vocal = status?.models.find((m) => m.id === "vocal");
  if (!status || !vocal) return null;
  return (
    <section className="record-settings neural-settings">
      <h3>Нейросеть (по желанию)</h3>
      <p>
        Модель в программу не входит: пока вы её не скачаете, всё работает без неё. Считает этот компьютер, треки никуда не отправляются. Интернет нужен один раз — чтобы скачать.
      </p>
      <VocalCard status={status} model={vocal} />
    </section>
  );
}

function VocalCard({ status, model }: { status: NeuralStatus; model: NeuralModel }) {
  const stemsOff = useStore((s) => s.stemsMode === "off");
  const [error, setError] = useState<string | null>(null);
  /** Under way without a phase of its own: the voice has to stop before its
   * model is deleted, and picked files are read through. */
  const [busy, setBusy] = useState<NeuralAction | null>(null);
  const here = useRef(true);
  useEffect(() => {
    here.current = true;
    return () => {
      here.current = false;
    };
  }, []);
  const { settings, prepare, cacheBytes } = status;
  const { phase } = model;
  const ready = phase === "ready";
  const run = (what: Promise<unknown>, as: NeuralAction | null = null) => {
    setError(null);
    setBusy(as);
    what.catch((e) => (here.current ? setError(String(e)) : useStore.getState().notify(String(e)))).finally(() => setBusy(null));
  };
  // (Over the settings of this moment: a question may have been open a while.)
  const change = (patch: Partial<typeof settings>) => run(api.neuralSet({ ...(useNeural.getState().status?.settings ?? settings), ...patch }));

  const files = async () => {
    const picked = await open({ multiple: true, filters: [{ name: "Модель", extensions: ["onnx"] }], title: "Файлы модели" });
    if (picked?.length) run(api.neuralAddFiles(picked), "files");
  };
  const remove = async () => {
    if (await ask(removeQuestion(phase, cacheBytes), { title: "Чистый вокал", kind: "warning" })) run(api.neuralRemove("vocal"), "remove");
  };
  const clear = async () => {
    if (await ask("Удалить готовый вокал всех треков? Его придётся готовить заново. Сами треки останутся.", { title: "Чистый вокал", kind: "warning" })) run(api.neuralClearCache());
  };
  const limit = async (cacheGb: number) => {
    const question = limitQuestion(cacheGb, status);
    if (!question || (await ask(question, { title: "Чистый вокал", kind: "warning" }))) change({ cacheGb });
  };
  const buttons: Record<NeuralAction, { label: string; primary?: boolean; onClick(): void }> = {
    download: { label: downloadLabel(model), primary: true, onClick: () => run(api.neuralDownload("vocal")) },
    files: { label: busy === "files" ? "Проверяю файлы…" : "Выбрать файлы…", onClick: files },
    page: { label: "Страница модели", onClick: () => run(api.openLink(model.page)) },
    cancel: { label: "Отмена", onClick: () => run(api.neuralCancel("vocal")) },
    remove: { label: busy === "remove" ? "Удаляю…" : ready ? "Удалить модель" : "Удалить скачанное", onClick: remove },
  };
  const actions = actionsOf(model);
  const wrong = error ?? (phase === "error" ? model.message : null);

  return (
    <div className="neural-card">
      <b>Чистый вокал</b>
      <p>Голос отделяется чище, чем в обычных стемах. Трек сразу играет с обычными, а чистый вокал подменяет их через несколько секунд; на слабом компьютере — дольше.</p>
      <p>Это не готовая акапелла: если убрать вокал, голос станет намного тише, но не исчезнет совсем. Вместе с ним могут стать тише саксофон, хор и другие звуки, похожие на голос.</p>
      <p className="neural-facts">{factsText(model)}</p>

      {phase === "downloading" && (
        <div>
          <div className="update-progress" role="progressbar" aria-label="Скачивается модель" aria-valuemin={0} aria-valuemax={100} aria-valuenow={share(model)}>
            <span style={{ width: `${share(model)}%` }} />
          </div>
          <p>{progressText(model)}. Настройки можно закрыть.</p>
        </div>
      )}
      {phase === "checking" && <p>Проверяю файл…</p>}
      {wrong && <p className="error">{wrong}</p>}

      {ready && (
        <label className="check">
          <input type="checkbox" checked={settings.vocal} disabled={busy !== null} onChange={(e) => change({ vocal: e.target.checked })} />
          Чистый вокал на деках
        </label>
      )}
      {stemsOff && <p className="hint">Стемы выключены — включите их выше, без них чистый вокал не работает.</p>}
      {prepare && (
        <div className="neural-row">
          <span className="neural-name" title={prepare.title}>
            {prepareText(prepare)}
          </span>
          <button className="small" onClick={() => run(api.neuralPrepareStop())}>
            Остановить
          </button>
        </div>
      )}
      {(ready || cacheBytes > 0) && (
        <div className="neural-row">
          <span title="Готовый вокал хранится, чтобы не считать его заново">На диске: {sizeText(cacheBytes)}</span>
          {ready && (
            <label title="Когда место кончится, уйдёт вокал треков, которые давно не играли">
              Хранить не больше
              <select value={settings.cacheGb} disabled={busy !== null} onChange={(e) => limit(Number(e.target.value))}>
                {[...new Set([...CACHE_GB, settings.cacheGb])]
                  .sort((a, b) => a - b)
                  .map((gb) => (
                    <option key={gb} value={gb}>
                      {gb} ГБ
                    </option>
                  ))}
              </select>
            </label>
          )}
          <button className="small" disabled={!cacheBytes || busy !== null} onClick={clear}>
            Очистить
          </button>
        </div>
      )}
      {ready && settings.vocal && !stemsOff && <p className="hint">Чтобы вокал был готов заранее: правый щелчок по трекам в библиотеке → «Подготовить чистый вокал».</p>}

      {actions.length > 0 && (
        <div className="neural-actions">
          {actions.map((a) => (
            <button key={a} className={`small ${buttons[a].primary ? "primary" : ""}`} disabled={busy !== null} onClick={buttons[a].onClick}>
              {buttons[a].label}
            </button>
          ))}
        </div>
      )}
    </div>
  );
}
