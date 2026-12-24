// The pad pages SCRATCH and SCRATCH BANK: eight patterns, and eight files
// with a place to start from. What a press does is in lib/pads.ts.
import { useShallow } from "zustand/react/shallow";
import { padHandlers } from "../lib/pads";
import { padCaption, pointText } from "../lib/scratch";
import { setScratch, turnBank, useScratch } from "../lib/scratchStore";
import { DECK_COLORS, useStore } from "../lib/store";

const padColor = (color: string) => ({ "--pad": color }) as React.CSSProperties;

/** A pattern on each pad: lit while it runs, blinking while it waits for the beat. */
export function ScratchPads({ deck }: { deck: number }) {
  const names = useScratch(
    useShallow((s) => Array.from({ length: 8 }, (_, i) => s.view?.patterns.find((p) => p.id === s.view?.pads[i])?.name ?? "")),
  );
  const run = useStore((s) => s.status?.decks[deck]?.scratch?.id ?? null);
  const waits = useStore((s) => {
    const r = s.status?.decks[deck]?.scratch;
    return !!r && r.beat == null;
  });
  return (
    <div className="pads">
      {names.map((name, i) => (
        <button
          key={i}
          className={`pad ${name ? "set named scr-pat" : ""} ${padCaption(name).long ? "scr-long" : ""} ${run === i ? (waits ? "scr-wait" : "on") : ""}`}
          style={padColor(DECK_COLORS[deck])}
          {...padHandlers(deck, "scratch", i)}
          onContextMenu={(e) => {
            e.preventDefault();
            useScratch.setState({ edit: { id: useScratch.getState().view?.pads[i] ?? null, pad: i, deck } });
          }}
          title={name ? `${name}: нажать — один раз, держать — повторять (Shift — остановить, правый клик — изменить)` : undefined}
        >
          {name ? <span className="pad-name">{padCaption(name).text}</span> : i + 1}
        </button>
      ))}
    </div>
  );
}

/** «ПОВЕРХ», «Q» and the editor. */
export function ScratchParams({ deck }: { deck: number }) {
  const over = useScratch((s) => s.view?.over ?? false);
  const quantize = useScratch((s) => s.view?.quantize ?? true);
  return (
    <>
      <button className={`pad-param scr-param ${over ? "scr-on" : ""}`} aria-pressed={over} onClick={() => setScratch({ over: !over })} title="Скретч звучит поверх трека (выключено — вместо него)">
        ПОВЕРХ
      </button>
      <button className={`pad-param ${quantize ? "scr-on" : ""}`} aria-pressed={quantize} onClick={() => setScratch({ quantize: !quantize })} title="Начинать скретч с ближайшей доли">
        Q
      </button>
      <button
        className="pad-param"
        onClick={() => useScratch.setState((s) => ({ edit: { id: s.view?.pads[0] ?? null, pad: null, deck } }))}
        title="Редактор скретчей"
        aria-label="Редактор скретчей"
      >
        ✎
      </button>
    </>
  );
}

/** The files of the active bank: the one on this deck is lit. */
export function BankPads({ deck }: { deck: number }) {
  const active = useScratch((s) => s.banks?.active ?? 0);
  const bank = useScratch((s) => s.banks?.banks[s.banks.active] ?? null);
  const on = useScratch((s) => {
    const pad = s.banks?.decks[deck]?.pad;
    return pad && pad[0] === s.banks?.active ? pad[1] : null;
  });
  const back = useScratch((s) => s.banks?.decks[deck]?.back ?? null);
  const dragging = useStore((s) => s.drag != null);
  return (
    <div className={`pads ${dragging ? "scr-dropping" : ""}`}>
      {Array.from({ length: 8 }, (_, i) => {
        const p = bank?.pads[i] ?? null;
        return (
          <button
            key={i}
            data-bank-pad={i}
            className={`pad ${p ? "set named" : ""} ${on === i ? "on" : ""}`}
            style={p ? padColor(p.color ?? DECK_COLORS[deck]) : undefined}
            {...padHandlers(deck, "scratch_bank", i)}
            onContextMenu={(e) => {
              e.preventDefault();
              useScratch.setState({ bankEdit: { bank: active, pad: i } });
            }}
            title={
              p
                ? `${p.name} · ${pointText(p.at)}${back ? `\nShift — вернуть «${back}»` : ""}\nПравый клик — изменить`
                : "Пустой пэд: клик — выбрать файл, или перетащите сюда трек из списка"
            }
          >
            {p ? <span className="pad-name">{p.name}</span> : i + 1}
          </button>
        );
      })}
    </div>
  );
}

/** The bank's name (a click turns to the next one) and the editor. */
export function BankParams() {
  const active = useScratch((s) => s.banks?.active ?? 0);
  const name = useScratch((s) => s.banks?.banks[s.banks.active]?.name ?? "");
  return (
    <>
      <button className="pad-param scr-bank" onClick={(e) => turnBank(e.shiftKey)} title={`Банк «${name}». Клик — следующий, Shift — предыдущий`}>
        {name || "—"}
      </button>
      <button className="pad-param" onClick={() => useScratch.setState({ bankEdit: { bank: active, pad: null } })} title="Редактор банков" aria-label="Редактор банков">
        ✎
      </button>
    </>
  );
}
