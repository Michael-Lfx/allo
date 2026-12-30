import { useState } from "react";
import { createRoot } from "react-dom/client";
import { ConciergeComposer } from "../src/chat/ConciergeComposer";
declare global { interface Window { sent: string[] } }
window.sent = [];
function Harness() {
  const [text, edit] = useState("");
  return <ConciergeComposer text={text} edit={edit} send={() => window.sent.push(text)}
    busy={false} disabled={false} attached={false} />;
}
createRoot(document.getElementById("root")!).render(<Harness />);
