import { useState } from "react";
import { createRoot } from "react-dom/client";
import { ConciergeComposer } from "../src/chat/ConciergeComposer";

type Overrides = {
  busy?: boolean;
  disabled?: boolean;
  fieldDisabled?: boolean;
  attached?: boolean;
  task?: boolean;
  allowPick?: boolean;
  placeholder?: string;
  trayHeight?: number;
};

declare global {
  interface Window {
    sent: string[];
    picks: string[];
    setOverrides: (next: Overrides) => void;
  }
}
window.sent = [];
window.picks = [];

function Harness() {
  const [text, edit] = useState("");
  const [overrides, setOverrides] = useState<Overrides>({ allowPick: true });
  window.setOverrides = (next) => setOverrides((prev) => ({ ...prev, ...next }));
  const extraProps = {
    fieldDisabled: overrides.fieldDisabled,
    placeholder: overrides.placeholder,
  };
  return (
    <ConciergeComposer
      text={text}
      edit={edit}
      send={() => window.sent.push(text)}
      busy={overrides.busy ?? false}
      disabled={overrides.disabled ?? false}
      attached={overrides.attached ?? false}
      task={overrides.task ?? false}
      pick={overrides.allowPick === false ? undefined : (source) => { window.picks.push(source); }}
      {...(extraProps as Record<string, unknown>)}
    >
      {overrides.trayHeight ? <div style={{ height: overrides.trayHeight }} /> : null}
    </ConciergeComposer>
  );
}
createRoot(document.getElementById("root")!).render(<Harness />);
